//! Standalone Native Function & Method AArch64 JIT Compiler.
//!
//! Compiles hot PHP user functions & methods to native AArch64 machine code
//! with zero-frame direct recursion (`bl self_entry`), fast by-reference packed
//! integer array parameters (e.g. `qsort`), and Polymorphic Inline Caches (PICs)
//! for recursive/polymorphic OOP methods (e.g. `Node::check`, `Add::eval`).
//!
//! Any guard miss, integer overflow, recursion depth limit, or timeout unwinds
//! cleanly with `status = 1` back to the VM, which executes the call via the
//! normal interpreter with 100% exact PHP semantics.

use std::collections::{HashMap, HashSet};

use super::abi::{ZvalAbi, jit_drop_raw_obj, jit_new_obj_two_opt};
use super::arch::{
    ARG0, ARG1, ARG2, ARG3, ARG4, ARG5, Assembler, CALL_TMP, Cond, FACTORY_D, FACTORY_LEFT,
    FUNC_ALLOC_GPRS, FUNC_DEPTH, FUNC_SAVE_BYTES, FUNC_SCR0, FUNC_SCR1, FUNC_SCR2, FUNC_SCR3,
    FUNC_SCR4, FUNC_SCR5, FUNC_TIMEOUT, Label, RET0, RET1, Reg, SP, align_frame_size,
};
use super::memory::emit_code;
use crate::array::ArrayHandle;
use crate::array_storage::ArraySlot;
use crate::class::ClassId;
use crate::func::{Func, FuncBody, FuncRef, acc};
use crate::object::{ZObj, ZObject, oflags};
use crate::opcode::{Op, OpArray, Opcode, Operand};
use crate::types::mask;
use crate::zval::Zval;

/// Returned in `(X0, X1)` on AArch64.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub(crate) struct FuncRet {
    /// `0` = success (`value` valid), `1` = deopt / fallback to interpreter.
    pub(crate) status: i64,
    pub(crate) value: i64,
}

/// Pure integer function: `(depth_rem, timeout_rem, a0, a1, a2, a3) -> FuncRet`.
pub(crate) type IntFuncEntry = unsafe extern "C" fn(i64, i64, i64, i64, i64, i64) -> FuncRet;

/// Packed integer-array-by-ref function:
/// `(depth_rem, timeout_rem, arr_ptr, arr_len, a1, a2) -> FuncRet`.
pub(crate) type RefArrayFuncEntry =
    unsafe extern "C" fn(i64, i64, *mut ArraySlot<Zval>, usize, i64, i64) -> FuncRet;

/// Object method returning `int` with 0..=2 `int` args:
/// `(depth_rem, timeout_rem, this_obj, a0, a1) -> FuncRet`.
pub(crate) type ObjMethodEntry =
    unsafe extern "C" fn(i64, i64, *const ZObject, i64, i64) -> FuncRet;

/// Object method taking 1 read-only packed array of objects and returning `int`:
/// `(depth_rem, timeout_rem, this_obj, arr_ptr, arr_len) -> FuncRet`.
pub(crate) type ObjMethodArrayEntry =
    unsafe extern "C" fn(i64, i64, *const ZObject, *const ArraySlot<Zval>, usize) -> FuncRet;

/// Recursive binary-tree object factory: `(depth_rem, timeout_rem, n) -> FuncRet`
/// where `value` is a raw owned `ZObj` handle (`usize`).
pub(crate) type ObjFactoryEntry = unsafe extern "C" fn(i64, i64, i64) -> FuncRet;

#[derive(Clone, Copy)]
pub(crate) enum CompiledFunc {
    IntFunc {
        entry: IntFuncEntry,
        num_params: u8,
        returns_void: bool,
        returns_bool: bool,
    },
    RefArrayIntFunc {
        entry: RefArrayFuncEntry,
        /// Number of trailing integer parameters after param 0 (`array &$a`).
        num_int_params: u8,
        returns_void: bool,
    },
    ObjMethodInt {
        entry: ObjMethodEntry,
        expected_ce_id: ClassId,
        num_params: u8,
    },
    ObjMethodArrayInt {
        entry: ObjMethodArrayEntry,
        expected_ce_id: ClassId,
    },
    ObjFactoryInt {
        entry: ObjFactoryEntry,
    },
}

// Architecture-selected register bank (AArch64 AAPCS64 or System V AMD64).
const REG_DEPTH: Reg = FUNC_DEPTH;
const REG_TIMEOUT: Reg = FUNC_TIMEOUT;
const ALLOC_GPRS: &[Reg] = FUNC_ALLOC_GPRS;
const SCR0: Reg = FUNC_SCR0;
const SCR1: Reg = FUNC_SCR1;
const SCR2: Reg = FUNC_SCR2;
const SCR3: Reg = FUNC_SCR3;
const SCR4: Reg = FUNC_SCR4;
const SCR5: Reg = FUNC_SCR5;

const OFF_LOCALS_BASE: u32 = FUNC_SAVE_BYTES;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Loc {
    Gpr(Reg),
    Stack(u32),
}

struct SlotAlloc {
    next_gpr: usize,
    next_stack: u32,
}

impl SlotAlloc {
    fn new() -> Self {
        Self {
            next_gpr: 0,
            next_stack: OFF_LOCALS_BASE,
        }
    }

    fn alloc(&mut self) -> Loc {
        if self.next_gpr < ALLOC_GPRS.len() {
            let r = ALLOC_GPRS[self.next_gpr];
            self.next_gpr += 1;
            Loc::Gpr(r)
        } else {
            let off = self.next_stack;
            self.next_stack += 8;
            Loc::Stack(off)
        }
    }
}

fn load(a: &mut Assembler, dst: Reg, loc: Loc) {
    match loc {
        Loc::Gpr(r) if r != dst => a.mov(dst, r),
        Loc::Gpr(_) => {}
        Loc::Stack(off) => a.ldr(dst, SP, off),
    }
}

fn store(a: &mut Assembler, loc: Loc, src: Reg) {
    match loc {
        Loc::Gpr(r) if r != src => a.mov(r, src),
        Loc::Gpr(_) => {}
        Loc::Stack(off) => a.str(src, SP, off),
    }
}

/// Inspect a `Func` and compile it to one of the native JIT function kinds if eligible.
pub(crate) fn compile_func(
    func: &FuncRef,
    oa: &OpArray,
    this_obj: Option<&ZObj>,
) -> Option<CompiledFunc> {
    if func.is_variadic()
        || func.flags & (acc::RETURN_REFERENCE | acc::DEPRECATED | acc::NODISCARD | acc::ABSTRACT)
            != 0
        || oa.is_generator
        || !oa.try_catch.is_empty()
        || !oa.auto_globals.is_empty()
        || !oa.statics.is_empty()
        || oa.ops.len() > 160
    {
        return None;
    }
    if let Some(this_obj) = this_obj {
        return compile_obj_method_int(func, oa, this_obj)
            .or_else(|| compile_obj_method_array_int(func, oa, this_obj));
    }
    // Check if param 0 is `array &$a` (by-ref array parameter).
    if !func.params.is_empty() && func.params[0].by_ref {
        return compile_ref_array_int_func(func, oa);
    }
    compile_int_func(func, oa).or_else(|| compile_obj_factory_int(func, oa))
}

/// Verify that all elements of a uniquely-owned packed `ZArray` are inline `Zval::Long`,
/// and return `(ptr, len)` for direct native access.
pub(crate) fn prepare_packed_long_array(val: &mut Zval) -> Option<(*mut ArraySlot<Zval>, usize)> {
    let abi = ZvalAbi::get();
    if !abi.slot_size_16 {
        return None;
    }
    let (ptr, len) = match val {
        Zval::Arr(arr) => ArrayHandle::get_mut(arr)?.jit_packed_slice_ptr()?,
        Zval::Ref(r) => {
            let mut inner = r.0.val.try_borrow_mut().ok()?;
            let Zval::Arr(arr) = &mut *inner else {
                return None;
            };
            ArrayHandle::get_mut(arr)?.jit_packed_slice_ptr()?
        }
        _ => return None,
    };
    // Verify every slot has tag == `slot_tag_long` so in-place native reads &
    // writes cannot fail a type check mid-function.
    let base = ptr as *const u8;
    let tag_long = abi.slot_tag_long;
    for i in 0..len {
        let tag = unsafe { *base.add(i * 16) };
        if tag != tag_long {
            return None;
        }
    }
    Some((ptr, len))
}

// ============================================================================
// Kind 1 & Kind 2: Pure Int Functions + Packed-Int-Array-By-Ref Functions
// ============================================================================

fn compile_int_func(func: &FuncRef, oa: &OpArray) -> Option<CompiledFunc> {
    let num_params = func.params.len();
    if num_params > 4 || func.required as usize != num_params {
        return None;
    }
    for p in &func.params {
        if p.by_ref {
            return None;
        }
        if let Some(ty) = &p.ty
            && ty.mask & mask::LONG == 0
        {
            return None;
        }
    }
    let returns_void = func
        .ret_type
        .as_ref()
        .is_some_and(|rt| rt.mask == mask::VOID);
    if !returns_void
        && let Some(rt) = &func.ret_type
        && rt.mask & (mask::LONG | mask::FALSE | mask::TRUE) == 0
    {
        return None;
    }

    let (entry, returns_bool) =
        compile_int_or_array_body(func, oa, false, num_params, returns_void)?;
    if !returns_void && let Some(rt) = &func.ret_type {
        if returns_bool && rt.mask & (mask::FALSE | mask::TRUE) != (mask::FALSE | mask::TRUE) {
            return None;
        }
        if !returns_bool && rt.mask & mask::LONG == 0 {
            return None;
        }
    }
    Some(CompiledFunc::IntFunc {
        entry: unsafe { std::mem::transmute::<*const u8, IntFuncEntry>(entry) },
        num_params: num_params as u8,
        returns_void,
        returns_bool,
    })
}

fn compile_ref_array_int_func(func: &FuncRef, oa: &OpArray) -> Option<CompiledFunc> {
    let abi = ZvalAbi::get();
    if !abi.slot_size_16 {
        return None;
    }
    let num_params = func.params.len();
    // Param 0 is `array &$a`, followed by 1..=2 `int` params.
    if !(2..=3).contains(&num_params) || func.required as usize != num_params {
        return None;
    }
    if !func.params[0].by_ref {
        return None;
    }
    for p in &func.params[1..] {
        if p.by_ref {
            return None;
        }
        if let Some(ty) = &p.ty
            && ty.mask & mask::LONG == 0
        {
            return None;
        }
    }
    let returns_void = func
        .ret_type
        .as_ref()
        .is_some_and(|rt| rt.mask == mask::VOID);
    if !returns_void
        && let Some(rt) = &func.ret_type
        && rt.mask & mask::LONG == 0
    {
        return None;
    }

    let (entry, returns_bool) =
        compile_int_or_array_body(func, oa, true, num_params, returns_void)?;
    if returns_bool {
        return None;
    }
    Some(CompiledFunc::RefArrayIntFunc {
        entry: unsafe { std::mem::transmute::<*const u8, RefArrayFuncEntry>(entry) },
        num_int_params: (num_params - 1) as u8,
        returns_void,
    })
}

/// A leading comparison can guard a call that has never resolved. We may
/// restart from entry on its fallthrough because only parameter reads and
/// the comparison precede it. Require a straight-line integer continuation:
/// no other edges can enter the omitted arm or use a local defined there.
fn guarded_call_exit(oa: &OpArray, params: usize) -> Option<std::ops::Range<usize>> {
    let ops = &oa.ops;
    let cmp = ops.get(params)?;
    let branch = ops.get(params + 1)?;
    let start = params + 2;
    let end = branch.jmp as usize;
    if !matches!(
        cmp.code,
        Opcode::IsSmaller
            | Opcode::IsSmallerOrEqual
            | Opcode::IsIdentical
            | Opcode::IsNotIdentical
            | Opcode::IsEqual
            | Opcode::IsNotEqual
    ) || !matches!(branch.code, Opcode::JmpZ | Opcode::JmpNz)
        || branch.op1 != cmp.result
        || !matches!(cmp.result, Operand::Tmp(_))
        || !matches!(
            ops.get(start)?.code,
            Opcode::InitFcallByName | Opcode::InitNsFcallByName
        )
        || end <= start
        || end >= ops.len()
        || ops[end - 1].code != Opcode::Return
        || oa.cached_function(start).is_some()
        || !ops[..params].iter().all(|op| op.code == Opcode::Recv)
    {
        return None;
    }
    let input = |op| {
        matches!(op, Operand::Cv(cv) if (cv as usize) < params) || matches!(op, Operand::Const(_))
    };
    if !input(cmp.op1) || !input(cmp.op2) {
        return None;
    }
    let mut defined = HashSet::new();
    for op in &ops[end..] {
        let valid =
            |operand| input(operand) || matches!(operand, Operand::Tmp(t) if defined.contains(&t));
        match op.code {
            Opcode::Add
            | Opcode::Sub
            | Opcode::Mul
            | Opcode::BwAnd
            | Opcode::BwOr
            | Opcode::BwXor
                if valid(op.op1) && valid(op.op2) =>
            {
                let Operand::Tmp(t) = op.result else {
                    return None;
                };
                defined.insert(t);
            }
            Opcode::Return | Opcode::VerifyReturnType if valid(op.op1) => {}
            _ => return None,
        }
    }
    Some(start..end)
}

/// Shared compiler for `IntFunc` and `RefArrayIntFunc` (both operate on
/// unboxed `i64` locals/tmps, loops, branches, and direct `bl self_entry` recursion!).
/// Returns `(code_ptr, returns_bool)`.
fn compile_int_or_array_body(
    func: &FuncRef,
    oa: &OpArray,
    has_ref_array: bool,
    num_params: usize,
    returns_void: bool,
) -> Option<(*const u8, bool)> {
    let ops = &oa.ops;
    let literals = &oa.literals;
    let self_func_ptr = &**func as *const Func;

    let exit = if has_ref_array {
        None
    } else {
        guarded_call_exit(oa, num_params)
    };
    // Pass 1: Validate the native region and locate self-recursive calls.
    // Supports arbitrary nested straight-line self-calls like `ack($m - 1, ack($m, $n - 1))`.
    // Each `Send*` captures its argument at evaluation time into `(call_depth, arg_idx)`
    // so subsequent argument expressions or nested calls can safely reuse `Tmp` slots or mutate CVs!
    let mut call_stack: Vec<Vec<Operand>> = Vec::new();
    let mut max_call_depth: usize = 0;
    let mut send_targets: HashMap<usize, (usize, usize)> = HashMap::new(); // send_ip -> (depth, arg_idx)
    let mut do_fcall_map: HashMap<usize, (usize, Operand)> = HashMap::new(); // do_ip -> (depth, result)
    let mut all_cvs: HashSet<u32> = HashSet::new();
    let mut all_tmps: HashSet<u32> = HashSet::new();
    let mut bool_tmps: HashSet<u32> = HashSet::new();
    let mut seen_ret_bool: Option<bool> = None;
    let mut internal_targets: HashSet<usize> = HashSet::new();

    for i in 0..num_params {
        if !(has_ref_array && i == 0) {
            all_cvs.insert(i as u32);
        }
    }

    let mut ip = 0usize;
    while ip < ops.len() {
        if let Some(range) = &exit
            && ip == range.start
        {
            ip = range.end;
            continue;
        }
        let op = &ops[ip];
        match op.code {
            Opcode::Recv | Opcode::Nop | Opcode::Free | Opcode::Ticks => {
                ip += 1;
            }
            Opcode::VerifyReturnType => {
                if !op.op1.is_unused() {
                    collect_cv_tmp(op.op1, has_ref_array, &mut all_cvs, &mut all_tmps)?;
                    if let Operand::Tmp(t) = op.result {
                        all_tmps.insert(t);
                        if matches!(op.op1, Operand::Tmp(s) if bool_tmps.contains(&s)) {
                            bool_tmps.insert(t);
                        } else {
                            bool_tmps.remove(&t);
                        }
                    }
                }
                ip += 1;
            }
            Opcode::Add
            | Opcode::Sub
            | Opcode::Mul
            | Opcode::Mod
            | Opcode::Sl
            | Opcode::Sr
            | Opcode::BwAnd
            | Opcode::BwOr
            | Opcode::BwXor
            | Opcode::FusedBitAndFetchDim
            | Opcode::FusedBitAndFetchDimAdd => {
                if matches!(op.op1, Operand::Tmp(s) if bool_tmps.contains(&s))
                    || matches!(op.op2, Operand::Tmp(s) if bool_tmps.contains(&s))
                {
                    return None;
                }
                collect_cv_tmp(op.op1, has_ref_array, &mut all_cvs, &mut all_tmps)?;
                collect_cv_tmp(op.op2, has_ref_array, &mut all_cvs, &mut all_tmps)?;
                collect_dst_tmp(op.result, &mut all_tmps)?;
                if let Operand::Tmp(t) = op.result {
                    bool_tmps.remove(&t);
                }
                ip += 1;
            }
            Opcode::BwNot => {
                if matches!(op.op1, Operand::Tmp(s) if bool_tmps.contains(&s)) {
                    return None;
                }
                collect_cv_tmp(op.op1, has_ref_array, &mut all_cvs, &mut all_tmps)?;
                collect_dst_tmp(op.result, &mut all_tmps)?;
                if let Operand::Tmp(t) = op.result {
                    bool_tmps.remove(&t);
                }
                ip += 1;
            }
            Opcode::Bool | Opcode::BoolNot => {
                collect_cv_tmp(op.op1, has_ref_array, &mut all_cvs, &mut all_tmps)?;
                collect_dst_tmp(op.result, &mut all_tmps)?;
                if let Operand::Tmp(t) = op.result {
                    bool_tmps.insert(t);
                }
                ip += 1;
            }
            Opcode::QmAssign | Opcode::CopyTmp => {
                collect_cv_tmp(op.op1, has_ref_array, &mut all_cvs, &mut all_tmps)?;
                collect_dst_tmp(op.result, &mut all_tmps)?;
                if let Operand::Tmp(t) = op.result {
                    if matches!(op.op1, Operand::Tmp(s) if bool_tmps.contains(&s)) {
                        bool_tmps.insert(t);
                    } else {
                        bool_tmps.remove(&t);
                    }
                }
                ip += 1;
            }
            Opcode::IsSmaller
            | Opcode::IsSmallerOrEqual
            | Opcode::IsIdentical
            | Opcode::IsNotIdentical
            | Opcode::IsEqual
            | Opcode::IsNotEqual => {
                if matches!(op.op1, Operand::Tmp(s) if bool_tmps.contains(&s))
                    || matches!(op.op2, Operand::Tmp(s) if bool_tmps.contains(&s))
                {
                    return None;
                }
                collect_cv_tmp(op.op1, has_ref_array, &mut all_cvs, &mut all_tmps)?;
                collect_cv_tmp(op.op2, has_ref_array, &mut all_cvs, &mut all_tmps)?;
                collect_dst_tmp(op.result, &mut all_tmps)?;
                if let Operand::Tmp(t) = op.result {
                    bool_tmps.insert(t);
                }
                ip += 1;
            }
            Opcode::Assign => {
                let Operand::Cv(dst) = op.op1 else {
                    return None;
                };
                if has_ref_array && dst == 0 {
                    return None;
                }
                if matches!(op.op2, Operand::Tmp(s) if bool_tmps.contains(&s)) {
                    return None;
                }
                all_cvs.insert(dst);
                collect_cv_tmp(op.op2, has_ref_array, &mut all_cvs, &mut all_tmps)?;
                if let Operand::Tmp(t) = op.result {
                    all_tmps.insert(t);
                    bool_tmps.remove(&t);
                }
                ip += 1;
            }
            Opcode::AssignOp => {
                let Operand::Cv(dst) = op.op1 else {
                    return None;
                };
                if has_ref_array && dst == 0 {
                    return None;
                }
                if matches!(op.op2, Operand::Tmp(s) if bool_tmps.contains(&s)) {
                    return None;
                }
                all_cvs.insert(dst);
                collect_cv_tmp(op.op2, has_ref_array, &mut all_cvs, &mut all_tmps)?;
                if let Operand::Tmp(t) = op.result {
                    all_tmps.insert(t);
                    bool_tmps.remove(&t);
                }
                ip += 1;
            }
            Opcode::PreInc | Opcode::PostInc | Opcode::PreDec | Opcode::PostDec => {
                let Operand::Cv(dst) = op.op1 else {
                    return None;
                };
                if has_ref_array && dst == 0 {
                    return None;
                }
                all_cvs.insert(dst);
                if let Operand::Tmp(t) = op.result {
                    all_tmps.insert(t);
                }
                ip += 1;
            }
            Opcode::Jmp => {
                if !call_stack.is_empty() {
                    return None;
                }
                internal_targets.insert(op.jmp as usize);
                ip += 1;
            }
            Opcode::JmpZ | Opcode::JmpNz => {
                if !call_stack.is_empty() {
                    return None;
                }
                collect_cv_tmp(op.op1, has_ref_array, &mut all_cvs, &mut all_tmps)?;
                internal_targets.insert(op.jmp as usize);
                ip += 1;
            }
            Opcode::JmpZEx | Opcode::JmpNzEx => {
                if !call_stack.is_empty() {
                    return None;
                }
                collect_cv_tmp(op.op1, has_ref_array, &mut all_cvs, &mut all_tmps)?;
                collect_dst_tmp(op.result, &mut all_tmps)?;
                if let Operand::Tmp(t) = op.result {
                    bool_tmps.insert(t);
                }
                internal_targets.insert(op.jmp as usize);
                ip += 1;
            }
            Opcode::FetchDimR | Opcode::FetchDimIs if has_ref_array => {
                if op.op1 != Operand::Cv(0) {
                    return None;
                }
                collect_cv_tmp(op.op2, has_ref_array, &mut all_cvs, &mut all_tmps)?;
                collect_dst_tmp(op.result, &mut all_tmps)?;
                ip += 1;
            }
            Opcode::AssignDim if has_ref_array => {
                if op.op1 != Operand::Cv(0) || !op.result.is_unused() || op.op2.is_unused() {
                    return None;
                }
                let data_op = ops.get(ip + 1)?;
                if data_op.code != Opcode::OpData {
                    return None;
                }
                collect_cv_tmp(op.op2, has_ref_array, &mut all_cvs, &mut all_tmps)?;
                collect_cv_tmp(data_op.op1, has_ref_array, &mut all_cvs, &mut all_tmps)?;
                ip += 2;
            }
            Opcode::InitFcallByName | Opcode::InitNsFcallByName => {
                // Only support direct self-recursion here (verified via fn_cache or name match!).
                let is_self = oa
                    .cached_function(ip)
                    .is_some_and(|f| std::ptr::eq(&*f as *const Func, self_func_ptr))
                    || match op.op2 {
                        Operand::Const(ci) => matches!(
                            literals.get(ci as usize),
                            Some(Zval::Str(name)) if name.eq_ignore_ascii_case(func.name.as_bytes())
                        ),
                        _ => false,
                    };
                if !is_self {
                    return None;
                }
                call_stack.push(Vec::new());
                if call_stack.len() > max_call_depth {
                    max_call_depth = call_stack.len();
                }
                ip += 1;
            }
            Opcode::SendVal | Opcode::SendVar | Opcode::SendVarEx | Opcode::SendRef => {
                if !op.op2.is_unused() {
                    return None;
                }
                if matches!(op.op1, Operand::Tmp(s) if bool_tmps.contains(&s)) {
                    return None;
                }
                let depth = call_stack.len().checked_sub(1)?;
                let arg_idx = call_stack[depth].len();
                if !(has_ref_array && arg_idx == 0 && op.op1 == Operand::Cv(0)) {
                    collect_cv_tmp(op.op1, has_ref_array, &mut all_cvs, &mut all_tmps)?;
                }
                call_stack[depth].push(op.op1);
                send_targets.insert(ip, (depth, arg_idx));
                ip += 1;
            }
            Opcode::DoFcall => {
                let depth = call_stack.len().checked_sub(1)?;
                let args = call_stack.pop()?;
                if args.len() != num_params {
                    return None;
                }
                if has_ref_array && args[0] != Operand::Cv(0) {
                    return None;
                }
                if let Operand::Tmp(t) = op.result {
                    all_tmps.insert(t);
                    bool_tmps.remove(&t);
                }
                do_fcall_map.insert(ip, (depth, op.result));
                ip += 1;
            }
            Opcode::Return => {
                if !call_stack.is_empty() {
                    return None;
                }
                if !op.op1.is_unused() {
                    if op.ext == crate::opcode::IMPLICIT_RETURN && is_null_const(literals, op.op1) {
                        // Implicit trailing `return null;` (unreachable if function returns int,
                        // or returns null via deopt if control ever falls off the end).
                    } else if returns_void {
                        if !is_null_const(literals, op.op1) {
                            return None;
                        }
                    } else {
                        let is_bool = matches!(op.op1, Operand::Tmp(t) if bool_tmps.contains(&t));
                        match seen_ret_bool {
                            None => seen_ret_bool = Some(is_bool),
                            Some(prev) if prev != is_bool => return None,
                            _ => {}
                        }
                        collect_cv_tmp(op.op1, has_ref_array, &mut all_cvs, &mut all_tmps)?;
                    }
                }
                ip += 1;
            }
            _ => return None,
        }
    }

    if !call_stack.is_empty() {
        return None;
    }

    // Pass 2: Allocate callee-saved GPRs & stack slots for CVs, TMPs, and array view.
    let mut sa = SlotAlloc::new();
    let arr_ptr_loc = has_ref_array.then(|| sa.alloc());
    let arr_len_loc = has_ref_array.then(|| sa.alloc());

    let mut cv_locs: HashMap<u32, Loc> = HashMap::new();
    let mut sorted_cvs: Vec<u32> = all_cvs.into_iter().collect();
    sorted_cvs.sort_unstable();
    for cv in sorted_cvs {
        cv_locs.insert(cv, sa.alloc());
    }

    let mut tmp_locs: HashMap<u32, Loc> = HashMap::new();
    let mut sorted_tmps: Vec<u32> = all_tmps.into_iter().collect();
    sorted_tmps.sort_unstable();
    for t in sorted_tmps {
        tmp_locs.insert(t, sa.alloc());
    }

    let mut call_arg_locs: HashMap<(usize, usize), Loc> = HashMap::new();
    let first_val_arg = usize::from(has_ref_array);
    for d in 0..max_call_depth {
        for arg_idx in first_val_arg..num_params {
            call_arg_locs.insert((d, arg_idx), sa.alloc());
        }
    }

    let frame_size = align_frame_size(sa.next_stack);
    if frame_size >= 4080 {
        return None;
    }

    // Pass 3: Emit native machine code!
    let mut a = Assembler::new();
    let entry_lbl = a.label();
    let deopt_lbl = a.label();
    let epilogue_lbl = a.label();

    a.bind(entry_lbl);
    a.emit_func_prologue(frame_size);

    // Check recursion depth & timeout on entry.
    a.subs_imm(REG_DEPTH, ARG0, 1);
    a.b_cond(Cond::Le, deopt_lbl);
    a.subs_imm(REG_TIMEOUT, ARG1, 1);
    a.b_cond(Cond::Le, deopt_lbl);

    // Bind incoming arguments from ARG2..ARG5 into allocated CV / array locations.
    if has_ref_array {
        store(&mut a, arr_ptr_loc.unwrap(), ARG2);
        store(&mut a, arr_len_loc.unwrap(), ARG3);
        let arg_regs = [ARG4, ARG5];
        for i in 1..num_params {
            store(&mut a, cv_locs[&(i as u32)], arg_regs[i - 1]);
        }
    } else {
        let arg_regs = [ARG2, ARG3, ARG4, ARG5];
        for i in 0..num_params {
            store(&mut a, cv_locs[&(i as u32)], arg_regs[i]);
        }
    }

    let ip_labels: Vec<Label> = (0..ops.len()).map(|_| a.label()).collect();

    let mut ip = 0usize;
    while ip < ops.len() {
        a.bind(ip_labels[ip]);
        #[cfg(feature = "jit-profile")]
        a.region("body", Some(ip));
        if let Some(range) = &exit
            && ip == range.start
        {
            a.b(deopt_lbl);
            ip = range.end;
            continue;
        }
        let op = &ops[ip];
        match op.code {
            Opcode::Recv
            | Opcode::Nop
            | Opcode::Free
            | Opcode::Ticks
            | Opcode::InitFcallByName
            | Opcode::InitNsFcallByName => {
                ip += 1;
            }
            Opcode::SendVal | Opcode::SendVar | Opcode::SendVarEx | Opcode::SendRef => {
                let &(d, arg_idx) = send_targets.get(&ip)?;
                if !(has_ref_array && arg_idx == 0) {
                    load_int_op(&mut a, SCR0, op.op1, literals, &cv_locs, &tmp_locs)?;
                    store(&mut a, call_arg_locs[&(d, arg_idx)], SCR0);
                }
                ip += 1;
            }
            Opcode::VerifyReturnType => {
                if !op.op1.is_unused()
                    && let Operand::Tmp(dst) = op.result
                {
                    load_int_op(&mut a, SCR0, op.op1, literals, &cv_locs, &tmp_locs)?;
                    store(&mut a, tmp_locs[&dst], SCR0);
                }
                ip += 1;
            }
            Opcode::DoFcall => {
                let &(d, res_op) = do_fcall_map.get(&ip)?;
                a.mov(ARG0, REG_DEPTH);
                a.mov(ARG1, REG_TIMEOUT);
                if has_ref_array {
                    load(&mut a, ARG2, arr_ptr_loc.unwrap());
                    load(&mut a, ARG3, arr_len_loc.unwrap());
                    let arg_regs = [ARG4, ARG5];
                    for arg_idx in 1..num_params {
                        load(&mut a, arg_regs[arg_idx - 1], call_arg_locs[&(d, arg_idx)]);
                    }
                } else {
                    let arg_regs = [ARG2, ARG3, ARG4, ARG5];
                    for arg_idx in 0..num_params {
                        load(&mut a, arg_regs[arg_idx], call_arg_locs[&(d, arg_idx)]);
                    }
                }
                a.bl(entry_lbl);
                a.cbnz(RET0, deopt_lbl);
                if let Operand::Tmp(dst) = res_op {
                    store(&mut a, tmp_locs[&dst], RET1);
                }
                ip += 1;
            }
            Opcode::QmAssign | Opcode::CopyTmp => {
                let Operand::Tmp(dst) = op.result else {
                    return None;
                };
                load_int_op(&mut a, SCR0, op.op1, literals, &cv_locs, &tmp_locs)?;
                store(&mut a, tmp_locs[&dst], SCR0);
                ip += 1;
            }
            Opcode::Assign => {
                let Operand::Cv(dst) = op.op1 else {
                    return None;
                };
                load_int_op(&mut a, SCR0, op.op2, literals, &cv_locs, &tmp_locs)?;
                store(&mut a, cv_locs[&dst], SCR0);
                if let Operand::Tmp(t) = op.result {
                    store(&mut a, tmp_locs[&t], SCR0);
                }
                ip += 1;
            }
            Opcode::AssignOp => {
                let Operand::Cv(dst) = op.op1 else {
                    return None;
                };
                let bin_code = crate::vm::paths::opcode_from_ext(op.ext);
                emit_int_binop(
                    &mut a,
                    bin_code,
                    op.op1,
                    op.op2,
                    cv_locs[&dst],
                    deopt_lbl,
                    literals,
                    &cv_locs,
                    &tmp_locs,
                )?;
                if let Operand::Tmp(t) = op.result {
                    load(&mut a, SCR0, cv_locs[&dst]);
                    store(&mut a, tmp_locs[&t], SCR0);
                }
                ip += 1;
            }
            Opcode::PreInc | Opcode::PostInc | Opcode::PreDec | Opcode::PostDec => {
                let Operand::Cv(dst) = op.op1 else {
                    return None;
                };
                let loc = cv_locs[&dst];
                let is_inc = matches!(op.code, Opcode::PreInc | Opcode::PostInc);
                let is_post = matches!(op.code, Opcode::PostInc | Opcode::PostDec);
                load(&mut a, SCR0, loc);
                if is_post && let Operand::Tmp(t) = op.result {
                    store(&mut a, tmp_locs[&t], SCR0);
                }
                if is_inc {
                    a.adds_imm(SCR1, SCR0, 1);
                } else {
                    a.subs_imm(SCR1, SCR0, 1);
                }
                a.b_cond(Cond::Vs, deopt_lbl);
                store(&mut a, loc, SCR1);
                if !is_post && let Operand::Tmp(t) = op.result {
                    store(&mut a, tmp_locs[&t], SCR1);
                }
                ip += 1;
            }
            Opcode::Add
            | Opcode::Sub
            | Opcode::Mul
            | Opcode::Mod
            | Opcode::Sl
            | Opcode::Sr
            | Opcode::BwAnd
            | Opcode::BwOr
            | Opcode::BwXor
            | Opcode::FusedBitAndFetchDim
            | Opcode::FusedBitAndFetchDimAdd => {
                let Operand::Tmp(dst) = op.result else {
                    return None;
                };
                let eff = match op.code {
                    Opcode::FusedBitAndFetchDim | Opcode::FusedBitAndFetchDimAdd => Opcode::BwAnd,
                    other => other,
                };
                emit_int_binop(
                    &mut a,
                    eff,
                    op.op1,
                    op.op2,
                    tmp_locs[&dst],
                    deopt_lbl,
                    literals,
                    &cv_locs,
                    &tmp_locs,
                )?;
                ip += 1;
            }
            Opcode::BwNot => {
                let Operand::Tmp(dst) = op.result else {
                    return None;
                };
                load_int_op(&mut a, SCR0, op.op1, literals, &cv_locs, &tmp_locs)?;
                a.mvn(SCR0, SCR0);
                store(&mut a, tmp_locs[&dst], SCR0);
                ip += 1;
            }
            Opcode::Bool | Opcode::BoolNot => {
                let Operand::Tmp(dst) = op.result else {
                    return None;
                };
                load_int_op(&mut a, SCR0, op.op1, literals, &cv_locs, &tmp_locs)?;
                a.cmp_imm(SCR0, 0);
                a.cset(
                    SCR0,
                    if op.code == Opcode::Bool {
                        Cond::Ne
                    } else {
                        Cond::Eq
                    },
                );
                store(&mut a, tmp_locs[&dst], SCR0);
                ip += 1;
            }
            Opcode::IsSmaller
            | Opcode::IsSmallerOrEqual
            | Opcode::IsIdentical
            | Opcode::IsNotIdentical
            | Opcode::IsEqual
            | Opcode::IsNotEqual => {
                let Operand::Tmp(dst) = op.result else {
                    return None;
                };
                load_int_op(&mut a, SCR0, op.op1, literals, &cv_locs, &tmp_locs)?;
                load_int_op(&mut a, SCR1, op.op2, literals, &cv_locs, &tmp_locs)?;
                a.cmp(SCR0, SCR1);
                let cond = match op.code {
                    Opcode::IsSmaller => Cond::Lt,
                    Opcode::IsSmallerOrEqual => Cond::Le,
                    Opcode::IsIdentical | Opcode::IsEqual => Cond::Eq,
                    Opcode::IsNotIdentical | Opcode::IsNotEqual => Cond::Ne,
                    _ => return None,
                };
                if ip + 1 < ops.len()
                    && !internal_targets.contains(&(ip + 1))
                    && matches!(ops[ip + 1].code, Opcode::JmpZ | Opcode::JmpNz)
                    && ops[ip + 1].op1 == op.result
                {
                    let branch = &ops[ip + 1];
                    let take = if branch.code == Opcode::JmpNz {
                        cond
                    } else {
                        cond.invert()
                    };
                    let target = branch.jmp as usize;
                    if target <= ip + 1 {
                        let skip = a.label();
                        a.b_cond(take.invert(), skip);
                        a.subs_imm(REG_TIMEOUT, REG_TIMEOUT, 1);
                        a.b_cond(Cond::Le, deopt_lbl);
                        a.b(ip_labels[target]);
                        a.bind(skip);
                    } else {
                        a.b_cond(take, ip_labels[target]);
                    }
                    ip += 2;
                } else {
                    a.cset(SCR0, cond);
                    store(&mut a, tmp_locs[&dst], SCR0);
                    ip += 1;
                }
            }
            Opcode::Jmp => {
                let target = op.jmp as usize;
                if target <= ip {
                    a.subs_imm(REG_TIMEOUT, REG_TIMEOUT, 1);
                    a.b_cond(Cond::Le, deopt_lbl);
                }
                a.b(ip_labels[target]);
                ip += 1;
            }
            Opcode::JmpZ | Opcode::JmpNz => {
                load_int_op(&mut a, SCR0, op.op1, literals, &cv_locs, &tmp_locs)?;
                a.cmp_imm(SCR0, 0);
                let take = if op.code == Opcode::JmpNz {
                    Cond::Ne
                } else {
                    Cond::Eq
                };
                let target = op.jmp as usize;
                if target <= ip {
                    let skip = a.label();
                    a.b_cond(take.invert(), skip);
                    a.subs_imm(REG_TIMEOUT, REG_TIMEOUT, 1);
                    a.b_cond(Cond::Le, deopt_lbl);
                    a.b(ip_labels[target]);
                    a.bind(skip);
                } else {
                    a.b_cond(take, ip_labels[target]);
                }
                ip += 1;
            }
            Opcode::JmpZEx | Opcode::JmpNzEx => {
                let Operand::Tmp(dst) = op.result else {
                    return None;
                };
                load_int_op(&mut a, SCR0, op.op1, literals, &cv_locs, &tmp_locs)?;
                a.cmp_imm(SCR0, 0);
                a.cset(SCR1, Cond::Ne);
                store(&mut a, tmp_locs[&dst], SCR1);
                let take = if op.code == Opcode::JmpNzEx {
                    Cond::Ne
                } else {
                    Cond::Eq
                };
                a.b_cond(take, ip_labels[op.jmp as usize]);
                ip += 1;
            }
            Opcode::FetchDimR | Opcode::FetchDimIs if has_ref_array => {
                let Operand::Tmp(dst) = op.result else {
                    return None;
                };
                load_int_op(&mut a, SCR0, op.op2, literals, &cv_locs, &tmp_locs)?;
                load(&mut a, SCR1, arr_len_loc.unwrap());
                a.cmp(SCR0, SCR1);
                a.b_cond(Cond::Hs, deopt_lbl);
                load(&mut a, SCR1, arr_ptr_loc.unwrap());
                a.add_lsl(SCR1, SCR1, SCR0, 4);
                // All slots in `0..arr_len` were pre-verified to be Inline(Long)!
                a.ldr(SCR0, SCR1, 8);
                store(&mut a, tmp_locs[&dst], SCR0);
                ip += 1;
            }
            Opcode::AssignDim if has_ref_array => {
                let data_op = &ops[ip + 1];
                load_int_op(&mut a, SCR0, op.op2, literals, &cv_locs, &tmp_locs)?;
                load(&mut a, SCR1, arr_len_loc.unwrap());
                a.cmp(SCR0, SCR1);
                a.b_cond(Cond::Hs, deopt_lbl);
                load_int_op(&mut a, SCR2, data_op.op1, literals, &cv_locs, &tmp_locs)?;
                load(&mut a, SCR1, arr_ptr_loc.unwrap());
                a.add_lsl(SCR1, SCR1, SCR0, 4);
                // Overwrite 8-byte payload in-place (tag byte is already SLOT_TAG_LONG!).
                a.str(SCR2, SCR1, 8);
                ip += 2;
            }
            Opcode::Return => {
                if returns_void || op.op1.is_unused() {
                    a.movz(RET1, 0, 0);
                    a.movz(RET0, 0, 0); // status = OK
                    a.b(epilogue_lbl);
                } else if op.ext == crate::opcode::IMPLICIT_RETURN
                    && is_null_const(literals, op.op1)
                {
                    a.b(deopt_lbl);
                } else {
                    load_int_op(&mut a, RET1, op.op1, literals, &cv_locs, &tmp_locs)?;
                    a.movz(RET0, 0, 0); // status = OK
                    a.b(epilogue_lbl);
                }
                ip += 1;
            }
            _ => return None,
        }
    }

    // Deopt exit: status = 1.
    a.bind(deopt_lbl);
    #[cfg(feature = "jit-profile")]
    a.region("slow", None);
    a.movz(RET0, 1, 0);
    a.movz(RET1, 0, 0);

    // Epilogue.
    a.bind(epilogue_lbl);
    #[cfg(feature = "jit-profile")]
    a.region("return", None);
    a.emit_func_epilogue(frame_size);

    let returns_bool = seen_ret_bool.unwrap_or(false);
    if returns_bool && !do_fcall_map.is_empty() {
        // Recursive functions returning bool would need bool-aware self-call results.
        return None;
    }

    #[cfg(feature = "jit-profile")]
    let map = std::mem::take(&mut a.profile);
    let words = a.finish()?;
    let (ptr, _size) = emit_code(words)?;
    #[cfg(feature = "jit-profile")]
    map.publish(ptr, _size, "function", func, oa);
    Some((ptr, returns_bool))
}

// ============================================================================
// Kind 3: Recursive & Polymorphic OOP Methods Returning `int` (with PICs!)
// ============================================================================

#[derive(Clone)]
enum PicArm {
    /// Target is the method currently being compiled -> direct `bl entry_lbl`!
    SelfCall { ce_id: ClassId },
    /// Target is a leaf `return $this->prop;` method -> inline property load!
    InlinePropReturn { ce_id: ClassId, prop_slot: usize },
    /// Target is a leaf `return <const int>;` method -> inline constant!
    InlineConstReturn { ce_id: ClassId, value: i64 },
    /// Target is another already-JIT-compiled 0-arg `ObjMethodInt` -> direct `blr`!
    DirectObjCall {
        ce_id: ClassId,
        entry: ObjMethodEntry,
    },
}

#[derive(Clone)]
struct ObjCallPlan {
    recv_tmp: u32,
    arms: Vec<PicArm>,
    res_op: Operand,
}

fn compile_obj_method_int(func: &FuncRef, oa: &OpArray, this_obj: &ZObj) -> Option<CompiledFunc> {
    let abi = ZvalAbi::get();
    if !abi.zobj_fast_layout {
        return None;
    }
    let num_params = func.params.len();
    if num_params > 2 || func.required as usize != num_params {
        return None;
    }
    for p in &func.params {
        if p.by_ref {
            return None;
        }
        if let Some(ty) = &p.ty
            && ty.mask & mask::LONG == 0
        {
            return None;
        }
    }
    if let Some(rt) = &func.ret_type
        && rt.mask & mask::LONG == 0
    {
        return None;
    }

    let expected_ce = this_obj.ce();
    let expected_ce_id = expected_ce.id;
    let self_func_ptr = &**func as *const Func;
    let ops = &oa.ops;
    let literals = &oa.literals;

    // Classify every Tmp in the method as either `Int` or `PropVal(slot)` (holding a Zval tag+payload
    // read from `$this->prop` — which might be `Null`, `Obj`, or `Long`!).
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum TmpKind {
        Int,
        /// A raw 16-byte Zval `(tag_byte, payload_u64)` loaded from `$this->prop`.
        RawProp,
    }

    let mut prop_slots: HashMap<usize, usize> = HashMap::new(); // FetchObjR ip -> slot_idx
    let mut tmp_kinds: HashMap<u32, TmpKind> = HashMap::new();
    let mut call_plans: HashMap<usize, ObjCallPlan> = HashMap::new(); // DoFcall ip -> plan
    let mut all_cvs: HashSet<u32> = HashSet::new();
    let mut internal_targets: HashSet<usize> = HashSet::new();

    for i in 0..num_params {
        all_cvs.insert(i as u32);
    }

    // Track pending method call (InitMethodCall -> DoFcall) while scanning.
    let mut pending_call: Option<(usize, u32)> = None; // (init_ip, recv_tmp)
    let mut ip = 0usize;
    while ip < ops.len() {
        let op = &ops[ip];
        match op.code {
            Opcode::Recv | Opcode::Nop | Opcode::Free | Opcode::Ticks => {
                ip += 1;
            }
            Opcode::VerifyReturnType => {
                if !op.op1.is_unused() {
                    check_obj_int_op(op.op1, literals, &mut all_cvs, &tmp_kinds)?;
                    if let Operand::Tmp(dst) = op.result {
                        tmp_kinds.insert(dst, TmpKind::Int);
                    }
                }
                ip += 1;
            }
            Opcode::FetchObjR | Opcode::FetchObjIs => {
                if !op.op1.is_unused() {
                    return None;
                }
                let Operand::Tmp(dst) = op.result else {
                    return None;
                };
                let slot = resolve_this_prop_slot(expected_ce, oa, op, func.scope)?;
                prop_slots.insert(ip, slot);
                // Peek if used as an object receiver or null-compared (`=== null`).
                // Always store raw `(tag, payload)` in 2 slots for RawProp so it can be
                // used as int, null-tested, OR method-call receiver!
                tmp_kinds.insert(dst, TmpKind::RawProp);
                ip += 1;
            }
            Opcode::IsIdentical | Opcode::IsNotIdentical => {
                let Operand::Tmp(dst) = op.result else {
                    return None;
                };
                // Allow either `RawProp === null` or `Int === Int`.
                let is_null_cmp = (matches!(op.op1, Operand::Tmp(t) if tmp_kinds.get(&t) == Some(&TmpKind::RawProp))
                    && is_null_const(literals, op.op2))
                    || (matches!(op.op2, Operand::Tmp(t) if tmp_kinds.get(&t) == Some(&TmpKind::RawProp))
                        && is_null_const(literals, op.op1));
                if !is_null_cmp {
                    check_obj_int_op(op.op1, literals, &mut all_cvs, &tmp_kinds)?;
                    check_obj_int_op(op.op2, literals, &mut all_cvs, &tmp_kinds)?;
                }
                tmp_kinds.insert(dst, TmpKind::Int);
                ip += 1;
            }
            Opcode::IsSmaller | Opcode::IsSmallerOrEqual | Opcode::IsEqual | Opcode::IsNotEqual => {
                let Operand::Tmp(dst) = op.result else {
                    return None;
                };
                check_obj_int_op(op.op1, literals, &mut all_cvs, &tmp_kinds)?;
                check_obj_int_op(op.op2, literals, &mut all_cvs, &tmp_kinds)?;
                tmp_kinds.insert(dst, TmpKind::Int);
                ip += 1;
            }
            Opcode::Add
            | Opcode::Sub
            | Opcode::Mul
            | Opcode::BwAnd
            | Opcode::BwOr
            | Opcode::BwXor
            | Opcode::Sl
            | Opcode::Sr => {
                let Operand::Tmp(dst) = op.result else {
                    return None;
                };
                check_obj_int_op(op.op1, literals, &mut all_cvs, &tmp_kinds)?;
                check_obj_int_op(op.op2, literals, &mut all_cvs, &tmp_kinds)?;
                tmp_kinds.insert(dst, TmpKind::Int);
                ip += 1;
            }
            Opcode::QmAssign | Opcode::CopyTmp => {
                let Operand::Tmp(dst) = op.result else {
                    return None;
                };
                check_obj_int_op(op.op1, literals, &mut all_cvs, &tmp_kinds)?;
                tmp_kinds.insert(dst, TmpKind::Int);
                ip += 1;
            }
            Opcode::Jmp => {
                internal_targets.insert(op.jmp as usize);
                ip += 1;
            }
            Opcode::JmpZ | Opcode::JmpNz => {
                check_obj_int_op(op.op1, literals, &mut all_cvs, &tmp_kinds)?;
                internal_targets.insert(op.jmp as usize);
                ip += 1;
            }
            Opcode::InitMethodCall => {
                if pending_call.is_some() {
                    return None;
                }
                let Operand::Tmp(recv_tmp) = op.op1 else {
                    return None;
                };
                if tmp_kinds.get(&recv_tmp) != Some(&TmpKind::RawProp) {
                    return None;
                }
                pending_call = Some((ip, recv_tmp));
                ip += 1;
            }
            Opcode::DoFcall => {
                let (init_ip, recv_tmp) = pending_call.take()?;
                let init_op = &ops[init_ip];
                let site = init_op.ext & !crate::opcode::METHOD_NAME_LOWERCASE;
                if site == 0 {
                    return None;
                }
                let call_name = match init_op.op2 {
                    Operand::Const(mi) => match literals.get(mi as usize) {
                        Some(Zval::Str(s)) => Some(s.as_bytes()),
                        _ => None,
                    },
                    _ => None,
                };
                // Gather PIC candidates from this site AND any sibling call site
                // in the same OpArray targeting the same method name (so cold
                // right branches like `$this->r->check()` inherit `$this->l->check()`).
                let mut seen_classes: Vec<(ClassId, usize)> = oa.method_cache.entries_at(site);
                if let Some(mname) = call_name {
                    for other in ops.iter() {
                        if other.code == Opcode::InitMethodCall {
                            let other_site = other.ext & !crate::opcode::METHOD_NAME_LOWERCASE;
                            if other_site != 0
                                && other_site != site
                                && let Operand::Const(omi) = other.op2
                                && let Some(Zval::Str(os)) = literals.get(omi as usize)
                                && os.as_bytes().eq_ignore_ascii_case(mname)
                            {
                                for (cid, midx) in oa.method_cache.entries_at(other_site) {
                                    if !seen_classes.iter().any(|&(c, _)| c == cid) {
                                        seen_classes.push((cid, midx));
                                    }
                                }
                            }
                        }
                    }
                }
                // Build PIC arms from discovered `(ClassId, method_index)` entries!
                let mut arms = Vec::new();
                let mut has_self_arm = false;
                for (cid, midx) in seen_classes {
                    let target_ce = crate::class::class_by_id(cid);
                    let Some((_, target_func)) = target_ce.methods.get_index(midx) else {
                        continue;
                    };
                    if std::ptr::eq(&**target_func as *const Func, self_func_ptr) {
                        arms.push(PicArm::SelfCall { ce_id: cid });
                        if cid == expected_ce_id {
                            has_self_arm = true;
                        }
                    } else if let Some(arm) = classify_leaf_method(&target_ce, target_func) {
                        arms.push(arm);
                    } else if let FuncBody::User(target_oa) = &target_func.body
                        && let Some(entry) = target_oa.jit().compiled_obj_method_zero_arg(cid)
                    {
                        arms.push(PicArm::DirectObjCall { ce_id: cid, entry });
                    }
                }
                // If this call site calls our own method name and `expected_ce_id`
                // wasn't cached yet, include `SelfCall` directly!
                if !has_self_arm
                    && let Some(mname) = call_name
                    && mname.eq_ignore_ascii_case(func.name.as_bytes())
                {
                    arms.push(PicArm::SelfCall {
                        ce_id: expected_ce_id,
                    });
                }
                if arms.is_empty() {
                    return None;
                }
                if let Operand::Tmp(dst) = op.result {
                    tmp_kinds.insert(dst, TmpKind::Int);
                }
                call_plans.insert(
                    ip,
                    ObjCallPlan {
                        recv_tmp,
                        arms,
                        res_op: op.result,
                    },
                );
                ip += 1;
            }
            Opcode::Return => {
                if op.ext == crate::opcode::IMPLICIT_RETURN
                    && (op.op1.is_unused() || is_null_const(literals, op.op1))
                {
                    // Trailing unreachable implicit return.
                } else {
                    if op.op1.is_unused() {
                        return None;
                    }
                    check_obj_int_op(op.op1, literals, &mut all_cvs, &tmp_kinds)?;
                }
                ip += 1;
            }
            _ => return None,
        }
    }

    if pending_call.is_some() {
        return None;
    }

    // Pass 2: Allocate locations (`this_loc`, `cv_locs`, `tmp_int_locs`, `tmp_prop_locs`).
    let mut sa = SlotAlloc::new();
    let this_loc = sa.alloc();
    let mut cv_locs: HashMap<u32, Loc> = HashMap::new();
    let mut sorted_cvs: Vec<u32> = all_cvs.into_iter().collect();
    sorted_cvs.sort_unstable();
    for cv in sorted_cvs {
        cv_locs.insert(cv, sa.alloc());
    }
    let mut tmp_int_locs: HashMap<u32, Loc> = HashMap::new();
    let mut tmp_prop_locs: HashMap<u32, (Loc, Loc)> = HashMap::new(); // (tag_loc, payload_loc)
    let mut sorted_tmps: Vec<(u32, TmpKind)> = tmp_kinds.iter().map(|(&k, &v)| (k, v)).collect();
    sorted_tmps.sort_unstable_by_key(|(k, _)| *k);
    for (t, kind) in sorted_tmps {
        match kind {
            TmpKind::Int => {
                tmp_int_locs.insert(t, sa.alloc());
            }
            TmpKind::RawProp => {
                tmp_prop_locs.insert(t, (sa.alloc(), sa.alloc()));
            }
        }
    }

    let frame_size = align_frame_size(sa.next_stack);
    if frame_size >= 4080 {
        return None;
    }

    // Pass 3: Emit native machine code!
    let mut a = Assembler::new();
    let entry_lbl = a.label();
    let deopt_lbl = a.label();
    let epilogue_lbl = a.label();

    a.bind(entry_lbl);
    a.emit_func_prologue(frame_size);

    a.subs_imm(REG_DEPTH, ARG0, 1);
    a.b_cond(Cond::Le, deopt_lbl);
    a.subs_imm(REG_TIMEOUT, ARG1, 1);
    a.b_cond(Cond::Le, deopt_lbl);

    // Save `this_obj` (ARG2) and int args (ARG3, ARG4).
    store(&mut a, this_loc, ARG2);
    let arg_regs = [ARG3, ARG4];
    for i in 0..num_params {
        store(&mut a, cv_locs[&(i as u32)], arg_regs[i]);
    }

    // Guard `this_obj` has no blocked flags (lazy/frozen) and unborrowed props!
    const BLOCKED: u32 =
        oflags::LAZY_GHOST | oflags::LAZY_PROXY | oflags::LAZY_UNINIT | oflags::PROPS_FROZEN;
    a.ldr_w(SCR0, ARG2, abi.zobj_flags_off);
    a.mov_imm64(SCR1, BLOCKED as u64);
    a.tst_w(SCR0, SCR1);
    a.b_cond(Cond::Ne, deopt_lbl);

    let ip_labels: Vec<Label> = (0..ops.len()).map(|_| a.label()).collect();

    let mut ip = 0usize;
    while ip < ops.len() {
        a.bind(ip_labels[ip]);
        #[cfg(feature = "jit-profile")]
        a.region("body", Some(ip));
        let op = &ops[ip];
        match op.code {
            Opcode::Recv | Opcode::Nop | Opcode::Free | Opcode::Ticks | Opcode::InitMethodCall => {
                ip += 1;
            }
            Opcode::VerifyReturnType => {
                if !op.op1.is_unused()
                    && let Operand::Tmp(dst) = op.result
                {
                    load_obj_int_op(
                        &mut a,
                        abi,
                        SCR0,
                        op.op1,
                        literals,
                        &cv_locs,
                        &tmp_int_locs,
                        &tmp_prop_locs,
                        deopt_lbl,
                    )?;
                    store(&mut a, tmp_int_locs[&dst], SCR0);
                }
                ip += 1;
            }
            Opcode::FetchObjR | Opcode::FetchObjIs => {
                let Operand::Tmp(dst) = op.result else {
                    return None;
                };
                let slot = prop_slots[&ip];
                let (tag_loc, pay_loc) = tmp_prop_locs[&dst];
                load(&mut a, SCR0, this_loc);
                // Verify RefCell unborrowed (`borrow == 0`), then read Inline (1/2) or Heap (3) ObjectProps!
                a.ldr(SCR1, SCR0, abi.zobj_props_borrow_off);
                a.cbnz(SCR1, deopt_lbl);
                if slot < 4 {
                    let heap_lbl = a.label();
                    let done_lbl = a.label();
                    a.ldrb(SCR1, SCR0, abi.zobj_props_tag_off);
                    a.cmp_w_imm(SCR1, 5);
                    a.b_cond(Cond::Eq, heap_lbl);
                    // Inline ObjectProps (`tag` is 0..=4 = inline len): zero pointer chase!
                    a.cmp_w_imm(SCR1, (slot + 1) as u16);
                    a.b_cond(Cond::Lo, deopt_lbl);
                    let off = abi.zobj_props_inline_off + (slot as u32) * 16;
                    a.ldrb(SCR2, SCR0, off);
                    a.ldr(SCR3, SCR0, off + 8);
                    a.b(done_lbl);
                    // Heap ObjectProps fallback (for classes with >2 props):
                    a.bind(heap_lbl);
                    a.ldr(SCR1, SCR0, abi.zobj_props_len_off);
                    a.cmp_imm(SCR1, (slot + 1) as u16);
                    a.b_cond(Cond::Lo, deopt_lbl);
                    a.ldr(SCR1, SCR0, abi.zobj_props_ptr_off);
                    a.ldrb_slot(SCR2, SCR1, slot as u32, SCR3);
                    a.ldr_slot_payload(SCR3, SCR1, slot as u32, SCR4);
                    a.bind(done_lbl);
                } else {
                    a.ldrb(SCR1, SCR0, abi.zobj_props_tag_off);
                    a.cmp_w_imm(SCR1, 5);
                    a.b_cond(Cond::Ne, deopt_lbl);
                    a.ldr(SCR1, SCR0, abi.zobj_props_len_off);
                    a.cmp_imm(SCR1, (slot + 1) as u16);
                    a.b_cond(Cond::Lo, deopt_lbl);
                    a.ldr(SCR1, SCR0, abi.zobj_props_ptr_off);
                    a.ldrb_slot(SCR2, SCR1, slot as u32, SCR3);
                    a.ldr_slot_payload(SCR3, SCR1, slot as u32, SCR4);
                }
                store(&mut a, tag_loc, SCR2);
                store(&mut a, pay_loc, SCR3);
                ip += 1;
            }
            Opcode::IsIdentical | Opcode::IsNotIdentical => {
                let Operand::Tmp(dst) = op.result else {
                    return None;
                };
                let cond = if let Operand::Tmp(t) = op.op1
                    && let Some(&(tag_loc, _)) = tmp_prop_locs.get(&t)
                    && is_null_const(literals, op.op2)
                {
                    load(&mut a, SCR0, tag_loc);
                    a.cmp_w_imm(SCR0, abi.tag_null as u16);
                    if op.code == Opcode::IsIdentical {
                        Cond::Eq
                    } else {
                        Cond::Ne
                    }
                } else if let Operand::Tmp(t) = op.op2
                    && let Some(&(tag_loc, _)) = tmp_prop_locs.get(&t)
                    && is_null_const(literals, op.op1)
                {
                    load(&mut a, SCR0, tag_loc);
                    a.cmp_w_imm(SCR0, abi.tag_null as u16);
                    if op.code == Opcode::IsIdentical {
                        Cond::Eq
                    } else {
                        Cond::Ne
                    }
                } else {
                    load_obj_int_op(
                        &mut a,
                        abi,
                        SCR0,
                        op.op1,
                        literals,
                        &cv_locs,
                        &tmp_int_locs,
                        &tmp_prop_locs,
                        deopt_lbl,
                    )?;
                    load_obj_int_op(
                        &mut a,
                        abi,
                        SCR1,
                        op.op2,
                        literals,
                        &cv_locs,
                        &tmp_int_locs,
                        &tmp_prop_locs,
                        deopt_lbl,
                    )?;
                    a.cmp(SCR0, SCR1);
                    if op.code == Opcode::IsIdentical {
                        Cond::Eq
                    } else {
                        Cond::Ne
                    }
                };
                if ip + 1 < ops.len()
                    && !internal_targets.contains(&(ip + 1))
                    && matches!(ops[ip + 1].code, Opcode::JmpZ | Opcode::JmpNz)
                    && ops[ip + 1].op1 == op.result
                {
                    let branch = &ops[ip + 1];
                    let take = if branch.code == Opcode::JmpNz {
                        cond
                    } else {
                        cond.invert()
                    };
                    a.b_cond(take, ip_labels[branch.jmp as usize]);
                    ip += 2;
                } else {
                    a.cset(SCR0, cond);
                    store(&mut a, tmp_int_locs[&dst], SCR0);
                    ip += 1;
                }
            }
            Opcode::IsSmaller | Opcode::IsSmallerOrEqual | Opcode::IsEqual | Opcode::IsNotEqual => {
                let Operand::Tmp(dst) = op.result else {
                    return None;
                };
                load_obj_int_op(
                    &mut a,
                    abi,
                    SCR0,
                    op.op1,
                    literals,
                    &cv_locs,
                    &tmp_int_locs,
                    &tmp_prop_locs,
                    deopt_lbl,
                )?;
                load_obj_int_op(
                    &mut a,
                    abi,
                    SCR1,
                    op.op2,
                    literals,
                    &cv_locs,
                    &tmp_int_locs,
                    &tmp_prop_locs,
                    deopt_lbl,
                )?;
                a.cmp(SCR0, SCR1);
                let cond = match op.code {
                    Opcode::IsSmaller => Cond::Lt,
                    Opcode::IsSmallerOrEqual => Cond::Le,
                    Opcode::IsEqual => Cond::Eq,
                    Opcode::IsNotEqual => Cond::Ne,
                    _ => return None,
                };
                if ip + 1 < ops.len()
                    && !internal_targets.contains(&(ip + 1))
                    && matches!(ops[ip + 1].code, Opcode::JmpZ | Opcode::JmpNz)
                    && ops[ip + 1].op1 == op.result
                {
                    let branch = &ops[ip + 1];
                    let take = if branch.code == Opcode::JmpNz {
                        cond
                    } else {
                        cond.invert()
                    };
                    a.b_cond(take, ip_labels[branch.jmp as usize]);
                    ip += 2;
                } else {
                    a.cset(SCR0, cond);
                    store(&mut a, tmp_int_locs[&dst], SCR0);
                    ip += 1;
                }
            }
            Opcode::Add
            | Opcode::Sub
            | Opcode::Mul
            | Opcode::BwAnd
            | Opcode::BwOr
            | Opcode::BwXor
            | Opcode::Sl
            | Opcode::Sr => {
                let Operand::Tmp(dst) = op.result else {
                    return None;
                };
                load_obj_int_op(
                    &mut a,
                    abi,
                    SCR0,
                    op.op1,
                    literals,
                    &cv_locs,
                    &tmp_int_locs,
                    &tmp_prop_locs,
                    deopt_lbl,
                )?;
                load_obj_int_op(
                    &mut a,
                    abi,
                    SCR1,
                    op.op2,
                    literals,
                    &cv_locs,
                    &tmp_int_locs,
                    &tmp_prop_locs,
                    deopt_lbl,
                )?;
                emit_alu_regs(&mut a, op.code, SCR0, SCR1, deopt_lbl)?;
                store(&mut a, tmp_int_locs[&dst], SCR0);
                ip += 1;
            }
            Opcode::QmAssign | Opcode::CopyTmp => {
                let Operand::Tmp(dst) = op.result else {
                    return None;
                };
                load_obj_int_op(
                    &mut a,
                    abi,
                    SCR0,
                    op.op1,
                    literals,
                    &cv_locs,
                    &tmp_int_locs,
                    &tmp_prop_locs,
                    deopt_lbl,
                )?;
                store(&mut a, tmp_int_locs[&dst], SCR0);
                ip += 1;
            }
            Opcode::Jmp => {
                let target = op.jmp as usize;
                if target <= ip {
                    a.subs_imm(REG_TIMEOUT, REG_TIMEOUT, 1);
                    a.b_cond(Cond::Le, deopt_lbl);
                }
                a.b(ip_labels[target]);
                ip += 1;
            }
            Opcode::JmpZ | Opcode::JmpNz => {
                load_obj_int_op(
                    &mut a,
                    abi,
                    SCR0,
                    op.op1,
                    literals,
                    &cv_locs,
                    &tmp_int_locs,
                    &tmp_prop_locs,
                    deopt_lbl,
                )?;
                a.cmp_imm(SCR0, 0);
                let take = if op.code == Opcode::JmpNz {
                    Cond::Ne
                } else {
                    Cond::Eq
                };
                a.b_cond(take, ip_labels[op.jmp as usize]);
                ip += 1;
            }
            Opcode::DoFcall => {
                let plan = call_plans.get(&ip)?;
                let (tag_loc, pay_loc) = tmp_prop_locs[&plan.recv_tmp];
                // Guard receiver is `Zval::Obj`.
                load(&mut a, SCR0, tag_loc);
                a.cmp_w_imm(SCR0, abi.tag_obj as u16);
                a.b_cond(Cond::Ne, deopt_lbl);
                // Compute child `*const ZObject = payload + zobj_rc_delta`.
                load(&mut a, SCR1, pay_loc);
                a.add_imm(SCR1, SCR1, abi.zobj_rc_delta as u16);
                // Load child `ClassId` in 2 instructions!
                a.ldr(SCR2, SCR1, abi.zobj_ce_off);
                a.ldr_w(SCR2, SCR2, abi.ce_rc_id_off);

                let call_done = a.label();
                for arm in &plan.arms {
                    let next_arm = a.label();
                    match *arm {
                        PicArm::SelfCall { ce_id } => {
                            a.mov_imm64(SCR3, ce_id as u64);
                            a.cmp_w(SCR2, SCR3);
                            a.b_cond(Cond::Ne, next_arm);
                            a.mov(ARG0, REG_DEPTH);
                            a.mov(ARG1, REG_TIMEOUT);
                            a.mov(ARG2, SCR1);
                            a.bl(entry_lbl);
                            a.cbnz(RET0, deopt_lbl);
                            a.mov(SCR0, RET1);
                            a.b(call_done);
                        }
                        PicArm::InlinePropReturn { ce_id, prop_slot } => {
                            a.mov_imm64(SCR3, ce_id as u64);
                            a.cmp_w(SCR2, SCR3);
                            a.b_cond(Cond::Ne, next_arm);
                            // Guard child flags & unborrowed props, then read `props[prop_slot]`!
                            a.ldr_w(SCR3, SCR1, abi.zobj_flags_off);
                            a.mov_imm64(SCR4, BLOCKED as u64);
                            a.tst_w(SCR3, SCR4);
                            a.b_cond(Cond::Ne, deopt_lbl);
                            a.ldr(SCR3, SCR1, abi.zobj_props_borrow_off);
                            a.cbnz(SCR3, deopt_lbl);
                            if prop_slot < 4 {
                                let heap_lbl = a.label();
                                let loaded_lbl = a.label();
                                a.ldrb(SCR3, SCR1, abi.zobj_props_tag_off);
                                a.cmp_w_imm(SCR3, 5);
                                a.b_cond(Cond::Eq, heap_lbl);
                                a.cmp_w_imm(SCR3, (prop_slot + 1) as u16);
                                a.b_cond(Cond::Lo, deopt_lbl);
                                let off = abi.zobj_props_inline_off + (prop_slot as u32) * 16;
                                a.ldrb(SCR4, SCR1, off);
                                a.cmp_w_imm(SCR4, abi.tag_long as u16);
                                a.b_cond(Cond::Ne, deopt_lbl);
                                a.ldr(SCR0, SCR1, off + 8);
                                a.b(loaded_lbl);
                                a.bind(heap_lbl);
                                a.ldr(SCR3, SCR1, abi.zobj_props_len_off);
                                a.cmp_imm(SCR3, (prop_slot + 1) as u16);
                                a.b_cond(Cond::Lo, deopt_lbl);
                                a.ldr(SCR3, SCR1, abi.zobj_props_ptr_off);
                                a.ldrb_slot(SCR4, SCR3, prop_slot as u32, SCR5);
                                a.cmp_w_imm(SCR4, abi.tag_long as u16);
                                a.b_cond(Cond::Ne, deopt_lbl);
                                a.ldr_slot_payload(SCR0, SCR3, prop_slot as u32, SCR5);
                                a.bind(loaded_lbl);
                            } else {
                                a.ldrb(SCR3, SCR1, abi.zobj_props_tag_off);
                                a.cmp_w_imm(SCR3, 5);
                                a.b_cond(Cond::Ne, deopt_lbl);
                                a.ldr(SCR3, SCR1, abi.zobj_props_len_off);
                                a.cmp_imm(SCR3, (prop_slot + 1) as u16);
                                a.b_cond(Cond::Lo, deopt_lbl);
                                a.ldr(SCR3, SCR1, abi.zobj_props_ptr_off);
                                a.ldrb_slot(SCR4, SCR3, prop_slot as u32, SCR5);
                                a.cmp_w_imm(SCR4, abi.tag_long as u16);
                                a.b_cond(Cond::Ne, deopt_lbl);
                                a.ldr_slot_payload(SCR0, SCR3, prop_slot as u32, SCR5);
                            }
                            a.b(call_done);
                        }
                        PicArm::InlineConstReturn { ce_id, value } => {
                            a.mov_imm64(SCR3, ce_id as u64);
                            a.cmp_w(SCR2, SCR3);
                            a.b_cond(Cond::Ne, next_arm);
                            a.mov_imm64(SCR0, value as u64);
                            a.b(call_done);
                        }
                        PicArm::DirectObjCall { ce_id, entry } => {
                            a.mov_imm64(SCR3, ce_id as u64);
                            a.cmp_w(SCR2, SCR3);
                            a.b_cond(Cond::Ne, next_arm);
                            a.mov(ARG0, REG_DEPTH);
                            a.mov(ARG1, REG_TIMEOUT);
                            a.mov(ARG2, SCR1);
                            a.mov_imm64(CALL_TMP, entry as usize as u64);
                            a.blr(CALL_TMP);
                            a.cbnz(RET0, deopt_lbl);
                            a.mov(SCR0, RET1);
                            a.b(call_done);
                        }
                    }
                    a.bind(next_arm);
                }
                // PIC miss -> deopt!
                a.b(deopt_lbl);
                a.bind(call_done);
                if let Operand::Tmp(dst) = plan.res_op {
                    store(&mut a, tmp_int_locs[&dst], SCR0);
                }
                ip += 1;
            }
            Opcode::Return => {
                if op.ext == crate::opcode::IMPLICIT_RETURN
                    && (op.op1.is_unused() || is_null_const(literals, op.op1))
                {
                    a.b(deopt_lbl);
                } else {
                    load_obj_int_op(
                        &mut a,
                        abi,
                        RET1,
                        op.op1,
                        literals,
                        &cv_locs,
                        &tmp_int_locs,
                        &tmp_prop_locs,
                        deopt_lbl,
                    )?;
                    a.movz(RET0, 0, 0);
                    a.b(epilogue_lbl);
                }
                ip += 1;
            }
            _ => return None,
        }
    }

    a.bind(deopt_lbl);
    #[cfg(feature = "jit-profile")]
    a.region("slow", None);
    a.movz(RET0, 1, 0);
    a.movz(RET1, 0, 0);

    a.bind(epilogue_lbl);
    #[cfg(feature = "jit-profile")]
    a.region("return", None);
    a.emit_func_epilogue(frame_size);

    #[cfg(feature = "jit-profile")]
    let map = std::mem::take(&mut a.profile);
    let words = a.finish()?;
    let (ptr, _size) = emit_code(words)?;
    #[cfg(feature = "jit-profile")]
    map.publish(ptr, _size, "object_method", func, oa);
    Some(CompiledFunc::ObjMethodInt {
        entry: unsafe { std::mem::transmute::<*const u8, ObjMethodEntry>(ptr) },
        expected_ce_id,
        num_params: num_params as u8,
    })
}

/// Kind 4: Recursive binary object-tree factory:
/// `function make(int $d): Node { if ($d === 0) return new Node(null, null); return new Node(make($d - 1), make($d - 1)); }`
fn compile_obj_factory_int(func: &FuncRef, oa: &OpArray) -> Option<CompiledFunc> {
    if func.params.len() != 1 || func.required != 1 || func.params[0].by_ref {
        return None;
    }
    if let Some(ty) = &func.params[0].ty
        && ty.mask & mask::LONG == 0
    {
        return None;
    }
    let ops = &oa.ops;
    let lits = &oa.literals;
    let self_func_ptr = &**func as *const Func;

    // Match the exact pattern:
    //   Recv(1) -> Cv(0)
    //   IsIdentical/IsEqual/IsSmallerOrEqual(Cv(0), Const(0)) -> Tmp(c)
    //   JmpZ(Tmp(c), rec_ip)
    //   New(Const(Class)) -> Tmp(leaf_obj); SendVal(Null); SendVal(Null); DoFcall; [VerifyReturnType]; Return
    //   rec_ip:
    //   New(Const(Class)) -> Tmp(rec_obj);
    //   InitFcallByName(self); Sub(Cv(0), Const(1)) -> Tmp; SendVal(Tmp); DoFcall -> Tmp(l); SendVal(Tmp(l));
    //   InitFcallByName(self); Sub(Cv(0), Const(1)) -> Tmp; SendVal(Tmp); DoFcall -> Tmp(r); SendVal(Tmp(r));
    //   DoFcall; [VerifyReturnType]; Return
    let mut ip = 0usize;
    if ops.get(ip)?.code != Opcode::Recv || ops[ip].result != Operand::Cv(0) {
        return None;
    }
    ip += 1;
    let cmp_op = ops.get(ip)?;
    let cmp_le = match cmp_op.code {
        Opcode::IsIdentical | Opcode::IsEqual => false,
        Opcode::IsSmallerOrEqual => true,
        _ => return None,
    };
    let is_zero_cmp = (cmp_op.op1 == Operand::Cv(0)
        && matches!(cmp_op.op2, Operand::Const(ci) if matches!(lits.get(ci as usize), Some(Zval::Long(0)))))
        || (!cmp_le
            && cmp_op.op2 == Operand::Cv(0)
            && matches!(cmp_op.op1, Operand::Const(ci) if matches!(lits.get(ci as usize), Some(Zval::Long(0)))));
    if !is_zero_cmp {
        return None;
    }
    let cmp_res = cmp_op.result;
    ip += 1;
    let jmp_op = ops.get(ip)?;
    if jmp_op.code != Opcode::JmpZ || jmp_op.op1 != cmp_res {
        return None;
    }
    let rec_ip = jmp_op.jmp as usize;
    ip += 1;

    // Leaf branch: `new Node(null, null)` (or `new Node()` if default null params!).
    // Note: on cold descent (e.g. `make(13)` -> `make(10)`), `rec_ip` is cached before `leaf_new_ip`!
    let leaf_new_ip = ip;
    let leaf_new = ops.get(leaf_new_ip)?;
    let rec_new = ops.get(rec_ip)?;
    if leaf_new.code != Opcode::New
        || !matches!(leaf_new.op1, Operand::Const(_))
        || rec_new.code != Opcode::New
        || !matches!(rec_new.op1, Operand::Const(_))
    {
        return None;
    }
    let ce = oa
        .cached_class(leaf_new_ip)
        .or_else(|| oa.cached_class(rec_ip))?;
    if let Some(lc) = oa.cached_class(leaf_new_ip)
        && lc.id != ce.id
    {
        return None;
    }
    if let Some(rc) = oa.cached_class(rec_ip)
        && rc.id != ce.id
    {
        return None;
    }
    if leaf_new.op1 != rec_new.op1 {
        let Operand::Const(li) = leaf_new.op1 else {
            return None;
        };
        let Operand::Const(ri) = rec_new.op1 else {
            return None;
        };
        let Zval::Str(ls) = lits.get(li as usize)? else {
            return None;
        };
        let Zval::Str(rs) = lits.get(ri as usize)? else {
            return None;
        };
        if !ls.eq_ignore_ascii_case(rs.as_bytes()) {
            return None;
        }
    }
    if !ce.plain_instantiation
        || !ce.defaults_ready.get()
        || !ce.statics_ready.get()
        || ce.slots.len() != 2
    {
        return None;
    }
    let ctor = ce.magic.ctor.as_ref()?;
    if ctor.flags & (acc::PRIVATE | acc::PROTECTED | acc::DEPRECATED | acc::ABSTRACT) != 0
        || ctor.is_variadic()
        || ctor.hook.is_some()
        || ctor.params.len() != 2
        || ctor.params[0].by_ref
        || ctor.params[1].by_ref
    {
        return None;
    }
    let FuncBody::User(ctor_oa) = &ctor.body else {
        return None;
    };
    let crate::opcode::LeafPlan::InitTwoThisProps {
        write_slot0,
        write_slot1,
    } = ctor_oa.leaf_plan()
    else {
        return None;
    };
    // Verify param types accept BOTH `Null` and `ce`!
    for p in &ctor.params {
        if let Some(ty) = &p.ty
            && (ty.mask & mask::NULL == 0 || !crate::vm::calls::accepts_plain_object(ty, &ce, None))
        {
            return None;
        }
    }
    // Resolve constructor's two `$this->prop` write slots from property_cache OR class metadata
    // (when `make(d)` compiles on cold descent before the first `new Node()` constructor runs).
    let resolve_ctor_slot = |write_slot: u32, assign_ip: usize| -> Option<usize> {
        if let Some((slot, acc)) = ctor_oa
            .property_cache
            .get_write(write_slot, ce.id, ctor.scope)
        {
            if acc.mask & mask::NULL == 0 || !acc.classes.is_none_or(|cs| cs.contains(&ce.id)) {
                return None;
            }
            return Some(slot);
        }
        let assign_op = ctor_oa.ops.get(assign_ip)?;
        let Operand::Const(pi) = assign_op.op2 else {
            return None;
        };
        let Zval::Str(pname) = ctor_oa.literals.get(pi as usize)? else {
            return None;
        };
        let info = ce.props.get(pname)?;
        if info.flags & (acc::STATIC | acc::READONLY | acc::PRIVATE_SET | acc::PROTECTED_SET) != 0
            || info.hooks.iter().any(Option::is_some)
            || (info.flags & acc::PUBLIC == 0 && ctor.scope != Some(info.ce))
        {
            return None;
        }
        if let Some(ty) = &info.ty
            && (ty.mask & mask::NULL == 0 || !crate::vm::calls::accepts_plain_object(ty, &ce, None))
        {
            return None;
        }
        Some(info.slot as usize)
    };
    let slot0 = resolve_ctor_slot(write_slot0, 2)?;
    let slot1 = resolve_ctor_slot(write_slot1, 4)?;
    if !((slot0 == 0 && slot1 == 1) || (slot0 == 1 && slot1 == 0)) {
        return None;
    }
    let swap_slots = slot0 == 1;
    if let Some(rt) = &func.ret_type
        && !crate::vm::calls::accepts_plain_object(rt, &ce, None)
    {
        return None;
    }

    // Validate leaf sends: 0 sends (if both default null) OR 2 `Const(Null)` sends.
    let mut leaf_sends = 0usize;
    ip += 1;
    while ip < ops.len() && ops[ip].code != Opcode::DoFcall {
        if ops[ip].code != Opcode::SendVal
            || !ops[ip].op2.is_unused()
            || !is_null_const(lits, ops[ip].op1)
        {
            return None;
        }
        leaf_sends += 1;
        ip += 1;
    }
    if ops.get(ip)?.code != Opcode::DoFcall {
        return None;
    }
    if leaf_sends == 0 {
        if ctor.required != 0
            || !ctor
                .params
                .iter()
                .all(|p| matches!(p.default, Some(crate::constexpr::CExpr::Lit(Zval::Null))))
        {
            return None;
        }
    } else if leaf_sends != 2 {
        return None;
    }
    ip += 1;
    // Leaf branch ends either with `[VerifyReturnType]; Return(leaf_obj)` OR ternary
    // `QmAssign(leaf_obj) -> t_res; Jmp(ret_ip)` where `ret_ip` has `[VerifyReturnType]; Return(t_res)`.
    let ternary_join: Option<(Operand, usize)> = if ops
        .get(ip)
        .is_some_and(|o| o.code == Opcode::QmAssign && o.op1 == leaf_new.result)
        && ops.get(ip + 1).is_some_and(|o| o.code == Opcode::Jmp)
        && ip + 2 == rec_ip
    {
        let qm_res = ops[ip].result;
        let join_ip = ops[ip + 1].jmp as usize;
        Some((qm_res, join_ip))
    } else {
        let mut ret_val = leaf_new.result;
        if ops
            .get(ip)
            .is_some_and(|o| o.code == Opcode::VerifyReturnType)
        {
            if ops[ip].op1 != ret_val {
                return None;
            }
            ret_val = ops[ip].result;
            ip += 1;
        }
        if ops.get(ip)?.code != Opcode::Return || ops[ip].op1 != ret_val {
            return None;
        }
        if ip + 1 != rec_ip {
            return None;
        }
        None
    };

    // Recursive branch starting at `rec_ip` (`rec_new` already validated above):
    ip = rec_ip + 1;
    // Two identical recursive self-calls `self($d - 1)` fed directly into `SendVal`:
    for _ in 0..2 {
        let init_op = ops.get(ip)?;
        if !matches!(
            init_op.code,
            Opcode::InitFcallByName | Opcode::InitNsFcallByName
        ) {
            return None;
        }
        let is_self = oa
            .cached_function(ip)
            .is_some_and(|f| std::ptr::eq(&*f as *const Func, self_func_ptr))
            || matches!(
                init_op.op2,
                Operand::Const(ci) if matches!(lits.get(ci as usize), Some(Zval::Str(name)) if name.eq_ignore_ascii_case(func.name.as_bytes()))
            );
        if !is_self {
            return None;
        }
        let sub_op = ops.get(ip + 1)?;
        if sub_op.code != Opcode::Sub
            || sub_op.op1 != Operand::Cv(0)
            || !matches!(sub_op.op2, Operand::Const(ci) if matches!(lits.get(ci as usize), Some(Zval::Long(1))))
        {
            return None;
        }
        let send_arg = ops.get(ip + 2)?;
        if !matches!(
            send_arg.code,
            Opcode::SendVal | Opcode::SendVar | Opcode::SendVarEx
        ) || !send_arg.op2.is_unused()
            || send_arg.op1 != sub_op.result
        {
            return None;
        }
        let do_sub = ops.get(ip + 3)?;
        if do_sub.code != Opcode::DoFcall || do_sub.result.is_unused() {
            return None;
        }
        let send_child = ops.get(ip + 4)?;
        if !matches!(
            send_child.code,
            Opcode::SendVal | Opcode::SendVar | Opcode::SendVarEx
        ) || !send_child.op2.is_unused()
            || send_child.op1 != do_sub.result
        {
            return None;
        }
        ip += 5;
    }
    if ops.get(ip)?.code != Opcode::DoFcall {
        return None;
    }
    ip += 1;
    let mut rec_ret = rec_new.result;
    if let Some((qm_res, join_ip)) = ternary_join {
        if ops.get(ip)?.code != Opcode::QmAssign
            || ops[ip].op1 != rec_ret
            || ops[ip].result != qm_res
            || ip + 1 != join_ip
        {
            return None;
        }
        rec_ret = qm_res;
        ip = join_ip;
    }
    if ops
        .get(ip)
        .is_some_and(|o| o.code == Opcode::VerifyReturnType)
    {
        if ops[ip].op1 != rec_ret {
            return None;
        }
        rec_ret = ops[ip].result;
        ip += 1;
    }
    if ops.get(ip)?.code != Opcode::Return || ops[ip].op1 != rec_ret {
        return None;
    }

    // Emit native AArch64 recursive factory!
    // ABI: `(X0=depth_rem, X1=timeout_rem, X2=d) -> (X0=status, X1=raw_zobj)`
    // Callee-saved regs: X19=depth_rem, X20=timeout_rem, X21=d, X22=left_raw_obj
    let mut a = Assembler::new();
    let entry_lbl = a.label();
    let leaf_lbl = a.label();
    let deopt_lbl = a.label();
    let epilogue_lbl = a.label();

    a.bind(entry_lbl);
    a.emit_factory_prologue();
    #[cfg(feature = "jit-profile")]
    a.region("body", None);

    a.subs_imm(REG_DEPTH, ARG0, 1);
    a.b_cond(Cond::Le, deopt_lbl);
    a.subs_imm(REG_TIMEOUT, ARG1, 1);
    a.b_cond(Cond::Le, deopt_lbl);
    a.mov(FACTORY_D, ARG2);

    // Check base case (`d == 0` or `d <= 0`).
    a.cmp_imm(FACTORY_D, 0);
    a.b_cond(if cmp_le { Cond::Le } else { Cond::Eq }, leaf_lbl);
    // Guard against negative `$d` under `=== 0` (avoid infinite recursion).
    if !cmp_le {
        a.b_cond(Cond::Lt, deopt_lbl);
    }

    // Recursive case: left = make(d - 1)
    a.mov(ARG0, REG_DEPTH);
    a.mov(ARG1, REG_TIMEOUT);
    a.sub_imm(ARG2, FACTORY_D, 1);
    a.bl(entry_lbl);
    a.cbnz(RET0, deopt_lbl);
    a.mov(FACTORY_LEFT, RET1);

    // right = make(d - 1)
    a.mov(ARG0, REG_DEPTH);
    a.mov(ARG1, REG_TIMEOUT);
    a.sub_imm(ARG2, FACTORY_D, 1);
    a.bl(entry_lbl);
    let right_ok = a.label();
    a.cbz(RET0, right_ok);
    // Right child deopted: drop owned `left` before propagating deopt!
    a.mov(ARG0, FACTORY_LEFT);
    a.call_abs(CALL_TMP, jit_drop_raw_obj as *const () as usize);
    a.b(deopt_lbl);

    a.bind(right_ok);
    // Construct `Node(left, right)` directly in one C helper call!
    let ce_raw = std::rc::Rc::as_ptr(&ce) as u64;
    // Save `right` (`RET1`) into `SCR0` first to avoid aliasing `ARG1`/`ARG2` across ABIs.
    a.mov(SCR0, RET1);
    a.mov_imm64(ARG0, ce_raw);
    if swap_slots {
        a.mov(ARG1, SCR0);
        a.mov(ARG2, FACTORY_LEFT);
    } else {
        a.mov(ARG1, FACTORY_LEFT);
        a.mov(ARG2, SCR0);
    }
    a.call_abs(CALL_TMP, jit_new_obj_two_opt as *const () as usize);
    a.mov(RET1, RET0);
    a.movz(RET0, 0, 0);
    a.b(epilogue_lbl);

    // Leaf case: construct `Node(null, null)`.
    a.bind(leaf_lbl);
    a.mov_imm64(ARG0, ce_raw);
    a.movz(ARG1, 0, 0);
    a.movz(ARG2, 0, 0);
    a.call_abs(CALL_TMP, jit_new_obj_two_opt as *const () as usize);
    a.mov(RET1, RET0);
    a.movz(RET0, 0, 0);
    a.b(epilogue_lbl);

    a.bind(deopt_lbl);
    #[cfg(feature = "jit-profile")]
    a.region("slow", None);
    a.movz(RET0, 1, 0);
    a.movz(RET1, 0, 0);

    a.bind(epilogue_lbl);
    #[cfg(feature = "jit-profile")]
    a.region("return", None);
    a.emit_factory_epilogue();

    #[cfg(feature = "jit-profile")]
    let map = std::mem::take(&mut a.profile);
    let words = a.finish()?;
    let (ptr, _size) = emit_code(words)?;
    #[cfg(feature = "jit-profile")]
    map.publish(ptr, _size, "factory", func, oa);
    Some(CompiledFunc::ObjFactoryInt {
        entry: unsafe { std::mem::transmute::<*const u8, ObjFactoryEntry>(ptr) },
    })
}

// ---- Shared Helpers --------------------------------------------------------

fn collect_cv_tmp(
    op: Operand,
    has_ref_array: bool,
    cvs: &mut HashSet<u32>,
    tmps: &mut HashSet<u32>,
) -> Option<()> {
    match op {
        Operand::Cv(cv) => {
            if has_ref_array && cv == 0 {
                return None;
            }
            cvs.insert(cv);
            Some(())
        }
        Operand::Tmp(t) => {
            tmps.insert(t);
            Some(())
        }
        Operand::Const(_) => Some(()),
        _ => None,
    }
}

fn collect_dst_tmp(op: Operand, tmps: &mut HashSet<u32>) -> Option<()> {
    match op {
        Operand::Tmp(t) => {
            tmps.insert(t);
            Some(())
        }
        _ => None,
    }
}

fn is_null_const(literals: &[Zval], op: Operand) -> bool {
    matches!(op, Operand::Const(ci) if matches!(literals.get(ci as usize), Some(Zval::Null)))
}

fn load_int_op(
    a: &mut Assembler,
    dst: Reg,
    op: Operand,
    literals: &[Zval],
    cv_locs: &HashMap<u32, Loc>,
    tmp_locs: &HashMap<u32, Loc>,
) -> Option<()> {
    match op {
        Operand::Cv(cv) => {
            load(a, dst, *cv_locs.get(&cv)?);
            Some(())
        }
        Operand::Tmp(t) => {
            load(a, dst, *tmp_locs.get(&t)?);
            Some(())
        }
        Operand::Const(i) => {
            let Zval::Long(v) = literals.get(i as usize)? else {
                return None;
            };
            a.mov_imm64(dst, *v as u64);
            Some(())
        }
        _ => None,
    }
}

fn emit_alu_regs(a: &mut Assembler, code: Opcode, lhs: Reg, rhs: Reg, deopt: Label) -> Option<()> {
    match code {
        Opcode::Add => {
            a.adds(lhs, lhs, rhs);
            a.b_cond(Cond::Vs, deopt);
        }
        Opcode::Sub => {
            a.subs(lhs, lhs, rhs);
            a.b_cond(Cond::Vs, deopt);
        }
        Opcode::Mul => {
            a.mul_checked(lhs, lhs, rhs, SCR2, SCR3, SCR4, deopt);
        }
        Opcode::Mod => {
            a.smod_checked(lhs, lhs, rhs, SCR2, deopt);
        }
        Opcode::BwAnd => a.and(lhs, lhs, rhs),
        Opcode::BwOr => a.orr(lhs, lhs, rhs),
        Opcode::BwXor => a.eor(lhs, lhs, rhs),
        Opcode::Sl => {
            a.tbnz(rhs, 63, deopt);
            a.cmp_imm(rhs, 64);
            let zero = a.label();
            let done = a.label();
            a.b_cond(Cond::Hs, zero);
            a.lslv(lhs, lhs, rhs);
            a.b(done);
            a.bind(zero);
            a.movz(lhs, 0, 0);
            a.bind(done);
        }
        Opcode::Sr => {
            a.tbnz(rhs, 63, deopt);
            a.cmp_imm(rhs, 64);
            let big = a.label();
            let done = a.label();
            a.b_cond(Cond::Hs, big);
            a.asrv(lhs, lhs, rhs);
            a.b(done);
            a.bind(big);
            a.asr_imm(lhs, lhs, 63);
            a.bind(done);
        }
        _ => return None,
    }
    Some(())
}

#[allow(clippy::too_many_arguments)]
fn emit_int_binop(
    a: &mut Assembler,
    code: Opcode,
    op1: Operand,
    op2: Operand,
    dst: Loc,
    deopt: Label,
    literals: &[Zval],
    cv_locs: &HashMap<u32, Loc>,
    tmp_locs: &HashMap<u32, Loc>,
) -> Option<()> {
    load_int_op(a, SCR0, op1, literals, cv_locs, tmp_locs)?;
    load_int_op(a, SCR1, op2, literals, cv_locs, tmp_locs)?;
    emit_alu_regs(a, code, SCR0, SCR1, deopt)?;
    store(a, dst, SCR0);
    Some(())
}

fn check_obj_int_op<K>(
    op: Operand,
    literals: &[Zval],
    all_cvs: &mut HashSet<u32>,
    tmp_kinds: &HashMap<u32, K>,
) -> Option<()> {
    match op {
        Operand::Cv(cv) => {
            all_cvs.insert(cv);
            Some(())
        }
        Operand::Tmp(t) => tmp_kinds.contains_key(&t).then_some(()),
        Operand::Const(i) => matches!(literals.get(i as usize), Some(Zval::Long(_))).then_some(()),
        _ => None,
    }
}

#[allow(clippy::too_many_arguments)]
fn load_obj_int_op(
    a: &mut Assembler,
    abi: &ZvalAbi,
    dst: Reg,
    op: Operand,
    literals: &[Zval],
    cv_locs: &HashMap<u32, Loc>,
    tmp_int_locs: &HashMap<u32, Loc>,
    tmp_prop_locs: &HashMap<u32, (Loc, Loc)>,
    deopt: Label,
) -> Option<()> {
    match op {
        Operand::Cv(cv) => {
            load(a, dst, *cv_locs.get(&cv)?);
            Some(())
        }
        Operand::Tmp(t) => {
            if let Some(&loc) = tmp_int_locs.get(&t) {
                load(a, dst, loc);
                Some(())
            } else if let Some(&(tag_loc, pay_loc)) = tmp_prop_locs.get(&t) {
                load(a, SCR5, tag_loc);
                a.cmp_w_imm(SCR5, abi.tag_long as u16);
                a.b_cond(Cond::Ne, deopt);
                load(a, dst, pay_loc);
                Some(())
            } else {
                None
            }
        }
        Operand::Const(i) => {
            let Zval::Long(v) = literals.get(i as usize)? else {
                return None;
            };
            a.mov_imm64(dst, *v as u64);
            Some(())
        }
        _ => None,
    }
}

fn resolve_this_prop_slot(
    ce: &crate::class::ClassEntry,
    oa: &OpArray,
    op: &Op,
    scope: Option<ClassId>,
) -> Option<usize> {
    if op.ext != 0
        && let Some(slot) = oa.property_cache.get(op.ext, ce.id, scope)
    {
        return Some(slot);
    }
    let Operand::Const(pi) = op.op2 else {
        return None;
    };
    let Zval::Str(pname) = oa.literals.get(pi as usize)? else {
        return None;
    };
    let info = ce.props.get(pname)?;
    if info.is_static() || info.has_hooks() {
        return None;
    }
    Some(info.slot as usize)
}

// ============================================================================
// Kind 5: Object Method Iterating a Packed Object Array -> Int (`GuardLoop::run`)
// ============================================================================

fn compile_obj_method_array_int(
    func: &FuncRef,
    oa: &OpArray,
    this_obj: &ZObj,
) -> Option<CompiledFunc> {
    let abi = ZvalAbi::get();
    if !abi.zobj_fast_layout || !abi.slot_size_16 || abi.slot_tag_obj == 0 {
        return None;
    }
    if func.params.len() != 1 || func.required != 1 || func.params[0].by_ref {
        return None;
    }
    if let Some(ty) = &func.params[0].ty
        && ty.mask & mask::ARRAY == 0
    {
        return None;
    }
    if let Some(rt) = &func.ret_type
        && rt.mask & mask::LONG == 0
    {
        return None;
    }

    let this_ce = this_obj.ce();
    let expected_ce_id = this_ce.id;
    let ops = &oa.ops;
    let literals = &oa.literals;

    // Pass 1: Validate single `foreach ($arr as $row)` over param 0, resolving
    // `$this->prop` and `$row->prop` slots from `oa.property_cache`!
    let mut fe_iter_tmp: Option<u32> = None;
    let mut fe_row_cv: Option<u32> = None;
    let mut row_ce_id: Option<ClassId> = None;
    let mut prop_reads: HashMap<usize, (bool, usize)> = HashMap::new(); // ip -> (is_this, prop_slot)
    let mut int_cvs: HashSet<u32> = HashSet::new();
    let mut all_tmps: HashSet<u32> = HashSet::new();
    let mut internal_targets: HashSet<usize> = HashSet::new();

    for (ip, op) in ops.iter().enumerate() {
        match op.code {
            Opcode::Recv | Opcode::Nop | Opcode::Free | Opcode::Ticks => {}
            Opcode::FeResetR => {
                if fe_iter_tmp.is_some() || op.op1 != Operand::Cv(0) {
                    return None;
                }
                let Operand::Tmp(t) = op.result else {
                    return None;
                };
                fe_iter_tmp = Some(t);
                internal_targets.insert(op.jmp as usize);
            }
            Opcode::FeFetchR | Opcode::FusedFeFetchAdd => {
                let iter_t = fe_iter_tmp?;
                if op.op1 != Operand::Tmp(iter_t) || fe_row_cv.is_some() {
                    return None;
                }
                let Operand::Cv(val_cv) = op.op2 else {
                    return None;
                };
                if val_cv == 0 {
                    return None;
                }
                if let Operand::Cv(key_cv) = op.result {
                    if key_cv == 0 || key_cv == val_cv {
                        return None;
                    }
                    int_cvs.insert(key_cv);
                } else if !op.result.is_unused() {
                    return None;
                }
                fe_row_cv = Some(val_cv);
                internal_targets.insert(op.jmp as usize);
            }
            Opcode::FeFree => {
                if Some(op.op1) != fe_iter_tmp.map(Operand::Tmp) {
                    return None;
                }
            }
            Opcode::FetchObjR | Opcode::FetchObjIs => {
                let Operand::Tmp(dst) = op.result else {
                    return None;
                };
                if op.op1.is_unused() {
                    let slot = resolve_this_prop_slot(this_ce, oa, op, func.scope)?;
                    prop_reads.insert(ip, (true, slot));
                } else if Some(op.op1) == fe_row_cv.map(Operand::Cv) {
                    if op.ext == 0 {
                        return None;
                    }
                    let (ce_id, slot) = oa.property_cache.recent_for_scope(op.ext, func.scope)?;
                    if let Some(prev_ce) = row_ce_id {
                        if prev_ce != ce_id {
                            return None;
                        }
                    } else {
                        row_ce_id = Some(ce_id);
                    }
                    prop_reads.insert(ip, (false, slot));
                } else {
                    return None;
                }
                all_tmps.insert(dst);
            }
            Opcode::Assign => {
                let Operand::Cv(dst) = op.op1 else {
                    return None;
                };
                if dst == 0 || Some(dst) == fe_row_cv {
                    return None;
                }
                int_cvs.insert(dst);
                check_arr_method_int_op(op.op2, fe_row_cv, literals, &mut int_cvs, &mut all_tmps)?;
                if let Operand::Tmp(r) = op.result {
                    all_tmps.insert(r);
                }
            }
            Opcode::AssignOp => {
                let Operand::Cv(dst) = op.op1 else {
                    return None;
                };
                if dst == 0 || Some(dst) == fe_row_cv {
                    return None;
                }
                let bin = crate::vm::paths::opcode_from_ext(op.ext);
                if !matches!(
                    bin,
                    Opcode::Add
                        | Opcode::Sub
                        | Opcode::Mul
                        | Opcode::BwAnd
                        | Opcode::BwOr
                        | Opcode::BwXor
                        | Opcode::Sl
                        | Opcode::Sr
                ) {
                    return None;
                }
                int_cvs.insert(dst);
                check_arr_method_int_op(op.op2, fe_row_cv, literals, &mut int_cvs, &mut all_tmps)?;
                if let Operand::Tmp(r) = op.result {
                    all_tmps.insert(r);
                }
            }
            Opcode::PreInc | Opcode::PostInc | Opcode::PreDec | Opcode::PostDec => {
                let Operand::Cv(dst) = op.op1 else {
                    return None;
                };
                if dst == 0 || Some(dst) == fe_row_cv {
                    return None;
                }
                int_cvs.insert(dst);
                if let Operand::Tmp(r) = op.result {
                    all_tmps.insert(r);
                }
            }
            Opcode::Add
            | Opcode::Sub
            | Opcode::Mul
            | Opcode::Mod
            | Opcode::BwAnd
            | Opcode::BwOr
            | Opcode::BwXor
            | Opcode::Sl
            | Opcode::Sr
            | Opcode::IsSmaller
            | Opcode::IsSmallerOrEqual
            | Opcode::IsIdentical
            | Opcode::IsNotIdentical
            | Opcode::IsEqual
            | Opcode::IsNotEqual => {
                let Operand::Tmp(dst) = op.result else {
                    return None;
                };
                check_arr_method_int_op(op.op1, fe_row_cv, literals, &mut int_cvs, &mut all_tmps)?;
                check_arr_method_int_op(op.op2, fe_row_cv, literals, &mut int_cvs, &mut all_tmps)?;
                all_tmps.insert(dst);
            }
            Opcode::QmAssign | Opcode::CopyTmp | Opcode::VerifyReturnType => {
                if !op.op1.is_unused() {
                    check_arr_method_int_op(
                        op.op1,
                        fe_row_cv,
                        literals,
                        &mut int_cvs,
                        &mut all_tmps,
                    )?;
                    if let Operand::Tmp(dst) = op.result {
                        all_tmps.insert(dst);
                    }
                }
            }
            Opcode::Jmp => {
                internal_targets.insert(op.jmp as usize);
            }
            Opcode::JmpZ | Opcode::JmpNz => {
                check_arr_method_int_op(op.op1, fe_row_cv, literals, &mut int_cvs, &mut all_tmps)?;
                internal_targets.insert(op.jmp as usize);
            }
            Opcode::Return => {
                if op.ext == crate::opcode::IMPLICIT_RETURN
                    && (op.op1.is_unused() || is_null_const(literals, op.op1))
                {
                    // Trailing unreachable implicit return.
                } else {
                    if op.op1.is_unused() {
                        return None;
                    }
                    check_arr_method_int_op(
                        op.op1,
                        fe_row_cv,
                        literals,
                        &mut int_cvs,
                        &mut all_tmps,
                    )?;
                }
            }
            _ => return None,
        }
    }

    let expected_row_ce_id = row_ce_id?;
    let _row_cv = fe_row_cv?;
    if int_cvs.contains(&0) || int_cvs.contains(&_row_cv) {
        return None;
    }

    // Pass 2: Allocate locations (hot loop variables first so they stay in GPRs!).
    let mut sa = SlotAlloc::new();
    let arr_ptr_loc = sa.alloc();
    let arr_len_loc = sa.alloc();
    let pos_loc = sa.alloc();
    let row_ptr_loc = sa.alloc();
    let mut cv_locs: HashMap<u32, Loc> = HashMap::new();
    let mut sorted_cvs: Vec<u32> = int_cvs.into_iter().collect();
    sorted_cvs.sort_unstable();
    for cv in sorted_cvs {
        cv_locs.insert(cv, sa.alloc());
    }
    let this_loc = sa.alloc();
    let mut tmp_locs: HashMap<u32, Loc> = HashMap::new();
    let mut sorted_tmps: Vec<u32> = all_tmps.into_iter().collect();
    sorted_tmps.sort_unstable();
    for t in sorted_tmps {
        tmp_locs.insert(t, sa.alloc());
    }

    let frame_size = align_frame_size(sa.next_stack);
    if frame_size >= 4080 {
        return None;
    }

    // Pass 3: Emit native machine code!
    let mut a = Assembler::new();
    let deopt_lbl = a.label();
    let epilogue_lbl = a.label();

    a.emit_func_prologue(frame_size);

    a.subs_imm(REG_DEPTH, ARG0, 1);
    a.b_cond(Cond::Le, deopt_lbl);
    a.subs_imm(REG_TIMEOUT, ARG1, 1);
    a.b_cond(Cond::Le, deopt_lbl);

    // Save `this_obj` (ARG2), `arr_ptr` (ARG3), `arr_len` (ARG4).
    store(&mut a, this_loc, ARG2);
    store(&mut a, arr_ptr_loc, ARG3);
    store(&mut a, arr_len_loc, ARG4);

    // Guard `this_obj` has no blocked flags and its props are unborrowed.
    const BLOCKED: u32 =
        oflags::LAZY_GHOST | oflags::LAZY_PROXY | oflags::LAZY_UNINIT | oflags::PROPS_FROZEN;
    a.ldr_w(SCR0, ARG2, abi.zobj_flags_off);
    a.mov_imm64(SCR1, BLOCKED as u64);
    a.tst_w(SCR0, SCR1);
    a.b_cond(Cond::Ne, deopt_lbl);
    a.ldr(SCR0, ARG2, abi.zobj_props_borrow_off);
    a.cbnz(SCR0, deopt_lbl);

    let ip_labels: Vec<Label> = (0..ops.len()).map(|_| a.label()).collect();
    let mut ip = 0usize;
    while ip < ops.len() {
        a.bind(ip_labels[ip]);
        #[cfg(feature = "jit-profile")]
        a.region("body", Some(ip));
        let op = &ops[ip];
        match op.code {
            Opcode::Recv | Opcode::Nop | Opcode::Free | Opcode::Ticks | Opcode::FeFree => {
                ip += 1;
            }
            Opcode::FeResetR => {
                a.movz(SCR0, 0, 0);
                store(&mut a, pos_loc, SCR0);
                load(&mut a, SCR1, arr_len_loc);
                a.cbz(SCR1, ip_labels[op.jmp as usize]);
                ip += 1;
            }
            Opcode::FeFetchR | Opcode::FusedFeFetchAdd => {
                load(&mut a, SCR0, pos_loc);
                load(&mut a, SCR1, arr_len_loc);
                a.cmp(SCR0, SCR1);
                a.b_cond(Cond::Hs, ip_labels[op.jmp as usize]);
                load(&mut a, SCR1, arr_ptr_loc);
                a.add_lsl(SCR1, SCR1, SCR0, 4); // &arr_ptr[pos]
                a.ldrb(SCR2, SCR1, 0);
                a.cmp_w_imm(SCR2, abi.slot_tag_obj as u16);
                a.b_cond(Cond::Ne, deopt_lbl);
                // row_ptr = payload + zobj_rc_delta
                a.ldr(SCR2, SCR1, 8);
                a.add_imm(SCR2, SCR2, abi.zobj_rc_delta as u16);
                // Guard row_ptr->ce->id == expected_row_ce_id
                a.ldr(SCR3, SCR2, abi.zobj_ce_off);
                a.ldr_w(SCR3, SCR3, abi.ce_rc_id_off);
                a.mov_imm64(SCR4, expected_row_ce_id as u64);
                a.cmp_w(SCR3, SCR4);
                a.b_cond(Cond::Ne, deopt_lbl);
                // Guard row_ptr->flags & BLOCKED == 0 and row_ptr->props unborrowed
                a.ldr_w(SCR3, SCR2, abi.zobj_flags_off);
                a.mov_imm64(SCR4, BLOCKED as u64);
                a.tst_w(SCR3, SCR4);
                a.b_cond(Cond::Ne, deopt_lbl);
                a.ldr(SCR3, SCR2, abi.zobj_props_borrow_off);
                a.cbnz(SCR3, deopt_lbl);
                store(&mut a, row_ptr_loc, SCR2);
                if let Operand::Cv(key_cv) = op.result {
                    store(&mut a, cv_locs[&key_cv], SCR0);
                }
                a.add_imm(SCR0, SCR0, 1);
                store(&mut a, pos_loc, SCR0);
                ip += 1;
            }
            Opcode::FetchObjR | Opcode::FetchObjIs => {
                let Operand::Tmp(dst) = op.result else {
                    return None;
                };
                let (is_this, slot) = prop_reads[&ip];
                load(&mut a, SCR0, if is_this { this_loc } else { row_ptr_loc });
                emit_load_zobj_long_prop(&mut a, abi, SCR0, slot, SCR1, SCR2, SCR3, deopt_lbl);
                store(&mut a, tmp_locs[&dst], SCR1);
                ip += 1;
            }
            Opcode::Assign => {
                let Operand::Cv(dst) = op.op1 else {
                    return None;
                };
                load_int_op(&mut a, SCR0, op.op2, literals, &cv_locs, &tmp_locs)?;
                store(&mut a, cv_locs[&dst], SCR0);
                if let Operand::Tmp(r) = op.result {
                    store(&mut a, tmp_locs[&r], SCR0);
                }
                ip += 1;
            }
            Opcode::AssignOp => {
                let Operand::Cv(dst) = op.op1 else {
                    return None;
                };
                let bin = crate::vm::paths::opcode_from_ext(op.ext);
                load(&mut a, SCR0, cv_locs[&dst]);
                load_int_op(&mut a, SCR1, op.op2, literals, &cv_locs, &tmp_locs)?;
                emit_alu_regs(&mut a, bin, SCR0, SCR1, deopt_lbl)?;
                store(&mut a, cv_locs[&dst], SCR0);
                if let Operand::Tmp(r) = op.result {
                    store(&mut a, tmp_locs[&r], SCR0);
                }
                ip += 1;
            }
            Opcode::PreInc | Opcode::PostInc | Opcode::PreDec | Opcode::PostDec => {
                let Operand::Cv(dst) = op.op1 else {
                    return None;
                };
                let is_inc = matches!(op.code, Opcode::PreInc | Opcode::PostInc);
                let is_post = matches!(op.code, Opcode::PostInc | Opcode::PostDec);
                load(&mut a, SCR0, cv_locs[&dst]);
                if is_post && let Operand::Tmp(r) = op.result {
                    store(&mut a, tmp_locs[&r], SCR0);
                }
                if is_inc {
                    a.adds_imm(SCR1, SCR0, 1);
                } else {
                    a.subs_imm(SCR1, SCR0, 1);
                }
                a.b_cond(Cond::Vs, deopt_lbl);
                store(&mut a, cv_locs[&dst], SCR1);
                if !is_post && let Operand::Tmp(r) = op.result {
                    store(&mut a, tmp_locs[&r], SCR1);
                }
                ip += 1;
            }
            Opcode::Add
            | Opcode::Sub
            | Opcode::Mul
            | Opcode::Mod
            | Opcode::BwAnd
            | Opcode::BwOr
            | Opcode::BwXor
            | Opcode::Sl
            | Opcode::Sr => {
                let Operand::Tmp(dst) = op.result else {
                    return None;
                };
                load_int_op(&mut a, SCR0, op.op1, literals, &cv_locs, &tmp_locs)?;
                load_int_op(&mut a, SCR1, op.op2, literals, &cv_locs, &tmp_locs)?;
                emit_alu_regs(&mut a, op.code, SCR0, SCR1, deopt_lbl)?;
                store(&mut a, tmp_locs[&dst], SCR0);
                ip += 1;
            }
            Opcode::IsSmaller
            | Opcode::IsSmallerOrEqual
            | Opcode::IsIdentical
            | Opcode::IsNotIdentical
            | Opcode::IsEqual
            | Opcode::IsNotEqual => {
                let Operand::Tmp(dst) = op.result else {
                    return None;
                };
                load_int_op(&mut a, SCR0, op.op1, literals, &cv_locs, &tmp_locs)?;
                load_int_op(&mut a, SCR1, op.op2, literals, &cv_locs, &tmp_locs)?;
                a.cmp(SCR0, SCR1);
                let cond = match op.code {
                    Opcode::IsSmaller => Cond::Lt,
                    Opcode::IsSmallerOrEqual => Cond::Le,
                    Opcode::IsIdentical | Opcode::IsEqual => Cond::Eq,
                    Opcode::IsNotIdentical | Opcode::IsNotEqual => Cond::Ne,
                    _ => return None,
                };
                if ip + 1 < ops.len()
                    && !internal_targets.contains(&(ip + 1))
                    && matches!(ops[ip + 1].code, Opcode::JmpZ | Opcode::JmpNz)
                    && ops[ip + 1].op1 == op.result
                {
                    let branch = &ops[ip + 1];
                    let take = if branch.code == Opcode::JmpNz {
                        cond
                    } else {
                        cond.invert()
                    };
                    a.b_cond(take, ip_labels[branch.jmp as usize]);
                    ip += 2;
                } else {
                    a.cset(SCR0, cond);
                    store(&mut a, tmp_locs[&dst], SCR0);
                    ip += 1;
                }
            }
            Opcode::QmAssign | Opcode::CopyTmp | Opcode::VerifyReturnType => {
                if !op.op1.is_unused()
                    && let Operand::Tmp(dst) = op.result
                {
                    load_int_op(&mut a, SCR0, op.op1, literals, &cv_locs, &tmp_locs)?;
                    store(&mut a, tmp_locs[&dst], SCR0);
                }
                ip += 1;
            }
            Opcode::Jmp => {
                let target = op.jmp as usize;
                if target <= ip {
                    a.subs_imm(REG_TIMEOUT, REG_TIMEOUT, 1);
                    a.b_cond(Cond::Le, deopt_lbl);
                }
                a.b(ip_labels[target]);
                ip += 1;
            }
            Opcode::JmpZ | Opcode::JmpNz => {
                load_int_op(&mut a, SCR0, op.op1, literals, &cv_locs, &tmp_locs)?;
                a.cmp_imm(SCR0, 0);
                let take = if op.code == Opcode::JmpNz {
                    Cond::Ne
                } else {
                    Cond::Eq
                };
                a.b_cond(take, ip_labels[op.jmp as usize]);
                ip += 1;
            }
            Opcode::Return => {
                if op.ext == crate::opcode::IMPLICIT_RETURN
                    && (op.op1.is_unused() || is_null_const(literals, op.op1))
                {
                    a.b(deopt_lbl);
                } else {
                    load_int_op(&mut a, RET1, op.op1, literals, &cv_locs, &tmp_locs)?;
                    a.movz(RET0, 0, 0);
                    a.b(epilogue_lbl);
                }
                ip += 1;
            }
            _ => return None,
        }
    }

    a.bind(deopt_lbl);
    #[cfg(feature = "jit-profile")]
    a.region("slow", None);
    a.movz(RET0, 1, 0);
    a.movz(RET1, 0, 0);

    a.bind(epilogue_lbl);
    #[cfg(feature = "jit-profile")]
    a.region("return", None);
    a.emit_func_epilogue(frame_size);

    #[cfg(feature = "jit-profile")]
    let map = std::mem::take(&mut a.profile);
    let words = a.finish()?;
    let (ptr, _size) = emit_code(words)?;
    #[cfg(feature = "jit-profile")]
    map.publish(ptr, _size, "array_method", func, oa);
    Some(CompiledFunc::ObjMethodArrayInt {
        entry: unsafe { std::mem::transmute::<*const u8, ObjMethodArrayEntry>(ptr) },
        expected_ce_id,
    })
}

fn check_arr_method_int_op(
    op: Operand,
    row_cv: Option<u32>,
    literals: &[Zval],
    int_cvs: &mut HashSet<u32>,
    all_tmps: &mut HashSet<u32>,
) -> Option<()> {
    match op {
        Operand::Cv(c) => {
            if c == 0 || Some(c) == row_cv {
                return None;
            }
            int_cvs.insert(c);
            Some(())
        }
        Operand::Tmp(t) => {
            all_tmps.insert(t);
            Some(())
        }
        Operand::Const(ci) => match literals.get(ci as usize)? {
            Zval::Long(_) => Some(()),
            _ => None,
        },
        _ => None,
    }
}

/// Emit an inline read of a `Zval::Long` property slot from `obj_reg` (`*const ZObject`,
/// already verified unborrowed) into `dst_reg`, branching to `deopt` if missing or non-Long.
#[allow(clippy::too_many_arguments)]
fn emit_load_zobj_long_prop(
    a: &mut Assembler,
    abi: &ZvalAbi,
    obj_reg: Reg,
    slot: usize,
    dst_reg: Reg,
    tmp1: Reg,
    tmp2: Reg,
    deopt: Label,
) {
    if slot < 4 {
        let heap_lbl = a.label();
        let done_lbl = a.label();
        a.ldrb(tmp1, obj_reg, abi.zobj_props_tag_off);
        a.cmp_w_imm(tmp1, 5);
        a.b_cond(Cond::Eq, heap_lbl);
        a.cmp_w_imm(tmp1, (slot + 1) as u16);
        a.b_cond(Cond::Lo, deopt);
        let off = abi.zobj_props_inline_off + (slot as u32) * 16;
        a.ldrb(tmp2, obj_reg, off);
        a.cmp_w_imm(tmp2, abi.tag_long as u16);
        a.b_cond(Cond::Ne, deopt);
        a.ldr(dst_reg, obj_reg, off + 8);
        a.b(done_lbl);
        a.bind(heap_lbl);
        a.ldr(tmp1, obj_reg, abi.zobj_props_len_off);
        a.cmp_imm(tmp1, (slot + 1) as u16);
        a.b_cond(Cond::Lo, deopt);
        a.ldr(tmp1, obj_reg, abi.zobj_props_ptr_off);
        a.ldrb_slot(tmp2, tmp1, slot as u32, dst_reg);
        a.cmp_w_imm(tmp2, abi.tag_long as u16);
        a.b_cond(Cond::Ne, deopt);
        a.ldr_slot_payload(dst_reg, tmp1, slot as u32, tmp2);
        a.bind(done_lbl);
    } else {
        a.ldrb(tmp1, obj_reg, abi.zobj_props_tag_off);
        a.cmp_w_imm(tmp1, 5);
        a.b_cond(Cond::Ne, deopt);
        a.ldr(tmp1, obj_reg, abi.zobj_props_len_off);
        a.cmp_imm(tmp1, (slot + 1) as u16);
        a.b_cond(Cond::Lo, deopt);
        a.ldr(tmp1, obj_reg, abi.zobj_props_ptr_off);
        a.ldrb_slot(tmp2, tmp1, slot as u32, dst_reg);
        a.cmp_w_imm(tmp2, abi.tag_long as u16);
        a.b_cond(Cond::Ne, deopt);
        a.ldr_slot_payload(dst_reg, tmp1, slot as u32, tmp2);
    }
}

/// Classify a zero-argument leaf method (`return $this->prop;` or `return <int>;`)
/// for direct inlining inside a PIC arm!
fn classify_leaf_method(ce: &crate::class::ClassEntry, func: &FuncRef) -> Option<PicArm> {
    if !func.params.is_empty()
        || func.is_variadic()
        || func.flags & (acc::STATIC | acc::RETURN_REFERENCE | acc::DEPRECATED | acc::ABSTRACT) != 0
    {
        return None;
    }
    let FuncBody::User(oa) = &func.body else {
        return None;
    };
    if oa.is_generator || !oa.try_catch.is_empty() {
        return None;
    }
    if let Some(Zval::Long(v)) = oa.constant_return() {
        return Some(PicArm::InlineConstReturn {
            ce_id: ce.id,
            value: *v,
        });
    }
    // Check `FetchObjR ($this->prop) -> t; [VerifyReturnType t -> t2]; Return t/t2`!
    let mut fetch_slot = None;
    let mut fetch_tmp = None;
    for op in oa.ops.iter() {
        match op.code {
            Opcode::Nop | Opcode::Free => {}
            Opcode::VerifyReturnType => {
                if let (Some(t), Operand::Tmp(dst)) = (fetch_tmp, op.result)
                    && op.op1 == Operand::Tmp(t)
                {
                    fetch_tmp = Some(dst);
                }
            }
            Opcode::FetchObjR | Opcode::FetchObjIs
                if op.op1.is_unused() && fetch_slot.is_none() =>
            {
                let Operand::Tmp(t) = op.result else {
                    return None;
                };
                fetch_slot = Some(resolve_this_prop_slot(ce, oa, op, func.scope)?);
                fetch_tmp = Some(t);
            }
            Opcode::Return => {
                if let (Some(slot), Some(t)) = (fetch_slot, fetch_tmp)
                    && op.op1 == Operand::Tmp(t)
                {
                    return Some(PicArm::InlinePropReturn {
                        ce_id: ce.id,
                        prop_slot: slot,
                    });
                }
                if let Operand::Const(ci) = op.op1
                    && let Some(Zval::Long(v)) = oa.literals.get(ci as usize)
                {
                    return Some(PicArm::InlineConstReturn {
                        ce_id: ce.id,
                        value: *v,
                    });
                }
                return None;
            }
            _ => return None,
        }
    }
    None
}
