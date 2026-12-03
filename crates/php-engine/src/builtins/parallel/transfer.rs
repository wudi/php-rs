//! Owned transfer graph. IDs preserve references and cycles without sending any
//! request-local handles across threads.
use std::collections::HashMap;
use std::sync::Arc;

use crate::array::{ArrayHandle, BoxArray, Key, ZArray};
use crate::compile::template::Template;
use crate::object::{Extra, ZObj};
use crate::opcode::{OpArray, Opcode};
use crate::resource::{ResourceKind, StreamData};
use crate::shared_store::{SharedKey, SharedVal};
use crate::types::{TypeClass, TypeDecl};
use crate::vm::Vm;
use crate::vm::closure::{ClosureData, Statics};
use crate::zval::{ZRef, ZStr, Zval};

use super::channel::{self, Channel, PhpChannel};
use super::sync::{self, PhpSync, Sync};

#[derive(Clone)]
enum Frozen {
    Undefined,
    Scalar(SharedVal),
    Channel(Arc<Channel>),
    Sync(Arc<Sync>),
    Node(usize),
}

#[allow(
    clippy::large_enum_variant,
    reason = "Closure payloads share the graph allocation with other nodes"
)]
enum Node {
    Array(Vec<(SharedKey, Frozen)>, i64),
    Reference(Frozen),
    Object {
        class: Vec<u8>,
        properties: Vec<Frozen>,
        dynamic: Vec<(SharedKey, Frozen)>,
    },
    Closure(TaskCode),
}

struct TaskCode {
    bytecode: Template,
    function: usize,
    statics: Vec<Frozen>,
    scope: Option<Vec<u8>>,
    called_scope: Option<Vec<u8>>,
    bound: Option<Frozen>,
    fake: bool,
}

#[derive(Clone)]
pub(super) struct Value {
    graph: Arc<[Node]>,
    root: Frozen,
}

pub(super) struct Invalid(pub(super) &'static str, pub(super) String);

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Identity {
    Array(usize),
    Reference(usize),
    Object(usize),
}

#[derive(Default)]
struct Freeze {
    seen: HashMap<Identity, usize>,
    nodes: Vec<Option<Node>>,
    result: bool,
}

impl Freeze {
    fn finish(self, root: Frozen) -> Value {
        Value {
            graph: self
                .nodes
                .into_iter()
                .map(Option::unwrap)
                .collect::<Vec<_>>()
                .into(),
            root,
        }
    }

    fn node<E>(
        &mut self,
        key: Identity,
        freeze: impl FnOnce(&mut Self) -> Result<Node, E>,
    ) -> Result<Frozen, E> {
        if let Some(id) = self.seen.get(&key) {
            return Ok(Frozen::Node(*id));
        }
        let id = self.nodes.len();
        self.seen.insert(key, id);
        self.nodes.push(None);
        self.nodes[id] = Some(freeze(self)?);
        Ok(Frozen::Node(id))
    }

    fn entries(&mut self, array: &ZArray) -> Result<Vec<(SharedKey, Frozen)>, String> {
        array
            .iter()
            .map(|(key, value)| {
                let key = match &*key {
                    Key::Int(int) => SharedKey::Int(*int),
                    Key::Str(str) => SharedKey::Str(Arc::from(str.as_bytes())),
                };
                Ok((key, self.value(&value)?))
            })
            .collect()
    }

    fn value(&mut self, value: &Zval) -> Result<Frozen, String> {
        match value {
            Zval::Undef => Ok(Frozen::Undefined),
            Zval::Arr(array) => self.node(
                Identity::Array(ArrayHandle::as_ptr(array) as usize),
                |this| Ok(Node::Array(this.entries(array)?, array.next_index())),
            ),
            Zval::Ref(reference) => self.node(
                Identity::Reference(std::rc::Rc::as_ptr(&reference.0) as usize),
                |this| Ok(Node::Reference(this.value(&reference.borrow())?)),
            ),
            Zval::Obj(object) => self.object(object),
            Zval::Resource(resource) => match &mut *resource.kind.borrow_mut() {
                ResourceKind::Stream(stream) => {
                    let fd = match &stream.data {
                        _ if stream.stream_type == "Input" => None,
                        StreamData::Net(socket) => (socket.raw_fd() >= 0).then(|| socket.raw_fd()),
                        _ => stream.spill_for_select(),
                    };
                    Ok(Frozen::Scalar(
                        fd.map_or(SharedVal::Null, |fd| SharedVal::Int(fd.into())),
                    ))
                }
                _ if self.result => Ok(Frozen::Scalar(SharedVal::Null)),
                _ => Err(value.value_name()),
            },
            value => SharedVal::from_zval(value)
                .map(Frozen::Scalar)
                .map_err(|_| value.value_name()),
        }
    }

    fn unavailable(&mut self, object: &ZObj) -> Result<Frozen, String> {
        self.node(Identity::Object(object.as_ptr() as usize), |_| {
            Ok(Node::Object {
                class: b"parallel\\Runtime\\Object\\Unavailable".to_vec(),
                properties: Vec::new(),
                dynamic: Vec::new(),
            })
        })
    }

    fn object(&mut self, object: &ZObj) -> Result<Frozen, String> {
        let class = object.class_name();
        match class.as_bytes() {
            b"parallel\\Channel" => object
                .native::<PhpChannel, _>(|data| Frozen::Channel(data.0.clone()))
                .ok_or_else(|| class.c_str()),
            b"parallel\\Sync" => object
                .native::<PhpSync, _>(|data| Frozen::Sync(data.0.clone()))
                .ok_or_else(|| class.c_str()),
            b"Closure"
                if self.result
                    && Vm::closure_data(object, |data| data.func.op_array().is_none())
                        == Some(true) =>
            {
                self.unavailable(object)
            }
            b"Closure" => self
                .node(Identity::Object(object.as_ptr() as usize), |this| {
                    this.closure(object, false, false).map(Node::Closure)
                })
                .map_err(|_| class.c_str()),
            _ if !matches!(*object.extra.borrow(), Extra::None)
                || object
                    .ce()
                    .builtin
                    .and_then(|builtin| builtin.create)
                    .is_some()
                || object.ce().is_enum()
                || matches!(class.as_bytes(), b"parallel\\Runtime" | b"parallel\\Future") =>
            {
                if self.result {
                    self.unavailable(object)
                } else {
                    Err(class.c_str())
                }
            }
            _ => self
                .node(Identity::Object(object.as_ptr() as usize), |this| {
                    let properties = object
                        .props
                        .borrow()
                        .iter()
                        .map(|value| this.value(value))
                        .collect::<Result<_, _>>()?;
                    let dynamic = object
                        .dyn_props
                        .borrow()
                        .as_ref()
                        .map(|array| this.entries(array))
                        .transpose()?
                        .unwrap_or_default();
                    Ok(Node::Object {
                        class: class.to_vec(),
                        properties,
                        dynamic,
                    })
                })
                .map_err(|_: String| class.c_str()),
        }
    }

    fn closure(&mut self, object: &ZObj, task: bool, discard: bool) -> Result<TaskCode, Invalid> {
        Vm::closure_data(object, |closure| {
            let Some(code) = closure.func.op_array() else {
                return Err(Invalid(
                    "IllegalFunction",
                    "illegal function type (internal)".into(),
                ));
            };
            if task {
                check_code(code, code.line_start, true, discard)?;
            } else {
                check_code(code, code.line_start, false, false)?;
            }

            let statics = closure
                .statics
                .borrow()
                .iter()
                .zip(&code.statics)
                .map(|(value, declaration)| {
                    if task && matches!(value, Zval::Ref(_)) && declaration.bound {
                        return Err(Invalid(
                            "IllegalInstruction",
                            "illegal instruction (lexical reference) in task".into(),
                        ));
                    }
                    self.value(value).map_err(|kind| {
                        Invalid(
                            "IllegalVariable",
                            format!(
                                "illegal variable ({kind}) named {} in static scope of function",
                                declaration.name.c_str()
                            ),
                        )
                    })
                })
                .collect::<Result<Vec<_>, _>>()?;
            let bound = closure
                .this
                .as_ref()
                .map(|bound| {
                    self.object(bound).map_err(|kind| {
                        Invalid(
                            "IllegalVariable",
                            format!(
                                "illegal variable ({kind}) named this in static scope of function"
                            ),
                        )
                    })
                })
                .transpose()?;
            let (bytecode, function) = Template::freeze_task(&closure.func)
                .ok_or_else(|| Invalid("IllegalFunction", "illegal function type (user)".into()))?;
            Ok(TaskCode {
                bytecode,
                function,
                statics,
                scope: closure.scope.as_ref().map(|class| class.name.to_vec()),
                called_scope: closure
                    .called_scope
                    .as_ref()
                    .map(|class| class.name.to_vec()),
                bound,
                fake: closure.fake,
            })
        })
        .unwrap_or_else(|| {
            Err(Invalid(
                "IllegalFunction",
                "illegal function type (internal)".into(),
            ))
        })
    }
}

impl Value {
    pub(super) fn freeze(value: &Zval) -> Result<Self, String> {
        let _persistent = crate::mem::pause();
        let mut freeze = Freeze::default();
        let root = freeze.value(value)?;
        Ok(freeze.finish(root))
    }

    pub(super) fn arguments(argv: &ArrayHandle) -> Result<Self, (usize, String)> {
        let _persistent = crate::mem::pause();
        let mut freeze = Freeze::default();
        let arguments = argv
            .iter()
            .enumerate()
            .map(|(position, (_, value))| {
                freeze
                    .value(&value)
                    .map(|value| (SharedKey::Int(position as i64), value))
                    .map_err(|kind| (position + 1, kind))
            })
            .collect::<Result<Vec<_>, _>>()?;
        let root = Frozen::Node(freeze.nodes.len());
        freeze
            .nodes
            .push(Some(Node::Array(arguments, argv.len() as i64)));
        Ok(freeze.finish(root))
    }

    pub(super) fn task(vm: &mut Vm, object: &ZObj, discard: bool) -> Result<Self, Invalid> {
        check_signature(vm, object)?;
        let _persistent = crate::mem::pause();
        let mut freeze = Freeze::default();
        let root = freeze.node(Identity::Object(object.as_ptr() as usize), |this| {
            this.closure(object, true, discard).map(Node::Closure)
        })?;
        Ok(freeze.finish(root))
    }

    pub(super) fn result(value: &Zval) -> Result<Self, String> {
        let _persistent = crate::mem::pause();
        let mut freeze = Freeze {
            result: true,
            ..Freeze::default()
        };
        let root = freeze.value(value)?;
        Ok(freeze.finish(root))
    }

    pub(super) fn thaw(&self, vm: &mut Vm) -> Zval {
        let mut locals = Vec::with_capacity(self.graph.len());
        // Allocate handles first. References can point back to any of these
        // handles, including the array containing the reference.
        for node in self.graph.iter() {
            locals.push(match node {
                Node::Reference(_) => Zval::Ref(ZRef::new(Zval::Undef)),
                Node::Array(entries, next) => {
                    let mut array = ZArray::with_capacity(entries.len());
                    for (key, _) in entries {
                        array.set(thaw_key(key), Zval::Null);
                    }
                    array.set_next_free(*next);
                    Zval::arr(array)
                }
                Node::Object { class, .. } => {
                    let class = vm.find_class(class).unwrap_or_else(|| {
                        vm.find_class_noload(b"parallel\\Runtime\\Type\\Unavailable")
                            .unwrap()
                    });
                    Zval::Obj(vm.instantiate_raw(&class))
                }
                Node::Closure(code) => {
                    let scope = code
                        .scope
                        .as_ref()
                        .and_then(|name| vm.find_class_noload(name));
                    let called_scope = code
                        .called_scope
                        .as_ref()
                        .and_then(|name| vm.find_class_noload(name));
                    let mut func = code.bytecode.instantiate_task(code.function);
                    if let Some(code) = func.op_array() {
                        activate_globals(vm, code);
                    }
                    crate::func::FuncRef::make_mut(&mut func).scope =
                        scope.as_ref().map(|class| class.id);
                    Zval::Obj(vm.new_closure(ClosureData {
                        func,
                        this: None,
                        scope,
                        called_scope,
                        statics: Statics::default(),
                        fake: code.fake,
                        magic_name: None,
                        extra_named: false,
                    }))
                }
            });
        }

        for (node, local) in self.graph.iter().zip(&locals) {
            match (node, local) {
                (Node::Reference(value), Zval::Ref(reference)) => {
                    reference.set(thaw(value, vm, &locals));
                }
                (Node::Array(entries, _), Zval::Arr(array)) => {
                    for (key, value) in entries {
                        array.native_replace(thaw_key(key), thaw(value, vm, &locals));
                    }
                }
                (
                    Node::Object {
                        properties,
                        dynamic,
                        ..
                    },
                    Zval::Obj(object),
                ) => {
                    let values = properties
                        .iter()
                        .take(object.props.borrow().len())
                        .map(|value| thaw(value, vm, &locals))
                        .collect::<Vec<_>>();
                    for (slot, value) in object.props.borrow_mut().iter_mut().zip(values) {
                        *slot = value;
                    }
                    if !dynamic.is_empty() {
                        let mut array = ZArray::with_capacity(dynamic.len());
                        for (key, value) in dynamic {
                            array.set(thaw_key(key), thaw(value, vm, &locals));
                        }
                        *object.dyn_props.borrow_mut() = Some(BoxArray::new(array));
                    }
                }
                (Node::Closure(code), Zval::Obj(closure)) => {
                    let values = code
                        .statics
                        .iter()
                        .map(|value| thaw(value, vm, &locals))
                        .collect::<Vec<_>>();
                    let bound = match code.bound.as_ref().map(|value| thaw(value, vm, &locals)) {
                        Some(Zval::Obj(object)) => Some(object),
                        _ => None,
                    };
                    Vm::complete_transferred_closure(closure, bound, values);
                }
                _ => unreachable!("transfer node and request value must have matching types"),
            }
        }
        vm.create_jit_globals();
        thaw(&self.root, vm, &locals)
    }
}

fn thaw_key(key: &SharedKey) -> Key {
    match key {
        SharedKey::Int(int) => Key::Int(*int),
        SharedKey::Str(str) => Key::Str(ZStr::from_slice(str)),
    }
}

fn thaw(value: &Frozen, vm: &mut Vm, locals: &[Zval]) -> Zval {
    match value {
        Frozen::Undefined => Zval::Undef,
        Frozen::Scalar(value) => value.to_zval(),
        Frozen::Channel(channel) => channel::materialize(vm, channel.clone()),
        Frozen::Sync(sync) => sync::materialize(vm, sync.clone()),
        Frozen::Node(id) => locals[*id].clone(),
    }
}
fn check_code(code: &OpArray, task_line: u32, root: bool, discard: bool) -> Result<(), Invalid> {
    for op in &code.ops {
        let name = match op.code {
            Opcode::DeclareFunction => "function",
            Opcode::DeclareClass => "class",
            Opcode::DeclareAnonClass => "new class",
            Opcode::Yield | Opcode::YieldFrom if root => "yield",
            Opcode::Throw | Opcode::Return | Opcode::ReturnByRef
                if root && discard && op.ext != crate::opcode::IMPLICIT_RETURN =>
            {
                return Err(Invalid(
                    "IllegalReturn",
                    format!(
                        "return on line {} of task ignored by caller, caller must retain reference to Future",
                        op.line.saturating_sub(task_line)
                    ),
                ));
            }
            _ => continue,
        };
        let location = if root {
            format!("on line {}", op.line.saturating_sub(task_line))
        } else {
            format!(
                "in closure on line {}",
                code.line_start.saturating_sub(task_line)
            )
        };
        return Err(Invalid(
            "IllegalInstruction",
            format!("illegal instruction ({name}) {location} of task"),
        ));
    }
    for child in &code.funcs {
        if let Some(code) = child.op_array() {
            check_code(code, task_line, false, false)?;
        }
    }
    Ok(())
}

fn activate_globals(vm: &Vm, code: &OpArray) {
    for &var in &code.auto_globals {
        vm.activate_auto_global(code.vars[var as usize].as_bytes());
    }
}

fn invalid_type(vm: &mut Vm, ty: &TypeDecl) -> Option<String> {
    ty.classes
        .iter()
        .flat_map(|class| match class {
            TypeClass::Name(name) => std::slice::from_ref(name),
            TypeClass::Inter(names) => names.as_slice(),
        })
        .find_map(|name| {
            if matches!(name.as_bytes(), b"self" | b"parent" | b"static") {
                return None;
            }
            let class = vm.find_class(name);
            let valid = class.is_some_and(|class| {
                matches!(
                    class.lcname.as_bytes(),
                    b"closure" | b"parallel\\channel" | b"parallel\\sync"
                ) || (!class.is_enum()
                    && class.builtin.and_then(|b| b.create).is_none()
                    && !matches!(
                        class.lcname.as_bytes(),
                        b"datetime"
                            | b"datetimeimmutable"
                            | b"parallel\\runtime"
                            | b"parallel\\future"
                    ))
            });
            (!valid).then(|| name.c_str())
        })
}

fn check_signature(vm: &mut Vm, object: &ZObj) -> Result<(), Invalid> {
    let Some(function) = Vm::closure_data(object, |data| data.func.clone()) else {
        return Err(Invalid(
            "IllegalFunction",
            "illegal function type (internal)".into(),
        ));
    };
    if function.op_array().is_none() {
        return Err(Invalid(
            "IllegalFunction",
            "illegal function type (internal)".into(),
        ));
    }
    if let Some(ty) = &function.ret_type {
        let invalid =
            invalid_type(vm, ty).or_else(|| function.returns_ref().then(|| "reference".into()));
        if let Some(name) = invalid {
            return Err(Invalid(
                "IllegalReturn",
                format!("illegal return ({name}) from task"),
            ));
        }
    }
    for (i, parameter) in function.params.iter().enumerate() {
        let invalid = parameter
            .ty
            .as_ref()
            .and_then(|ty| invalid_type(vm, ty))
            .or_else(|| parameter.by_ref.then(|| "reference".into()));
        if let Some(name) = invalid {
            return Err(Invalid(
                "IllegalParameter",
                format!(
                    "illegal parameter ({name}) accepted by task at argument {}",
                    i + 1
                ),
            ));
        }
    }
    Ok(())
}
