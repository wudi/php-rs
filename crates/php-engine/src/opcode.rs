//! Opcodes and op arrays (`zend_vm_opcodes.h`, `zend_compile.h`).

#![forbid(unsafe_code)]

use std::rc::Rc;

use crate::constexpr::CExpr;
use crate::heap_allocation::FixedHeader;
use crate::owned_vec::OwnedVec;
use crate::zval::{ZStr, Zval};

/// An instruction operand. `Tmp` indexes the frame slot array directly
/// (CVs occupy the first `vars.len()` slots).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, serde::Serialize, serde::Deserialize)]
pub enum Operand {
    #[default]
    Unused,
    Const(u32),
    Cv(u32),
    Tmp(u32),
    /// the write path built by the preceding PathBegin/PathDim/PathObj ops
    Path,
}

impl Operand {
    pub fn is_unused(self) -> bool {
        matches!(self, Operand::Unused)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
#[repr(u8)]
pub enum Opcode {
    Nop,
    // binary/unary operators (op1, op2 -> result)
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    Sl,
    Sr,
    Concat,
    BwOr,
    BwAnd,
    BwXor,
    Pow,
    BwNot,
    BoolNot,
    BoolXor,
    IsIdentical,
    IsNotIdentical,
    IsEqual,
    IsNotEqual,
    IsSmaller,
    IsSmallerOrEqual,
    Spaceship,
    /// `(bool)`/`!!` (op1 -> result)
    Bool,
    /// ext = cast kind (CastKind as u32)
    Cast,
    /// copy op1 to result
    QmAssign,
    /// copy a TMP without consuming it (memoized `??=` operands)
    CopyTmp,
    /// discard op1 (a TMP)
    Free,

    // assignment; op1 is a CV or the pending write path
    Assign,
    /// op1 = target (cv/path), op2 = value; ext = BinOp
    AssignOp,
    /// op1 = target, op2 = source (both cv/path); a reference bind.
    /// ext = 1: the source is a call (`ZEND_RETURNS_FUNCTION`), so a
    /// by-value result assigns through the target instead
    AssignRef,
    /// op1 = container path/cv, op2 = dim (Unused = append), value in `ext` slot via OpData
    AssignDim,
    AssignDimOp,
    AssignObj,
    AssignObjOp,
    AssignStaticProp,
    AssignStaticPropOp,
    /// operand carrier following AssignDim/AssignObj (op1 = value)
    OpData,
    PreInc,
    PreDec,
    PostInc,
    PostDec,
    PreIncObj,
    PreDecObj,
    PostIncObj,
    PostDecObj,
    PreIncStaticProp,
    PreDecStaticProp,
    PostIncStaticProp,
    PostDecStaticProp,
    /// `$a[x]++` forms: op1 = path, op2 = dim, ext = 0 pre-inc,1 pre-dec,2 post-inc,3 post-dec
    IncDecDim,

    // control flow (targets in `jmp`)
    Jmp,
    JmpZ,
    JmpNz,
    JmpZEx,
    JmpNzEx,
    /// `?:` short ternary: if op1 truthy, result = op1 and jump
    JmpSet,
    /// `??`: if op1 not null, result = op1 and jump
    Coalesce,
    /// nullsafe: if op1 is null, result = null and jump
    JmpNull,
    /// `switch` comparison: result = (op1 == op2), op1 kept
    Case,
    /// `match` strict comparison
    CaseStrict,
    MatchError,

    // arrays
    /// op1 = first value (or Unused), op2 = key; ext bit0 = by-ref
    InitArray,
    AddArrayElement,
    AddArrayUnpack,

    // strings
    /// result = op1 converted to string (start of an interpolated string)
    RopeInit,
    /// result(=op1 tmp) .= string(op2)
    RopeAdd,

    // variable fetches
    /// variable-variable read: op1 = name, ext = fetch mode
    FetchR,
    FetchIs,
    FetchDimR,
    FetchDimIs,
    /// FETCH_DIM_FUNC_ARG: by-ref decided at runtime by the pending call
    FetchDimFuncArg,
    FetchObjR,
    FetchObjIs,
    FetchObjFuncArg,
    FetchStaticPropR,
    FetchStaticPropIs,
    FetchStaticPropFuncArg,
    /// list() element read: op1 = container, op2 = key;
    /// ext bit0 = by-ref (`FETCH_LIST_W`, followed by `MAKE_REF`)
    FetchListR,
    FetchConstant,
    FetchClassConstant,
    /// `X::class` at runtime: op1 = class operand / fetch type
    FetchClassName,
    FetchThis,
    /// `static::`/`self::`/`parent::` or dynamic class resolution → class value
    FetchClass,

    // write paths: build up a container path for the following write op
    /// start a path: op1 = base (CV/TMP/const name for $$/global/static)
    /// ext = PathBase kind
    PathBegin,
    /// op2 = dim (Unused = append)
    PathDim,
    /// op2 = property name
    PathObj,

    // unset / isset
    UnsetCv,
    UnsetVar,
    UnsetDim,
    UnsetObj,
    UnsetStaticProp,
    /// ext bit0 = empty() instead of isset()
    IssetIsEmptyCv,
    IssetIsEmptyVar,
    IssetIsEmptyDimObj,
    IssetIsEmptyPropObj,
    IssetIsEmptyStaticProp,
    IssetIsEmptyThis,

    // calls
    /// op2 = function name const (lowercased in literal+1 / ns fallback in +2)
    InitFcallByName,
    InitNsFcallByName,
    /// op2 = callable value
    InitDynamicCall,
    /// op1 = callable value, op2 = the cuf name const (for error messages)
    InitUserCall,
    /// op1 = object, op2 = method name
    InitMethodCall,
    /// op1 = class (const name / FetchClass tmp / Unused with ext fetch kind), op2 = method
    InitStaticMethodCall,
    /// op1 = class: creates the object; pending ctor call (or none)
    New,
    /// op1 = value, op2 = named-arg name (or Unused); ext = arg position (1-based)
    SendVal,
    SendVar,
    SendRef,
    /// by-ref when the callee wants it (otherwise by value)
    SendVarEx,
    /// the following fetch is for arg ext of the pending call
    CheckFuncArg,
    SendUnpack,
    /// call_user_func_array-like spread of an array: op1 = array
    SendArray,
    CheckUndefArgs,
    /// execute the pending call; result = return value
    DoFcall,
    /// first-class callable from the pending call: result = Closure
    CallableConvert,

    // function prologue / epilogue
    /// op1 = arg number (1-based) -> CV result
    Recv,
    /// with default: op2 = literal or CExpr index (ext=1 when CExpr)
    RecvInit,
    RecvVariadic,
    Return,
    ReturnByRef,
    VerifyReturnType,
    GeneratorCreate,
    GeneratorReturn,
    Yield,
    YieldFrom,
    /// `static $x = init;` op1 = cv, op2 = static var index
    BindStatic,
    /// `global $x;` op1 = cv, op2 = name const
    BindGlobal,
    /// closure `use ($x)`: op1 = closure tmp, op2 = name; ext bit0 = by-ref
    BindLexical,

    // exceptions
    Throw,
    /// op1 = class name const, result = cv (or Unused); jmp = next catch
    Catch,
    /// finally entry: result = return-address tmp, jmp = finally start
    FastCall,
    /// return to op after FastCall (op1 = address tmp)
    FastRet,
    DiscardException,

    // iteration
    /// op1 = iterable -> result = iterator tmp; jmp = skip loop when empty
    FeResetR,
    FeResetRw,
    /// op1 = iterator, result = value (or path for RW); op2 = key target;
    /// jmp = loop exit
    FeFetchR,
    FeFetchRw,
    FeFree,

    // objects / classes
    InstanceOf,
    Clone,
    /// op1 = class decl index
    DeclareClass,
    DeclareAnonClass,
    DeclareFunction,
    /// op1 = closure decl index -> result = Closure
    DeclareLambdaFunction,
    /// op1 = name const, op2 = value
    DeclareConst,
    GetClass,
    GetCalledClass,
    GetType,
    FuncNumArgs,
    FuncGetArgs,
    Count,
    Strlen,
    /// ext = type mask to test (is_int() etc.)
    TypeCheck,
    Defined,

    // misc
    /// ext = IncludeKind
    IncludeOrEval,
    Echo,
    Exit,
    BeginSilence,
    EndSilence,
    /// op1 = list base for `[$a, $b] = ...` by-ref element fetch
    MakeRef,
    /// `assert()` guard: jmp past the call when assertions are disabled
    AssertCheck,
    /// declare(ticks) etc.: no-op
    Ticks,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct Op {
    pub code: Opcode,
    pub op1: Operand,
    pub op2: Operand,
    pub result: Operand,
    pub ext: u32,
    /// jump target for control-flow ops
    pub jmp: u32,
    pub line: u32,
}

impl Op {
    pub fn new(code: Opcode, op1: Operand, op2: Operand, result: Operand, line: u32) -> Op {
        Op {
            code,
            op1,
            op2,
            result,
            ext: 0,
            jmp: 0,
            line,
        }
    }
}

/// A try/catch/finally region (`zend_try_catch_element`), op indexes.
#[derive(Clone, Copy, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct TryCatch {
    pub try_op: u32,
    /// first Catch op (0 = none)
    pub catch_op: u32,
    /// start of finally block (0 = none)
    pub finally_op: u32,
    /// FastRet of the finally block (0 = none)
    pub finally_end: u32,
}

/// Write-path base kinds for `PathBegin.ext`.
pub mod path_base {
    /// op1 is a CV / TMP holding the container
    pub const VAR: u32 = 0;
    /// `$this`
    pub const THIS: u32 = 1;
    /// static property: op1 = class operand, op2 = prop name
    pub const STATIC_PROP: u32 = 2;
    /// `$$name`: op1 = name value
    pub const VAR_VAR: u32 = 3;
    /// `$GLOBALS['name']`: op1 = name value
    pub const GLOBAL: u32 = 4;
}

/// Class-reference kinds for `FetchClass`/static calls (`ZEND_FETCH_CLASS_*`).
pub mod fetch_class {
    pub const DEFAULT: u32 = 0;
    pub const SELF: u32 = 1;
    pub const PARENT: u32 = 2;
    pub const STATIC: u32 = 3;
}

/// `InitStaticMethodCall` ext bit for `parent::$prop::get()/set()`: op1 is the
/// property name, and the low bit of `ext` is the hook kind (`ZEND_INIT_PARENT_PROPERTY_HOOK_CALL`).
pub const PARENT_HOOK: u32 = 1 << 8;

/// A static variable declared in a function body.
#[derive(Clone, Debug)]
pub struct StaticVarDecl {
    pub name: ZStr,
    /// Constant initializer (None = null or a runtime initializer).
    pub init: Option<CExpr>,
    /// bound by `use()`/arrow-fn capture rather than `static $x`
    pub bound: bool,
}

/// Compiled code for a function, method, closure or file.
#[derive(Debug, Default)]
pub struct OpArray {
    pub ops: OwnedVec<Op>,
    pub literals: OwnedVec<Zval>,
    pub vars: Vec<ZStr>,
    pub num_slots: u32,
    pub filename: ZStr,
    pub line_start: u32,
    pub line_end: u32,
    pub try_catch: Vec<TryCatch>,
    pub statics: Vec<StaticVarDecl>,
    /// constant expressions referenced by ops (RECV_INIT defaults, ...)
    pub cexprs: Vec<CExpr>,
    /// `#[...]` of a top-level `const` declaration, indexed like `cexprs`
    pub const_attrs: Vec<Vec<crate::func::AttrDecl>>,
    /// nested declarations referenced by Declare* ops
    pub funcs: Vec<Rc<crate::func::Func>>,
    pub classes: Vec<Rc<crate::compile::ClassDecl>>,
    pub strict_types: bool,
    pub is_generator: bool,
    /// `__halt_compiler()` offset for __COMPILER_HALT_OFFSET__
    pub halt_offset: Option<usize>,
    /// CV slots naming superglobals ($_GET, $_SERVER, ...): bound to the
    /// global symbol table on function entry
    pub auto_globals: Vec<u32>,
    /// `ZEND_INIT_FCALL` runtime cache, per op index
    pub fn_cache: Vec<std::cell::RefCell<Option<Rc<crate::func::Func>>>>,
    /// Set whenever any slot in `fn_cache` becomes populated so shared preloaded
    /// `OpArray`s can clear stale request-scoped `Rc<Func>` entries in O(1) when untouched.
    pub fn_cache_dirty: std::cell::Cell<bool>,
    /// The op that last writes each TMP slot. Zend's `live_range` is derived
    /// from the last write the same way.
    pub tmp_def: std::collections::HashMap<u32, usize>,
    /// `ZEND_LIVE_NEW` ranges, sorted by `start`: the TMP slots that hold a
    /// half-constructed object. `start` is the op after the `NEW`, `call` the
    /// `DO_FCALL` that finishes it, `end` the op after the temp's last read.
    pub new_live: Vec<NewLive>,
    /// Per-OpArray Tier-1 Cranelift JIT cache (runtime-only, not serialized).
    #[cfg(feature = "jit")]
    pub jit: std::cell::RefCell<crate::jit::OpArrayJit>,
}

// Rc allocates its counters before the payload. Charge its original request
// without the two inline buffer leases, whose allocations are charged separately.
const OP_ARRAY_REQUEST: usize = {
    use std::alloc::Layout;
    let header = std::alloc::Layout::new::<[usize; 2]>();
    let current = Layout::new::<OpArray>();
    let lease_bytes = (size_of::<OwnedVec<Op>>() - size_of::<Vec<Op>>())
        + (size_of::<OwnedVec<Zval>>() - size_of::<Vec<Zval>>());
    assert!(lease_bytes.is_multiple_of(current.align()));
    let Ok(payload) = Layout::from_size_align(current.size() - lease_bytes, current.align()) else {
        panic!("OpArray payload layout overflow");
    };
    let Ok((layout, _)) = header.extend(payload) else {
        panic!("OpArray allocation layout overflow");
    };
    layout.pad_to_align().size()
};

struct SharedOpArray {
    payload: OpArray,
    _allocation: FixedHeader<OP_ARRAY_REQUEST>,
}

/// Shared compiled code with request accounting for the inline OpArray.
#[derive(Clone)]
#[repr(transparent)]
pub struct OpArrayRef(Rc<SharedOpArray>);

impl OpArrayRef {
    pub fn new(payload: OpArray) -> Self {
        let allocation = FixedHeader::new();
        let _physical = allocation.physical_scope();
        Self(Rc::new(SharedOpArray {
            payload,
            _allocation: allocation,
        }))
    }

    pub fn as_ptr(&self) -> *const OpArray {
        std::ptr::from_ref(&self.0.payload)
    }

    pub fn ptr_eq(left: &Self, right: &Self) -> bool {
        Rc::ptr_eq(&left.0, &right.0)
    }

    #[cfg(test)]
    pub(crate) fn get_mut(&mut self) -> Option<&mut OpArray> {
        Rc::get_mut(&mut self.0).map(|owner| &mut owner.payload)
    }
}

impl std::ops::Deref for OpArrayRef {
    type Target = OpArray;

    fn deref(&self) -> &OpArray {
        &self.0.payload
    }
}

impl AsRef<OpArray> for OpArrayRef {
    fn as_ref(&self) -> &OpArray {
        self
    }
}

impl std::fmt::Debug for OpArrayRef {
    fn fmt(&self, fmt: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Debug::fmt(self.as_ref(), fmt)
    }
}

/// One `NEW` result's live range (see `OpArray::new_live`).
#[derive(Debug)]
pub struct NewLive {
    pub start: u32,
    pub call: u32,
    pub end: u32,
    pub slot: u32,
}

impl OpArray {
    /// The cached function of `INIT_FCALL` op `i` (`ZEND_INIT_FCALL`'s
    /// `RUN_TIME_CACHE`).
    #[inline]
    pub fn cached_function(&self, i: usize) -> Option<Rc<crate::func::Func>> {
        self.fn_cache[i].borrow().clone()
    }

    /// Clear any cached `INIT_FCALL` targets if this `OpArray` was executed since
    /// the last request boundary. Used by Super Preload hydration so shared
    /// `OpArrayRef`s never leak a previous request's `Rc<Func>` (or its statics).
    #[inline]
    pub fn clear_fn_cache_if_dirty(&self) {
        if self.fn_cache_dirty.replace(false) {
            for slot in &self.fn_cache {
                let old = slot.borrow_mut().take();
                drop(old);
            }
        }
    }

    pub fn var_index(&self, name: &[u8]) -> Option<u32> {
        self.vars
            .iter()
            .position(|v| v.as_bytes() == name)
            .map(|i| i as u32)
    }
}

/// Human-readable op array listing (`php-rs --opcodes`).
pub fn dump(oa: &OpArray, name: &str, out: &mut String) {
    use std::fmt::Write;
    let _ = writeln!(
        out,
        "{} ({}) vars={:?} slots={}",
        name,
        oa.filename.to_string_lossy(),
        oa.vars,
        oa.num_slots
    );
    for (i, tc) in oa.try_catch.iter().enumerate() {
        let _ = writeln!(
            out,
            "  try[{i}] try={} catch={} finally={} end={}",
            tc.try_op, tc.catch_op, tc.finally_op, tc.finally_end
        );
    }
    let fmt_op = |o: Operand| -> String {
        match o {
            Operand::Unused => "-".into(),
            Operand::Const(i) => format!("{:?}", oa.literals[i as usize]),
            Operand::Cv(i) => format!("${}", oa.vars[i as usize].to_string_lossy()),
            Operand::Tmp(i) => format!("T{i}"),
            Operand::Path => "PATH".into(),
        }
    };
    for (i, op) in oa.ops.iter().enumerate() {
        let _ = writeln!(
            out,
            "  {i:4} L{:<4} {:?} {} {} -> {} ext={} jmp={}",
            op.line,
            op.code,
            fmt_op(op.op1),
            fmt_op(op.op2),
            fmt_op(op.result),
            op.ext,
            op.jmp
        );
    }
    for f in &oa.funcs {
        if let Some(o) = f.op_array() {
            dump(o, &f.name.to_string_lossy(), out);
        }
    }
    for c in &oa.classes {
        for m in &c.methods {
            if let Some(o) = m.op_array() {
                dump(
                    o,
                    &format!("{}::{}", c.name.to_string_lossy(), m.name.to_string_lossy()),
                    out,
                );
            }
        }
    }
}

#[cfg(all(test, feature = "heap-accounting-shadow"))]
mod tests {
    use super::*;
    use crate::mem;

    #[test]
    fn shared_op_array_matches_the_legacy_rc_request() {
        mem::reset_request();
        mem::calibrate();
        let empty = mem::usage_now();
        let before = mem::usage_now();
        let legacy = std::hint::black_box(vec![0u8; OP_ARRAY_REQUEST]);
        let charge = mem::usage_now() - before;
        assert!(charge > 0);
        drop(legacy);
        assert_eq!(mem::usage_now(), empty);

        let payload = OpArray::default();
        let before = mem::usage_now();
        let owned = OpArrayRef::new(payload);
        assert_eq!(mem::usage_now() - before, charge);
        let ptr = owned.as_ptr();
        let shared = owned.clone();
        assert!(OpArrayRef::ptr_eq(&owned, &shared));
        drop(owned);
        assert_eq!(shared.as_ptr(), ptr);
        assert_eq!(mem::usage_now() - before, charge);
        drop(shared);
        assert_eq!(mem::usage_now(), empty);
        let (owned, observed) = mem::accounting_comparison();
        assert_eq!(owned, observed);
    }
}
