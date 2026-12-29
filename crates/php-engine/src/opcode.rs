//! Opcodes and op arrays (`vm_opcodes.h`, `compile.h`).

#![forbid(unsafe_code)]

use std::cell::{Cell, OnceCell};
use std::rc::Rc;

use crate::case_dispatch::CaseDispatch;
use crate::class::ClassId;
use crate::constexpr::CExpr;
use crate::func::{FuncRef, WeakFuncRef};
use crate::heap_allocation::{FixedHeader, legacy_rc_request_without_metadata};
use crate::owned_vec::OwnedVec;
use crate::zval::{ZStr, Zval};
use std::sync::OnceLock;

/// Return emitted when control reaches the end of a function body.
pub(crate) const IMPLICIT_RETURN: u32 = 1;

/// `InitMethodCall` ext flag for a literal name that needs no ASCII folding.
pub(crate) const METHOD_NAME_LOWERCASE: u32 = 1 << 31;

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
    /// Internal superinstruction for integer bitwise-and followed by FetchDimR.
    FusedBitAndFetchDim,
    /// Internal superinstruction for integer bitwise-and, FetchDimR, Add and Assign.
    FusedBitAndFetchDimAdd,
    /// Internal superinstruction for array FeFetchR, Add, Assign and backedge.
    FusedFeFetchAdd,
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
    /// ext = 1: the source is a call (`RETURNS_FUNCTION`), so a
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
    /// `match` strict comparison. A nonzero jmp is the miss edge for a
    /// CV subject at the start of a folded integer/string chain.
    CaseStrict,
    MatchError,

    // arrays
    /// op1 = first value (or Unused), op2 = key; ext bit0 = by-ref,
    /// remaining bits = initial table size hint (zero for the minimum).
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
    /// op1 = object, op2 = name, ext = 1-based cache slot plus METHOD_NAME_LOWERCASE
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
    /// op1 = key, op2 = array -> result = bool
    ArrayKeyExists,
}

// Keep the dispatch byte at the start of each instruction.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[repr(C)]
pub struct Op {
    pub code: Opcode,
    pub op1: Operand,
    pub op2: Operand,
    pub result: Operand,
    pub ext: u32,
    /// Control-flow target or opcode-specific runtime metadata.
    pub jmp: u32,
    pub line: u32,
}

/// An eligible predicate is followed by a branch reading its boolean TMP.
/// Both instructions remain intact for precise fallback.
pub(crate) const FUSE_NEXT_BRANCH: u32 = 1 << 31;
/// Compound writes handled by the integer result-producing path.
pub(crate) const INTEGER_PROPERTY_UPDATE: u32 = 1 << 31;
/// Mark a literal property read followed by an integer reduction.
pub(crate) const FUSE_PROPERTY_REDUCTION: u32 = 1 << 30;
/// Mark a count followed by an integer accumulator update.
pub(crate) const FUSE_COUNT_ADD: u32 = 1 << 29;
/// Mark an integer accumulator update fused with its loop increment and test.
pub(crate) const FUSE_INTEGER_LOOP: u32 = 1 << 28;
pub(crate) const FUSE_INTEGER_ACCUM_LOOP: u32 = 1 << 27;
/// Mark a pure scalar expression feeding a unary numeric user call.
pub(crate) const FUSE_PURE_NUMERIC_CALL: u32 = 1 << 26;

/// Resolve both successors of a boolean used by a forward conditional.
/// A short-circuit jump reaches that conditional only on its taken arm.
fn boolean_targets(ops: &[Op], index: usize, result: Operand) -> Option<(u32, u32)> {
    let branch = ops.get(index)?;
    if !matches!(result, Operand::Tmp(_)) || branch.op1 != result || branch.jmp as usize <= index {
        return None;
    }
    let fallthrough = index as u32 + 1;
    match branch.code {
        Opcode::JmpZ => Some((branch.jmp, fallthrough)),
        Opcode::JmpNz => Some((fallthrough, branch.jmp)),
        _ => None,
    }
}

fn mark_adjacent_branches(ops: &mut [Op]) {
    for ip in 0..ops.len().saturating_sub(1) {
        let op = &ops[ip];
        match op.code {
            Opcode::PreInc | Opcode::PostInc | Opcode::PreDec | Opcode::PostDec => {
                // The counter is on the right for a descending loop. Keep
                // the bound and result in the comparison so remapped slots
                // and jumps straight to the condition use the same operands.
                let mut target = None;
                if op.result.is_unused()
                    && matches!(op.op1, Operand::Cv(_))
                    && let Some(branch) = ops.get(ip + 2)
                    && branch.code == Opcode::JmpNz
                    && branch.jmp as usize <= ip
                {
                    let cmp = &ops[ip + 1];
                    let (counter, bound) = match op.code {
                        Opcode::PreInc | Opcode::PostInc => (cmp.op1, cmp.op2),
                        _ => (cmp.op2, cmp.op1),
                    };
                    if matches!(cmp.code, Opcode::IsSmaller | Opcode::IsSmallerOrEqual)
                        && matches!(cmp.ext, 0 | FUSE_NEXT_BRANCH)
                        && matches!(cmp.result, Operand::Tmp(_))
                        && cmp.result == branch.op1
                        && counter == op.op1
                        && matches!(bound, Operand::Const(_) | Operand::Cv(_))
                    {
                        target = Some(branch.jmp);
                    }
                }
                ops[ip].ext = if target.is_some() {
                    FUSE_NEXT_BRANCH
                } else {
                    0
                };
                ops[ip].jmp = target.unwrap_or_default();
                continue;
            }
            Opcode::Bool | Opcode::BoolNot => {
                // ext and jmp are otherwise unused. Index by the input
                // truth value, including the inversion for BOOL_NOT.
                let (no, yes) = boolean_targets(ops, ip + 1, op.result).unwrap_or_default();
                let invert = op.code == Opcode::BoolNot;
                ops[ip].ext = if invert { yes } else { no };
                ops[ip].jmp = if invert { no } else { yes };
                continue;
            }
            Opcode::JmpZEx | Opcode::JmpNzEx => {
                // Keep the original jump for ordinary dispatch and reentry.
                let target = op.jmp as usize;
                ops[ip].ext = if target > ip {
                    boolean_targets(ops, target, op.result).map_or(0, |(no, yes)| {
                        if op.code == Opcode::JmpZEx { no } else { yes }
                    })
                } else {
                    0
                };
                continue;
            }
            _ => {}
        }
        let branch = &ops[ip + 1];
        if op.is_branch_predicate()
            && matches!(op.ext, 0 | FUSE_NEXT_BRANCH)
            && matches!(op.result, Operand::Tmp(_))
            && matches!(branch.code, Opcode::JmpZ | Opcode::JmpNz)
            && branch.op1 == op.result
        {
            ops[ip].ext = FUSE_NEXT_BRANCH;
        }
    }
}

fn mark_fused_integer_loops(ops: &mut [Op]) {
    for ip in 0..ops.len().saturating_sub(4) {
        let add = &ops[ip];
        let assign = &ops[ip + 1];
        let increment = &ops[ip + 2];
        let compare = &ops[ip + 3];
        let branch = &ops[ip + 4];
        if add.code == Opcode::Add
            && add.ext == 0
            && matches!(add.op1, Operand::Cv(_))
            && matches!(add.op2, Operand::Cv(_) | Operand::Const(_))
            && matches!(add.result, Operand::Tmp(_))
            && assign.code == Opcode::Assign
            && assign.op1 == add.op1
            && assign.op2 == add.result
            && assign.result.is_unused()
            && increment.code == Opcode::PostInc
            && increment.result.is_unused()
            && increment.ext == FUSE_NEXT_BRANCH
            && matches!(increment.op1, Operand::Cv(_))
            && increment.op1 != add.op1
            && compare.code == Opcode::IsSmaller
            && compare.op1 == increment.op1
            && matches!(compare.op2, Operand::Cv(_) | Operand::Const(_))
            && matches!(compare.result, Operand::Tmp(_))
            && compare.result != add.result
            && branch.code == Opcode::JmpNz
            && branch.op1 == compare.result
            && branch.jmp as usize == ip
        {
            ops[ip].ext = FUSE_INTEGER_LOOP;
        } else if add.code == Opcode::Add
            && add.ext == 0
            && let Operand::Cv(counter) = increment.op1
            && add.op1 == Operand::Cv(counter)
            && matches!(add.op2, Operand::Cv(_) | Operand::Const(_))
            && matches!(add.result, Operand::Tmp(_))
            && assign.code == Opcode::AssignOp
            && assign.op1 != Operand::Cv(counter)
            && matches!(assign.op1, Operand::Cv(_))
            && assign.op2 == add.result
            && assign.result.is_unused()
            && assign.ext == Opcode::Add as u32
            && increment.code == Opcode::PostInc
            && increment.result.is_unused()
            && increment.ext == FUSE_NEXT_BRANCH
            && compare.code == Opcode::IsSmaller
            && compare.op1 == increment.op1
            && matches!(compare.op2, Operand::Cv(_) | Operand::Const(_))
            && matches!(compare.result, Operand::Tmp(_))
            && compare.result != add.result
            && branch.code == Opcode::JmpNz
            && branch.op1 == compare.result
            && branch.jmp as usize == ip
        {
            ops[ip].ext = FUSE_INTEGER_ACCUM_LOOP;
        }
    }
}

fn mark_fused_bitand_dimensions(ops: &mut [Op]) {
    for ip in 0..ops.len().saturating_sub(1) {
        if ip + 3 < ops.len() {
            let fetch = ops[ip + 1].clone();
            let add = ops[ip + 2].clone();
            let assign = ops[ip + 3].clone();
            let previous = &mut ops[ip];
            if previous.code == Opcode::BwAnd
                && fetch.code == Opcode::FetchDimR
                && matches!(fetch.ext, 0 | 1)
                && fetch.op2 == previous.result
                && matches!(previous.result, Operand::Tmp(_))
                && matches!(fetch.result, Operand::Tmp(_))
                && matches!(fetch.op1, Operand::Cv(_) | Operand::Const(_))
                && add.code == Opcode::Add
                && add.op2 == fetch.result
                && matches!(add.op1, Operand::Cv(_))
                && matches!(add.result, Operand::Tmp(_))
                && assign.code == Opcode::Assign
                && assign.op1 == add.op1
                && assign.op2 == add.result
                && assign.result.is_unused()
            {
                previous.code = Opcode::FusedBitAndFetchDimAdd;
                continue;
            }
        }
        let fetch = ops[ip + 1].clone();
        let previous = &mut ops[ip];
        if previous.code == Opcode::BwAnd
            && fetch.code == Opcode::FetchDimR
            && matches!(fetch.ext, 0 | 1)
            && fetch.op2 == previous.result
            && matches!(previous.result, Operand::Tmp(_))
            && matches!(fetch.result, Operand::Tmp(_))
            && matches!(fetch.op1, Operand::Cv(_) | Operand::Const(_))
        {
            previous.code = Opcode::FusedBitAndFetchDim;
        }
    }
}

fn mark_fused_foreach_reductions(ops: &mut [Op]) {
    for ip in 0..ops.len().saturating_sub(3) {
        let fetch = ops[ip].clone();
        let add = ops[ip + 1].clone();
        let assign = ops[ip + 2].clone();
        let jump = ops[ip + 3].clone();
        let Operand::Cv(value) = fetch.op2 else {
            continue;
        };
        if fetch.code == Opcode::FeFetchR
            && fetch.result.is_unused()
            && matches!(fetch.op1, Operand::Tmp(_))
            && add.code == Opcode::Add
            && add.op1 != fetch.op2
            && add.op2 == fetch.op2
            && matches!(add.op1, Operand::Cv(_))
            && matches!(add.result, Operand::Tmp(_))
            && assign.code == Opcode::Assign
            && assign.op1 == add.op1
            && assign.op2 == add.result
            && assign.result.is_unused()
            && jump.code == Opcode::Jmp
            && jump.jmp as usize == ip
            && let Operand::Cv(acc) = add.op1
            && acc != value
        {
            ops[ip].code = Opcode::FusedFeFetchAdd;
        }
    }
}

fn mark_fused_property_reductions(ops: &mut [Op]) {
    for ip in 0..ops.len().saturating_sub(2) {
        let fetch = ops[ip].clone();
        let add = ops[ip + 1].clone();
        let assign = ops[ip + 2].clone();
        if fetch.code == Opcode::FetchObjR
            && fetch.ext != 0
            && matches!(fetch.result, Operand::Tmp(_))
            && add.code == Opcode::Add
            && add.op2 == fetch.result
            && matches!(add.op1, Operand::Cv(_))
            && matches!(add.result, Operand::Tmp(_))
            && assign.code == Opcode::Assign
            && assign.op1 == add.op1
            && assign.op2 == add.result
            && assign.result.is_unused()
        {
            ops[ip].jmp = FUSE_PROPERTY_REDUCTION;
        }
    }
}

fn mark_fused_count_add(ops: &mut [Op]) {
    for ip in 0..ops.len().saturating_sub(2) {
        let count = &ops[ip];
        let add = &ops[ip + 1];
        let assign = &ops[ip + 2];
        if count.code == Opcode::Count
            && matches!(count.op1, Operand::Cv(_))
            && matches!(count.result, Operand::Tmp(_))
            && add.code == Opcode::Add
            && matches!(add.op1, Operand::Cv(_))
            && add.op2 == count.result
            && matches!(add.result, Operand::Tmp(_))
            && assign.code == Opcode::Assign
            && assign.op1 == add.op1
            && assign.op2 == add.result
            && assign.result.is_unused()
        {
            ops[ip].jmp = FUSE_COUNT_ADD;
        }
    }
}

fn mark_adjacent_property_consumers(ops: &mut [Op]) {
    for ip in 0..ops.len().saturating_sub(1) {
        let read = &ops[ip];
        if read.code == Opcode::AssignObj && read.jmp != 0 {
            // OP_DATA has no jump target. Mark a following cacheable write
            // to the same receiver without changing either site's cache index.
            let adjacent = matches!(&ops[ip + 1..], [data, next, rhs, ..]
                if data.code == Opcode::OpData
                    && next.code == Opcode::AssignObj
                    && next.jmp != 0
                    && next.op1 == read.op1
                    && rhs.code == Opcode::OpData
                    && matches!(rhs.op1, Operand::Cv(_) | Operand::Const(_)));
            ops[ip + 1].jmp = u32::from(adjacent);
            continue;
        }
        if !matches!(read.code, Opcode::FetchObjR | Opcode::FetchObjIs) || read.ext == 0 {
            continue;
        }
        let consumer = &ops[ip + 1];
        let fuse = matches!(read.result, Operand::Tmp(_))
            && match consumer.code {
                Opcode::Strlen | Opcode::Count => consumer.op1 == read.result,
                Opcode::ArrayKeyExists => {
                    consumer.op2 == read.result
                        && matches!(consumer.op1, Operand::Cv(_) | Operand::Const(_))
                }
                Opcode::IssetIsEmptyDimObj => {
                    consumer.op1 == read.result
                        && matches!(consumer.op2, Operand::Cv(_) | Operand::Const(_))
                }
                Opcode::IsIdentical | Opcode::IsNotIdentical => {
                    (consumer.op1 == read.result) ^ (consumer.op2 == read.result)
                }
                _ => false,
            };
        ops[ip].jmp = u32::from(fuse);
    }
}

/// Also bounds the per-function mask used when binding reference arguments.
pub(crate) const MAX_ADJACENT_ARGS: u32 = 8;

/// Bound per-site scanning and generated argument copies. The call opcode
/// follows the last send. Stop before any operand that may require evaluation.
pub(crate) fn adjacent_call_end(ops: &[Op], ip: usize) -> Option<usize> {
    positional_call_end::<false>(ops, ip)
}

// A dynamic callback can receive the calling object as an argument. Keep
// FETCH_THIS out of the direct frame path, which only accepts CVs and literals.
fn positional_call_end<const ALLOW_THIS: bool>(ops: &[Op], ip: usize) -> Option<usize> {
    let mut pos = ip + 1;
    for arg in 1..=MAX_ADJACENT_ARGS {
        let mut op = ops.get(pos)?;
        if op.code == Opcode::DoFcall {
            return Some(pos);
        }
        if ALLOW_THIS && op.code == Opcode::FetchThis && matches!(op.result, Operand::Tmp(_)) {
            let tmp = op.result;
            pos += 1;
            op = ops.get(pos)?;
            if op.code != Opcode::SendVarEx
                || op.op1 != tmp
                || op.ext != (crate::compile::expr::SEND_THIS | arg)
            {
                return None;
            }
        } else if !matches!(op.code, Opcode::SendVal | Opcode::SendVarEx)
            || !matches!(op.op1, Operand::Cv(_) | Operand::Const(_))
            || op.ext & crate::compile::expr::SEND_FROM_CALL != 0
            || op.ext & crate::compile::expr::SEND_ARGS != arg
        {
            return None;
        }
        if !op.op2.is_unused() {
            return None;
        }
        pos += 1;
    }
    (ops.get(pos)?.code == Opcode::DoFcall).then_some(pos)
}

/// A positional builtin call can also read a literal property of a local
/// or $this. Keep this span separate from jmp, where each argument must
/// be exactly one instruction. The runtime still checks the resolved callee.
fn property_call_span(ops: &[Op]) -> Option<u32> {
    let mut pos = 1;
    let mut property = false;
    for arg in 1..=5 {
        let op = ops.get(pos)?;
        let send = if op.code == Opcode::PathBegin {
            let field = ops.get(pos + 1)?;
            let send = ops.get(pos + 2)?;
            if !matches!(
                (op.ext, op.op1),
                (path_base::THIS, Operand::Unused) | (path_base::VAR, Operand::Cv(_))
            ) || field.code != Opcode::PathObj
                || field.jmp == 0
                || send.code != Opcode::SendVarEx
                || send.op1 != Operand::Path
            {
                return None;
            }
            property = true;
            pos += 2;
            send
        } else if matches!(op.code, Opcode::SendVal | Opcode::SendVarEx)
            && matches!(op.op1, Operand::Cv(_) | Operand::Const(_))
        {
            op
        } else {
            return None;
        };
        if !send.op2.is_unused() || send.ext & !crate::compile::expr::SEND_VAL_EX != arg {
            return None;
        }
        pos += 1;
        if ops.get(pos)?.code == Opcode::DoFcall {
            return property.then_some(pos as u32);
        }
    }
    None
}

/// Mark only single-byte splits read at literal integer index zero. The
/// runtime must still confirm both callees through the request's caches.
fn split_first_span(ops: &[Op], literals: &[Zval]) -> Option<u32> {
    let (inner, dim, span) = match ops {
        [init, _, _, call, fetch, ..]
            if init.jmp == 3 && fetch.code == Opcode::FetchDimR && fetch.op1 == call.result =>
        {
            (0, fetch, 4)
        }
        [init, inner, _, _, call, begin, dim, send, outer, ..]
            if init.jmp == 0
                && matches!(
                    inner.code,
                    Opcode::InitFcallByName | Opcode::InitNsFcallByName
                )
                && adjacent_call_end(ops, 1) == Some(4)
                && begin.code == Opcode::PathBegin
                && begin.ext == path_base::VAR
                && begin.op1 == call.result
                && dim.code == Opcode::PathDim
                && dim.op1 == Operand::Path
                && send.code == Opcode::SendVarEx
                && send.op1 == Operand::Path
                && send.op2.is_unused()
                && send.ext == 1
                && outer.code == Opcode::DoFcall =>
        {
            (1, dim, 8)
        }
        _ => return None,
    };
    let call = &ops[inner + 3];
    let last = &ops[span];
    let (Operand::Const(sep), Operand::Cv(_), Operand::Const(index)) =
        (ops[inner + 1].op1, ops[inner + 2].op1, dim.op2)
    else {
        return None;
    };
    (matches!(literals.get(index as usize), Some(Zval::Long(0)))
        && matches!(literals.get(sep as usize), Some(Zval::Str(s)) if s.len() == 1)
        && matches!(call.result, Operand::Tmp(_))
        && matches!(last.result, Operand::Tmp(_))
        && (call.ext | last.ext) & crate::compile::stmt::RESULT_UNUSED == 0)
        .then_some(span as u32)
}

/// A single scalar arithmetic expression can feed a unary numeric leaf call.
/// Runtime guards keep non-integer conversions on the original opcode path.
fn pure_numeric_call(ops: &[Op]) -> bool {
    let [init, expr, send, call, ..] = ops else {
        return false;
    };
    matches!(
        init.code,
        Opcode::InitFcallByName | Opcode::InitNsFcallByName
    ) && matches!(init.op2, Operand::Const(_))
        && matches!(
            expr.code,
            Opcode::Add | Opcode::Sub | Opcode::Mul | Opcode::BwAnd
        )
        && matches!(expr.op1, Operand::Cv(_) | Operand::Const(_))
        && matches!(expr.op2, Operand::Cv(_) | Operand::Const(_))
        && matches!(expr.result, Operand::Tmp(_))
        && send.code == Opcode::SendVal
        && send.op1 == expr.result
        && send.op2.is_unused()
        && send.ext & crate::compile::expr::SEND_FROM_CALL == 0
        && (send.ext & crate::compile::expr::SEND_ARGS) == 1
        && call.code == Opcode::DoFcall
        && call.result != expr.result
}

/// Keep the original instructions so the VM can resume at any send/call
/// boundary.
fn mark_adjacent_calls(ops: &mut [Op], literals: &[Zval]) {
    for ip in 0..ops.len() {
        if ops[ip].jmp != 0
            && (ops[ip].code == Opcode::InitStaticMethodCall
                || (ops[ip].code == Opcode::New && matches!(ops[ip].op1, Operand::Const(_))))
        {
            // Static calls use jmp for the method cache slot and NEW uses it
            // for the end of the live range. Preserve the class fetch flags.
            let len = adjacent_call_end(ops, ip).map_or(0, |end| (end - ip) as u32);
            ops[ip].ext = (ops[ip].ext & !CLASS_CALL_SPAN) | (len << CLASS_CALL_SHIFT);
        } else if matches!(
            ops[ip].code,
            Opcode::InitFcallByName
                | Opcode::InitNsFcallByName
                | Opcode::InitMethodCall
                | Opcode::InitDynamicCall
        ) {
            ops[ip].jmp = adjacent_call_end(ops, ip).map_or(0, |end| (end - ip) as u32);
            if ops[ip].code == Opcode::InitDynamicCall && ops[ip].jmp == 0 {
                ops[ip].ext =
                    positional_call_end::<true>(ops, ip).map_or(0, |end| (end - ip) as u32);
            }
            if matches!(
                ops[ip].code,
                Opcode::InitFcallByName | Opcode::InitNsFcallByName
            ) {
                ops[ip].ext = if ops[ip].jmp == 0 {
                    property_call_span(&ops[ip..])
                        .or_else(|| split_first_span(&ops[ip..], literals))
                        .unwrap_or_else(|| {
                            if pure_numeric_call(&ops[ip..]) {
                                FUSE_PURE_NUMERIC_CALL
                            } else {
                                0
                            }
                        })
                } else if ops[ip].jmp == 3 {
                    split_first_span(&ops[ip..], literals).unwrap_or(0)
                } else {
                    0
                };
            }
        }
    }
}

const CLASS_CALL_SHIFT: u32 = 16;
const CLASS_CALL_SPAN: u32 = 0xff << CLASS_CALL_SHIFT;

impl Op {
    #[inline]
    pub(crate) fn class_call_span(&self) -> u32 {
        (self.ext & CLASS_CALL_SPAN) >> CLASS_CALL_SHIFT
    }

    /// A literal member of the current scope or its parent. Other defaults
    /// can run arbitrary expressions and have no declaration index.
    pub(crate) fn lexical_default<'a>(&self, exprs: &'a [CExpr]) -> Option<(bool, &'a ZStr)> {
        use crate::constexpr::CClass;
        let expr = exprs.get(self.ext.checked_sub(1)? as usize)?;
        let CExpr::ClassConst { class, name, .. } = expr else {
            return None;
        };
        let CExpr::Lit(Zval::Str(name)) = name.as_ref() else {
            return None;
        };
        match class {
            CClass::SelfRef => Some((false, name)),
            CClass::Parent => Some((true, name)),
            _ => None,
        }
    }

    /// Numeric operations that write one scalar slot. A used compound
    /// assignment also needs a result copy and takes the normal path.
    #[inline]
    pub(crate) fn numeric_target(&self) -> Option<(Opcode, u32)> {
        use Opcode::*;
        match (self.code, self.result) {
            (AssignOp, Operand::Unused) if let Operand::Cv(dst) = self.op1 => {
                let code = [Add, Sub, Mul]
                    .into_iter()
                    .find(|&c| c as u32 == self.ext)?;
                Some((code, dst))
            }
            (Add | Sub | Mul | IsSmaller | IsSmallerOrEqual, Operand::Tmp(dst)) => {
                Some((self.code, dst))
            }
            _ => None,
        }
    }

    pub(crate) fn is_branch_predicate(&self) -> bool {
        matches!(
            self.code,
            Opcode::IsIdentical
                | Opcode::IsNotIdentical
                | Opcode::IsEqual
                | Opcode::IsNotEqual
                | Opcode::IsSmaller
                | Opcode::IsSmallerOrEqual
                | Opcode::IssetIsEmptyDimObj
                | Opcode::ArrayKeyExists
        )
    }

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

/// A try/catch/finally region (`try_catch_element`), op indexes.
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

/// Class-reference kinds for `FetchClass`/static calls (`FETCH_CLASS_*`).
pub mod fetch_class {
    pub const DEFAULT: u32 = 0;
    pub const SELF: u32 = 1;
    pub const PARENT: u32 = 2;
    pub const STATIC: u32 = 3;
}

/// `InitStaticMethodCall` ext bit for `parent::$prop::get()/set()`: op1 is the
/// property name, and the low bit of `ext` is the hook kind (`INIT_PARENT_PROPERTY_HOOK_CALL`).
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

#[derive(Clone, Copy, Debug)]
struct ClassMemberCacheEntry {
    class: ClassId,
    scope: Option<ClassId>,
    // Linked member tables keep their indices. Cached entries own no PHP values.
    index: usize,
}

#[derive(Debug, Default)]
struct ClassMemberCacheSite {
    e0: Cell<Option<ClassMemberCacheEntry>>,
    e1: Cell<Option<ClassMemberCacheEntry>>,
    e2: Cell<Option<ClassMemberCacheEntry>>,
    e3: Cell<Option<ClassMemberCacheEntry>>,
}

#[derive(Debug, Default)]
struct ClassConstValueSite {
    entry: std::cell::RefCell<Option<(ClassId, Option<ClassId>, Zval)>>,
}

#[derive(Debug, Default)]
pub(crate) struct ClassMemberCache {
    slots: OnceCell<Box<[ClassMemberCacheSite]>>,
    /// Direct resolved value cache for `FetchClassConstant` sites. Lazily
    /// allocated only on constant caches; zero overhead for method caches.
    const_values: OnceCell<Box<[ClassConstValueSite]>>,
    count: u32,
    dirty: Cell<bool>,
}

impl ClassMemberCache {
    fn for_methods(ops: &mut [Op], literals: &[Zval]) -> Self {
        let mut count = 0;
        for op in ops {
            if op.code != Opcode::InitMethodCall {
                continue;
            }
            op.ext = 0;
            if let Operand::Const(i) = op.op2
                && let Some(Zval::Str(name)) = literals.get(i as usize)
            {
                count += 1;
                let lowercase = !name.as_bytes().iter().any(u8::is_ascii_uppercase);
                op.ext = count | if lowercase { METHOD_NAME_LOWERCASE } else { 0 };
            }
        }
        Self::with_slots(count)
    }

    fn for_static_methods(ops: &mut [Op], literals: &[Zval]) -> Self {
        let mut count = 0;
        for op in ops
            .iter_mut()
            .filter(|op| op.code == Opcode::InitStaticMethodCall)
        {
            op.jmp = 0;
            let cacheable_class = match op.op1 {
                Operand::Const(ci) => matches!(literals.get(ci as usize), Some(Zval::Str(_))),
                Operand::Unused => matches!(op.ext & 0xff, fetch_class::SELF | fetch_class::STATIC),
                _ => false,
            };
            if op.ext & PARENT_HOOK == 0
                && cacheable_class
                && let Operand::Const(mi) = op.op2
                && let Some(Zval::Str(name)) = literals.get(mi as usize)
                && !name.as_bytes().eq_ignore_ascii_case(b"__construct")
            {
                count += 1;
                op.jmp = count;
            }
        }
        Self::with_slots(count)
    }

    fn for_class_constants(ops: &mut [Op], literals: &[Zval], exprs: &[CExpr]) -> Self {
        let mut count = 0;
        for op in ops
            .iter_mut()
            .filter(|op| matches!(op.code, Opcode::FetchClassConstant | Opcode::RecvInit))
        {
            op.jmp = 0;
            if op.code == Opcode::RecvInit {
                if op.lexical_default(exprs).is_some() {
                    count += 1;
                    op.jmp = count;
                }
                continue;
            }
            if (op.op1.is_unused()
                || matches!(op.op1, Operand::Const(i) if matches!(literals.get(i as usize), Some(Zval::Str(_)))))
                && let Operand::Const(i) = op.op2
                && let Some(Zval::Str(name)) = literals.get(i as usize)
                && !name.as_bytes().eq_ignore_ascii_case(b"class")
            {
                count += 1;
                op.jmp = count;
            }
        }
        Self::with_slots(count)
    }

    fn with_slots(count: u32) -> Self {
        Self {
            count,
            ..Self::default()
        }
    }

    /// A method can have many call and constant sites without ever being run.
    /// Keep the site count for prepared opcodes and allocate only on insertion.
    fn sites(&self) -> &[ClassMemberCacheSite] {
        self.slots.get_or_init(|| {
            let _metadata = crate::mem::pause();
            (0..self.count)
                .map(|_| ClassMemberCacheSite::default())
                .collect()
        })
    }

    #[inline]
    pub(crate) fn get(&self, slot: u32, class: ClassId) -> Option<usize> {
        self.get_scoped(slot, class, None)
    }

    #[inline]
    pub(crate) fn get_scoped(
        &self,
        slot: u32,
        class: ClassId,
        scope: Option<ClassId>,
    ) -> Option<usize> {
        let site = &self.slots.get()?[slot as usize - 1];
        if let Some(entry) = site.e0.get() {
            if entry.class == class && (entry.scope.is_none() || entry.scope == scope) {
                return Some(entry.index);
            }
            if let Some(e1) = site.e1.get() {
                if e1.class == class && (e1.scope.is_none() || e1.scope == scope) {
                    return Some(e1.index);
                }
                if let Some(e2) = site.e2.get() {
                    if e2.class == class && (e2.scope.is_none() || e2.scope == scope) {
                        return Some(e2.index);
                    }
                    if let Some(e3) = site.e3.get()
                        && e3.class == class
                        && (e3.scope.is_none() || e3.scope == scope)
                    {
                        return Some(e3.index);
                    }
                }
            }
        }
        None
    }

    #[inline]
    pub(crate) fn get_named(&self, slot: u32) -> Option<(ClassId, usize)> {
        let entry = self.slots.get()?[slot as usize - 1].e0.get()?;
        Some((entry.class, entry.index))
    }

    #[cfg(all(
        not(target_os = "wasi"),
        any(target_arch = "aarch64", target_arch = "x86_64")
    ))]
    pub(crate) fn entries_at(&self, slot: u32) -> Vec<(ClassId, usize)> {
        let mut out = Vec::new();
        let Some(slots) = self.slots.get() else {
            return out;
        };
        let Some(site) = slots.get(slot as usize - 1) else {
            return out;
        };
        for cell in [&site.e0, &site.e1, &site.e2, &site.e3] {
            if let Some(entry) = cell.get()
                && !out.iter().any(|&(c, _)| c == entry.class)
            {
                out.push((entry.class, entry.index));
            }
        }
        out
    }

    pub(crate) fn insert(&self, slot: u32, class: ClassId, index: usize) {
        self.insert_scoped(slot, class, None, index);
    }

    pub(crate) fn insert_scoped(
        &self,
        slot: u32,
        class: ClassId,
        scope: Option<ClassId>,
        index: usize,
    ) {
        let site = &self.sites()[slot as usize - 1];
        let entry = ClassMemberCacheEntry {
            class,
            scope,
            index,
        };
        let same_key = |e: ClassMemberCacheEntry| e.class == class && e.scope == scope;
        let e0 = site.e0.get();
        if let Some(prev0) = e0
            && !same_key(prev0)
        {
            let e1 = site.e1.get();
            if let Some(prev1) = e1
                && !same_key(prev1)
            {
                let e2 = site.e2.get();
                if let Some(prev2) = e2
                    && !same_key(prev2)
                {
                    site.e3.set(Some(prev2));
                }
                site.e2.set(Some(prev1));
            }
            site.e1.set(Some(prev0));
        }
        site.e0.set(Some(entry));
        self.dirty.set(true);
    }

    fn const_value_sites(&self) -> &[ClassConstValueSite] {
        self.const_values.get_or_init(|| {
            let _metadata = crate::mem::pause();
            (0..self.count)
                .map(|_| ClassConstValueSite::default())
                .collect()
        })
    }

    /// Fast direct constant value hit for `self::`/`parent::`/`static::` sites.
    #[inline]
    pub(crate) fn get_const_value(
        &self,
        slot: u32,
        class: ClassId,
        scope: Option<ClassId>,
    ) -> Option<Zval> {
        let site = &self.const_values.get()?[slot as usize - 1];
        let guard = site.entry.borrow();
        let (cached_class, cached_scope, ref val) = *guard.as_ref()?;
        if cached_class == class && (cached_scope.is_none() || cached_scope == scope) {
            Some(val.clone())
        } else {
            None
        }
    }

    /// Fast direct constant value hit for named `Foo::BAR` sites.
    #[inline]
    pub(crate) fn get_named_const_value(&self, slot: u32, scope: Option<ClassId>) -> Option<Zval> {
        let site = &self.const_values.get()?[slot as usize - 1];
        let guard = site.entry.borrow();
        let (_, cached_scope, ref val) = *guard.as_ref()?;
        if cached_scope.is_none() || cached_scope == scope {
            Some(val.clone())
        } else {
            None
        }
    }

    pub(crate) fn insert_const_value(
        &self,
        slot: u32,
        class: ClassId,
        scope: Option<ClassId>,
        value: Zval,
    ) {
        let site = &self.const_value_sites()[slot as usize - 1];
        *site.entry.borrow_mut() = Some((class, scope, value));
        self.dirty.set(true);
    }

    pub(crate) fn is_dirty(&self) -> bool {
        self.dirty.get()
    }

    fn clear_if_dirty(&self) {
        if self.dirty.replace(false) {
            if let Some(slots) = self.slots.get() {
                for site in slots {
                    site.e0.set(None);
                    site.e1.set(None);
                    site.e2.set(None);
                    site.e3.set(None);
                }
            }
            if let Some(vals) = self.const_values.get() {
                for site in vals {
                    *site.entry.borrow_mut() = None;
                }
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct PropertyWrite {
    pub(crate) mask: u32,
    /// Only classes successfully checked for this declaration in this request.
    pub(crate) classes: Option<[ClassId; 2]>,
}

#[derive(Clone, Copy, Debug)]
struct PropertyCacheEntry {
    class: ClassId,
    scope: Option<ClassId>,
    offset: u32,
    write: PropertyWrite,
}

impl PropertyCacheEntry {
    #[inline]
    fn matches(self, class: ClassId, scope: Option<ClassId>) -> bool {
        self.class == class && self.scope == scope
    }
}

#[derive(Debug, Default)]
struct PropertyCacheSite {
    recent: Cell<Option<PropertyCacheEntry>>,
    previous: Cell<Option<PropertyCacheEntry>>,
}

#[derive(Debug, Default)]
pub(crate) struct PropertyCache {
    slots: Box<[PropertyCacheSite]>,
    dirty: Cell<bool>,
}

impl PropertyCache {
    fn for_ops(ops: &mut [Op], literals: &[Zval]) -> Self {
        let mut count = 0;
        for ip in 0..ops.len() {
            // A direct path uses one literal property in one fixed access
            // mode. The general path builder never consults this index.
            if ops[ip].code == Opcode::PathObj {
                ops[ip].jmp = 0;
                if ip != 0
                    && ops[ip - 1].code == Opcode::PathBegin
                    && matches!(ops[ip - 1].op1, Operand::Unused | Operand::Cv(_))
                    && let Operand::Const(i) = ops[ip].op2
                    && matches!(literals.get(i as usize), Some(Zval::Str(_)))
                    && ops.get(ip + 1).is_some_and(|next| {
                        matches!(next.code, Opcode::AssignDim | Opcode::SendVarEx)
                            || (next.code == Opcode::PathDim
                                && ops
                                    .get(ip + 2)
                                    .is_some_and(|send| send.code == Opcode::SendVarEx))
                    })
                {
                    count += 1;
                    ops[ip].jmp = count;
                }
                continue;
            }
            let op = &mut ops[ip];
            let add_sub = op.ext == Opcode::Add as u32 || op.ext == Opcode::Sub as u32;
            let integer_update =
                op.code == Opcode::AssignObjOp && !(add_sub && op.result.is_unused());
            let static_site = matches!(
                op.code,
                Opcode::FetchStaticPropR | Opcode::FetchStaticPropIs
            ) || (op.code == Opcode::AssignStaticProp && op.result.is_unused());
            let marker = match op.code {
                _ if static_site => &mut op.jmp,
                Opcode::FetchObjR | Opcode::FetchObjIs => &mut op.ext,
                // ext encodes references or the compound operator. The jump
                // field is unused by these assignments.
                Opcode::AssignObj if op.ext == 0 && op.result.is_unused() => &mut op.jmp,
                Opcode::AssignObjOp
                    if [
                        Opcode::Add,
                        Opcode::Sub,
                        Opcode::Mul,
                        Opcode::BwAnd,
                        Opcode::BwOr,
                        Opcode::BwXor,
                    ]
                    .iter()
                    .any(|code| *code as u32 == op.ext) =>
                {
                    &mut op.jmp
                }
                Opcode::PreIncObj | Opcode::PreDecObj | Opcode::PostIncObj | Opcode::PostDecObj => {
                    &mut op.jmp
                }
                _ => continue,
            };
            *marker = 0;
            let fixed_receiver = match op.op1 {
                Operand::Unused => true,
                Operand::Cv(_) => !static_site,
                Operand::Const(i) => {
                    static_site && matches!(literals.get(i as usize), Some(Zval::Str(_)))
                }
                Operand::Tmp(_) | Operand::Path => false,
            };
            if fixed_receiver
                && let Operand::Const(i) = op.op2
                && matches!(literals.get(i as usize), Some(Zval::Str(_)))
            {
                count += 1;
                *marker = count
                    | if integer_update {
                        INTEGER_PROPERTY_UPDATE
                    } else {
                        0
                    };
            }
        }
        Self::with_slots(count)
    }

    fn with_slots(count: u32) -> Self {
        if count == 0 {
            return Self::default();
        }
        let _metadata = crate::mem::pause();
        Self {
            slots: (0..count).map(|_| PropertyCacheSite::default()).collect(),
            dirty: Cell::new(false),
        }
    }

    #[inline]
    fn entry(
        &self,
        site: u32,
        class: ClassId,
        scope: Option<ClassId>,
    ) -> Option<PropertyCacheEntry> {
        let slot = &self.slots[site as usize - 1];
        let entry = slot.recent.get()?;
        if entry.matches(class, scope) {
            return Some(entry);
        }
        let previous = slot.previous.get()?;
        previous.matches(class, scope).then_some(previous)
    }

    #[inline]
    pub(crate) fn get(&self, site: u32, class: ClassId, scope: Option<ClassId>) -> Option<usize> {
        self.entry(site, class, scope)
            .map(|entry| entry.offset as usize)
    }

    #[cfg(all(
        not(target_os = "wasi"),
        any(target_arch = "aarch64", target_arch = "x86_64")
    ))]
    #[inline]
    pub(crate) fn recent_for_scope(
        &self,
        site: u32,
        scope: Option<ClassId>,
    ) -> Option<(ClassId, usize)> {
        let entry = self
            .slots
            .get(site.checked_sub(1)? as usize)?
            .recent
            .get()?;
        (entry.scope == scope).then_some((entry.class, entry.offset as usize))
    }

    #[cfg(all(
        not(target_os = "wasi"),
        any(target_arch = "aarch64", target_arch = "x86_64")
    ))]
    #[inline]
    pub(crate) fn recent_write_for_scope(
        &self,
        site: u32,
        scope: Option<ClassId>,
    ) -> Option<(ClassId, usize, PropertyWrite)> {
        let entry = self
            .slots
            .get(site.checked_sub(1)? as usize)?
            .recent
            .get()?;
        (entry.scope == scope).then_some((entry.class, entry.offset as usize, entry.write))
    }

    /// A literal class name has one binding per request. A rebound closure
    /// can still change the visibility scope at the same instruction.
    #[inline]
    pub(crate) fn named_static(
        &self,
        site: u32,
        scope: Option<ClassId>,
    ) -> Option<(ClassId, usize, u32)> {
        let entry = self.slots[site as usize - 1].recent.get()?;
        (entry.scope == scope).then_some((entry.class, entry.offset as usize, entry.write.mask))
    }

    #[inline]
    pub(crate) fn get_write(
        &self,
        site: u32,
        class: ClassId,
        scope: Option<ClassId>,
    ) -> Option<(usize, PropertyWrite)> {
        self.entry(site, class, scope)
            .map(|entry| (entry.offset as usize, entry.write))
    }

    pub(crate) fn insert(&self, site: u32, class: ClassId, scope: Option<ClassId>, offset: u32) {
        self.insert_write(
            site,
            class,
            scope,
            offset,
            PropertyWrite {
                mask: 0,
                classes: None,
            },
        );
    }

    pub(crate) fn insert_write(
        &self,
        site: u32,
        class: ClassId,
        scope: Option<ClassId>,
        offset: u32,
        mut write: PropertyWrite,
    ) {
        let slot = &self.slots[site as usize - 1];
        // Keep two concrete implementations of the same declared type. A
        // change of receiver or visibility scope starts an independent pair.
        if let Some(classes) = &mut write.classes
            && let Some(entry) = slot.recent.get()
            && entry.matches(class, scope)
            && entry.offset == offset
            && let Some(previous) = entry.write.classes
        {
            classes[1] = previous[0];
        }
        let old = slot.recent.replace(Some(PropertyCacheEntry {
            class,
            scope,
            offset,
            write,
        }));
        if old.is_some_and(|entry| !entry.matches(class, scope)) {
            slot.previous.set(old);
        }
        self.dirty.set(true);
    }

    pub(crate) fn is_dirty(&self) -> bool {
        self.dirty.get()
    }

    fn clear_if_dirty(&self) {
        if self.dirty.replace(false) {
            for slot in &self.slots {
                slot.recent.set(None);
                slot.previous.set(None);
            }
        }
    }
}

/// Compiled code for a function, method, closure or file.
/// Instruction storage for an [`OpArray`]: request-owned for freshly compiled
/// code, or `Arc`-shared across workers when instantiated from a frozen template.
#[derive(Debug)]
pub enum OpSlice {
    Owned(OwnedVec<Op>),
    Shared(std::sync::Arc<[Op]>),
}

impl Default for OpSlice {
    fn default() -> Self {
        Self::Owned(OwnedVec::new())
    }
}

impl OpSlice {
    pub fn push(&mut self, op: Op) {
        match self {
            Self::Owned(v) => v.push(op),
            Self::Shared(arc) => {
                let mut owned = OwnedVec::from_exact_iter(arc.iter().cloned());
                owned.push(op);
                *self = Self::Owned(owned);
            }
        }
    }

    pub fn make_mut(&mut self) -> &mut [Op] {
        match self {
            Self::Owned(v) => v,
            Self::Shared(arc) => {
                let owned = OwnedVec::from_exact_iter(arc.iter().cloned());
                *self = Self::Owned(owned);
                match self {
                    Self::Owned(v) => v,
                    Self::Shared(_) => unreachable!(),
                }
            }
        }
    }
}

impl std::ops::Deref for OpSlice {
    type Target = [Op];

    #[inline(always)]
    fn deref(&self) -> &[Op] {
        match self {
            Self::Owned(v) => v,
            Self::Shared(arc) => arc,
        }
    }
}

impl<'a> IntoIterator for &'a OpSlice {
    type Item = &'a Op;
    type IntoIter = std::slice::Iter<'a, Op>;

    #[inline(always)]
    fn into_iter(self) -> Self::IntoIter {
        (**self).iter()
    }
}

impl<'a> IntoIterator for &'a mut OpSlice {
    type Item = &'a mut Op;
    type IntoIter = std::slice::IterMut<'a, Op>;

    #[inline(always)]
    fn into_iter(self) -> Self::IntoIter {
        self.make_mut().iter_mut()
    }
}

impl From<OwnedVec<Op>> for OpSlice {
    fn from(v: OwnedVec<Op>) -> Self {
        Self::Owned(v)
    }
}

#[derive(Debug, Default)]
pub struct OpArray {
    pub ops: OpSlice,
    pub literals: OwnedVec<Zval>,
    pub vars: Vec<ZStr>,
    pub num_slots: u32,
    /// Possible owners over the entire lifetime of each physical slot.
    /// Slots beyond the bitmap always require ordinary cleanup.
    pub rc_slot_mask: u128,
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
    pub funcs: Vec<FuncRef>,
    pub classes: Vec<crate::compile::ClassDeclRef>,
    pub strict_types: bool,
    pub is_generator: bool,
    /// `__halt_compiler()` offset for __COMPILER_HALT_OFFSET__
    pub halt_offset: Option<usize>,
    /// CV slots naming superglobals ($_GET, $_SERVER, ...): bound to the
    /// global symbol table on function entry
    pub auto_globals: Vec<u32>,
    /// Resolved targets belong to the request tables. Owning them here would
    /// keep recursive functions and classes referenced by their own methods alive.
    pub fn_cache: std::cell::RefCell<Vec<Option<WeakFuncRef>>>,
    /// Second global target per dynamic site. Allocate only when a site
    /// resolves a different user function in the same request.
    pub(crate) dynamic_call_fallback: std::cell::RefCell<Vec<Option<WeakFuncRef>>>,
    /// Literal class targets for `new` and `instanceof`.
    pub instanceof_cache: std::cell::RefCell<Vec<Option<std::rc::Weak<crate::class::ClassEntry>>>>,
    /// Monomorphic `ClassId` cache for typed parameters `0..4` and return type (`0` = empty).
    pub param_ce_cache: [std::cell::Cell<u32>; 4],
    pub ret_ce_cache: std::cell::Cell<u32>,
    /// Set whenever any slot in `fn_cache` becomes populated so shared preloaded
    /// `OpArray`s can clear stale request-scoped `FuncRef` entries in O(1) when untouched.
    pub fn_cache_dirty: std::cell::Cell<bool>,
    pub(crate) method_cache: ClassMemberCache,
    pub(crate) static_method_cache: ClassMemberCache,
    pub(crate) class_constant_cache: ClassMemberCache,
    pub(crate) property_cache: PropertyCache,
    /// Last write per TMP slot for suspended generator cleanup. Empty for
    /// ordinary frames, which never consult this index.
    pub tmp_def: std::collections::HashMap<u32, usize>,
    /// `LIVE_NEW` ranges, sorted by `start`: the TMP slots that hold a
    /// half-constructed object. `start` is the op after the `NEW`, `call` the
    /// `DO_FCALL` that finishes it, `end` the op after the temp's last read.
    pub new_live: Vec<NewLive>,
    /// Precomputed dispatch targets for match/case opcodes.
    pub(crate) case_dispatch: std::sync::Arc<CaseDispatch>,
}

// Rc allocates its counters before the payload. Charge its original request
// without the two inline buffer leases or interpreter cache metadata.
const OP_ARRAY_REQUEST: usize = {
    let metadata_bytes = (size_of::<OwnedVec<Op>>() - size_of::<Vec<Op>>())
        + (size_of::<OwnedVec<Zval>>() - size_of::<Vec<Zval>>())
        + 2 * size_of::<ClassMemberCache>()
        + size_of::<OnceCell<Box<[ClassConstValueSite]>>>()
        + size_of::<PropertyCache>()
        + size_of::<u128>();
    legacy_rc_request_without_metadata(std::alloc::Layout::new::<OpArray>(), metadata_bytes)
};

/// Compile-time classification of trivial leaf method bodies that can execute
/// without pushing a PHP call frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LeafPlan {
    None,
    /// A no-argument function returns a one-element scalar array literal.
    ScalarArrayReturn {
        literal: u32,
    },
    /// A required positional parameter reaches RETURN without a write.
    ReturnArgument,
    /// A string parameter reaches the dedicated Strlen opcode and RETURN.
    StringLength,
    /// An array parameter reaches the dedicated Count opcode and RETURN.
    CountReturn {
        sizeof: bool,
    },
    /// A scalar parameter reaches a statically resolved TypeCheck and RETURN.
    TypePredicate {
        mask: u32,
    },
    /// Two string parameters feed a resolved binary string query and RETURN.
    StringBinaryQuery {
        call_ip: u32,
        builtin: crate::func::FastBuiltin,
    },
    /// A parameter or a literal dimension of it feeds a string transform.
    StringUnaryTransform {
        key: Option<u32>,
        builtin: crate::func::FastBuiltin,
    },
    /// Two or three values feed a resolved substring operation.
    StringSubstring {
        call_ip: u32,
        args: u8,
    },
    /// A single-byte string parameter feeds a resolved ord operation.
    StringOrd {
        call_ip: u32,
    },
    /// Two untyped scalar parameters feed one arithmetic return.
    BinaryNumeric {
        code: Opcode,
    },
    /// One scalar parameter feeds both operands of an arithmetic return.
    UnaryNumeric {
        code: Opcode,
    },
    /// A scalar parameter selects one of two arithmetic returns by an integer
    /// comparison against a literal.
    ConditionalNumeric {
        compare: Opcode,
        compare_literal: u32,
        then_code: Opcode,
        then_literal: u32,
        else_code: Opcode,
        else_literal: u32,
    },
    /// A unary numeric leaf call feeds one arithmetic operation with a
    /// literal before the outer function returns.
    ComposedUnaryNumeric {
        call_ip: u32,
        code: Opcode,
        literal: u32,
    },
    /// A local accumulator applies two positional numeric arguments in order
    /// and returns the accumulator.
    LocalChainNumeric {
        first: Opcode,
        second: Opcode,
    },
    /// A linear arithmetic chain consumes all positional scalar parameters.
    NumericChain {
        code: Opcode,
        args: u8,
    },
    /// A fixed three-argument numeric chain call feeds one outer arithmetic
    /// operation with a literal.
    ComposedChainNumeric {
        call_ip: u32,
        inner_literal: u32,
        code: Opcode,
        literal: u32,
    },
    /// A local is initialized from the first parameter and updated by the
    /// second parameter before it reaches RETURN.
    LocalBinaryNumeric {
        code: Opcode,
    },
    /// On an array, the type test returns true without executing the OR tail.
    ArrayPredicate {
        namespace_fallback: bool,
    },
    /// Return the existence of the second parameter as a key of the first.
    ArrayKeyPredicate,
    /// `if (is_array($a) && array_key_exists($k, $a)) return $a[$k];`
    ArrayKeyLookup {
        missing: Option<u32>,
    },
    /// A false property or a strict zero count returns a literal on an empty array.
    EmptyPropertyReturn {
        cache_slot: u32,
        literal: u32,
        /// A borrowed Count can also resume on the nonempty edge. A plain
        /// boolean read keeps its normal value lifetime and starts at zero.
        nonempty_entry: u8,
    },
    /// `return $this->prop;` (with optional `VerifyReturnType`).
    GetThisProp {
        cache_slot: u32,
        verify_ret: bool,
    },
    /// `return $this;` (with optional `VerifyReturnType`).
    ReturnThis {
        verify_ret: bool,
    },
    /// `$this->prop = $arg0; [return $this;]` (single-arg setter).
    SetThisProp {
        write_slot: u32,
        return_this: bool,
        verify_ret: bool,
    },
    /// `$this->p0 = $arg0; $this->p1 = $arg1; return null;` (two-arg constructor/setter).
    InitTwoThisProps {
        write_slot0: u32,
        write_slot1: u32,
    },
    /// `return isset($this->prop[$arg0]);` (1-arg key existence check).
    IssetThisPropDim {
        cache_slot: u32,
        verify_ret: bool,
    },
    /// `return $this->prop === CONST;` / `!== CONST;` (0-arg property comparison).
    GetThisPropIsConst {
        cache_slot: u32,
        const_idx: u32,
        identical: bool,
        verify_ret: bool,
    },
    /// `return $this->prop[$arg0] ?? CONST;` (1-arg array property lookup with default).
    GetThisPropDimCoalesce {
        cache_slot: u32,
        default_const_idx: u32,
        verify_ret: bool,
    },
}

impl LeafPlan {
    /// Only these plans can return from borrowed positional values alone.
    pub(crate) fn accepts_value_args(self, count: usize) -> bool {
        match self {
            Self::ReturnArgument
            | Self::StringLength
            | Self::CountReturn { .. }
            | Self::TypePredicate { .. }
            | Self::ArrayPredicate { .. }
            | Self::UnaryNumeric { .. }
            | Self::ConditionalNumeric { .. } => count == 1,
            Self::StringUnaryTransform { .. } => count == 1,
            Self::StringBinaryQuery { .. } => count == 2,
            Self::StringSubstring { args, .. } => count == args as usize,
            Self::StringOrd { .. } => count == 1,
            Self::LocalChainNumeric { .. } => count == 3,
            Self::NumericChain { args, .. } => count == args as usize,
            Self::ComposedChainNumeric { .. } => count == 2,
            Self::ArrayKeyPredicate
            | Self::BinaryNumeric { .. }
            | Self::LocalBinaryNumeric { .. } => count == 2,
            _ => false,
        }
    }
}

/// Both guards succeed on an empty array. Only the dedicated Count opcode
/// proves that the compiler resolved the builtin, including its cache dependency.
fn empty_property_return(payload: &OpArray) -> Option<LeafPlan> {
    let [read, test, rest @ ..] = &payload.ops[..] else {
        return None;
    };
    if read.code != Opcode::FetchObjR
        || !read.op1.is_unused()
        || read.ext == 0
        || !matches!(read.result, Operand::Tmp(_))
        || test.op1 != read.result
        || !matches!(test.result, Operand::Tmp(_))
    {
        return None;
    }
    let (condition, tail, exit) = match (test.code, rest) {
        (Opcode::BoolNot, _) => (test.result, rest, 4),
        (Opcode::Count, [cmp, tail @ ..]) if cmp.code == Opcode::IsIdentical => {
            let zero = if cmp.op1 == test.result {
                cmp.op2
            } else if cmp.op2 == test.result {
                cmp.op1
            } else {
                return None;
            };
            let Operand::Const(i) = zero else {
                return None;
            };
            if !matches!(payload.literals[i as usize], Zval::Long(0))
                || !matches!(cmp.result, Operand::Tmp(_))
            {
                return None;
            }
            (cmp.result, tail, 5)
        }
        _ => return None,
    };
    let [branch, ret, ..] = tail else {
        return None;
    };
    if branch.code == Opcode::JmpZ
        && branch.op1 == condition
        && branch.jmp == u32::from(exit)
        && ret.code == Opcode::Return
        && let Operand::Const(literal) = ret.op1
        && matches!(
            payload.literals[literal as usize],
            Zval::Null | Zval::Bool(_) | Zval::Long(_)
        )
    {
        return Some(LeafPlan::EmptyPropertyReturn {
            cache_slot: read.ext,
            literal,
            nonempty_entry: if test.code == Opcode::Count { exit } else { 0 },
        });
    }
    None
}

fn detect_leaf_plan(payload: &OpArray) -> LeafPlan {
    if payload.is_generator || !payload.auto_globals.is_empty() {
        return LeafPlan::None;
    }
    let ops = &payload.ops;
    if payload.num_slots == 0
        && let Some(Op {
            code: Opcode::Return,
            op1: Operand::Const(index),
            ..
        }) = ops.first()
        && let Some(Zval::Arr(array)) = payload.literals.get(*index as usize)
        && array.len() == 1
        && array.get_int(0).is_some_and(|value| {
            matches!(
                &*value,
                Zval::Null | Zval::Bool(_) | Zval::Long(_) | Zval::Double(_) | Zval::Str(_)
            )
        })
    {
        return LeafPlan::ScalarArrayReturn { literal: *index };
    }
    // Follow only the successful edge. A type verifier must feed the
    // immediate return, and its declared type is checked again at the call.
    let returns = |at: usize, mut value: Operand| {
        let Some(tail) = ops.get(at..) else {
            return false;
        };
        let tail = if let [verify, rest @ ..] = tail
            && verify.code == Opcode::VerifyReturnType
            && verify.op1 == value
            && matches!(verify.result, Operand::Tmp(_))
        {
            value = verify.result;
            rest
        } else {
            tail
        };
        matches!(tail, [ret, ..] if ret.code == Opcode::Return && ret.op1 == value)
    };
    if let Some(recv) = ops.first()
        && recv.code == Opcode::Recv
        && recv.result == Operand::Cv(0)
        && returns(1, recv.result)
    {
        return LeafPlan::ReturnArgument;
    }
    if let [first, length, ..] = &ops[..]
        && first.code == Opcode::Recv
        && first.result == Operand::Cv(0)
        && length.code == Opcode::Strlen
        && length.op1 == first.result
        && matches!(length.result, Operand::Tmp(_))
        && returns(2, length.result)
    {
        return LeafPlan::StringLength;
    }
    if let [first, count, ..] = &ops[..]
        && first.code == Opcode::Recv
        && first.result == Operand::Cv(0)
        && count.code == Opcode::Count
        && count.op1 == first.result
        && count.ext <= 1
        && matches!(count.result, Operand::Tmp(_))
        && returns(2, count.result)
    {
        return LeafPlan::CountReturn {
            sizeof: count.ext == 1,
        };
    }
    if let [first, check, ..] = &ops[..]
        && first.code == Opcode::Recv
        && first.result == Operand::Cv(0)
        && check.code == Opcode::TypeCheck
        && check.op1 == first.result
        && check.ext != crate::types::mask::RESOURCE
        && matches!(check.result, Operand::Tmp(_))
        && returns(2, check.result)
    {
        return LeafPlan::TypePredicate { mask: check.ext };
    }
    if let [first, second, init, send_a, send_b, call, ..] = &ops[..]
        && first.code == Opcode::Recv
        && first.result == Operand::Cv(0)
        && second.code == Opcode::Recv
        && second.result == Operand::Cv(1)
        && init.code == Opcode::InitFcallByName
        && let Operand::Const(name) = init.op2
        && let Some(Zval::Str(name)) = payload.literals.get(name as usize)
        && let Some(
            builtin @ (crate::func::FastBuiltin::StrContains
            | crate::func::FastBuiltin::StrStartsWith
            | crate::func::FastBuiltin::StrEndsWith
            | crate::func::FastBuiltin::Strpos
            | crate::func::FastBuiltin::Strrpos),
        ) = crate::func::FastBuiltin::from_name(name.as_bytes())
        && matches!(
            send_a.code,
            Opcode::SendVal | Opcode::SendVar | Opcode::SendVarEx
        )
        && send_a.op1 == first.result
        && send_a.op2.is_unused()
        && send_a.ext & crate::compile::expr::SEND_ARGS == 1
        && matches!(
            send_b.code,
            Opcode::SendVal | Opcode::SendVar | Opcode::SendVarEx
        )
        && send_b.op1 == second.result
        && send_b.op2.is_unused()
        && send_b.ext & crate::compile::expr::SEND_ARGS == 2
        && call.code == Opcode::DoFcall
        && matches!(call.result, Operand::Tmp(_))
        && returns(6, call.result)
    {
        return LeafPlan::StringBinaryQuery {
            call_ip: 2,
            builtin,
        };
    }
    // A string cast is an identity only for the plain strings accepted by
    // the evaluator. A namespace fallback is a candidate until the request's
    // function cache confirms the actual builtin.
    if let [first, init, tail @ ..] = &ops[..]
        && first.code == Opcode::Recv
        && first.result == Operand::Cv(0)
        && let Operand::Const(name) = match init.code {
            Opcode::InitFcallByName => init.op2,
            Opcode::InitNsFcallByName => init.op1,
            _ => Operand::Unused,
        }
        && let Some(Zval::Str(name)) = payload.literals.get(name as usize)
        && let Some(
            builtin @ (crate::func::FastBuiltin::Strtolower
            | crate::func::FastBuiltin::Strtoupper
            | crate::func::FastBuiltin::Rawurldecode
            | crate::func::FastBuiltin::Urldecode
            | crate::func::FastBuiltin::Rawurlencode
            | crate::func::FastBuiltin::Urlencode),
        ) = crate::func::FastBuiltin::from_name(name.as_bytes())
    {
        let (input, key, tail, return_ip) = match tail {
            [cast, rest @ ..]
                if cast.code == Opcode::Cast
                    && cast.ext == crate::compile::expr::CAST_STRING
                    && cast.op1 == first.result
                    && matches!(cast.result, Operand::Tmp(_)) =>
            {
                (cast.result, None, rest, 5)
            }
            [base, dim, send, ..]
                if base.code == Opcode::PathBegin
                    && base.op1 == first.result
                    && base.ext == 0
                    && dim.code == Opcode::PathDim
                    && dim.op1 == Operand::Path
                    && dim.ext == 0
                    && send.code == Opcode::SendVarEx
                    && send.ext == 1 =>
            {
                let Operand::Const(key) = dim.op2 else {
                    return LeafPlan::None;
                };
                (Operand::Path, Some(key), &tail[2..], 6)
            }
            _ => (first.result, None, tail, 4),
        };
        if let [send, call, ..] = tail
            && matches!(
                send.code,
                Opcode::SendVal | Opcode::SendVar | Opcode::SendVarEx
            )
            && send.op1 == input
            && send.op2.is_unused()
            && send.ext & crate::compile::expr::SEND_ARGS == 1
            && call.code == Opcode::DoFcall
            && matches!(call.result, Operand::Tmp(_))
            && returns(return_ip, call.result)
        {
            return LeafPlan::StringUnaryTransform { key, builtin };
        }
    }
    if let [first, second, third, init, send_a, send_b, send_c, call, ..] = &ops[..]
        && first.code == Opcode::Recv
        && first.result == Operand::Cv(0)
        && second.code == Opcode::Recv
        && second.result == Operand::Cv(1)
        && third.code == Opcode::Recv
        && third.result == Operand::Cv(2)
        && init.code == Opcode::InitFcallByName
        && let Operand::Const(name) = init.op2
        && let Some(Zval::Str(name)) = payload.literals.get(name as usize)
        && name.eq_ignore_ascii_case(b"substr")
        && matches!(
            send_a.code,
            Opcode::SendVal | Opcode::SendVar | Opcode::SendVarEx
        )
        && send_a.op1 == first.result
        && send_a.op2.is_unused()
        && send_a.ext & crate::compile::expr::SEND_ARGS == 1
        && matches!(
            send_b.code,
            Opcode::SendVal | Opcode::SendVar | Opcode::SendVarEx
        )
        && send_b.op1 == second.result
        && send_b.op2.is_unused()
        && send_b.ext & crate::compile::expr::SEND_ARGS == 2
        && matches!(
            send_c.code,
            Opcode::SendVal | Opcode::SendVar | Opcode::SendVarEx
        )
        && send_c.op1 == third.result
        && send_c.op2.is_unused()
        && send_c.ext & crate::compile::expr::SEND_ARGS == 3
        && call.code == Opcode::DoFcall
        && matches!(call.result, Operand::Tmp(_))
        && returns(8, call.result)
    {
        return LeafPlan::StringSubstring {
            call_ip: 3,
            args: 3,
        };
    }
    if let [first, second, init, send_a, send_b, call, ..] = &ops[..]
        && first.code == Opcode::Recv
        && first.result == Operand::Cv(0)
        && second.code == Opcode::Recv
        && second.result == Operand::Cv(1)
        && init.code == Opcode::InitFcallByName
        && let Operand::Const(name) = init.op2
        && let Some(Zval::Str(name)) = payload.literals.get(name as usize)
        && name.eq_ignore_ascii_case(b"substr")
        && matches!(
            send_a.code,
            Opcode::SendVal | Opcode::SendVar | Opcode::SendVarEx
        )
        && send_a.op1 == first.result
        && send_a.op2.is_unused()
        && send_a.ext & crate::compile::expr::SEND_ARGS == 1
        && matches!(
            send_b.code,
            Opcode::SendVal | Opcode::SendVar | Opcode::SendVarEx
        )
        && send_b.op1 == second.result
        && send_b.op2.is_unused()
        && send_b.ext & crate::compile::expr::SEND_ARGS == 2
        && call.code == Opcode::DoFcall
        && matches!(call.result, Operand::Tmp(_))
        && returns(6, call.result)
    {
        return LeafPlan::StringSubstring {
            call_ip: 2,
            args: 2,
        };
    }
    if let [first, init, send, call, ..] = &ops[..]
        && first.code == Opcode::Recv
        && first.result == Operand::Cv(0)
        && init.code == Opcode::InitFcallByName
        && let Operand::Const(name) = init.op2
        && let Some(Zval::Str(name)) = payload.literals.get(name as usize)
        && name.eq_ignore_ascii_case(b"ord")
        && matches!(
            send.code,
            Opcode::SendVal | Opcode::SendVar | Opcode::SendVarEx
        )
        && send.op1 == first.result
        && send.op2.is_unused()
        && send.ext & crate::compile::expr::SEND_ARGS == 1
        && call.code == Opcode::DoFcall
        && matches!(call.result, Operand::Tmp(_))
        && returns(4, call.result)
    {
        return LeafPlan::StringOrd { call_ip: 1 };
    }
    if let [first, second, binary, ..] = &ops[..]
        && first.code == Opcode::Recv
        && first.result == Operand::Cv(0)
        && second.code == Opcode::Recv
        && second.result == Operand::Cv(1)
        && matches!(binary.code, Opcode::Add | Opcode::Sub | Opcode::Mul)
        && binary.op1 == first.result
        && binary.op2 == second.result
        && matches!(binary.result, Operand::Tmp(_))
        && returns(3, binary.result)
    {
        return LeafPlan::BinaryNumeric { code: binary.code };
    }
    if let [first, binary, ..] = &ops[..]
        && first.code == Opcode::Recv
        && first.result == Operand::Cv(0)
        && matches!(binary.code, Opcode::Add | Opcode::Sub | Opcode::Mul)
        && binary.op1 == first.result
        && binary.op2 == first.result
        && matches!(binary.result, Operand::Tmp(_))
        && returns(2, binary.result)
    {
        return LeafPlan::UnaryNumeric { code: binary.code };
    }
    if let [first, compare, branch, then_op, ..] = &ops[..]
        && first.code == Opcode::Recv
        && first.result == Operand::Cv(0)
        && matches!(compare.code, Opcode::IsSmaller | Opcode::IsSmallerOrEqual)
        && compare.op1 == first.result
        && let Operand::Const(compare_literal) = compare.op2
        && let Operand::Tmp(compare_result) = compare.result
        && branch.code == Opcode::JmpZ
        && branch.op1 == Operand::Tmp(compare_result)
        && (branch.jmp as usize) > 4
        && (branch.jmp as usize) < ops.len()
        && matches!(then_op.code, Opcode::Add | Opcode::Sub | Opcode::Mul)
        && then_op.op1 == first.result
        && let Operand::Const(then_literal) = then_op.op2
        && matches!(then_op.result, Operand::Tmp(_))
        && returns(4, then_op.result)
        && let Some(else_op) = ops.get(branch.jmp as usize)
        && matches!(else_op.code, Opcode::Add | Opcode::Sub | Opcode::Mul)
        && else_op.op1 == first.result
        && let Operand::Const(else_literal) = else_op.op2
        && matches!(else_op.result, Operand::Tmp(_))
        && returns(branch.jmp as usize + 1, else_op.result)
        && matches!(
            payload.literals.get(compare_literal as usize),
            Some(Zval::Long(_))
        )
        && matches!(
            payload.literals.get(then_literal as usize),
            Some(Zval::Long(_))
        )
        && matches!(
            payload.literals.get(else_literal as usize),
            Some(Zval::Long(_))
        )
    {
        return LeafPlan::ConditionalNumeric {
            compare: compare.code,
            compare_literal,
            then_code: then_op.code,
            then_literal,
            else_code: else_op.code,
            else_literal,
        };
    }
    if let [first, init, send, call, outer, ..] = &ops[..]
        && first.code == Opcode::Recv
        && first.result == Operand::Cv(0)
        && matches!(
            init.code,
            Opcode::InitFcallByName | Opcode::InitNsFcallByName
        )
        && matches!(init.op2, Operand::Const(_))
        && matches!(
            send.code,
            Opcode::SendVal | Opcode::SendVar | Opcode::SendVarEx
        )
        && send.op1 == first.result
        && send.op2.is_unused()
        && send.ext & crate::compile::expr::SEND_ARGS == 1
        && call.code == Opcode::DoFcall
        && matches!(call.result, Operand::Tmp(_))
        && call.result == outer.op1
        && matches!(outer.code, Opcode::Add | Opcode::Sub | Opcode::Mul)
        && let Operand::Const(literal) = outer.op2
        && matches!(outer.result, Operand::Tmp(_))
        && returns(5, outer.result)
        && matches!(payload.literals.get(literal as usize), Some(Zval::Long(_)))
    {
        return LeafPlan::ComposedUnaryNumeric {
            call_ip: 1,
            code: outer.code,
            literal,
        };
    }
    if let [first, second, init, send_a, send_b, send_c, call, outer, ..] = &ops[..]
        && first.code == Opcode::Recv
        && first.result == Operand::Cv(0)
        && second.code == Opcode::Recv
        && second.result == Operand::Cv(1)
        && matches!(
            init.code,
            Opcode::InitFcallByName | Opcode::InitNsFcallByName
        )
        && matches!(init.op2, Operand::Const(_))
        && matches!(
            send_a.code,
            Opcode::SendVal | Opcode::SendVar | Opcode::SendVarEx
        )
        && send_a.op1 == first.result
        && send_a.op2.is_unused()
        && send_a.ext & crate::compile::expr::SEND_ARGS == 1
        && matches!(
            send_b.code,
            Opcode::SendVal | Opcode::SendVar | Opcode::SendVarEx
        )
        && send_b.op1 == second.result
        && send_b.op2.is_unused()
        && send_b.ext & crate::compile::expr::SEND_ARGS == 2
        && send_c.code == Opcode::SendVal
        && send_c.op2.is_unused()
        && send_c.ext & crate::compile::expr::SEND_ARGS == 3
        && let Operand::Const(inner_literal) = send_c.op1
        && call.code == Opcode::DoFcall
        && matches!(call.result, Operand::Tmp(_))
        && call.result == outer.op1
        && matches!(outer.code, Opcode::Add | Opcode::Sub | Opcode::Mul)
        && let Operand::Const(literal) = outer.op2
        && matches!(outer.result, Operand::Tmp(_))
        && returns(8, outer.result)
        && matches!(
            payload.literals.get(literal as usize),
            Some(Zval::Long(_) | Zval::Double(_) | Zval::Bool(_))
        )
        && matches!(
            payload.literals.get(inner_literal as usize),
            Some(Zval::Long(_) | Zval::Double(_) | Zval::Bool(_))
        )
    {
        return LeafPlan::ComposedChainNumeric {
            call_ip: 2,
            inner_literal,
            code: outer.code,
            literal,
        };
    }
    if let [first, second, third, first_update, second_update, ret, ..] = &ops[..]
        && first.code == Opcode::Recv
        && first.result == Operand::Cv(0)
        && second.code == Opcode::Recv
        && second.result == Operand::Cv(1)
        && third.code == Opcode::Recv
        && third.result == Operand::Cv(2)
        && matches!(first_update.code, Opcode::AssignOp)
        && first_update.op1 == first.result
        && first_update.op2 == second.result
        && first_update.result.is_unused()
        && matches!(
            first_update.ext,
            x if x == Opcode::Add as u32 || x == Opcode::Sub as u32 || x == Opcode::Mul as u32
        )
        && matches!(second_update.code, Opcode::AssignOp)
        && second_update.op1 == first.result
        && second_update.op2 == third.result
        && second_update.result.is_unused()
        && matches!(
            second_update.ext,
            x if x == Opcode::Add as u32 || x == Opcode::Sub as u32 || x == Opcode::Mul as u32
        )
        && ret.code == Opcode::Return
        && ret.op1 == first.result
    {
        return LeafPlan::LocalChainNumeric {
            first: match first_update.ext {
                x if x == Opcode::Add as u32 => Opcode::Add,
                x if x == Opcode::Sub as u32 => Opcode::Sub,
                x if x == Opcode::Mul as u32 => Opcode::Mul,
                _ => unreachable!(),
            },
            second: match second_update.ext {
                x if x == Opcode::Add as u32 => Opcode::Add,
                x if x == Opcode::Sub as u32 => Opcode::Sub,
                x if x == Opcode::Mul as u32 => Opcode::Mul,
                _ => unreachable!(),
            },
        };
    }
    if let [first, second, init, update, ret, ..] = &ops[..]
        && first.code == Opcode::Recv
        && first.result == Operand::Cv(0)
        && second.code == Opcode::Recv
        && second.result == Operand::Cv(1)
        && init.code == Opcode::Assign
        && let Operand::Cv(local) = init.op1
        && local != 1
        && init.op2 == first.result
        && init.result.is_unused()
        && update.code == Opcode::AssignOp
        && update.op1 == Operand::Cv(local)
        && update.op2 == second.result
        && update.result.is_unused()
        && matches!(update.ext, x if x == Opcode::Add as u32 || x == Opcode::Sub as u32 || x == Opcode::Mul as u32)
        && ret.code == Opcode::Return
        && ret.op1 == Operand::Cv(local)
    {
        return LeafPlan::LocalBinaryNumeric {
            code: match update.ext {
                x if x == Opcode::Add as u32 => Opcode::Add,
                x if x == Opcode::Sub as u32 => Opcode::Sub,
                x if x == Opcode::Mul as u32 => Opcode::Mul,
                _ => unreachable!(),
            },
        };
    }
    let mut recv_count = 0usize;
    while let Some(recv) = ops.get(recv_count)
        && recv.code == Opcode::Recv
        && recv.result == Operand::Cv(recv_count as u32)
    {
        recv_count += 1;
    }
    if recv_count >= 3
        && let Some(first) = ops.get(recv_count)
        && matches!(first.code, Opcode::Add | Opcode::Sub | Opcode::Mul)
        && first.op1 == Operand::Cv(0)
        && first.op2 == Operand::Cv(1)
        && matches!(first.result, Operand::Tmp(_))
    {
        let code = first.code;
        let mut result = first.result;
        let mut at = recv_count + 1;
        let mut arg = 2u32;
        while let Some(op) = ops.get(at)
            && op.code == code
            && op.op1 == result
            && op.op2 == Operand::Cv(arg)
            && matches!(op.result, Operand::Tmp(_))
        {
            result = op.result;
            at += 1;
            arg += 1;
        }
        if arg as usize == recv_count && returns(at, result) {
            return LeafPlan::NumericChain {
                code,
                args: recv_count as u8,
            };
        }
    }
    // Both forms test the unmodified parameter. A namespace call only
    // describes a candidate here. Its binding belongs to the request.
    if let [a, test, ..] = &ops[..]
        && a.code == Opcode::Recv
        && a.result == Operand::Cv(0)
    {
        let predicate = match test.code {
            Opcode::TypeCheck if test.ext == crate::types::mask::ARRAY && test.op1 == a.result => {
                Some((2, test.result, false))
            }
            Opcode::InitNsFcallByName
                if test.jmp == 2
                    && let [_, _, send, call, ..] = &ops[..]
                    && send.op1 == a.result
                    && let Operand::Const(name) = test.op1
                    && let Some(Zval::Str(name)) = payload.literals.get(name as usize)
                    && name.eq_ignore_ascii_case(b"is_array") =>
            {
                // mark_adjacent_calls proved a single positional send.
                Some((4, call.result, true))
            }
            _ => None,
        };
        if let Some((at, result, namespace_fallback)) = predicate
            && matches!(result, Operand::Tmp(_))
            && (returns(at, result)
                || ops.get(at).is_some_and(|next| {
                    next.code == Opcode::JmpNzEx
                        && next.op1 == result
                        && matches!(next.result, Operand::Tmp(_))
                        && next.jmp as usize > at
                        && returns(next.jmp as usize, next.result)
                }))
        {
            return LeafPlan::ArrayPredicate { namespace_fallback };
        }
    }
    if let [a, k, test, ..] = &ops[..]
        && a.code == Opcode::Recv
        && a.result == Operand::Cv(0)
        && k.code == Opcode::Recv
        && k.result == Operand::Cv(1)
        && test.code == Opcode::ArrayKeyExists
        && test.op1 == k.result
        && test.op2 == a.result
        && matches!(test.result, Operand::Tmp(_))
        && returns(3, test.result)
    {
        return LeafPlan::ArrayKeyPredicate;
    }
    // Only a successful prefix can skip the frame. Validate the actual
    // data flow and both branch destinations, not just the opcode names.
    if let [a, k, test, short, exists, boolean, branch, fetch, ret, ..] = &ops[..]
        && a.code == Opcode::Recv
        && a.result == Operand::Cv(0)
        && k.code == Opcode::Recv
        && k.result == Operand::Cv(1)
        && test.code == Opcode::TypeCheck
        && test.ext == crate::types::mask::ARRAY
        && test.op1 == a.result
        && matches!(test.result, Operand::Tmp(_))
        && short.code == Opcode::JmpZEx
        && short.op1 == test.result
        && short.jmp == 6
        && exists.code == Opcode::ArrayKeyExists
        && exists.op1 == k.result
        && exists.op2 == a.result
        && matches!(exists.result, Operand::Tmp(_))
        && boolean.code == Opcode::Bool
        && boolean.op1 == exists.result
        && matches!(boolean.result, Operand::Tmp(_))
        && boolean.result == short.result
        && branch.code == Opcode::JmpZ
        && branch.op1 == boolean.result
        && branch.jmp == 9
        && fetch.code == Opcode::FetchDimR
        && fetch.op1 == a.result
        && fetch.op2 == k.result
        && matches!(fetch.result, Operand::Tmp(_))
        && ret.code == Opcode::Return
        && ret.op1 == fetch.result
    {
        // Only an immediate scalar return on the false edge is safe.
        // A later literal after a call, diagnostic or write is not a default.
        let missing = ops.get(branch.jmp as usize).and_then(|op| {
            if op.code == Opcode::Return
                && let Operand::Const(i) = op.op1
                && matches!(
                    payload.literals[i as usize],
                    Zval::Null | Zval::Bool(_) | Zval::Long(_) | Zval::Double(_) | Zval::Str(_)
                )
            {
                Some(i)
            } else {
                None
            }
        });
        return LeafPlan::ArrayKeyLookup { missing };
    }
    if let Some(plan) = empty_property_return(payload) {
        return plan;
    }
    // Pattern 1: `return $this->prop;`
    if let Some(Op {
        code: Opcode::FetchObjR,
        op1: Operand::Unused,
        result: Operand::Tmp(t0),
        ext: cache_slot,
        ..
    }) = ops.first()
        && *cache_slot != 0
    {
        match (ops.get(1), ops.get(2)) {
            (
                Some(Op {
                    code: Opcode::Return,
                    op1: Operand::Tmp(t1),
                    ..
                }),
                _,
            ) if t0 == t1 => {
                return LeafPlan::GetThisProp {
                    cache_slot: *cache_slot,
                    verify_ret: false,
                };
            }
            (
                Some(Op {
                    code: Opcode::VerifyReturnType,
                    op1: Operand::Tmp(t1),
                    result: Operand::Tmp(t2),
                    ..
                }),
                Some(Op {
                    code: Opcode::Return,
                    op1: Operand::Tmp(t3),
                    ..
                }),
            ) if t0 == t1 && t2 == t3 => {
                return LeafPlan::GetThisProp {
                    cache_slot: *cache_slot,
                    verify_ret: true,
                };
            }
            // Pattern 1b: `return $this->prop === CONST;` / `!== CONST;`
            (
                Some(Op {
                    code: c @ (Opcode::IsIdentical | Opcode::IsNotIdentical),
                    op1,
                    op2,
                    result: Operand::Tmp(t_cmp),
                    ..
                }),
                Some(op2_after),
            ) if (*op1 == Operand::Tmp(*t0) && matches!(op2, Operand::Const(_)))
                || (*op2 == Operand::Tmp(*t0) && matches!(op1, Operand::Const(_))) =>
            {
                let const_idx = match (op1, op2) {
                    (Operand::Const(ci), _) | (_, Operand::Const(ci)) => *ci,
                    _ => unreachable!(),
                };
                if matches!(
                    payload.literals.get(const_idx as usize),
                    Some(Zval::Null | Zval::Bool(_) | Zval::Long(_) | Zval::Str(_))
                ) {
                    let identical = *c == Opcode::IsIdentical;
                    match (op2_after, ops.get(3)) {
                        (
                            Op {
                                code: Opcode::Return,
                                op1: Operand::Tmp(tr),
                                ..
                            },
                            _,
                        ) if tr == t_cmp => {
                            return LeafPlan::GetThisPropIsConst {
                                cache_slot: *cache_slot,
                                const_idx,
                                identical,
                                verify_ret: false,
                            };
                        }
                        (
                            Op {
                                code: Opcode::VerifyReturnType,
                                op1: Operand::Tmp(tv),
                                result: Operand::Tmp(tvr),
                                ..
                            },
                            Some(Op {
                                code: Opcode::Return,
                                op1: Operand::Tmp(tr),
                                ..
                            }),
                        ) if tv == t_cmp && tvr == tr => {
                            return LeafPlan::GetThisPropIsConst {
                                cache_slot: *cache_slot,
                                const_idx,
                                identical,
                                verify_ret: true,
                            };
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    // Pattern 1c: 1-arg `return isset($this->prop[$arg0]);`
    if let (
        Some(Op {
            code: Opcode::Recv,
            op1: Operand::Const(li),
            ..
        }),
        Some(Op {
            code: Opcode::FetchObjR | Opcode::FetchObjIs,
            op1: Operand::Unused,
            result: Operand::Tmp(t_arr),
            ext: cache_slot,
            ..
        }),
        Some(Op {
            code: Opcode::IssetIsEmptyDimObj,
            op1: Operand::Tmp(t_arr2),
            op2: Operand::Cv(0),
            result: Operand::Tmp(t_res),
            ext: 0,
            ..
        }),
    ) = (ops.first(), ops.get(1), ops.get(2))
        && *cache_slot != 0
        && t_arr == t_arr2
        && matches!(payload.literals.get(*li as usize), Some(Zval::Long(1)))
    {
        match (ops.get(3), ops.get(4)) {
            (
                Some(Op {
                    code: Opcode::Return,
                    op1: Operand::Tmp(tr),
                    ..
                }),
                _,
            ) if tr == t_res => {
                return LeafPlan::IssetThisPropDim {
                    cache_slot: *cache_slot,
                    verify_ret: false,
                };
            }
            (
                Some(Op {
                    code: Opcode::VerifyReturnType,
                    op1: Operand::Tmp(tv),
                    result: Operand::Tmp(tvr),
                    ..
                }),
                Some(Op {
                    code: Opcode::Return,
                    op1: Operand::Tmp(tr),
                    ..
                }),
            ) if tv == t_res && tvr == tr => {
                return LeafPlan::IssetThisPropDim {
                    cache_slot: *cache_slot,
                    verify_ret: true,
                };
            }
            _ => {}
        }
    }
    // Pattern 1d: 1-arg `return $this->prop[$arg0] ?? CONST;`
    if let (
        Some(Op {
            code: Opcode::Recv,
            op1: Operand::Const(li),
            ..
        }),
        Some(Op {
            code: Opcode::FetchObjIs | Opcode::FetchObjR,
            op1: Operand::Unused,
            result: Operand::Tmp(t_arr),
            ext: cache_slot,
            ..
        }),
        Some(Op {
            code: Opcode::FetchDimIs,
            op1: Operand::Tmp(t_arr2),
            op2: Operand::Cv(0),
            result: Operand::Tmp(t_val),
            ..
        }),
        Some(Op {
            code: Opcode::Coalesce,
            op1: Operand::Tmp(t_val2),
            result: Operand::Tmp(t_coal),
            jmp: 5,
            ..
        }),
        Some(Op {
            code: Opcode::QmAssign,
            op1: Operand::Const(def_ci),
            result: Operand::Tmp(t_coal2),
            ..
        }),
    ) = (ops.first(), ops.get(1), ops.get(2), ops.get(3), ops.get(4))
        && *cache_slot != 0
        && t_arr == t_arr2
        && t_val == t_val2
        && t_coal == t_coal2
        && matches!(payload.literals.get(*li as usize), Some(Zval::Long(1)))
        && matches!(
            payload.literals.get(*def_ci as usize),
            Some(Zval::Null | Zval::Bool(_) | Zval::Long(_) | Zval::Double(_) | Zval::Str(_))
        )
    {
        match (ops.get(5), ops.get(6)) {
            (
                Some(Op {
                    code: Opcode::Return,
                    op1: Operand::Tmp(tr),
                    ..
                }),
                _,
            ) if tr == t_coal => {
                return LeafPlan::GetThisPropDimCoalesce {
                    cache_slot: *cache_slot,
                    default_const_idx: *def_ci,
                    verify_ret: false,
                };
            }
            (
                Some(Op {
                    code: Opcode::VerifyReturnType,
                    op1: Operand::Tmp(tv),
                    result: Operand::Tmp(tvr),
                    ..
                }),
                Some(Op {
                    code: Opcode::Return,
                    op1: Operand::Tmp(tr),
                    ..
                }),
            ) if tv == t_coal && tvr == tr => {
                return LeafPlan::GetThisPropDimCoalesce {
                    cache_slot: *cache_slot,
                    default_const_idx: *def_ci,
                    verify_ret: true,
                };
            }
            _ => {}
        }
    }
    // Pattern 2: `return $this;`
    if let Some(Op {
        code: Opcode::FetchThis,
        result: Operand::Tmp(t0),
        ..
    }) = ops.first()
    {
        match (ops.get(1), ops.get(2)) {
            (
                Some(Op {
                    code: Opcode::Return,
                    op1: Operand::Tmp(t1),
                    ..
                }),
                _,
            ) if t0 == t1 => {
                return LeafPlan::ReturnThis { verify_ret: false };
            }
            (
                Some(Op {
                    code: Opcode::VerifyReturnType,
                    op1: Operand::Tmp(t1),
                    result: Operand::Tmp(t2),
                    ..
                }),
                Some(Op {
                    code: Opcode::Return,
                    op1: Operand::Tmp(t3),
                    ..
                }),
            ) if t0 == t1 && t2 == t3 => {
                return LeafPlan::ReturnThis { verify_ret: true };
            }
            _ => {}
        }
    }
    // Pattern 3: 1-arg setter `$this->prop = $arg0; [return $this;]`
    if let (
        Some(Op {
            code: Opcode::Recv,
            op1: Operand::Const(li),
            ..
        }),
        Some(Op {
            code: Opcode::AssignObj,
            op1: Operand::Unused,
            jmp: write_slot,
            ext: 0,
            result: Operand::Unused,
            ..
        }),
        Some(Op {
            code: Opcode::OpData,
            op1: Operand::Cv(0),
            ..
        }),
    ) = (ops.first(), ops.get(1), ops.get(2))
        && *write_slot != 0
        && matches!(payload.literals.get(*li as usize), Some(Zval::Long(1)))
    {
        match (ops.get(3), ops.get(4), ops.get(5)) {
            (
                Some(Op {
                    code: Opcode::Return,
                    op1: Operand::Unused,
                    ..
                }),
                _,
                _,
            ) => {
                return LeafPlan::SetThisProp {
                    write_slot: *write_slot,
                    return_this: false,
                    verify_ret: false,
                };
            }
            (
                Some(Op {
                    code: Opcode::Return,
                    op1: Operand::Const(ci),
                    ..
                }),
                _,
                _,
            ) if matches!(payload.literals.get(*ci as usize), Some(Zval::Null)) => {
                return LeafPlan::SetThisProp {
                    write_slot: *write_slot,
                    return_this: false,
                    verify_ret: false,
                };
            }
            (
                Some(Op {
                    code: Opcode::FetchThis,
                    result: Operand::Tmp(t0),
                    ..
                }),
                Some(Op {
                    code: Opcode::Return,
                    op1: Operand::Tmp(t1),
                    ..
                }),
                _,
            ) if t0 == t1 => {
                return LeafPlan::SetThisProp {
                    write_slot: *write_slot,
                    return_this: true,
                    verify_ret: false,
                };
            }
            (
                Some(Op {
                    code: Opcode::FetchThis,
                    result: Operand::Tmp(t0),
                    ..
                }),
                Some(Op {
                    code: Opcode::VerifyReturnType,
                    op1: Operand::Tmp(t1),
                    result: Operand::Tmp(t2),
                    ..
                }),
                Some(Op {
                    code: Opcode::Return,
                    op1: Operand::Tmp(t3),
                    ..
                }),
            ) if t0 == t1 && t2 == t3 => {
                return LeafPlan::SetThisProp {
                    write_slot: *write_slot,
                    return_this: true,
                    verify_ret: true,
                };
            }
            _ => {}
        }
    }
    // Two-arg property-initializing constructor/setter:
    //   Recv(1) -> Cv(0); Recv(2) -> Cv(1);
    //   AssignObj($this->p0) + OpData(Cv(0));
    //   AssignObj($this->p1) + OpData(Cv(1));
    //   Return(Unused | Const(Null))
    if let (
        Some(Op {
            code: Opcode::Recv | Opcode::RecvInit,
            op1: Operand::Const(l1),
            result: Operand::Cv(0),
            ..
        }),
        Some(Op {
            code: Opcode::Recv | Opcode::RecvInit,
            op1: Operand::Const(l2),
            result: Operand::Cv(1),
            ..
        }),
        Some(Op {
            code: Opcode::AssignObj,
            op1: Operand::Unused,
            jmp: ws0,
            ext: 0,
            result: Operand::Unused,
            ..
        }),
        Some(Op {
            code: Opcode::OpData,
            op1: Operand::Cv(0),
            ..
        }),
        Some(Op {
            code: Opcode::AssignObj,
            op1: Operand::Unused,
            jmp: ws1,
            ext: 0,
            result: Operand::Unused,
            ..
        }),
        Some(Op {
            code: Opcode::OpData,
            op1: Operand::Cv(1),
            ..
        }),
        Some(Op {
            code: Opcode::Return,
            op1: ret_op,
            ..
        }),
    ) = (
        ops.first(),
        ops.get(1),
        ops.get(2),
        ops.get(3),
        ops.get(4),
        ops.get(5),
        ops.get(6),
    ) && *ws0 != 0
        && *ws1 != 0
        && matches!(payload.literals.get(*l1 as usize), Some(Zval::Long(1)))
        && matches!(payload.literals.get(*l2 as usize), Some(Zval::Long(2)))
        && (ret_op.is_unused()
            || matches!(
                ret_op,
                Operand::Const(ci) if matches!(payload.literals.get(*ci as usize), Some(Zval::Null))
            ))
    {
        return LeafPlan::InitTwoThisProps {
            write_slot0: *ws0,
            write_slot1: *ws1,
        };
    }
    LeafPlan::None
}

/// Metadata for opcode flags and cache site indices prepared by `OpArrayRef::new`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct OpArrayMetadata {
    method_sites: u32,
    static_method_sites: u32,
    class_constant_sites: u32,
    property_sites: u32,
}

struct SharedOpArray {
    payload: OpArray,
    constant_return: Option<std::num::NonZeroU32>,
    leaf_plan: LeafPlan,
    jit: crate::jit::OpArrayJit,
    _allocation: FixedHeader<OP_ARRAY_REQUEST>,
}

/// Shared compiled code with request accounting for the inline OpArray.
#[derive(Clone)]
#[repr(transparent)]
pub struct OpArrayRef(Rc<SharedOpArray>);

#[cfg(all(
    not(target_os = "wasi"),
    any(target_arch = "aarch64", target_arch = "x86_64")
))]
pub(crate) struct WeakOpArray(std::rc::Weak<SharedOpArray>);

#[cfg(all(
    not(target_os = "wasi"),
    any(target_arch = "aarch64", target_arch = "x86_64")
))]
impl WeakOpArray {
    pub(crate) fn clear_jit(self) {
        if let Some(owner) = self.0.upgrade() {
            owner.jit.clear();
        }
    }
}

pub(crate) fn empty_case_dispatch() -> std::sync::Arc<CaseDispatch> {
    static EMPTY: OnceLock<std::sync::Arc<CaseDispatch>> = OnceLock::new();
    std::sync::Arc::clone(EMPTY.get_or_init(std::sync::Arc::default))
}

impl OpArrayRef {
    pub fn new(payload: OpArray) -> Self {
        Self::new_with_scope(payload, false)
    }

    pub(crate) fn new_with_scope(mut payload: OpArray, main: bool) -> Self {
        // Physical slots have been assigned. Analyze before marking fused
        // instructions so each constituent write participates in the proof.
        payload.rc_slot_mask = crate::compile::slot_analysis::analyze(&payload, main);
        // Serialized templates use the same preparation path as newly compiled code.
        let ops = payload.ops.make_mut();
        payload.method_cache = ClassMemberCache::for_methods(ops, &payload.literals);
        payload.static_method_cache = ClassMemberCache::for_static_methods(ops, &payload.literals);
        payload.class_constant_cache =
            ClassMemberCache::for_class_constants(ops, &payload.literals, &payload.cexprs);
        payload.property_cache = PropertyCache::for_ops(ops, &payload.literals);
        let dispatch = CaseDispatch::build(ops, &payload.literals);
        payload.case_dispatch = if dispatch.is_empty() {
            empty_case_dispatch()
        } else {
            std::sync::Arc::new(dispatch)
        };
        mark_adjacent_branches(ops);
        mark_fused_integer_loops(ops);
        mark_fused_bitand_dimensions(ops);
        mark_fused_foreach_reductions(ops);
        mark_adjacent_property_consumers(ops);
        mark_fused_property_reductions(ops);
        mark_fused_count_add(ops);
        mark_adjacent_calls(ops, &payload.literals);
        Self::allocate(payload)
    }

    pub(crate) fn metadata(&self) -> OpArrayMetadata {
        OpArrayMetadata {
            method_sites: self.method_cache.count,
            static_method_sites: self.static_method_cache.count,
            class_constant_sites: self.class_constant_cache.count,
            property_sites: self.property_cache.slots.len() as u32,
        }
    }

    /// Reuse the flags and indices carried by a copy of the original opcodes.
    pub(crate) fn from_prepared(mut payload: OpArray, metadata: OpArrayMetadata) -> Self {
        payload.method_cache = ClassMemberCache::with_slots(metadata.method_sites);
        payload.static_method_cache = ClassMemberCache::with_slots(metadata.static_method_sites);
        payload.class_constant_cache = ClassMemberCache::with_slots(metadata.class_constant_sites);
        payload.property_cache = PropertyCache::with_slots(metadata.property_sites);
        Self::allocate(payload)
    }

    fn allocate(payload: OpArray) -> Self {
        // A typed function can have a single temporary for the implicit
        // missing-return check. A leading literal RETURN bypasses that tail.
        // Keep the check and all signature metadata for ordinary entries.
        let missing_return_tail = payload.vars.is_empty()
            && payload.num_slots == 1
            && matches!(
                &payload.ops[..],
                [
                    _,
                    Op {
                        code: Opcode::VerifyReturnType,
                        op1: Operand::Unused,
                        result: Operand::Tmp(0),
                        ..
                    },
                    Op {
                        code: Opcode::Return,
                        ext: 1,
                        ..
                    }
                ]
            );
        let constant_return = match payload.ops.first() {
            Some(Op {
                code: Opcode::Return,
                op1: Operand::Const(index),
                ..
            }) if (payload.num_slots == 0 || missing_return_tail)
                && !payload.is_generator
                && matches!(
                    payload.literals.get(*index as usize),
                    Some(
                        Zval::Null | Zval::Bool(_) | Zval::Long(_) | Zval::Double(_) | Zval::Str(_)
                    )
                ) =>
            {
                index.checked_add(1).and_then(std::num::NonZeroU32::new)
            }
            _ => None,
        };
        let leaf_plan = if constant_return.is_some() {
            LeafPlan::None
        } else {
            detect_leaf_plan(&payload)
        };
        let jit = crate::jit::OpArrayJit::for_ops(&payload.ops);
        let allocation = FixedHeader::new();
        let _physical = allocation.physical_scope();
        Self(Rc::new(SharedOpArray {
            payload,
            constant_return,
            leaf_plan,
            jit,
            _allocation: allocation,
        }))
    }

    #[inline]
    pub(crate) fn constant_return(&self) -> Option<&Zval> {
        let index = self.0.constant_return?.get() as usize - 1;
        self.literals.get(index)
    }

    #[inline(always)]
    pub(crate) fn leaf_plan(&self) -> LeafPlan {
        self.0.leaf_plan
    }

    #[inline(always)]
    pub(crate) fn clear_runtime_caches(&self) {
        self.0.jit.clear();
        self.0.payload.clear_runtime_caches();
    }

    #[cfg(all(
        not(target_os = "wasi"),
        any(target_arch = "aarch64", target_arch = "x86_64")
    ))]
    #[inline(always)]
    pub(crate) fn jit(&self) -> &crate::jit::OpArrayJit {
        &self.0.jit
    }

    #[cfg(all(
        not(target_os = "wasi"),
        any(target_arch = "aarch64", target_arch = "x86_64")
    ))]
    pub(crate) fn downgrade(&self) -> WeakOpArray {
        WeakOpArray(Rc::downgrade(&self.0))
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
    /// The cached function of `INIT_FCALL` op `i` (`INIT_FCALL`'s
    /// `RUN_TIME_CACHE`).
    #[inline]
    pub fn cached_function(&self, i: usize) -> Option<FuncRef> {
        self.fn_cache.borrow().get(i)?.as_ref()?.upgrade()
    }

    /// Store a resolved function in `fn_cache[ip]`, lazily sizing the cache.
    /// Returns any previously cached function at `ip`.
    #[inline]
    pub fn set_cached_function(&self, ip: usize, func: FuncRef) -> Option<FuncRef> {
        let mut cache = self.fn_cache.borrow_mut();
        if cache.is_empty() {
            let _persistent = crate::mem::pause();
            cache.resize(self.ops.len(), None);
        }
        let prev = cache[ip].replace(func.downgrade());
        self.fn_cache_dirty.set(true);
        prev.and_then(|f| f.upgrade())
    }

    #[inline]
    pub(crate) fn cached_class(&self, ip: usize) -> Option<Rc<crate::class::ClassEntry>> {
        self.instanceof_cache.borrow().get(ip)?.as_ref()?.upgrade()
    }

    pub(crate) fn set_cached_class(&self, ip: usize, class: &Rc<crate::class::ClassEntry>) {
        let mut cache = self.instanceof_cache.borrow_mut();
        if cache.len() <= ip {
            cache.resize(self.ops.len(), None);
        }
        cache[ip] = Some(Rc::downgrade(class));
    }

    /// A successful global user-function lookup is stable for the request.
    /// Check the current string on every hit. The cache owns no PHP string
    /// and is cleared with the other per-op function resolutions.
    #[inline]
    pub(crate) fn cached_dynamic_function(&self, ip: usize, name: &ZStr) -> Option<FuncRef> {
        let func = self.cached_function(ip)?;
        let name = name.strip_prefix(b"\\").unwrap_or(name);
        if func.name.as_bytes() == name || func.name.eq_ignore_ascii_case(name) {
            return Some(func);
        }
        let other = self
            .dynamic_call_fallback
            .borrow()
            .get(ip)?
            .as_ref()?
            .upgrade()?;
        other.name.eq_ignore_ascii_case(name).then_some(other)
    }

    /// Clear request-local resolutions from shared preload code.
    #[inline]
    pub(crate) fn clear_runtime_caches(&self) {
        self.method_cache.clear_if_dirty();
        self.static_method_cache.clear_if_dirty();
        self.class_constant_cache.clear_if_dirty();
        self.property_cache.clear_if_dirty();
        if self.fn_cache_dirty.replace(false) {
            self.dynamic_call_fallback.take();
            let old = std::mem::take(&mut *self.fn_cache.borrow_mut());
            drop(old);
        }
        {
            let mut ic = self.instanceof_cache.borrow_mut();
            if !ic.is_empty() {
                ic.clear();
            }
        }
        for c in &self.param_ce_cache {
            c.set(0);
        }
        self.ret_ce_cache.set(0);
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

#[cfg(test)]
mod parameter_default_tests {
    use super::*;
    use crate::constexpr::CClass;

    #[test]
    fn lexical_defaults_have_distinct_sites_from_constant_reads() {
        let mut code = OpArray::default();
        code.literals.push(Zval::Str(ZStr::from("STEP")));
        for (i, class) in [CClass::SelfRef, CClass::Parent, CClass::Static]
            .into_iter()
            .enumerate()
        {
            code.cexprs.push(CExpr::ClassConst {
                class,
                src: ZStr::from("scope"),
                line: 1,
                name: Box::new(CExpr::Lit(code.literals[0].clone())),
            });
            let mut recv = Op::new(
                Opcode::RecvInit,
                Operand::Const(0),
                Operand::Unused,
                Operand::Cv(i as u32),
                1,
            );
            recv.ext = i as u32 + 1;
            code.ops.push(recv);
        }
        code.ops.push(Op::new(
            Opcode::FetchClassConstant,
            Operand::Unused,
            Operand::Const(0),
            Operand::Tmp(3),
            1,
        ));
        let code = OpArrayRef::new(code);
        assert_eq!(
            code.ops.iter().map(|op| op.jmp).collect::<Vec<_>>(),
            [1, 2, 0, 3]
        );
        code.class_constant_cache.insert(1, 7, 4);
        assert_eq!(code.class_constant_cache.get(1, 7), Some(4));
        assert_eq!(code.class_constant_cache.get(1, 8), None);
        assert_eq!(code.class_constant_cache.get(2, 7), None);
        code.clear_runtime_caches();
        assert_eq!(code.class_constant_cache.get(1, 7), None);
    }
}

#[cfg(test)]
mod class_member_cache_tests {
    use super::*;

    #[test]
    fn misses_leave_prepared_cache_sites_unallocated() {
        let members = ClassMemberCache::with_slots(3);
        assert_eq!(members.get_named(3), None);
        assert_eq!(members.get_scoped(1, 7, Some(8)), None);
        assert!(members.slots.get().is_none());

        members.insert_scoped(3, 7, Some(8), 2);
        assert_eq!(members.get_scoped(3, 7, Some(8)), Some(2));
        assert_eq!(members.get_scoped(3, 7, Some(9)), None);
        assert_eq!(members.slots.get().unwrap().len(), 3);
        members.clear_if_dirty();
        assert_eq!(members.get_named(3), None);
        members.insert(1, 9, 0);
        assert_eq!(members.get(1, 9), Some(0));
    }

    #[test]
    fn clear_runtime_caches_resets_each_class_member_cache_independently() {
        let code = OpArray {
            class_constant_cache: ClassMemberCache::with_slots(1),
            static_method_cache: ClassMemberCache::with_slots(1),
            ..OpArray::default()
        };
        for cache in [&code.class_constant_cache, &code.static_method_cache] {
            cache.insert(1, 7, 4);
            assert_eq!(cache.get(1, 7), Some(4));
            code.clear_runtime_caches();
            assert_eq!(cache.get(1, 7), None);
            assert!(!cache.is_dirty());
        }
    }
}

#[cfg(test)]
mod property_cache_tests {
    use super::*;

    #[test]
    fn verified_classes_follow_the_receiver_and_scope() {
        let cache = PropertyCache::with_slots(1);
        let store = |class, scope, value| {
            cache.insert_write(
                1,
                class,
                scope,
                4,
                PropertyWrite {
                    mask: crate::types::mask::NULL,
                    classes: Some([value; 2]),
                },
            );
        };
        store(7, None, 0);
        store(7, None, 3);
        let (offset, write) = cache.get_write(1, 7, None).unwrap();
        assert_eq!(offset, 4);
        assert_eq!(write.classes, Some([3, 0]));
        assert_eq!(write.mask, crate::types::mask::NULL);
        store(7, Some(2), 4);
        assert_eq!(
            cache.get_write(1, 7, Some(2)).unwrap().1.classes,
            Some([4, 4])
        );
        assert_eq!(cache.get_write(1, 7, None).unwrap().1.classes, Some([3, 0]));
        store(8, Some(2), 5);
        assert_eq!(
            cache.get_write(1, 8, Some(2)).unwrap().1.classes,
            Some([5, 5])
        );
        cache.clear_if_dirty();
        assert!(cache.get_write(1, 8, Some(2)).is_none());
        assert!(cache.get_write(1, 7, Some(2)).is_none());
    }
}

#[cfg(test)]
mod boolean_branch_tests {
    use super::*;

    #[test]
    fn counter_branch_requires_the_same_counter_and_comparison_result() {
        use Operand::{Const, Cv, Tmp, Unused};
        let mut ops = [
            Op::new(Opcode::PostDec, Cv(1), Unused, Unused, 1),
            Op::new(Opcode::IsSmaller, Const(0), Cv(1), Tmp(2), 1),
            Op::new(Opcode::JmpNz, Tmp(2), Unused, Unused, 1),
        ];
        mark_adjacent_branches(&mut ops);
        assert_eq!((ops[0].ext, ops[0].jmp), (FUSE_NEXT_BRANCH, 0));
        ops[1].op2 = Cv(0);
        mark_adjacent_branches(&mut ops);
        assert_eq!(ops[0].ext, 0);
        ops[1].op2 = Cv(1);
        ops[2].op1 = Tmp(3);
        mark_adjacent_branches(&mut ops);
        assert_eq!(ops[0].ext, 0);
        ops[2].op1 = Tmp(2);
        ops[2].jmp = 1;
        mark_adjacent_branches(&mut ops);
        assert_eq!(ops[0].ext, 0);
    }

    #[test]
    fn both_arms_reach_the_forward_consumer() {
        let tmp = Operand::Tmp(2);
        let unused = Operand::Unused;
        let mut ops = [
            Op::new(Opcode::JmpZEx, Operand::Cv(0), unused, tmp, 1),
            Op::new(Opcode::Bool, Operand::Cv(1), unused, tmp, 1),
            Op::new(Opcode::JmpZ, tmp, unused, unused, 1),
            Op::new(Opcode::Nop, unused, unused, unused, 1),
            Op::new(Opcode::Return, unused, unused, unused, 1),
        ];
        ops[0].jmp = 2;
        ops[2].jmp = 4;
        for (jump, no, yes) in [(Opcode::JmpZ, 4, 3), (Opcode::JmpNz, 3, 4)] {
            ops[2].code = jump;
            ops[0].code = Opcode::JmpZEx;
            ops[1].code = Opcode::Bool;
            mark_adjacent_branches(&mut ops);
            assert_eq!((ops[0].ext, ops[0].jmp), (no, 2));
            assert_eq!((ops[1].ext, ops[1].jmp), (no, yes));
            ops[0].code = Opcode::JmpNzEx;
            ops[1].code = Opcode::BoolNot;
            mark_adjacent_branches(&mut ops);
            assert_eq!((ops[0].ext, ops[0].jmp), (yes, 2));
            assert_eq!((ops[1].ext, ops[1].jmp), (yes, no));
        }
        for (input, target) in [(tmp, 1), (tmp, 2), (Operand::Tmp(3), 4)] {
            ops[2].op1 = input;
            ops[2].jmp = target;
            mark_adjacent_branches(&mut ops);
            assert_eq!((ops[0].ext, ops[0].jmp), (0, 2));
            assert_eq!((ops[1].ext, ops[1].jmp), (0, 0));
        }
    }
}

#[cfg(test)]
mod call_span_tests {
    use super::*;

    #[test]
    fn split_spans_exclude_other_indexes_and_named_sends() {
        use Operand::{Const, Cv, Path, Tmp, Unused};
        let op = |code, a, b, dst| Op::new(code, a, b, dst, 1);
        let mut ops = [
            op(Opcode::InitNsFcallByName, Const(0), Const(1), Unused),
            op(Opcode::InitFcallByName, Unused, Const(2), Unused),
            op(Opcode::SendVal, Const(3), Unused, Unused),
            op(Opcode::SendVarEx, Cv(0), Unused, Unused),
            op(Opcode::DoFcall, Unused, Unused, Tmp(1)),
            op(Opcode::PathBegin, Tmp(1), Unused, Unused),
            op(Opcode::PathDim, Path, Const(4), Unused),
            op(Opcode::SendVarEx, Path, Unused, Unused),
            op(Opcode::DoFcall, Unused, Unused, Tmp(2)),
        ];
        ops[2].ext = 1;
        ops[3].ext = 2;
        ops[5].ext = path_base::VAR;
        ops[7].ext = 1;
        let mut literals = [
            Zval::Null,
            Zval::Null,
            Zval::Null,
            Zval::Str(ZStr::from_slice_fast(b"=")),
            Zval::Long(0),
        ];
        mark_adjacent_calls(&mut ops, &literals);
        assert_eq!((ops[0].ext, ops[1].jmp), (8, 3));
        ops[7].op2 = Const(1);
        mark_adjacent_calls(&mut ops, &literals);
        assert_eq!(ops[0].ext, 0);
        ops[7].op2 = Unused;
        literals[4] = Zval::Long(1);
        mark_adjacent_calls(&mut ops, &literals);
        assert_eq!(ops[0].ext, 0);
        ops[5] = op(Opcode::FetchDimR, Tmp(1), Const(4), Tmp(2));
        mark_adjacent_calls(&mut ops, &literals);
        assert_eq!((ops[1].jmp, ops[1].ext), (3, 0));
        literals[4] = Zval::Long(0);
        mark_adjacent_calls(&mut ops, &literals);
        assert_eq!((ops[1].jmp, ops[1].ext), (3, 4));
    }

    #[test]
    fn property_spans_require_complete_positional_sends() {
        use Operand::{Const, Cv, Path, Unused};
        let op = |code, a, b| Op::new(code, a, b, Unused, 1);
        let mut ops = [
            op(Opcode::InitNsFcallByName, Const(0), Const(1)),
            op(Opcode::SendVal, Const(2), Unused),
            op(Opcode::PathBegin, Cv(0), Unused),
            op(Opcode::PathObj, Unused, Const(3)),
            op(Opcode::SendVarEx, Path, Unused),
            op(Opcode::DoFcall, Unused, Unused),
        ];
        ops[1].ext = 1;
        ops[2].ext = path_base::VAR;
        ops[3].jmp = 1;
        ops[4].ext = 2;
        mark_adjacent_calls(&mut ops, &[]);
        assert_eq!((ops[0].jmp, ops[0].ext), (0, 5));
        assert_eq!(property_call_span(&ops[..5]), None);
        ops[4].op2 = Const(4);
        mark_adjacent_calls(&mut ops, &[]);
        assert_eq!((ops[0].jmp, ops[0].ext), (0, 0));
        ops[4].op2 = Unused;
        ops[4].ext = 1;
        assert_eq!(property_call_span(&ops), None);
        ops[4].ext = 2;
        ops[3].jmp = 0;
        assert_eq!(property_call_span(&ops), None);
        ops[3].jmp = 1;
        ops[2].ext = path_base::GLOBAL;
        assert_eq!(property_call_span(&ops), None);
    }

    #[test]
    fn only_complete_positional_calls_are_marked() {
        let op = |code| Op::new(code, Operand::Unused, Operand::Unused, Operand::Unused, 1);
        for count in 0..=9 {
            let mut ops = vec![op(Opcode::InitFcallByName)];
            for i in 0..count {
                let mut send = op(Opcode::SendVarEx);
                send.op1 = Operand::Cv(i);
                send.ext = i + 1;
                ops.push(send);
            }
            ops.push(op(Opcode::DoFcall));
            for code in [
                Opcode::InitFcallByName,
                Opcode::InitMethodCall,
                Opcode::InitDynamicCall,
            ] {
                ops[0].code = code;
                mark_adjacent_calls(&mut ops, &[]);
                assert_eq!(ops[0].jmp, if count <= 8 { count + 1 } else { 0 });
            }
            ops[0].code = Opcode::New;
            ops[0].op1 = Operand::Const(0);
            ops[0].jmp = count + 2;
            mark_adjacent_calls(&mut ops, &[]);
            let expected = if count <= 8 { count + 1 } else { 0 };
            assert_eq!(ops[0].jmp, count + 2);
            assert_eq!(ops[0].class_call_span(), expected);
            ops[0].code = Opcode::InitStaticMethodCall;
            ops[0].jmp = 17;
            ops[0].ext = fetch_class::DEFAULT;
            mark_adjacent_calls(&mut ops, &[]);
            assert_eq!(ops[0].jmp, 17);
            assert_eq!(ops[0].class_call_span(), expected);
            ops[0].op1 = Operand::Unused;
            for kind in [fetch_class::SELF, fetch_class::STATIC] {
                ops[0].ext = kind;
                mark_adjacent_calls(&mut ops, &[]);
                assert_eq!(ops[0].ext & 0xff, kind);
                assert_eq!(ops[0].class_call_span(), expected);
                assert_eq!(ops[0].jmp, 17);
            }
            if count > 0 {
                let last = count as usize;
                ops[last].op2 = Operand::Const(0);
                mark_adjacent_calls(&mut ops, &[]);
                assert_eq!(ops[0].class_call_span(), 0);
                assert_eq!(ops[0].jmp, 17);
                ops[0].code = Opcode::InitDynamicCall;
                mark_adjacent_calls(&mut ops, &[]);
                assert_eq!(ops[0].jmp, 0);
                ops[last].op2 = Operand::Unused;
                ops[last].ext |= crate::compile::expr::SEND_FROM_CALL;
                assert_eq!(adjacent_call_end(&ops, 0), None);
                ops[last].ext = count + 1;
                assert_eq!(adjacent_call_end(&ops, 0), None);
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

        let payload = {
            let _metadata = mem::pause();
            let mut payload = OpArray::default();
            payload.ops.push(Op::new(
                Opcode::FetchObjR,
                Operand::Cv(0),
                Operand::Const(0),
                Operand::Tmp(1),
                1,
            ));
            payload.literals.push(Zval::Str(ZStr::from_slice(b"field")));
            payload
        };
        let before = mem::usage_now();
        let owned = OpArrayRef::new(payload);
        assert_eq!(owned.ops[0].ext, 1);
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
