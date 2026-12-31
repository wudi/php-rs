//! Freeze request values into a `Send + Sync` cache form and thaw them back.

use std::collections::HashMap;
use std::sync::Arc;

use crate::array::{ArrayHandle, Key, ZArray};
use crate::shared_store::SharedVal;
use crate::vm::Vm;
use crate::zval::{ZRef, ZStr, Zval};

use super::serializer::Codec;

const MAX_DEPTH: usize = 256;

/// PHP-serialized bytes together with the codec that packed them.
#[derive(Clone)]
pub struct Payload {
    bytes: Arc<[u8]>,
    decode: Option<super::serializer::Decode>,
}

#[derive(Clone)]
pub enum StoredValue {
    Native(SharedVal),
    Serialized(Payload),
    Graph(Arc<Graph>),
}

#[derive(Clone)]
pub struct Graph {
    root: Node,
    refs: Vec<Node>,
    arrays: Vec<Vec<(GraphKey, Node)>>,
}

#[derive(Clone)]
enum Node {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(Arc<[u8]>),
    Ref(usize),
    Array(usize),
    Serialized(Payload),
}

#[derive(Clone)]
enum GraphKey {
    Int(i64),
    Str(Arc<[u8]>),
}

impl StoredValue {
    pub fn int(n: i64) -> Self {
        Self::Native(SharedVal::Int(n))
    }

    pub fn as_int(&self) -> Option<i64> {
        match self {
            Self::Native(SharedVal::Int(n)) => Some(*n),
            _ => None,
        }
    }

    pub fn approx_bytes(&self) -> usize {
        match self {
            Self::Native(v) => v.approx_bytes(),
            Self::Serialized(p) => 16 + p.bytes.len(),
            Self::Graph(graph) => graph.approx_bytes(),
        }
    }
}

impl Graph {
    fn approx_bytes(&self) -> usize {
        let mut total = 32usize;
        for node in &self.refs {
            total = total.saturating_add(node.approx_bytes());
        }
        for array in &self.arrays {
            total = total.saturating_add(16 + array.len() * 24);
            for (key, node) in array {
                total = total
                    .saturating_add(key.approx_bytes())
                    .saturating_add(node.approx_bytes());
            }
        }
        total.saturating_add(self.root.approx_bytes())
    }
}

impl Node {
    fn approx_bytes(&self) -> usize {
        match self {
            Self::Null
            | Self::Bool(_)
            | Self::Int(_)
            | Self::Float(_)
            | Self::Ref(_)
            | Self::Array(_) => 16,
            Self::Str(s) => 16 + s.len(),
            Self::Serialized(p) => 16 + p.bytes.len(),
        }
    }
}

impl GraphKey {
    fn approx_bytes(&self) -> usize {
        match self {
            Self::Int(_) => 8,
            Self::Str(s) => 16 + s.len(),
        }
    }
}

pub enum FreezeError {
    Resource,
    Failed,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Inspect {
    Plain,
    Refs,
    Object,
    Resource,
}

pub fn freeze(vm: &mut Vm, value: &Zval) -> Result<StoredValue, FreezeError> {
    let value = value.deref();
    if !matches!(value, Zval::Arr(_) | Zval::Obj(_) | Zval::Indirect(_)) {
        if matches!(value, Zval::Resource(_)) {
            return Err(FreezeError::Resource);
        }
        return SharedVal::from_zval(&value)
            .map(StoredValue::Native)
            .map_err(|_| FreezeError::Failed);
    }
    let kind = inspect(&value, &mut Vec::new(), 0);
    if kind == Inspect::Resource {
        return Err(FreezeError::Resource);
    }
    // A selected codec applies to every array, as upstream serializers do.
    let codec = super::active_codec(vm);
    if codec.is_some() {
        return serialize_value(vm, &value, codec).map(StoredValue::Serialized);
    }
    match kind {
        Inspect::Refs => freeze_graph(vm, &value),
        Inspect::Object => serialize_value(vm, &value, None).map(StoredValue::Serialized),
        _ => match SharedVal::from_zval(&value) {
            Ok(native) => Ok(StoredValue::Native(native)),
            Err(_) => serialize_value(vm, &value, None).map(StoredValue::Serialized),
        },
    }
}

pub fn thaw(vm: &mut Vm, value: &StoredValue) -> Zval {
    match value {
        StoredValue::Native(native) => native.to_zval(),
        StoredValue::Serialized(payload) => unserialize_bytes(vm, payload),
        StoredValue::Graph(graph) => thaw_graph(vm, graph),
    }
}

fn serialize_value(vm: &mut Vm, value: &Zval, codec: Option<Codec>) -> Result<Payload, FreezeError> {
    let plain =
        crate::builtins::serialize::serialize_value(vm, value).ok_or(FreezeError::Failed)?;
    let packed = match codec {
        Some(codec) => Some((codec.encode)(vm, plain.as_bytes()).ok_or(FreezeError::Failed)?),
        None => None,
    };
    let _paused = crate::mem::pause();
    Ok(Payload {
        bytes: Arc::from(packed.as_deref().unwrap_or(plain.as_bytes())),
        decode: codec.map(|codec| codec.decode),
    })
}

fn unserialize_bytes(vm: &mut Vm, payload: &Payload) -> Zval {
    use crate::builtins::serialize::unserialize_with_options;
    match payload.decode {
        Some(decode) => match decode(&payload.bytes) {
            Some(plain) => unserialize_with_options(vm, &plain, None, "apcu"),
            None => Zval::Bool(false),
        },
        None => unserialize_with_options(vm, &payload.bytes, None, "apcu"),
    }
}

fn inspect(value: &Zval, seen: &mut Vec<usize>, depth: usize) -> Inspect {
    if depth > MAX_DEPTH {
        return Inspect::Refs;
    }
    match value {
        Zval::Resource(_) => Inspect::Resource,
        Zval::Ref(r) => match inspect(&r.get(), seen, depth + 1) {
            Inspect::Resource => Inspect::Resource,
            Inspect::Object => Inspect::Object,
            _ => Inspect::Refs,
        },
        Zval::Obj(_) | Zval::Indirect(_) => Inspect::Object,
        Zval::Arr(array) => inspect_array(array, seen, depth),
        _ => Inspect::Plain,
    }
}

fn inspect_array(array: &ArrayHandle, seen: &mut Vec<usize>, depth: usize) -> Inspect {
    let ptr = ArrayHandle::as_ptr(array) as usize;
    if seen.contains(&ptr) {
        return Inspect::Refs;
    }
    seen.push(ptr);
    let mut result = Inspect::Plain;
    for (_, item) in array.iter() {
        match inspect(&item.to_value(), seen, depth + 1) {
            Inspect::Resource => {
                seen.pop();
                return Inspect::Resource;
            }
            Inspect::Object => result = Inspect::Object,
            Inspect::Refs if result == Inspect::Plain => result = Inspect::Refs,
            _ => {}
        }
    }
    seen.pop();
    result
}

struct FreezeGraph {
    refs: Vec<Option<Node>>,
    arrays: Vec<Option<Vec<(GraphKey, Node)>>>,
    ref_ids: HashMap<usize, usize>,
    array_ids: HashMap<usize, usize>,
}

fn freeze_graph(vm: &mut Vm, value: &Zval) -> Result<StoredValue, FreezeError> {
    let mut state = FreezeGraph {
        refs: Vec::new(),
        arrays: Vec::new(),
        ref_ids: HashMap::new(),
        array_ids: HashMap::new(),
    };
    let root = freeze_node(vm, value, &mut state, 0)?;
    let _paused = crate::mem::pause();
    Ok(StoredValue::Graph(Arc::new(Graph {
        root,
        refs: state
            .refs
            .into_iter()
            .map(|node| node.unwrap_or(Node::Null))
            .collect(),
        arrays: state
            .arrays
            .into_iter()
            .map(|array| array.unwrap_or_default())
            .collect(),
    })))
}

fn freeze_node(
    vm: &mut Vm,
    value: &Zval,
    state: &mut FreezeGraph,
    depth: usize,
) -> Result<Node, FreezeError> {
    if depth > MAX_DEPTH {
        return Err(FreezeError::Failed);
    }
    match value {
        Zval::Undef | Zval::Null => Ok(Node::Null),
        Zval::Bool(b) => Ok(Node::Bool(*b)),
        Zval::Long(n) => Ok(Node::Int(*n)),
        Zval::Double(f) => Ok(Node::Float(*f)),
        Zval::Str(s) => Ok(Node::Str(Arc::from(s.as_bytes()))),
        Zval::Ref(r) => {
            let ptr = crate::kernel::rc::KernelRc::as_ptr(&r.0) as usize;
            if let Some(&id) = state.ref_ids.get(&ptr) {
                return Ok(Node::Ref(id));
            }
            let id = state.refs.len();
            state.ref_ids.insert(ptr, id);
            state.refs.push(None);
            let inner = freeze_node(vm, &r.get(), state, depth + 1)?;
            state.refs[id] = Some(inner);
            Ok(Node::Ref(id))
        }
        Zval::Arr(array) => {
            let ptr = ArrayHandle::as_ptr(array) as usize;
            if let Some(&id) = state.array_ids.get(&ptr) {
                return Ok(Node::Array(id));
            }
            let id = state.arrays.len();
            state.array_ids.insert(ptr, id);
            state.arrays.push(None);
            let mut entries = Vec::new();
            for (key, item) in array.iter() {
                let graph_key = match &*key {
                    Key::Int(i) => GraphKey::Int(*i),
                    Key::Str(s) => GraphKey::Str(Arc::from(s.as_bytes())),
                };
                entries.push((
                    graph_key,
                    freeze_node(vm, &item.to_value(), state, depth + 1)?,
                ));
            }
            state.arrays[id] = Some(entries);
            Ok(Node::Array(id))
        }
        Zval::Obj(_) | Zval::Indirect(_) => serialize_value(vm, value, None).map(Node::Serialized),
        Zval::Resource(_) => Err(FreezeError::Resource),
    }
}

fn thaw_graph(vm: &mut Vm, graph: &Graph) -> Zval {
    let refs: Vec<ZRef> = (0..graph.refs.len())
        .map(|_| ZRef::new(Zval::Null))
        .collect();
    let mut arrays: Vec<ArrayHandle> = (0..graph.arrays.len())
        .map(|_| {
            let mut array = ZArray::new();
            array.make_hash();
            ArrayHandle::new(array)
        })
        .collect();

    // Array ids are assigned in preorder and cycles always pass through a
    // reference, so filling in reverse completes each child before its
    // parent copies the handle.
    for (id, entries) in graph.arrays.iter().enumerate().rev() {
        for (key, child) in entries {
            let value = thaw_node(vm, child, &refs, &arrays);
            ArrayHandle::make_mut(&mut arrays[id]).set(graph_key(key), value);
        }
    }
    for (id, inner) in graph.refs.iter().enumerate() {
        refs[id].set(thaw_node(vm, inner, &refs, &arrays));
    }
    thaw_node(vm, &graph.root, &refs, &arrays)
}

fn graph_key(key: &GraphKey) -> Key {
    match key {
        GraphKey::Int(i) => Key::Int(*i),
        GraphKey::Str(s) => Key::Str(ZStr::from_slice(s)),
    }
}

fn thaw_node(vm: &mut Vm, node: &Node, refs: &[ZRef], arrays: &[ArrayHandle]) -> Zval {
    match node {
        Node::Null => Zval::Null,
        Node::Bool(b) => Zval::Bool(*b),
        Node::Int(n) => Zval::Long(*n),
        Node::Float(f) => Zval::Double(*f),
        Node::Str(s) => Zval::Str(ZStr::from_slice(s)),
        Node::Serialized(bytes) => unserialize_bytes(vm, bytes),
        Node::Ref(id) => refs.get(*id).cloned().map(Zval::Ref).unwrap_or(Zval::Null),
        Node::Array(id) => arrays
            .get(*id)
            .cloned()
            .map(Zval::Arr)
            .unwrap_or_else(Zval::new_arr),
    }
}
