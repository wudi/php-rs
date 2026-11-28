//! Opcodes and op arrays (`zend_vm_opcodes.h`, `zend_compile.h`).

#![forbid(unsafe_code)]

use std::rc::Rc;

use crate::constexpr::CExpr;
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
    pub ops: Vec<Op>,
    pub literals: Vec<Zval>,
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
    /// Monomorphic per-opcode runtime inline cache (`RUN_TIME_CACHE`).
    pub op_cache: Vec<std::cell::RefCell<OpCache>>,
    /// Flat 16-byte `#[repr(C)]` monomorphic property cache mirrored from `op_cache`
    /// so Tier-11 Hybrid JIT can load/store scalar properties with zero `RefCell` borrow.
    pub fast_prop_cache: Vec<std::cell::Cell<FastPropSlot>>,
    /// Set whenever any slot in `op_cache` becomes populated so shared preloaded
    /// `OpArray`s can clear stale request-scoped entries in O(1) when untouched.
    pub op_cache_dirty: std::cell::Cell<bool>,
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
    /// Zero-`RefCell` fast JIT dispatch hints (`JIT_NO_TIER1`).
    #[cfg(feature = "jit")]
    pub jit_flags: std::cell::Cell<u8>,
    /// Zero-`RefCell` Tier-11 Hybrid entry pointer (`0` = unprofiled, `1` = unsupported,
    /// `> 1` = `HybridEntryFn` valid for `hybrid_fast_gen`).
    #[cfg(feature = "jit")]
    pub hybrid_fast_fn: std::cell::Cell<usize>,
    /// `PROCESS_JIT` generation ID matching `hybrid_fast_fn` (`0` when unset/local).
    #[cfg(feature = "jit")]
    pub hybrid_fast_gen: std::cell::Cell<u64>,
    /// Pre-classified tiny pure body eligible for zero-frame execution inside `Vm::do_call`.
    pub fast_body: FastBody,
}

/// `OpArray::jit_flags` bit: this `OpArray` can never compile in Tier-1..10 unboxed JIT,
/// so `do_call` skips `try_jit_function` in a single byte load without borrowing `oa.jit`.
#[cfg(feature = "jit")]
pub const JIT_NO_TIER1: u8 = 1 << 0;

/// Compute initial compile-time `OpArray::jit_flags` (`JIT_NO_TIER1` when the body
/// contains opcodes or metadata Tier-1..10 `analyze_function` can never support).
#[cfg(feature = "jit")]
pub fn compute_static_jit_flags(
    ops: &[Op],
    try_catch: &[TryCatch],
    statics: &[StaticVarDecl],
    auto_globals: &[u32],
    is_generator: bool,
) -> u8 {
    if is_generator
        || !try_catch.is_empty()
        || !statics.is_empty()
        || !auto_globals.is_empty()
        || ops.is_empty()
        || ops.len() > 256
    {
        return JIT_NO_TIER1;
    }
    for op in ops {
        use Opcode::*;
        if matches!(
            op.code,
            New | DeclareClass
                | DeclareAnonClass
                | DeclareFunction
                | DeclareLambdaFunction
                | DeclareConst
                | IncludeOrEval
                | Yield
                | YieldFrom
                | Echo
                | Exit
                | Throw
                | InitStaticMethodCall
                | InitDynamicCall
                | InitUserCall
                | BindStatic
                | BindGlobal
                | AssignRef
                | MakeRef
                | UnsetDim
                | UnsetObj
                | SendUnpack
                | SendArray
                | BeginSilence
                | FetchStaticPropR
                | FetchStaticPropIs
                | FetchStaticPropFuncArg
                | AssignStaticProp
                | AssignStaticPropOp
                | Clone
        ) {
            return JIT_NO_TIER1;
        }
    }
    0
}

/// Flat 16-byte `#[repr(C)]` monomorphic property inline cache read directly by
/// Tier-11 Hybrid JIT machine code with zero `RefCell` borrow and zero C-ABI calls.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct FastPropSlot {
    /// Expected `ClassEntry::id` (`u32::MAX` = empty/unpopulated).
    pub ce_id: u32,
    /// Expected `Frame::scope` `ClassId` (`u32::MAX` = global/no class scope).
    pub scope_id: u32,
    /// Declared property slot index into `ZObject::props`.
    pub slot: u32,
    /// Bitmask of `ztag` values (`1 << ztag::*`) unconditionally accepted for direct
    /// scalar `AssignObj` (`0` = slow-path write).
    pub write_tag_mask: u32,
}

impl Default for FastPropSlot {
    #[inline(always)]
    fn default() -> Self {
        Self::EMPTY
    }
}

impl FastPropSlot {
    pub const EMPTY: Self = Self {
        ce_id: u32::MAX,
        scope_id: u32::MAX,
        slot: 0,
        write_tag_mask: 0,
    };
    /// Sentinel stored in `ce_id` on `InitNsFcallByName` opcodes once `op_init_fcall`
    /// resolves the unqualified namespaced call to a global builtin function.
    pub const NS_GLOBAL_BUILTIN: u32 = u32::MAX - 1;
}

/// Value source for a `FastBody` parameter or literal operand.
#[derive(Clone, Copy, Debug)]
pub enum FastSrc {
    Param(u8),
    Lit(u32),
}

/// Parameter default shape for `FastBody` prefix `Recv` / `RecvInit` ops.
#[derive(Clone, Copy, Debug)]
pub enum FastParam {
    Required,
    Lit(u32),
}

/// Pre-classified tiny pure user-function body eligible for zero-frame execution
/// directly inside `Vm::do_call` (zero `Frame` push/pop, zero `run_ops` / Hybrid JIT exit).
#[derive(Clone, Debug, Default)]
pub enum FastBody {
    #[default]
    None,
    /// `return <const>;` (or `return;` / `{}` when `lit` is `None`)
    ConstRet { lit: Option<u32> },
    /// `return $this;`
    ThisRet,
    /// `return $arg0;`
    ParamRet { param: FastParam },
    /// `return $this->prop;`
    PropGet { prop_op: usize },
    /// `return !$this->prop;`
    PropNot { prop_op: usize },
    /// `return $this->prop === <const>;` / `return $this->prop !== <const>;`
    PropCmpConst {
        prop_op: usize,
        lit: u32,
        invert: bool,
    },
    /// `return isset($this->prop);` / `return empty($this->prop);`
    PropIsSet { prop_op: usize, is_empty: bool },
    /// `return $this->prop[$key];`
    PropDimGet {
        prop_op: usize,
        key: FastSrc,
        is_mode: bool,
        params: smallvec::SmallVec<[FastParam; 2]>,
    },
    /// `return $this->prop[$key] ?? $default;`
    PropDimCoalesce {
        prop_op: usize,
        key: FastSrc,
        default: FastSrc,
        params: smallvec::SmallVec<[FastParam; 2]>,
    },
    /// `return isset($this->prop[$key]);` / `return empty($this->prop[$key]);`
    PropDimIsSet {
        prop_op: usize,
        key: FastSrc,
        is_empty: bool,
        params: smallvec::SmallVec<[FastParam; 2]>,
    },
    /// 1..=6 `$this->prop = $param | <const>;` assignments (setters, fluent setters, DTO ctors)
    PropAssigns {
        params: smallvec::SmallVec<[FastParam; 6]>,
        assigns: smallvec::SmallVec<[(usize, FastSrc); 6]>,
        ret_this: bool,
    },
}

impl FastBody {
    /// Classify an `OpArray`'s bytecode once at compile/instantiation time.
    pub fn detect(
        ops: &[Op],
        literals: &[Zval],
        try_catch: &[TryCatch],
        statics: &[StaticVarDecl],
        auto_globals: &[u32],
        is_generator: bool,
    ) -> Self {
        if is_generator
            || !try_catch.is_empty()
            || !statics.is_empty()
            || !auto_globals.is_empty()
            || ops.is_empty()
            || ops.len() > 24
        {
            return FastBody::None;
        }
        // Helper: check if `ops[pos..]` returns `val` (with optional `VerifyReturnType`).
        let matches_return = |pos: usize, val: Operand| -> bool {
            let Some(op) = ops.get(pos) else {
                return false;
            };
            if op.code == Opcode::Return && op.op1 == val {
                return true;
            }
            if op.code == Opcode::VerifyReturnType
                && op.op1 == val
                && let Operand::Tmp(vt) = op.result
                && let Some(ret) = ops.get(pos + 1)
                && ret.code == Opcode::Return
                && ret.op1 == Operand::Tmp(vt)
            {
                return true;
            }
            false
        };

        // 1. Scan prefix `Recv` / `RecvInit` opcodes.
        let mut params = smallvec::SmallVec::<[FastParam; 6]>::new();
        let mut p = 0usize;
        while p < ops.len() {
            let op = &ops[p];
            match op.code {
                Opcode::Recv => {
                    let expected = params.len() as u32;
                    if let Operand::Const(li) = op.op1
                        && matches!(literals.get(li as usize), Some(Zval::Long(n)) if *n == (expected as i64 + 1))
                        && op.result == Operand::Cv(expected)
                        && params.len() < 6
                    {
                        params.push(FastParam::Required);
                        p += 1;
                    } else {
                        return FastBody::None;
                    }
                }
                Opcode::RecvInit => {
                    let expected = params.len() as u32;
                    if let Operand::Const(li) = op.op1
                        && matches!(literals.get(li as usize), Some(Zval::Long(n)) if *n == (expected as i64 + 1))
                        && let Operand::Const(def_lit) = op.op2
                        && op.result == Operand::Cv(expected)
                        && params.len() < 6
                    {
                        params.push(FastParam::Lit(def_lit));
                        p += 1;
                    } else {
                        return FastBody::None;
                    }
                }
                Opcode::RecvVariadic => return FastBody::None,
                _ => break,
            }
        }
        if p >= ops.len() {
            return FastBody::None;
        }

        let to_src = |o: Operand, nparams: usize| -> Option<FastSrc> {
            match o {
                Operand::Cv(ci) if (ci as usize) < nparams => Some(FastSrc::Param(ci as u8)),
                Operand::Const(li) => Some(FastSrc::Lit(li)),
                _ => None,
            }
        };

        // 2. Zero-parameter patterns.
        if params.is_empty() {
            let op0 = &ops[p];
            // 2a. `return <const>;` or empty `return;`
            if op0.code == Opcode::Return {
                return match op0.op1 {
                    Operand::Const(li) => FastBody::ConstRet { lit: Some(li) },
                    Operand::Unused => FastBody::ConstRet { lit: None },
                    _ => FastBody::None,
                };
            }
            if op0.code == Opcode::VerifyReturnType
                && let Operand::Const(li) = op0.op1
                && let Operand::Tmp(vt) = op0.result
                && ops
                    .get(p + 1)
                    .is_some_and(|r| r.code == Opcode::Return && r.op1 == Operand::Tmp(vt))
            {
                return FastBody::ConstRet { lit: Some(li) };
            }
            // 2b. `return $this;`
            if op0.code == Opcode::FetchThis
                && let Operand::Tmp(t) = op0.result
                && matches_return(p + 1, Operand::Tmp(t))
            {
                return FastBody::ThisRet;
            }
            // 2c. `return isset($this->p);` / `return empty($this->p);`
            if op0.code == Opcode::IssetIsEmptyPropObj
                && op0.op1 == Operand::Unused
                && matches!(op0.op2, Operand::Const(_))
                && let Operand::Tmp(t) = op0.result
            {
                let mut cur = p + 1;
                let mut cur_t = t;
                if let Some(qm) = ops.get(cur)
                    && qm.code == Opcode::QmAssign
                    && qm.op1 == Operand::Tmp(cur_t)
                    && let Operand::Tmp(nt) = qm.result
                {
                    cur += 1;
                    cur_t = nt;
                }
                if matches_return(cur, Operand::Tmp(cur_t)) {
                    return FastBody::PropIsSet {
                        prop_op: p,
                        is_empty: (op0.ext & 1) != 0,
                    };
                }
            }
            // 2d. `$this->p` getters / predicates
            if op0.code == Opcode::FetchObjR
                && op0.op1 == Operand::Unused
                && matches!(op0.op2, Operand::Const(_))
                && let Operand::Tmp(t0) = op0.result
            {
                if matches_return(p + 1, Operand::Tmp(t0)) {
                    return FastBody::PropGet { prop_op: p };
                }
                if let Some(op1) = ops.get(p + 1) {
                    if op1.code == Opcode::BoolNot
                        && op1.op1 == Operand::Tmp(t0)
                        && let Operand::Tmp(t1) = op1.result
                        && matches_return(p + 2, Operand::Tmp(t1))
                    {
                        return FastBody::PropNot { prop_op: p };
                    }
                    if matches!(op1.code, Opcode::IsIdentical | Opcode::IsNotIdentical)
                        && let Operand::Tmp(t1) = op1.result
                        && matches_return(p + 2, Operand::Tmp(t1))
                    {
                        let lit = if op1.op1 == Operand::Tmp(t0)
                            && let Operand::Const(li) = op1.op2
                        {
                            Some(li)
                        } else if op1.op2 == Operand::Tmp(t0)
                            && let Operand::Const(li) = op1.op1
                        {
                            Some(li)
                        } else {
                            None
                        };
                        if let Some(li) = lit {
                            return FastBody::PropCmpConst {
                                prop_op: p,
                                lit: li,
                                invert: op1.code == Opcode::IsNotIdentical,
                            };
                        }
                    }
                }
            }
        }

        // 3. Single-parameter passthrough `return $arg0;`.
        if params.len() == 1 && matches_return(p, Operand::Cv(0)) {
            return FastBody::ParamRet { param: params[0] };
        }

        // 4. `$this->prop[$key]` read / coalesce / isset (0..=2 params).
        if params.len() <= 2
            && ops[p].code == Opcode::FetchObjR
            && ops[p].op1 == Operand::Unused
            && matches!(ops[p].op2, Operand::Const(_))
            && let Operand::Tmp(t0) = ops[p].result
            && let Some(op1) = ops.get(p + 1)
        {
            if matches!(op1.code, Opcode::FetchDimR | Opcode::FetchDimIs)
                && op1.op1 == Operand::Tmp(t0)
                && let Some(key) = to_src(op1.op2, params.len())
                && let Operand::Tmp(t1) = op1.result
            {
                let mut sp = smallvec::SmallVec::<[FastParam; 2]>::new();
                sp.extend_from_slice(&params);
                if matches_return(p + 2, Operand::Tmp(t1)) {
                    return FastBody::PropDimGet {
                        prop_op: p,
                        key,
                        is_mode: op1.code == Opcode::FetchDimIs,
                        params: sp,
                    };
                }
                if op1.code == Opcode::FetchDimIs
                    && let Some(op2) = ops.get(p + 2)
                    && op2.code == Opcode::Coalesce
                    && op2.op1 == Operand::Tmp(t1)
                    && let Operand::Tmp(t2) = op2.result
                    && op2.jmp as usize == p + 4
                    && let Some(op3) = ops.get(p + 3)
                    && op3.code == Opcode::QmAssign
                    && op3.result == Operand::Tmp(t2)
                    && let Some(default) = to_src(op3.op1, params.len())
                    && matches_return(p + 4, Operand::Tmp(t2))
                {
                    return FastBody::PropDimCoalesce {
                        prop_op: p,
                        key,
                        default,
                        params: sp,
                    };
                }
            }
            if op1.code == Opcode::IssetIsEmptyDimObj
                && op1.op1 == Operand::Tmp(t0)
                && let Some(key) = to_src(op1.op2, params.len())
                && let Operand::Tmp(t1) = op1.result
            {
                let mut cur = p + 2;
                let mut cur_t = t1;
                if let Some(qm) = ops.get(cur)
                    && qm.code == Opcode::QmAssign
                    && qm.op1 == Operand::Tmp(cur_t)
                    && let Operand::Tmp(nt) = qm.result
                {
                    cur += 1;
                    cur_t = nt;
                }
                if matches_return(cur, Operand::Tmp(cur_t)) {
                    let mut sp = smallvec::SmallVec::<[FastParam; 2]>::new();
                    sp.extend_from_slice(&params);
                    return FastBody::PropDimIsSet {
                        prop_op: p,
                        key,
                        is_empty: (op1.ext & 1) != 0,
                        params: sp,
                    };
                }
            }
        }

        // 5. 1..=6 `$this->prop = $param | <const>;` (setters, fluent setters, pure DTO constructors).
        let mut assigns = smallvec::SmallVec::<[(usize, FastSrc); 6]>::new();
        let mut cur = p;
        while cur + 1 < ops.len() && assigns.len() < 6 {
            let ao = &ops[cur];
            let od = &ops[cur + 1];
            if ao.code == Opcode::AssignObj
                && ao.ext == 0
                && ao.op1 == Operand::Unused
                && matches!(ao.op2, Operand::Const(_))
                && ao.result == Operand::Unused
                && od.code == Opcode::OpData
                && let Some(src) = to_src(od.op1, params.len())
            {
                assigns.push((cur, src));
                cur += 2;
            } else {
                break;
            }
        }
        if !assigns.is_empty() && cur < ops.len() {
            let tail = &ops[cur];
            let void_ret = tail.code == Opcode::Return
                && match tail.op1 {
                    Operand::Unused => true,
                    Operand::Const(li) => matches!(literals.get(li as usize), Some(Zval::Null)),
                    _ => false,
                };
            if void_ret {
                return FastBody::PropAssigns {
                    params,
                    assigns,
                    ret_this: false,
                };
            }
            if tail.code == Opcode::FetchThis
                && let Operand::Tmp(t) = tail.result
                && matches_return(cur + 1, Operand::Tmp(t))
            {
                return FastBody::PropAssigns {
                    params,
                    assigns,
                    ret_this: true,
                };
            }
        }

        FastBody::None
    }
}

/// Monomorphic per-opcode runtime inline cache (`RUN_TIME_CACHE`), cleared
/// between requests on preloaded `OpArray`s via `clear_fn_cache_if_dirty`.
#[derive(Default)]
pub enum OpCache {
    #[default]
    Empty,
    /// `InitFcallByName` / `InitNsFcallByName`
    Func(Rc<crate::func::Func>),
    /// `InitMethodCall` with a literal method name on a plain user class
    Method {
        ce_id: crate::class::ClassId,
        scope_id: Option<crate::class::ClassId>,
        func: Rc<crate::func::Func>,
        wants_this: bool,
    },
    /// `InitStaticMethodCall` with a literal method name (non-trait, non-`__construct`)
    StaticMethod {
        ce_id: crate::class::ClassId,
        scope_id: Option<crate::class::ClassId>,
        ce: Rc<crate::class::ClassEntry>,
        func: Rc<crate::func::Func>,
    },
    /// `New` with a literal class name
    Class(Rc<crate::class::ClassEntry>),
    /// `FetchObjR` / `FetchObjIs` / `FetchObjFuncArg` / `AssignObj` / `IssetIsEmptyPropObj`
    /// with a literal property name on a plain user class
    Prop {
        ce_id: crate::class::ClassId,
        scope_id: Option<crate::class::ClassId>,
        slot: usize,
        info: Rc<crate::class::PropInfo>,
        write_ok: bool,
    },
    /// `FetchClassConstant` with `self`/`parent`/`static` class and literal const name
    ClassConst {
        ce_id: crate::class::ClassId,
        scope_id: Option<crate::class::ClassId>,
        c: Rc<crate::class::ClassConst>,
    },
    /// `FetchClassConstant` where both class and constant are literals
    StaticClassConst {
        scope_id: Option<crate::class::ClassId>,
        c: Rc<crate::class::ClassConst>,
    },
    /// `FetchConstant` for immutable scalar global constants (`Null | Bool | Long | Double`)
    Const(Zval),
}

impl std::fmt::Debug for OpCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            OpCache::Empty => write!(f, "Empty"),
            OpCache::Func(func) => write!(f, "Func({})", func.name.to_string_lossy()),
            OpCache::Method { ce_id, .. } => write!(f, "Method(ce={ce_id})"),
            OpCache::StaticMethod { ce_id, .. } => write!(f, "StaticMethod(ce={ce_id})"),
            OpCache::Class(ce) => write!(f, "Class({})", ce.name.to_string_lossy()),
            OpCache::Prop { ce_id, slot, .. } => write!(f, "Prop(ce={ce_id}, slot={slot})"),
            OpCache::ClassConst { ce_id, .. } => write!(f, "ClassConst(ce={ce_id})"),
            OpCache::StaticClassConst { .. } => write!(f, "StaticClassConst"),
            OpCache::Const(_) => write!(f, "Const"),
        }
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
        match &*self.op_cache[i].borrow() {
            OpCache::Func(f) => Some(f.clone()),
            _ => None,
        }
    }

    /// Store an entry in `op_cache[i]` and mark the op array dirty for preload reset.
    #[inline]
    pub fn set_op_cache(&self, i: usize, entry: OpCache) {
        if let OpCache::Prop {
            ce_id,
            scope_id,
            slot,
            info,
            write_ok,
        } = &entry
            && let Some(fp) = self.fast_prop_cache.get(i)
        {
            let write_tag_mask = if *write_ok {
                match info.ty.as_ref() {
                    None => {
                        (1u32 << crate::zval::ztag::NULL)
                            | (1u32 << crate::zval::ztag::BOOL)
                            | (1u32 << crate::zval::ztag::LONG)
                            | (1u32 << crate::zval::ztag::DOUBLE)
                            | (1u32 << crate::zval::ztag::STR)
                    }
                    Some(t) => {
                        let mut m = 0u32;
                        let tm = t.mask;
                        if tm & (crate::types::mask::NULL | crate::types::mask::MIXED) != 0 {
                            m |= 1u32 << crate::zval::ztag::NULL;
                        }
                        if (tm & crate::types::mask::BOOL) == crate::types::mask::BOOL
                            || tm & crate::types::mask::MIXED != 0
                        {
                            m |= 1u32 << crate::zval::ztag::BOOL;
                        }
                        if tm & (crate::types::mask::LONG | crate::types::mask::MIXED) != 0 {
                            m |= 1u32 << crate::zval::ztag::LONG;
                        }
                        if tm & (crate::types::mask::DOUBLE | crate::types::mask::MIXED) != 0 {
                            m |= 1u32 << crate::zval::ztag::DOUBLE;
                        }
                        if tm & (crate::types::mask::STRING | crate::types::mask::MIXED) != 0 {
                            m |= 1u32 << crate::zval::ztag::STR;
                        }
                        m
                    }
                }
            } else {
                0
            };
            fp.set(FastPropSlot {
                ce_id: *ce_id,
                scope_id: scope_id.unwrap_or(u32::MAX),
                slot: *slot as u32,
                write_tag_mask,
            });
        } else if let OpCache::Func(f) = &entry
            && matches!(f.body, crate::func::FuncBody::Builtin(_))
            && !f.name.as_bytes().contains(&b'\\')
            && let Some(fp) = self.fast_prop_cache.get(i)
        {
            fp.set(FastPropSlot {
                ce_id: FastPropSlot::NS_GLOBAL_BUILTIN,
                scope_id: u32::MAX,
                slot: 0,
                write_tag_mask: 0,
            });
        }
        *self.op_cache[i].borrow_mut() = entry;
        self.op_cache_dirty.set(true);
    }

    /// Clear any cached runtime entries if this `OpArray` was executed since
    /// the last request boundary. Used by Super Preload hydration so shared
    /// `Rc<OpArray>`s never leak a previous request's `Rc<Func>`/`Rc<ClassEntry>`.
    #[inline]
    pub fn clear_fn_cache_if_dirty(&self) {
        if self.op_cache_dirty.replace(false) {
            for slot in &self.op_cache {
                let old = slot.replace(OpCache::Empty);
                drop(old);
            }
            for fp in &self.fast_prop_cache {
                fp.set(FastPropSlot::EMPTY);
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
