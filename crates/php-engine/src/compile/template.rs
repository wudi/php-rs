//! Immutable, request-independent snapshots of unbound compiler output.
//!
//! No zval, Rc, RefCell, ClassId, or resolved function survives in a template.
//! IDs preserve sharing within the declaration DAG; instantiation builds fresh
//! request-owned storage and lets the normal linker establish class scopes.

mod retained;

use crate::array::ArrayHandle;
use std::collections::HashMap;
use std::rc::Rc;

use serde::{Deserialize, Serialize};

use super::{CaseDecl, ClassDecl, ClassDeclRef, CompiledFile, ConstDecl, PropDecl, TraitRule};
use crate::array::{Key, ZArray};
use crate::constexpr::{CArrayItem, CClass, CExpr, NameAttr};
use crate::func::{AttrDecl, Func, FuncBody, FuncRef, ParamInfo};
use crate::opcode::{NewLive, Op, OpArray, OpArrayMetadata, OpArrayRef, StaticVarDecl, TryCatch};
use crate::owned_vec::OwnedVec;
use crate::types::{TypeClass, TypeDecl};
use crate::vm::closure::Statics;
use crate::zval::{StringHandle, StringTable, ZStr, Zval};
use php_ast::{BinOp, CastKind, ClassKind};

type Id = usize;

#[derive(Clone, Copy, Serialize, Deserialize)]
struct Str {
    buffer: Id,
    utf8: bool,
    interned: bool,
}

#[derive(Serialize, Deserialize)]
enum StringBuffer {
    Owned(Vec<u8>),
    // Index into validated request-owned constant buffers supplied at thaw.
    Bound(usize),
}

#[derive(Serialize, Deserialize)]
enum Value {
    Undef,
    Null,
    Bool(bool),
    Long(i64),
    Double(u64),
    Str(Str),
    Array(Id),
}

#[derive(Serialize, Deserialize)]
enum ArrayKey {
    Int(i64),
    Str(Str),
}

#[derive(Serialize, Deserialize)]
struct Array {
    entries: Vec<(ArrayKey, Value)>,
    next: i64,
    packed: bool,
    immutable: bool,
}

#[derive(Serialize, Deserialize)]
enum ClassRef {
    Named(Str, NameAttr),
    SelfRef,
    Parent,
    Static,
}

#[derive(Serialize, Deserialize)]
enum Expr {
    Lit(Value),
    Const(Str, Option<Str>, u32),
    ClassConst(ClassRef, Str, u32, Box<Expr>),
    ClassName(ClassRef),
    Binary(BinOp, Box<Expr>, Box<Expr>, u32),
    And(Box<Expr>, Box<Expr>),
    Or(Box<Expr>, Box<Expr>),
    Not(Box<Expr>),
    BitNot(Box<Expr>),
    Neg(Box<Expr>),
    Plus(Box<Expr>),
    Ternary(Box<Expr>, Option<Box<Expr>>, Box<Expr>),
    Coalesce(Box<Expr>, Box<Expr>),
    Array(Vec<(Option<Expr>, Expr, bool)>, u32),
    Dim(Box<Expr>, Box<Expr>, u32),
    New(ClassRef, Vec<(Option<Str>, Expr)>),
    Prop(Box<Expr>, Box<Expr>, bool, u32),
    Cast(CastKind, Box<Expr>),
    Closure(Id),
    FuncRef(Str, NameAttr, u32, Id),
    StaticMethodRef(ClassRef, Str, u32),
    TraitClass,
    Error(String),
}

#[derive(Serialize, Deserialize)]
struct Type {
    mask: u32,
    // Some = a named class; None = an intersection (also for one member).
    classes: Vec<(Option<Str>, Vec<Str>)>,
}

#[derive(Serialize, Deserialize)]
struct Attr {
    name: Str,
    args: Vec<(Option<Str>, Expr)>,
    line: u32,
    strict_types: bool,
    validation_error: Option<Str>,
}

#[derive(Serialize, Deserialize)]
struct Param {
    name: Str,
    ty: Option<Type>,
    by_ref: bool,
    variadic: bool,
    default: Option<Expr>,
    default_text: Option<String>,
    attrs: Vec<Attr>,
    promoted: u32,
    prefer_ref: bool,
}

#[derive(Serialize, Deserialize)]
struct Function {
    static_storage: Id,
    name: Str,
    flags: u32,
    params: Vec<Param>,
    required: u32,
    ret_type: Option<Type>,
    body: Option<Id>,
    attrs: Vec<Attr>,
    doc: Option<Str>,
    line_start: u32,
    line_end: u32,
    hook: Option<(Str, bool)>,
}

mod arc_slice {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    use std::sync::Arc;

    pub fn serialize<S, T>(val: &Arc<[T]>, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
        T: Serialize,
    {
        val.as_ref().serialize(serializer)
    }

    pub fn deserialize<'de, D, T>(deserializer: D) -> Result<Arc<[T]>, D::Error>
    where
        D: Deserializer<'de>,
        T: Deserialize<'de>,
    {
        let vec = Vec::<T>::deserialize(deserializer)?;
        Ok(Arc::from(vec))
    }
}

#[derive(Serialize, Deserialize)]
struct Code {
    #[serde(with = "arc_slice")]
    ops: std::sync::Arc<[Op]>,
    // Only live templates can rely on the current opcode marking rules.
    #[serde(skip)]
    metadata: Option<OpArrayMetadata>,
    literals: Vec<Value>,
    vars: Vec<Str>,
    num_slots: u32,
    // Like opcode metadata, reuse the proof only within the current build.
    // Deserialized bytecode is analyzed again during preparation.
    #[serde(skip)]
    rc_slot_mask: u128,
    filename: Str,
    line_start: u32,
    line_end: u32,
    try_catch: Vec<TryCatch>,
    statics: Vec<(Str, Option<Expr>, bool)>,
    cexprs: Vec<Expr>,
    const_attrs: Vec<Vec<Attr>>,
    funcs: Vec<Id>,
    classes: Vec<Id>,
    strict_types: bool,
    is_generator: bool,
    halt_offset: Option<usize>,
    auto_globals: Vec<u32>,
    tmp_def: Vec<(u32, usize)>,
    new_live: Vec<(u32, u32, u32, u32)>,
    #[serde(skip, default = "crate::opcode::empty_case_dispatch")]
    case_dispatch: std::sync::Arc<crate::case_dispatch::CaseDispatch>,
}

#[derive(Serialize, Deserialize)]
enum Trait {
    Precedence(Str, Str, Vec<Str>),
    Alias(Option<Str>, Str, u32, Option<Str>),
}

#[derive(Serialize, Deserialize)]
struct Constant {
    name: Str,
    expr: Expr,
    flags: u32,
    ty: Option<Type>,
    attrs: Vec<Attr>,
    doc: Option<Str>,
    line: u32,
}

#[derive(Serialize, Deserialize)]
struct Property {
    name: Str,
    flags: u32,
    ty: Option<Type>,
    default: Option<Expr>,
    hooks: [Option<Id>; 2],
    attrs: Vec<Attr>,
    doc: Option<Str>,
    line: u32,
}

#[derive(Serialize, Deserialize)]
struct Case {
    name: Str,
    value: Option<Expr>,
    attrs: Vec<Attr>,
    doc: Option<Str>,
    line: u32,
}

#[derive(Serialize, Deserialize)]
struct Class {
    name: Str,
    kind: ClassKind,
    flags: u32,
    parent: Option<Str>,
    interfaces: Vec<Str>,
    traits: Vec<Str>,
    trait_rules: Vec<Trait>,
    consts: Vec<Constant>,
    props: Vec<Property>,
    methods: Vec<Id>,
    cases: Vec<Case>,
    enum_backing: u32,
    attrs: Vec<Attr>,
    doc: Option<Str>,
    filename: Str,
    line_start: u32,
    line_end: u32,
}

#[derive(Default, Serialize, Deserialize)]
pub(crate) struct Template {
    static_storage_count: usize,
    callable_cache_count: usize,
    strings: Vec<StringBuffer>,
    arrays: Vec<Array>,
    code: Vec<Code>,
    functions: Vec<Function>,
    classes: Vec<Class>,
    main: Id,
    hoisted_functions: Vec<Id>,
    hoisted_classes: Vec<Id>,
}

#[derive(Default)]
struct Freeze {
    discard_runtime_caches: bool,
    bindings: HashMap<usize, usize>,
    static_storage: HashMap<usize, Id>,
    callable_caches: HashMap<usize, Id>,
    template: Template,
    strings: HashMap<usize, Id>,
    arrays: HashMap<usize, Option<Id>>,
    code: HashMap<usize, Option<Id>>,
    functions: HashMap<usize, Option<Id>>,
    classes: HashMap<usize, Option<Id>>,
}

// None marks an in-progress node. Compiler output must be an acyclic,
// unbound declaration graph; an unexpected cycle declines caching.
macro_rules! begin_node {
    ($this:ident, $field:ident, $node:ident) => {{
        let ptr = std::ptr::from_ref(&**$node) as usize;
        if let Some(id) = $this.$field.get(&ptr) {
            return *id;
        }
        $this.$field.insert(ptr, None);
        ptr
    }};
}
macro_rules! finish_node {
    ($this:ident, $field:ident, $ptr:ident, $value:expr) => {{
        let id = $this.template.$field.len();
        $this.template.$field.push($value);
        $this.$field.insert($ptr, Some(id));
        Some(id)
    }};
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WorkerReuse {
    Normal,
    Revalidate,
    RequestOnly,
}

impl Template {
    #[cfg(feature = "ext-parallel")]
    pub(crate) fn freeze_task(function: &FuncRef) -> Option<(Self, usize)> {
        let mut freeze = Freeze {
            discard_runtime_caches: true,
            ..Freeze::default()
        };
        let id = freeze.function(function)?;
        Some((freeze.template, id))
    }

    #[cfg(feature = "ext-parallel")]
    pub(crate) fn instantiate_task(&self, id: usize) -> FuncRef {
        self.thaw(&[]).function(id)
    }

    pub(crate) fn has_hoisted(&self) -> bool {
        !self.hoisted_functions.is_empty() || !self.hoisted_classes.is_empty()
    }

    /// Sparse literals previously rejected by the shared cache still need
    /// request-owned declarations. A first key beyond the old eight-bucket
    /// gap limit always used a mixed table and already allowed worker reuse.
    pub(crate) fn worker_reuse(&self) -> WorkerReuse {
        let mut reuse = WorkerReuse::Normal;
        for a in &self.arrays {
            if a.packed {
                if a.next > a.entries.len() as i64 {
                    return WorkerReuse::RequestOnly;
                }
            } else if matches!(a.entries.first(), Some((ArrayKey::Int(i), _)) if *i > 8) {
                // Keep large integer lookup tables, but check for file changes
                // on every hit, including transitions to a sparse packed table.
                reuse = WorkerReuse::Revalidate;
            } else if a
                .entries
                .iter()
                .enumerate()
                .any(|(position, (key, _))| matches!(key, ArrayKey::Int(i) if *i > position as i64))
            {
                return WorkerReuse::RequestOnly;
            }
        }
        reuse
    }

    pub(crate) fn freeze(file: &CompiledFile, bindings: &[ZStr]) -> Option<Self> {
        let mut f = Freeze::default();
        for (i, s) in bindings.iter().enumerate() {
            f.bindings.entry(s.buffer_identity()).or_insert(i);
        }
        f.template.main = f.code(&file.main)?;
        f.template.hoisted_functions = file
            .functions
            .iter()
            .map(|n| f.function(n))
            .collect::<Option<_>>()?;
        f.template.hoisted_classes = file
            .classes
            .iter()
            .map(|n| f.class(n))
            .collect::<Option<_>>()?;
        Some(f.template)
    }

    pub(crate) fn instantiate(&self, bindings: &[ZStr]) -> CompiledFile {
        let mut t = self.thaw(bindings);
        CompiledFile {
            main: t.code(self.main),
            functions: self
                .hoisted_functions
                .iter()
                .map(|&i| t.function(i))
                .collect(),
            classes: self.hoisted_classes.iter().map(|&i| t.class(i)).collect(),
        }
    }

    fn thaw<'a>(&'a self, bindings: &'a [ZStr]) -> Thaw<'a> {
        Thaw {
            bindings,
            template: self,
            static_storage: (0..self.static_storage_count)
                .map(|_| Default::default())
                .collect(),
            callable_caches: (0..self.callable_cache_count)
                .map(|_| Default::default())
                .collect(),
            strings: StringTable::new(self.strings.len()),
            arrays: vec![None; self.arrays.len()],
            code: vec![None; self.code.len()],
            functions: vec![None; self.functions.len()],
            classes: vec![None; self.classes.len()],
        }
    }
}

impl Freeze {
    fn string(&mut self, s: &ZStr) -> Str {
        let ptr = s.buffer_identity();
        let buffer = *self.strings.entry(ptr).or_insert_with(|| {
            let id = self.template.strings.len();
            self.template.strings.push(match self.bindings.get(&ptr) {
                Some(&i) => StringBuffer::Bound(i),
                None => StringBuffer::Owned(s.to_vec()),
            });
            id
        });
        Str {
            buffer,
            utf8: s.is_valid_utf8(),
            interned: s.is_interned(),
        }
    }
    fn optional_string(&mut self, s: &Option<ZStr>) -> Option<Str> {
        s.as_ref().map(|s| self.string(s))
    }
    fn strings(&mut self, s: &[ZStr]) -> Vec<Str> {
        s.iter().map(|s| self.string(s)).collect()
    }
    fn value(&mut self, v: &Zval) -> Option<Value> {
        Some(match v {
            Zval::Undef => Value::Undef,
            Zval::Null => Value::Null,
            Zval::Bool(v) => Value::Bool(*v),
            Zval::Long(v) => Value::Long(*v),
            Zval::Double(v) => Value::Double(v.to_bits()),
            Zval::Str(v) => Value::Str(self.string(v)),
            Zval::Arr(v) => Value::Array(self.array(v)?),
            Zval::Obj(_) | Zval::Ref(_) | Zval::Resource(_) | Zval::Indirect(_) => return None,
        })
    }
    fn array(&mut self, a: &ArrayHandle) -> Option<Id> {
        if !self.discard_runtime_caches && !a.can_replay_literal() {
            return None;
        }
        let ptr = begin_node!(self, arrays, a);
        let entries = a
            .map_entries(|k, v| (k.clone(), v.clone()))
            .into_iter()
            .map(|(k, v)| {
                let k = match &k {
                    Key::Int(n) => ArrayKey::Int(*n),
                    Key::Str(s) => ArrayKey::Str(self.string(s)),
                };
                Some((k, self.value(&v)?))
            })
            .collect::<Option<_>>()?;
        let value = Array {
            entries,
            next: a.next_index(),
            packed: a.is_packed(),
            immutable: crate::vm::gc::is_immutable(a),
        };
        finish_node!(self, arrays, ptr, value)
    }
    fn class_ref(&mut self, c: &CClass) -> ClassRef {
        match c {
            CClass::Named { name, attr } => ClassRef::Named(self.string(name), *attr),
            CClass::SelfRef => ClassRef::SelfRef,
            CClass::Parent => ClassRef::Parent,
            CClass::Static => ClassRef::Static,
        }
    }
    fn boxed(&mut self, e: &CExpr) -> Option<Box<Expr>> {
        Some(Box::new(self.expr(e)?))
    }
    fn optional_expr(&mut self, e: &Option<CExpr>) -> Option<Option<Expr>> {
        match e {
            Some(e) => Some(Some(self.expr(e)?)),
            None => Some(None),
        }
    }
    fn args(&mut self, args: &[(Option<ZStr>, CExpr)]) -> Option<Vec<(Option<Str>, Expr)>> {
        args.iter()
            .map(|(n, e)| Some((self.optional_string(n), self.expr(e)?)))
            .collect()
    }
    fn expr(&mut self, e: &CExpr) -> Option<Expr> {
        Some(match e {
            CExpr::Lit(v) => Expr::Lit(self.value(v)?),
            CExpr::Const {
                name,
                fallback,
                line,
            } => Expr::Const(self.string(name), self.optional_string(fallback), *line),
            CExpr::ClassConst {
                class,
                src,
                line,
                name,
            } => Expr::ClassConst(
                self.class_ref(class),
                self.string(src),
                *line,
                self.boxed(name)?,
            ),
            CExpr::ClassName(c) => Expr::ClassName(self.class_ref(c)),
            CExpr::Binary(op, a, b, line) => {
                Expr::Binary(*op, self.boxed(a)?, self.boxed(b)?, *line)
            }
            CExpr::And(a, b) => Expr::And(self.boxed(a)?, self.boxed(b)?),
            CExpr::Or(a, b) => Expr::Or(self.boxed(a)?, self.boxed(b)?),
            CExpr::Not(a) => Expr::Not(self.boxed(a)?),
            CExpr::BitNot(a) => Expr::BitNot(self.boxed(a)?),
            CExpr::Neg(a) => Expr::Neg(self.boxed(a)?),
            CExpr::Plus(a) => Expr::Plus(self.boxed(a)?),
            CExpr::Ternary(a, b, c) => Expr::Ternary(
                self.boxed(a)?,
                match b {
                    Some(b) => Some(self.boxed(b)?),
                    None => None,
                },
                self.boxed(c)?,
            ),
            CExpr::Coalesce(a, b) => Expr::Coalesce(self.boxed(a)?, self.boxed(b)?),
            CExpr::Array(items, line) => Expr::Array(
                items
                    .iter()
                    .map(|i| Some((self.optional_expr(&i.key)?, self.expr(&i.val)?, i.unpack)))
                    .collect::<Option<_>>()?,
                *line,
            ),
            CExpr::Dim(a, b, line) => Expr::Dim(self.boxed(a)?, self.boxed(b)?, *line),
            CExpr::New { class, args } => Expr::New(self.class_ref(class), self.args(args)?),
            CExpr::Prop {
                obj,
                name,
                nullsafe,
                line,
            } => Expr::Prop(self.boxed(obj)?, self.boxed(name)?, *nullsafe, *line),
            CExpr::Cast(k, a) => Expr::Cast(*k, self.boxed(a)?),
            CExpr::Closure(f) => Expr::Closure(self.function(f)?),
            CExpr::FuncRef {
                name,
                attr,
                line,
                cache,
            } => {
                if cache.borrow().is_some() {
                    return None;
                }
                {
                    let ptr = Rc::as_ptr(cache) as usize;
                    let id = *self.callable_caches.entry(ptr).or_insert_with(|| {
                        let id = self.template.callable_cache_count;
                        self.template.callable_cache_count += 1;
                        id
                    });
                    Expr::FuncRef(self.string(name), *attr, *line, id)
                }
            }
            CExpr::StaticMethodRef {
                class,
                method,
                line,
            } => Expr::StaticMethodRef(self.class_ref(class), self.string(method), *line),
            CExpr::TraitClass => Expr::TraitClass,
            CExpr::Error(s) => Expr::Error(s.clone()),
        })
    }
    fn ty(&mut self, t: &TypeDecl) -> Type {
        Type {
            mask: t.mask,
            classes: t
                .classes
                .iter()
                .map(|c| match c {
                    TypeClass::Name(n) => (Some(self.string(n)), Vec::new()),
                    TypeClass::Inter(ns) => (None, self.strings(ns)),
                })
                .collect(),
        }
    }
    fn optional_type(&mut self, t: &Option<TypeDecl>) -> Option<Type> {
        t.as_ref().map(|t| self.ty(t))
    }
    fn attrs(&mut self, attrs: &[AttrDecl]) -> Option<Vec<Attr>> {
        attrs
            .iter()
            .map(|a| {
                Some(Attr {
                    name: self.string(&a.name),
                    args: self.args(&a.args)?,
                    line: a.line,
                    strict_types: a.strict_types,
                    validation_error: self.optional_string(&a.validation_error),
                })
            })
            .collect()
    }
    fn function(&mut self, f: &FuncRef) -> Option<Id> {
        if !self.discard_runtime_caches
            && (f.scope.is_some() || f.trait_scope.is_some() || !f.statics.borrow().is_empty())
        {
            return None;
        }
        let ptr = begin_node!(self, functions, f);
        let body = match &f.body {
            FuncBody::User(o) => Some(self.code(o)?),
            FuncBody::None => None,
            FuncBody::Builtin(_) | FuncBody::Native(_) => return None,
        };
        let params = f
            .params
            .iter()
            .map(|p| {
                Some(Param {
                    name: self.string(&p.name),
                    ty: self.optional_type(&p.ty),
                    by_ref: p.by_ref,
                    variadic: p.variadic,
                    default: self.optional_expr(&p.default)?,
                    default_text: p.default_text.clone(),
                    attrs: self.attrs(&p.attrs)?,
                    promoted: p.promoted,
                    prefer_ref: p.prefer_ref,
                })
            })
            .collect::<Option<_>>()?;
        let storage_ptr = f.statics.identity();
        let static_storage = *self.static_storage.entry(storage_ptr).or_insert_with(|| {
            let id = self.template.static_storage_count;
            self.template.static_storage_count += 1;
            id
        });
        let value = Function {
            static_storage,
            name: self.string(&f.name),
            flags: f.flags,
            params,
            required: f.required,
            ret_type: self.optional_type(&f.ret_type),
            body,
            attrs: self.attrs(&f.attrs)?,
            doc: self.optional_string(&f.doc),
            line_start: f.line_start,
            line_end: f.line_end,
            hook: f.hook.as_ref().map(|(s, b)| (self.string(s), *b)),
        };
        finish_node!(self, functions, ptr, value)
    }
    fn code(&mut self, o: &OpArrayRef) -> Option<Id> {
        if !self.discard_runtime_caches
            && (o.method_cache.is_dirty()
                || o.static_method_cache.is_dirty()
                || o.class_constant_cache.is_dirty()
                || o.property_cache.is_dirty()
                || !o.dynamic_call_fallback.borrow().is_empty()
                || o.fn_cache.borrow().iter().any(Option::is_some))
        {
            return None;
        }
        let ptr = begin_node!(self, code, o);
        let value = Code {
            ops: match &o.ops {
                crate::opcode::OpSlice::Owned(v) => std::sync::Arc::from(&**v),
                crate::opcode::OpSlice::Shared(arc) => std::sync::Arc::clone(arc),
            },
            metadata: Some(o.metadata()),
            literals: o
                .literals
                .iter()
                .map(|v| self.value(v))
                .collect::<Option<_>>()?,
            vars: self.strings(&o.vars),
            num_slots: o.num_slots,
            rc_slot_mask: o.rc_slot_mask,
            filename: self.string(&o.filename),
            line_start: o.line_start,
            line_end: o.line_end,
            try_catch: o.try_catch.clone(),
            statics: o
                .statics
                .iter()
                .map(|s| Some((self.string(&s.name), self.optional_expr(&s.init)?, s.bound)))
                .collect::<Option<_>>()?,
            cexprs: o
                .cexprs
                .iter()
                .map(|e| self.expr(e))
                .collect::<Option<_>>()?,
            const_attrs: o
                .const_attrs
                .iter()
                .map(|a| self.attrs(a))
                .collect::<Option<_>>()?,
            funcs: o
                .funcs
                .iter()
                .map(|f| self.function(f))
                .collect::<Option<_>>()?,
            classes: o
                .classes
                .iter()
                .map(|c| self.class(c))
                .collect::<Option<_>>()?,
            strict_types: o.strict_types,
            is_generator: o.is_generator,
            halt_offset: o.halt_offset,
            auto_globals: o.auto_globals.clone(),
            tmp_def: {
                let mut pairs: Vec<(u32, usize)> =
                    o.tmp_def.iter().map(|(&k, &v)| (k, v)).collect();
                pairs.sort_unstable_by_key(|&(k, _)| k);
                pairs
            },
            new_live: o
                .new_live
                .iter()
                .map(|n| (n.start, n.call, n.end, n.slot))
                .collect(),
            case_dispatch: std::sync::Arc::clone(&o.case_dispatch),
        };
        finish_node!(self, code, ptr, value)
    }
    fn class(&mut self, c: &ClassDeclRef) -> Option<Id> {
        let ptr = begin_node!(self, classes, c);
        let value = Class {
            name: self.string(&c.name),
            kind: c.kind,
            flags: c.flags,
            parent: self.optional_string(&c.parent),
            interfaces: self.strings(&c.interfaces),
            traits: self.strings(&c.traits),
            trait_rules: c
                .trait_rules
                .iter()
                .map(|r| match r {
                    TraitRule::Precedence {
                        trait_name,
                        method,
                        instead_of,
                    } => Trait::Precedence(
                        self.string(trait_name),
                        self.string(method),
                        self.strings(instead_of),
                    ),
                    TraitRule::Alias {
                        trait_name,
                        method,
                        flags,
                        alias,
                    } => Trait::Alias(
                        self.optional_string(trait_name),
                        self.string(method),
                        *flags,
                        self.optional_string(alias),
                    ),
                })
                .collect(),
            consts: c
                .consts
                .iter()
                .map(|p| {
                    Some(Constant {
                        name: self.string(&p.name),
                        expr: self.expr(&p.expr)?,
                        flags: p.flags,
                        ty: self.optional_type(&p.ty),
                        attrs: self.attrs(&p.attrs)?,
                        doc: self.optional_string(&p.doc),
                        line: p.line,
                    })
                })
                .collect::<Option<_>>()?,
            props: c
                .props
                .iter()
                .map(|p| {
                    Some(Property {
                        name: self.string(&p.name),
                        flags: p.flags,
                        ty: self.optional_type(&p.ty),
                        default: self.optional_expr(&p.default)?,
                        hooks: [
                            match &p.hooks[0] {
                                Some(f) => Some(self.function(f)?),
                                None => None,
                            },
                            match &p.hooks[1] {
                                Some(f) => Some(self.function(f)?),
                                None => None,
                            },
                        ],
                        attrs: self.attrs(&p.attrs)?,
                        doc: self.optional_string(&p.doc),
                        line: p.line,
                    })
                })
                .collect::<Option<_>>()?,
            methods: c
                .methods
                .iter()
                .map(|f| self.function(f))
                .collect::<Option<_>>()?,
            cases: c
                .cases
                .iter()
                .map(|p| {
                    Some(Case {
                        name: self.string(&p.name),
                        value: self.optional_expr(&p.value)?,
                        attrs: self.attrs(&p.attrs)?,
                        doc: self.optional_string(&p.doc),
                        line: p.line,
                    })
                })
                .collect::<Option<_>>()?,
            enum_backing: c.enum_backing,
            attrs: self.attrs(&c.attrs)?,
            doc: self.optional_string(&c.doc),
            filename: self.string(&c.filename),
            line_start: c.line_start,
            line_end: c.line_end,
        };
        finish_node!(self, classes, ptr, value)
    }
}

struct Thaw<'a> {
    bindings: &'a [ZStr],
    static_storage: Vec<Statics>,
    callable_caches: Vec<Rc<std::cell::RefCell<Option<crate::func::WeakFuncRef>>>>,
    template: &'a Template,
    strings: StringTable,
    arrays: Vec<Option<ArrayHandle>>,
    code: Vec<Option<OpArrayRef>>,
    functions: Vec<Option<FuncRef>>,
    classes: Vec<Option<ClassDeclRef>>,
}

impl Thaw<'_> {
    fn string(&mut self, s: Str) -> ZStr {
        let bytes =
            self.strings
                .get_or_insert_with(s.buffer, || match &self.template.strings[s.buffer] {
                    StringBuffer::Owned(bytes) => StringHandle::from_slice(bytes),
                    StringBuffer::Bound(i) => self.bindings[*i].rc(),
                });
        ZStr::from_template(bytes, s.utf8, s.interned)
    }
    fn optional_string(&mut self, s: Option<Str>) -> Option<ZStr> {
        s.map(|s| self.string(s))
    }
    fn strings(&mut self, s: &[Str]) -> Vec<ZStr> {
        s.iter().map(|&s| self.string(s)).collect()
    }
    fn value(&mut self, v: &Value) -> Zval {
        match v {
            Value::Undef => Zval::Undef,
            Value::Null => Zval::Null,
            Value::Bool(v) => Zval::Bool(*v),
            Value::Long(v) => Zval::Long(*v),
            Value::Double(v) => Zval::Double(f64::from_bits(*v)),
            Value::Str(s) => Zval::Str(self.string(*s)),
            Value::Array(i) => Zval::Arr(self.array(*i)),
        }
    }
    fn array(&mut self, id: Id) -> ArrayHandle {
        if let Some(a) = &self.arrays[id] {
            return a.clone();
        }
        let a = &self.template.arrays[id];
        let mut out = ZArray::with_capacity(a.entries.len());
        if !a.packed {
            out.make_hash();
        }
        for (k, v) in &a.entries {
            let key = match k {
                ArrayKey::Int(n) => Key::Int(*n),
                ArrayKey::Str(s) => Key::Str(self.string(*s)),
            };
            out.set(key, self.value(v));
        }
        out.set_next_free(a.next);
        let out = ArrayHandle::new(out);
        if a.immutable {
            crate::vm::gc::register_immutable(&out);
        }
        self.arrays[id] = Some(out.clone());
        out
    }
    fn class_ref(&mut self, c: &ClassRef) -> CClass {
        match c {
            ClassRef::Named(n, a) => CClass::Named {
                name: self.string(*n),
                attr: *a,
            },
            ClassRef::SelfRef => CClass::SelfRef,
            ClassRef::Parent => CClass::Parent,
            ClassRef::Static => CClass::Static,
        }
    }
    fn boxed(&mut self, e: &Expr) -> Box<CExpr> {
        Box::new(self.expr(e))
    }
    fn optional_expr(&mut self, e: &Option<Expr>) -> Option<CExpr> {
        e.as_ref().map(|e| self.expr(e))
    }
    fn args(&mut self, args: &[(Option<Str>, Expr)]) -> Vec<(Option<ZStr>, CExpr)> {
        args.iter()
            .map(|(n, e)| (self.optional_string(*n), self.expr(e)))
            .collect()
    }
    fn expr(&mut self, e: &Expr) -> CExpr {
        match e {
            Expr::Lit(v) => CExpr::Lit(self.value(v)),
            Expr::Const(n, f, l) => CExpr::Const {
                name: self.string(*n),
                fallback: self.optional_string(*f),
                line: *l,
            },
            Expr::ClassConst(c, s, l, n) => CExpr::ClassConst {
                class: self.class_ref(c),
                src: self.string(*s),
                line: *l,
                name: self.boxed(n),
            },
            Expr::ClassName(c) => CExpr::ClassName(self.class_ref(c)),
            Expr::Binary(op, a, b, l) => CExpr::Binary(*op, self.boxed(a), self.boxed(b), *l),
            Expr::And(a, b) => CExpr::And(self.boxed(a), self.boxed(b)),
            Expr::Or(a, b) => CExpr::Or(self.boxed(a), self.boxed(b)),
            Expr::Not(a) => CExpr::Not(self.boxed(a)),
            Expr::BitNot(a) => CExpr::BitNot(self.boxed(a)),
            Expr::Neg(a) => CExpr::Neg(self.boxed(a)),
            Expr::Plus(a) => CExpr::Plus(self.boxed(a)),
            Expr::Ternary(a, b, c) => CExpr::Ternary(
                self.boxed(a),
                b.as_ref().map(|b| self.boxed(b)),
                self.boxed(c),
            ),
            Expr::Coalesce(a, b) => CExpr::Coalesce(self.boxed(a), self.boxed(b)),
            Expr::Array(items, l) => CExpr::Array(
                items
                    .iter()
                    .map(|(k, v, u)| CArrayItem {
                        key: self.optional_expr(k),
                        val: self.expr(v),
                        unpack: *u,
                    })
                    .collect(),
                *l,
            ),
            Expr::Dim(a, b, l) => CExpr::Dim(self.boxed(a), self.boxed(b), *l),
            Expr::New(c, args) => CExpr::New {
                class: self.class_ref(c),
                args: self.args(args),
            },
            Expr::Prop(o, n, s, l) => CExpr::Prop {
                obj: self.boxed(o),
                name: self.boxed(n),
                nullsafe: *s,
                line: *l,
            },
            Expr::Cast(k, a) => CExpr::Cast(*k, self.boxed(a)),
            Expr::Closure(f) => CExpr::Closure(self.function(*f)),
            Expr::FuncRef(n, a, l, id) => CExpr::FuncRef {
                name: self.string(*n),
                attr: *a,
                line: *l,
                cache: self.callable_caches[*id].clone(),
            },
            Expr::StaticMethodRef(c, m, l) => CExpr::StaticMethodRef {
                class: self.class_ref(c),
                method: self.string(*m),
                line: *l,
            },
            Expr::TraitClass => CExpr::TraitClass,
            Expr::Error(s) => CExpr::Error(s.clone()),
        }
    }
    fn ty(&mut self, t: &Type) -> TypeDecl {
        TypeDecl {
            mask: t.mask,
            classes: t
                .classes
                .iter()
                .map(|(n, ns)| match n {
                    Some(n) => TypeClass::Name(self.string(*n)),
                    None => TypeClass::Inter(self.strings(ns)),
                })
                .collect(),
        }
    }
    fn optional_type(&mut self, t: &Option<Type>) -> Option<TypeDecl> {
        t.as_ref().map(|t| self.ty(t))
    }
    fn attrs(&mut self, attrs: &[Attr]) -> Vec<AttrDecl> {
        attrs
            .iter()
            .map(|a| AttrDecl {
                name: self.string(a.name),
                args: self.args(&a.args),
                line: a.line,
                strict_types: a.strict_types,
                validation_error: self.optional_string(a.validation_error),
            })
            .collect()
    }
    fn function(&mut self, id: Id) -> FuncRef {
        if let Some(f) = &self.functions[id] {
            return f.clone();
        }
        let f = &self.template.functions[id];
        let out = FuncRef::new(Func {
            name: self.string(f.name),
            scope: None,
            flags: f.flags,
            params: f
                .params
                .iter()
                .map(|p| ParamInfo {
                    name: self.string(p.name),
                    ty: self.optional_type(&p.ty),
                    by_ref: p.by_ref,
                    variadic: p.variadic,
                    default: self.optional_expr(&p.default),
                    default_text: p.default_text.clone(),
                    attrs: self.attrs(&p.attrs),
                    promoted: p.promoted,
                    prefer_ref: p.prefer_ref,
                })
                .collect(),
            required: f.required,
            ret_type: self.optional_type(&f.ret_type),
            body: f
                .body
                .map_or(FuncBody::None, |i| FuncBody::User(self.code(i))),
            attrs: self.attrs(&f.attrs),
            doc: self.optional_string(f.doc),
            line_start: f.line_start,
            line_end: f.line_end,
            trait_scope: None,
            hook: f.hook.map(|(s, b)| (self.string(s), b)),
            statics: self.static_storage[f.static_storage].clone(),
        });
        self.functions[id] = Some(out.clone());
        out
    }
    fn code(&mut self, id: Id) -> OpArrayRef {
        if let Some(o) = &self.code[id] {
            return o.clone();
        }
        let o = &self.template.code[id];
        let payload = OpArray {
            ops: crate::opcode::OpSlice::Shared(std::sync::Arc::clone(&o.ops)),
            literals: OwnedVec::from_exact_iter(o.literals.iter().map(|v| self.value(v))),
            vars: self.strings(&o.vars),
            num_slots: o.num_slots,
            rc_slot_mask: o.rc_slot_mask,
            filename: self.string(o.filename),
            line_start: o.line_start,
            line_end: o.line_end,
            try_catch: o.try_catch.clone(),
            statics: o
                .statics
                .iter()
                .map(|(n, e, b)| StaticVarDecl {
                    name: self.string(*n),
                    init: self.optional_expr(e),
                    bound: *b,
                })
                .collect(),
            cexprs: o.cexprs.iter().map(|e| self.expr(e)).collect(),
            const_attrs: o.const_attrs.iter().map(|a| self.attrs(a)).collect(),
            funcs: o.funcs.iter().map(|&i| self.function(i)).collect(),
            classes: o.classes.iter().map(|&i| self.class(i)).collect(),
            strict_types: o.strict_types,
            is_generator: o.is_generator,
            halt_offset: o.halt_offset,
            auto_globals: o.auto_globals.clone(),
            fn_cache: std::cell::RefCell::new(Vec::new()),
            fn_cache_dirty: std::cell::Cell::new(false),
            dynamic_call_fallback: Default::default(),
            instanceof_cache: std::cell::RefCell::new(Vec::new()),
            param_ce_cache: [
                std::cell::Cell::new(0),
                std::cell::Cell::new(0),
                std::cell::Cell::new(0),
                std::cell::Cell::new(0),
            ],
            ret_ce_cache: std::cell::Cell::new(0),
            method_cache: Default::default(),
            static_method_cache: Default::default(),
            class_constant_cache: Default::default(),
            property_cache: Default::default(),
            tmp_def: o.tmp_def.iter().copied().collect(),
            new_live: o
                .new_live
                .iter()
                .map(|&(start, call, end, slot)| NewLive {
                    start,
                    call,
                    end,
                    slot,
                })
                .collect(),
            case_dispatch: std::sync::Arc::clone(&o.case_dispatch),
        };
        let out = match o.metadata {
            Some(metadata) => OpArrayRef::from_prepared(payload, metadata),
            None => OpArrayRef::new_with_scope(payload, id == self.template.main),
        };
        self.code[id] = Some(out.clone());
        out
    }
    fn class(&mut self, id: Id) -> ClassDeclRef {
        if let Some(c) = &self.classes[id] {
            return c.clone();
        }
        let c = &self.template.classes[id];
        let out = ClassDeclRef::new(ClassDecl {
            name: self.string(c.name),
            kind: c.kind,
            flags: c.flags,
            parent: self.optional_string(c.parent),
            interfaces: self.strings(&c.interfaces),
            traits: self.strings(&c.traits),
            trait_rules: c
                .trait_rules
                .iter()
                .map(|r| match r {
                    Trait::Precedence(t, m, others) => TraitRule::Precedence {
                        trait_name: self.string(*t),
                        method: self.string(*m),
                        instead_of: self.strings(others),
                    },
                    Trait::Alias(t, m, f, a) => TraitRule::Alias {
                        trait_name: self.optional_string(*t),
                        method: self.string(*m),
                        flags: *f,
                        alias: self.optional_string(*a),
                    },
                })
                .collect(),
            consts: c
                .consts
                .iter()
                .map(|p| ConstDecl {
                    name: self.string(p.name),
                    expr: self.expr(&p.expr),
                    flags: p.flags,
                    ty: self.optional_type(&p.ty),
                    attrs: self.attrs(&p.attrs),
                    doc: self.optional_string(p.doc),
                    line: p.line,
                })
                .collect(),
            props: OwnedVec::from_exact_iter(c.props.iter().map(|p| PropDecl {
                name: self.string(p.name),
                flags: p.flags,
                ty: self.optional_type(&p.ty),
                default: self.optional_expr(&p.default),
                hooks: [
                    p.hooks[0].map(|i| self.function(i)),
                    p.hooks[1].map(|i| self.function(i)),
                ],
                attrs: self.attrs(&p.attrs),
                doc: self.optional_string(p.doc),
                line: p.line,
            })),
            methods: c.methods.iter().map(|&i| self.function(i)).collect(),
            cases: c
                .cases
                .iter()
                .map(|p| CaseDecl {
                    name: self.string(p.name),
                    value: self.optional_expr(&p.value),
                    attrs: self.attrs(&p.attrs),
                    doc: self.optional_string(p.doc),
                    line: p.line,
                })
                .collect(),
            enum_backing: c.enum_backing,
            attrs: self.attrs(&c.attrs),
            doc: self.optional_string(c.doc),
            filename: self.string(c.filename),
            line_start: c.line_start,
            line_end: c.line_end,
        });
        self.classes[id] = Some(out.clone());
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Env;
    impl crate::compile::CompileEnv for Env {
        fn class_exists(&self, _: &[u8]) -> bool {
            false
        }
        fn function_exists(&self, _: &[u8]) -> bool {
            false
        }
    }
    fn file() -> CompiledFile {
        let src = b"<?php function f() { static $n = 0; return ++$n; } $a = ['key' => [1, 2]]; $x->$name(); $x->method(); $x->property;";
        let ast = php_parser::parse(src).unwrap();
        crate::compile::compile(&Env, &ast, b"template-test.php", src, false, true)
            .unwrap()
            .0
    }
    #[test]
    fn owner_masks_survive_warm_and_serialized_templates() {
        let src = b"<?php $n=1; function f($p) { $i=1; $s='owned'; return $i; }";
        let ast = php_parser::parse(src).unwrap();
        let (original, _) =
            crate::compile::compile(&Env, &ast, b"mask.php", src, false, true).unwrap();
        let template = Template::freeze(&original, &[]).unwrap();
        let config = bincode::config::standard();
        let bytes = bincode::serde::encode_to_vec(&template, config).unwrap();
        let (decoded, _): (Template, _) =
            bincode::serde::decode_from_slice(&bytes, config).unwrap();
        for file in [
            original,
            template.instantiate(&[]),
            decoded.instantiate(&[]),
        ] {
            assert_eq!(file.main.rc_slot_mask, 1);
            assert_eq!(file.functions[0].op_array().unwrap().rc_slot_mask, 0b101);
        }
    }

    #[test]
    fn opcode_metadata_is_reused_in_memory_and_rebuilt_after_deserialization() {
        let src = b"<?php for ($i = 0; $i < 4; ++$i) {} $x->method(); A::method(); A::VALUE; $x->property;";
        let ast = php_parser::parse(src).unwrap();
        let (original, _) =
            crate::compile::compile(&Env, &ast, b"metadata-test.php", src, false, true).unwrap();
        let template = Template::freeze(&original, &[]).unwrap();
        assert_eq!(
            template.code[template.main].metadata,
            Some(original.main.metadata())
        );

        let config = bincode::config::standard();
        let encoded = bincode::serde::encode_to_vec(&template, config).unwrap();
        let (decoded, consumed): (Template, _) =
            bincode::serde::decode_from_slice(&encoded, config).unwrap();
        assert_eq!(consumed, encoded.len());
        assert!(decoded.code[decoded.main].metadata.is_none());

        for file in [template.instantiate(&[]), decoded.instantiate(&[])] {
            assert_eq!(file.main.metadata(), original.main.metadata());
            assert_eq!(&*file.main.ops, &*original.main.ops);
            assert!(file.main.method_cache.get(1, 0).is_none());
            assert!(file.main.static_method_cache.get(1, 0).is_none());
            assert!(file.main.class_constant_cache.get(1, 0).is_none());
            assert!(file.main.property_cache.get(1, 0, None).is_none());
            file.main.static_method_cache.insert(1, 7, 0);
            assert!(Template::freeze(&file, &[]).is_none());
            file.main.clear_runtime_caches();
            file.main.class_constant_cache.insert(1, 7, 0);
            assert!(Template::freeze(&file, &[]).is_none());
        }
    }

    #[test]
    fn literal_targets_survive_freeze_and_rebuild_at_their_final_offsets() {
        let src = b"<?php if ($skip) echo 0; echo match ($x) {
            -3 => 1, -2 => 2, -2 => 3, 0 => 4, 1 => 5,
            2 => 6, 3 => 7, '-2' => 8, default => 9
        };
        echo match ($y) {
            'a' => 0, 'key' => 1, 'b' => 2, 'key' => 3, 'c' => 4,
            'd' => 5, 'e' => 6, 'f' => 7, default => 8
        };";
        let ast = php_parser::parse(src).unwrap();
        let (original, _) =
            crate::compile::compile(&Env, &ast, b"dispatch.php", src, false, true).unwrap();
        let template = Template::freeze(&original, &[]).unwrap();
        let config = bincode::config::standard();
        let encoded = bincode::serde::encode_to_vec(&template, config).unwrap();
        let (decoded, _): (Template, _) =
            bincode::serde::decode_from_slice(&encoded, config).unwrap();
        let warm = template.instantiate(&[]);
        let fresh = decoded.instantiate(&[]);
        let ops = &original.main.ops;
        let ip = ops
            .iter()
            .position(|op| op.code == crate::opcode::Opcode::CaseStrict)
            .unwrap();
        assert!(ip > 0);
        let second = ops
            .iter()
            .enumerate()
            .skip(ip + 16)
            .find(|(_, op)| op.code == crate::opcode::Opcode::CaseStrict)
            .map(|(ip, _)| ip)
            .unwrap();
        let index = &original.main.case_dispatch;
        assert!(std::sync::Arc::ptr_eq(index, &warm.main.case_dispatch));
        assert!(!std::sync::Arc::ptr_eq(index, &fresh.main.case_dispatch));
        for file in [&original, &warm, &fresh] {
            let table = &file.main.case_dispatch;
            assert!(table.heap_size() > 0);
            let key = Zval::Str("key".into());
            assert_eq!(
                table.lookup(second, &key),
                Some(ops[second + 3].jmp as usize)
            );
            assert_eq!(table.lookup(second + 2, &key), None);
            assert_eq!(table.lookup(ip, &key), Some(ip + 16));
            assert_eq!(table.lookup(second, &Zval::Long(-2)), Some(second + 16));
            assert_eq!(
                table.lookup(ip, &Zval::Long(-2)),
                Some(ops[ip + 3].jmp as usize)
            );
            assert_eq!(
                table.lookup(ip, &Zval::Str("-2".into())),
                Some(ops[ip + 15].jmp as usize)
            );
            assert_eq!(table.lookup(ip, &Zval::Long(-1)), Some(ip + 16));
        }
    }

    #[test]
    fn template_is_thread_safe_and_instances_isolate_mutable_storage() {
        fn send_sync<T: Send + Sync>() {}
        send_sync::<Template>();
        let mut original = file();
        // Exercise an alias across hoisted and nested declaration lists.
        original
            .main
            .get_mut()
            .unwrap()
            .funcs
            .push(original.functions[0].clone());
        let template = Template::freeze(&original, &[]).unwrap();
        let a = template.instantiate(&[]);
        let b = template.instantiate(&[]);
        assert!(FuncRef::ptr_eq(
            &a.functions[0],
            a.main.funcs.last().unwrap()
        ));
        assert!(!FuncRef::ptr_eq(&a.functions[0], &b.functions[0]));
        assert!(!ZStr::ptr_eq(&a.main.filename, &b.main.filename));
        a.functions[0].statics.borrow_mut().push(Zval::Long(99));
        assert!(b.functions[0].statics.borrow().is_empty());
        let slots: Vec<_> = a
            .main
            .ops
            .iter()
            .filter(|op| op.code == crate::opcode::Opcode::InitMethodCall)
            .map(|op| op.ext)
            .collect();
        // Dynamic names do not get a slot.
        assert_eq!(slots, [0, 1 | crate::opcode::METHOD_NAME_LOWERCASE]);
        a.main.method_cache.insert(1, 0, 0);
        assert_eq!(a.main.method_cache.get(1, 0), Some(0));
        assert!(b.main.method_cache.get(1, 0).is_none());
        let stale = Template::freeze(&a, &[]);
        assert!(stale.is_none());
        a.main.clear_runtime_caches();
        assert!(a.main.method_cache.get(1, 0).is_none());
        a.main.property_cache.insert(1, 0, None, 0);
        assert!(b.main.property_cache.get(1, 0, None).is_none());
        assert!(Template::freeze(&a, &[]).is_none());
        a.main.clear_runtime_caches();
        assert!(a.main.property_cache.get(1, 0, None).is_none());
        a.main.set_cached_function(0, a.functions[0].clone());
        assert!(b.main.cached_function(0).is_none());
        let arr = |f: &CompiledFile| {
            f.main
                .literals
                .iter()
                .find_map(|v| {
                    if let Zval::Arr(a) = v {
                        Some(a.clone())
                    } else {
                        None
                    }
                })
                .unwrap()
        };
        assert!(!ArrayHandle::ptr_eq(&arr(&a), &arr(&b)));
        assert!(crate::vm::gc::is_immutable(&arr(&a)));
        assert_eq!(&*original.main.ops, &*b.main.ops);
        // Immutable instructions can be shared even though runtime caches
        // and mutable declarations must be isolated per request.
        assert!(std::ptr::eq(&*a.main.ops, &*b.main.ops));
        assert!(Template::freeze(&a, &[]).is_none()); // resolved runtime cache is rejected
    }
}
