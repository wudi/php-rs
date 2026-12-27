//! OSR Hot-Loop Native AArch64 JIT Compiler.
//!
//! Compiles hot bytecode loops `[header_ip ..= backedge_ip]` (including nested
//! loops!) into native AArch64 machine code with:
//! - Unboxed `i64` & `f64` CV/TMP register promotion (`X21..X28`, `D8..D15`)
//! - Loop-Invariant Code Motion (LICM) for packed arrays, declared/dynamic/static
//!   properties, property-dimensions, array counts, and inlined call guards
//! - Speculative inlining of small user functions & methods directly into loops
//! - Direct packed-array `foreach` loops (both standalone and nested)
//! - Exact PHP semantics via side-exit deoptimization back to `Vm::run_ops`

use std::collections::{HashMap, HashSet};

use super::abi::{
    ExpectedCapture, LoopExit, ZvalAbi, integer_column, jit_array_count, jit_bind_packed_row,
    jit_bind_row_column, jit_check_obj_class, jit_concat_prefix_int, jit_foreach_enter,
    jit_foreach_sync, jit_foreach_sync_obj, jit_hashmap_prefix_int_add,
    jit_materialize_foreach_iter, jit_obj_prop_ptr, jit_packed_read_view, jit_packed_write_view,
    jit_resolve_declared_prop, jit_resolve_dynamic_prop, jit_resolve_prop_packed_write,
    jit_resolve_static_prop, jit_verify_closure, jit_verify_fn_cache,
};
use super::arch::{
    ARG0, ARG1, ARG2, ARG3, ARG4, ARG5, Assembler, CALL_TMP, Cond, FReg, FSCR0, FSCR1,
    LOOP_CV_FPRS, LOOP_CV_GPRS, LOOP_SAVE_BYTES, LOOP_SCR0, LOOP_SCR1, LOOP_SCR2, LOOP_SCR3,
    LOOP_SLOTS, LOOP_TIMEOUT, LOOP_TMP_FPRS, LOOP_TMP_GPRS, Label, RET0, RET1, Reg, SP,
    align_frame_size,
};
use super::memory::emit_code;
use crate::compile::expr::{CAST_DOUBLE, CAST_LONG};
use crate::compile::stmt::{STATIC_ASSIGN_INIT, STATIC_BIND_REF, STATIC_IDX_MASK};
use crate::func::{FastBuiltin, FuncBody, FuncRef, acc};
use crate::object::{Extra, ZObj, oflags};
use crate::opcode::{Op, OpArray, Opcode, Operand, path_base};
use crate::types::mask;
use crate::vm::Vm;
use crate::zval::Zval;

/// Signature of a JIT-compiled OSR loop entry point.
pub(crate) type LoopEntryFn = unsafe extern "C" fn(
    vm: *mut Vm<'_>,
    slots: *mut Zval,
    literals: *const Zval,
    oa: *const OpArray,
    fi: usize,
    timeout: u64,
) -> LoopExit;

// Architecture-selected register bank (AArch64 AAPCS64 or System V AMD64).
const REG_SLOTS: Reg = LOOP_SLOTS;
const REG_TIMEOUT: Reg = LOOP_TIMEOUT;
const CV_GPRS: &[Reg] = LOOP_CV_GPRS;
const CV_FPRS: &[FReg] = LOOP_CV_FPRS;
const TMP_GPRS: &[Reg] = LOOP_TMP_GPRS;
const TMP_FPRS: &[FReg] = LOOP_TMP_FPRS;
const SCR0: Reg = LOOP_SCR0;
const SCR1: Reg = LOOP_SCR1;
const SCR2: Reg = LOOP_SCR2;
const SCR_CALL: Reg = CALL_TMP;
const SCR3: Reg = LOOP_SCR3;

// Fixed stack frame offsets (above any callee-saved spill area).
const OFF_VM: u32 = LOOP_SAVE_BYTES;
const OFF_LITERALS: u32 = LOOP_SAVE_BYTES + 8;
const OFF_OA: u32 = LOOP_SAVE_BYTES + 16;
const OFF_FI: u32 = LOOP_SAVE_BYTES + 24;
const OFF_LOCALS_BASE: u32 = LOOP_SAVE_BYTES + 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ValType {
    Int,
    Float,
    Bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Loc {
    Gpr(Reg),
    Fpr(FReg),
    Stack(u32), // byte offset from SP
}

#[derive(Clone, Copy, Debug)]
struct CvInfo {
    ty: ValType,
    loc: Loc,
    written: bool,
}

/// Hoisted loop-invariant resource resolved once in the pre-header.
#[derive(Clone, Debug)]
enum Hoisted {
    /// Read-only packed array view `(ptr, len)` for CV `arr_cv`.
    PackedRead {
        arr_cv: u32,
        ptr_loc: Loc,
        len_loc: Loc,
    },
    /// Writable packed array view `(ptr, len)` for CV `arr_cv`.
    PackedWrite {
        arr_cv: u32,
        ptr_loc: Loc,
        len_loc: Loc,
    },
    /// `count($arr_cv)` cached as `i64` in `count_loc`.
    ArrayCount { arr_cv: u32, count_loc: Loc },
    /// Declared property `*mut Zval` at `op_ip` (`write_mask == 0` for reads).
    DeclaredProp {
        op_ip: usize,
        write_mask: u32,
        ptr_loc: Loc,
    },
    /// Dynamic property `*mut ArraySlot<Zval>` at `op_ip`.
    DynamicProp { op_ip: usize, ptr_loc: Loc },
    /// Property-dimension packed array write `(ptr, len)` at `PathBegin` `begin_ip`.
    PropPackedWrite {
        begin_ip: usize,
        ptr_loc: Loc,
        len_loc: Loc,
    },
    /// Static property `*mut Zval` at `op_ip`.
    StaticProp {
        op_ip: usize,
        write_mask: u32,
        ptr_loc: Loc,
    },
    /// Verified global/NS function cache at `call_ip`.
    VerifyFn {
        call_ip: usize,
        expected_func: usize,
    },
    /// Verified method receiver class, plus optional `$this->prop` slot pointers.
    VerifyMethod {
        recv_cv: u32,
        is_this: bool,
        expected_ce_id: u32,
        prop_slots: Vec<(usize, Loc)>,
    },
    /// Verified loop-invariant closure CV (`Func` identity + captured values, immune to slab reuse!).
    VerifyClosure {
        cv: u32,
        expected_func: usize,
        expected_caps: Vec<ExpectedCapture>,
    },
    /// Standalone active `foreach` entered at `FeFetchR` / `FusedFeFetchAdd`.
    StandaloneForeach {
        iter_tmp: u32,
        ptr_loc: Loc,
        len_loc: Loc,
        pos_loc: Loc,
    },
}

/// Captured by-value lexical variable from a closure's `statics`.
#[derive(Clone)]
enum CapturedVal {
    Long(i64),
    Double(f64),
    Closure(ZObj),
}

/// Small inlined user function, method, or closure call plan spanning `call_ip ..= do_fcall_ip`.
#[derive(Clone)]
struct InlinedCall {
    do_fcall_ip: usize,
    result_op: Operand,
    arg_ops: Vec<Operand>,
    kind: InlinedKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum InlinedReturn {
    Int,
    Float,
    /// Returns a 1-element packed array `[0 => int]` (e.g. `return [$v];` or `return [0];`),
    /// scalar-replaced when immediately consumed by `[0]` read or dead `[k] = scalar` write.
    SingleArrayInt,
}

#[derive(Clone)]
enum InlinedKind {
    /// `strlen(arg)` -> literal constant length or `PhpStringHeader::len`
    Strlen,
    /// `count(arg)` -> hoisted `ArrayCount`
    Count { arr_cv: u32 },
    /// `is_int` / `is_float` / etc.
    TypeCheck { type_mask: u32 },
    /// Inlined small user function, method, or closure body (`ops` executed inline,
    /// optionally with captured lexical values and 1-level nested inlined calls!).
    UserFunc {
        func: FuncRef,
        /// Optional method `$this->prop` pointers resolved in pre-header (`prop_slot -> Loc`).
        this_props: HashMap<usize, Loc>,
        /// Captured by-value lexical variables (`callee_cv -> (static_idx, CapturedVal)`).
        captures: HashMap<u32, (usize, CapturedVal)>,
        /// Nested 1-level inlined calls inside this body (`callee_ip -> InlinedCall`).
        nested_calls: HashMap<usize, InlinedCall>,
        /// If invoked via `InitDynamicCall`, the closure CV index in caller frame.
        closure_cv: Option<u32>,
        /// Return kind (`Int`, `Float`, or scalar-replaced `SingleArrayInt`).
        ret_kind: InlinedReturn,
        /// Optional dead-write RHS operand validated as a scalar (for `f()[0] = $x`).
        dead_write_rhs: Option<Operand>,
    },
}

struct DeoptSite {
    label: Label,
    exit_ip: usize,
    /// Active nested elided foreach `(iter_tmp, arr_cv, pos_loc)` to materialize on deopt.
    nested_fe: Option<(u32, u32, Loc)>,
    /// Live virtual TMPs `(tmp_slot, loc, ty)` to flush to `slots[]` before returning.
    live_tmps: Vec<(u32, Loc, ValType)>,
}

/// Analyzed `Concat(Const(prefix), int_op) -> Tmp; Assign(Cv(dst_cv), Tmp)` span,
/// optionally fused with `$arr[$k] = ($arr[$k] ?? default) + delta`.
#[derive(Clone, Copy, Debug)]
struct HashMapCounterPlan {
    arr_cv: u32,
    default_val: i64,
    delta_val: i64,
}

#[derive(Clone, Debug)]
struct DeferredConcatPlan {
    dst_cv: u32,
    prefix_ci: u32,
    int_op: Operand,
    hashmap: Option<HashMapCounterPlan>,
}

#[derive(Clone, Copy, Debug)]
struct DeferredConcatState {
    dst_cv: u32,
    prefix_ci: u32,
    val_loc: Loc,
    written_loc: Loc,
    call_arg_save_loc: Option<Loc>,
}

struct FrameAlloc {
    next_gpr: usize,
    next_fpr: usize,
    next_stack_off: u32,
}

impl FrameAlloc {
    fn new() -> Self {
        Self {
            next_gpr: 0,
            next_fpr: 0,
            next_stack_off: OFF_LOCALS_BASE,
        }
    }

    fn gpr(&mut self) -> Loc {
        if self.next_gpr < CV_GPRS.len() {
            let r = CV_GPRS[self.next_gpr];
            self.next_gpr += 1;
            Loc::Gpr(r)
        } else {
            let off = self.next_stack_off;
            self.next_stack_off += 8;
            Loc::Stack(off)
        }
    }

    fn fpr(&mut self) -> Loc {
        if self.next_fpr < CV_FPRS.len() {
            let r = CV_FPRS[self.next_fpr];
            self.next_fpr += 1;
            Loc::Fpr(r)
        } else {
            let off = self.next_stack_off;
            self.next_stack_off += 8;
            Loc::Stack(off)
        }
    }

    fn stack(&mut self, bytes: u32) -> u32 {
        let off = self.next_stack_off;
        self.next_stack_off += bytes;
        off
    }
}

struct TmpAlloc {
    locs: HashMap<u32, (Loc, ValType)>,
    next_gpr: usize,
    next_fpr: usize,
    stack_next: u32,
    stack_limit: u32,
}

impl TmpAlloc {
    fn new(stack_base: u32, stack_cap: u32) -> Self {
        Self {
            locs: HashMap::new(),
            next_gpr: 0,
            next_fpr: 0,
            stack_next: stack_base,
            stack_limit: stack_base + stack_cap,
        }
    }

    fn alloc(&mut self, t: u32, ty: ValType) -> Loc {
        if let Some((loc, existing_ty)) = self.locs.get_mut(&t)
            && ((*existing_ty == ValType::Float) == (ty == ValType::Float))
        {
            // Int and Bool share registers, but require distinct tags on exit.
            *existing_ty = ty;
            return *loc;
        }
        let loc = match ty {
            ValType::Int | ValType::Bool => {
                if self.next_gpr < TMP_GPRS.len() {
                    let r = TMP_GPRS[self.next_gpr];
                    self.next_gpr += 1;
                    Loc::Gpr(r)
                } else {
                    let off = self.stack_next;
                    self.stack_next += 8;
                    Loc::Stack(off)
                }
            }
            ValType::Float => {
                if self.next_fpr < TMP_FPRS.len() {
                    let r = TMP_FPRS[self.next_fpr];
                    self.next_fpr += 1;
                    Loc::Fpr(r)
                } else {
                    let off = self.stack_next;
                    self.stack_next += 8;
                    Loc::Stack(off)
                }
            }
        };
        self.locs.insert(t, (loc, ty));
        loc
    }
}

/// Compile a hot loop `[header_ip ..= backedge_ip]` into native AArch64 code.
pub(crate) fn compile_loop(
    vm: &Vm<'_>,
    fi: usize,
    oa: &OpArray,
    header_ip: usize,
    backedge_ip: usize,
) -> Option<LoopEntryFn> {
    let abi = ZvalAbi::get();
    if !abi.slot_size_16 {
        return None;
    }
    let frame = &vm.frames[fi];
    let ops = &oa.ops;
    let literals = &oa.literals;
    if header_ip >= ops.len() || backedge_ip >= ops.len() || header_ip > backedge_ip {
        return None;
    }
    // Keep loop compile time tiny and stack frames bounded.
    if backedge_ip - header_ip > 128 {
        return None;
    }

    // ---- Pass 1: Identify calls, special fused spans, CVs, and invariants ----
    let mut written_cvs: HashSet<u32> = HashSet::new();
    let mut read_cvs: HashSet<u32> = HashSet::new();
    let mut float_cvs: HashSet<u32> = HashSet::new();
    let mut inlined_calls: HashMap<usize, InlinedCall> = HashMap::new();
    let mut nested_foreach_resets: HashMap<u32, (usize, u32)> = HashMap::new(); // iter_tmp -> (reset_ip, arr_cv)
    let mut standalone_fe_tmp: Option<u32> = None;
    let mut standalone_fe_obj_cv: Option<(u32, u32)> = None; // (val_cv, expected_ce_id)
    let mut non_fe_written_cvs: HashSet<u32> = HashSet::new();
    let mut array_read_cvs: HashSet<u32> = HashSet::new();
    let mut array_write_cvs: HashSet<u32> = HashSet::new();
    let mut array_count_cvs: HashSet<u32> = HashSet::new();
    let mut prop_reads: Vec<usize> = Vec::new();
    let mut prop_writes: Vec<(usize, bool)> = Vec::new(); // (ip, is_dynamic)
    let mut prop_dim_writes: Vec<usize> = Vec::new(); // PathBegin ip
    let mut static_prop_writes: Vec<usize> = Vec::new();
    let mut static_prop_reads: Vec<usize> = Vec::new();
    let mut deferred_concats: HashMap<usize, DeferredConcatPlan> = HashMap::new();
    let mut deferred_concat_cvs: HashSet<u32> = HashSet::new();
    let mut hashmap_arr_cvs: HashSet<u32> = HashSet::new();
    let mut has_ticks = false;

    // First scan for written CVs and recognized multi-op spans.
    let mut ip = header_ip;
    while ip <= backedge_ip {
        let op = &ops[ip];
        match op.code {
            Opcode::Nop | Opcode::Free | Opcode::CopyTmp => {
                ip += 1;
            }
            Opcode::Ticks => {
                has_ticks = true;
                ip += 1;
            }
            Opcode::Add
            | Opcode::Sub
            | Opcode::Mul
            | Opcode::Div
            | Opcode::Mod
            | Opcode::Sl
            | Opcode::Sr
            | Opcode::BwAnd
            | Opcode::BwOr
            | Opcode::BwXor
            | Opcode::FusedBitAndFetchDim
            | Opcode::FusedBitAndFetchDimAdd => {
                note_read(op.op1, &mut read_cvs);
                note_read(op.op2, &mut read_cvs);
                ip += 1;
            }
            Opcode::BwNot | Opcode::Bool | Opcode::BoolNot | Opcode::QmAssign => {
                note_read(op.op1, &mut read_cvs);
                ip += 1;
            }
            Opcode::IsSmaller
            | Opcode::IsSmallerOrEqual
            | Opcode::IsIdentical
            | Opcode::IsNotIdentical
            | Opcode::IsEqual
            | Opcode::IsNotEqual => {
                note_read(op.op1, &mut read_cvs);
                note_read(op.op2, &mut read_cvs);
                ip += 1;
            }
            Opcode::Assign => {
                let Operand::Cv(dst) = op.op1 else {
                    return None;
                };
                written_cvs.insert(dst);
                non_fe_written_cvs.insert(dst);
                note_read(op.op2, &mut read_cvs);
                if is_float_const(literals, op.op2) {
                    float_cvs.insert(dst);
                }
                ip += 1;
            }
            Opcode::AssignOp => {
                let Operand::Cv(dst) = op.op1 else {
                    return None;
                };
                written_cvs.insert(dst);
                non_fe_written_cvs.insert(dst);
                read_cvs.insert(dst);
                note_read(op.op2, &mut read_cvs);
                if op.ext == Opcode::Div as u32 || is_float_const(literals, op.op2) {
                    float_cvs.insert(dst);
                }
                ip += 1;
            }
            Opcode::PreInc | Opcode::PostInc | Opcode::PreDec | Opcode::PostDec => {
                let Operand::Cv(dst) = op.op1 else {
                    return None;
                };
                written_cvs.insert(dst);
                non_fe_written_cvs.insert(dst);
                read_cvs.insert(dst);
                ip += 1;
            }
            Opcode::Jmp => {
                ip += 1;
            }
            Opcode::JmpZ | Opcode::JmpNz | Opcode::JmpZEx | Opcode::JmpNzEx => {
                note_read(op.op1, &mut read_cvs);
                ip += 1;
            }
            Opcode::FetchDimR | Opcode::FetchDimIs => {
                let Operand::Cv(arr_cv) = op.op1 else {
                    return None;
                };
                array_read_cvs.insert(arr_cv);
                note_read(op.op2, &mut read_cvs);
                ip += 1;
            }
            Opcode::AssignDim => {
                if !op.result.is_unused() {
                    return None;
                }
                let Operand::Cv(arr_cv) = op.op1 else {
                    return None;
                };
                let data_op = ops.get(ip + 1)?;
                if data_op.code != Opcode::OpData {
                    return None;
                }
                if op.op2.is_unused() {
                    // Append not supported in pure-overwrite packed view.
                    return None;
                }
                array_write_cvs.insert(arr_cv);
                note_read(op.op2, &mut read_cvs);
                note_read(data_op.op1, &mut read_cvs);
                ip += 2;
            }
            Opcode::PathBegin => {
                // Recognize `$obj->prop[key] = scalar` (`PathBegin; PathObj; AssignDim; OpData`).
                let prop_op = ops.get(ip + 1)?;
                let dim_op = ops.get(ip + 2)?;
                let data_op = ops.get(ip + 3)?;
                if op.ext != path_base::VAR
                    || !matches!(op.op1, Operand::Cv(_) | Operand::Unused)
                    || prop_op.code != Opcode::PathObj
                    || prop_op.jmp == 0
                    || dim_op.code != Opcode::AssignDim
                    || dim_op.op1 != Operand::Path
                    || dim_op.op2.is_unused()
                    || !dim_op.result.is_unused()
                    || data_op.code != Opcode::OpData
                {
                    return None;
                }
                note_read(dim_op.op2, &mut read_cvs);
                note_read(data_op.op1, &mut read_cvs);
                prop_dim_writes.push(ip);
                ip += 4;
            }
            Opcode::FetchObjR | Opcode::FetchObjIs => {
                if op.ext == 0 || !matches!(op.op1, Operand::Cv(_) | Operand::Unused) {
                    return None;
                }
                prop_reads.push(ip);
                ip += 1;
            }
            Opcode::AssignObj => {
                if !op.result.is_unused() || !matches!(op.op1, Operand::Cv(_) | Operand::Unused) {
                    return None;
                }
                let data_op = ops.get(ip + 1)?;
                if data_op.code != Opcode::OpData {
                    return None;
                }
                note_read(data_op.op1, &mut read_cvs);
                // Probe whether this site resolves as declared or dynamic right now.
                let is_decl = unsafe {
                    !jit_resolve_declared_prop(
                        vm,
                        fi,
                        oa,
                        ip,
                        mask::LONG | mask::DOUBLE | mask::BOOL | mask::NULL,
                    )
                    .is_null()
                };
                if is_decl {
                    prop_writes.push((ip, false));
                } else {
                    let is_dyn = unsafe { !jit_resolve_dynamic_prop(vm, fi, oa, ip).is_null() };
                    if !is_dyn {
                        return None;
                    }
                    prop_writes.push((ip, true));
                }
                ip += 2;
            }
            Opcode::AssignStaticProp => {
                if !op.result.is_unused() {
                    return None;
                }
                let data_op = ops.get(ip + 1)?;
                if data_op.code != Opcode::OpData {
                    return None;
                }
                note_read(data_op.op1, &mut read_cvs);
                static_prop_writes.push(ip);
                ip += 2;
            }
            Opcode::FetchStaticPropR => {
                static_prop_reads.push(ip);
                ip += 1;
            }
            Opcode::Strlen => {
                note_read(op.op1, &mut read_cvs);
                ip += 1;
            }
            Opcode::Count => {
                let Operand::Cv(arr_cv) = op.op1 else {
                    return None;
                };
                array_count_cvs.insert(arr_cv);
                ip += 1;
            }
            Opcode::TypeCheck => {
                note_read(op.op1, &mut read_cvs);
                ip += 1;
            }
            Opcode::FeResetR => {
                let Operand::Cv(arr_cv) = op.op1 else {
                    return None;
                };
                let Operand::Tmp(iter_tmp) = op.result else {
                    return None;
                };
                array_read_cvs.insert(arr_cv);
                nested_foreach_resets.insert(iter_tmp, (ip, arr_cv));
                ip += 1;
            }
            Opcode::FeFetchR | Opcode::FusedFeFetchAdd => {
                let Operand::Tmp(iter_tmp) = op.op1 else {
                    return None;
                };
                let Operand::Cv(val_cv) = op.op2 else {
                    return None;
                };
                if !op.result.is_unused() {
                    // Keyed foreach: only allow if key is a CV.
                    let Operand::Cv(key_cv) = op.result else {
                        return None;
                    };
                    written_cvs.insert(key_cv);
                }
                written_cvs.insert(val_cv);
                if !nested_foreach_resets.contains_key(&iter_tmp) {
                    if ip != header_ip || standalone_fe_tmp.is_some() {
                        return None;
                    }
                    standalone_fe_tmp = Some(iter_tmp);
                    if abi.zobj_fast_layout
                        && abi.slot_tag_obj != 0
                        && let Some(Zval::Obj(sample_obj)) = frame.slots.get(val_cv as usize)
                    {
                        standalone_fe_obj_cv = Some((val_cv, sample_obj.ce().id));
                    }
                }
                ip += 1;
            }
            Opcode::FeFree => {
                let Operand::Tmp(iter_tmp) = op.op1 else {
                    return None;
                };
                if !nested_foreach_resets.contains_key(&iter_tmp) {
                    return None;
                }
                ip += 1;
            }
            Opcode::InitFcallByName | Opcode::InitNsFcallByName => {
                let call = analyze_inlined_func_call(oa, ip, backedge_ip, &mut array_count_cvs)?;
                for &arg in &call.arg_ops {
                    note_read(arg, &mut read_cvs);
                }
                if let InlinedKind::UserFunc {
                    dead_write_rhs: Some(rhs),
                    ..
                } = &call.kind
                {
                    note_read(*rhs, &mut read_cvs);
                }
                let next_ip = call.do_fcall_ip + 1;
                inlined_calls.insert(ip, call);
                ip = next_ip;
            }
            Opcode::InitMethodCall => {
                let call = analyze_inlined_method_call(vm, fi, oa, ip, backedge_ip)?;
                for &arg in &call.arg_ops {
                    note_read(arg, &mut read_cvs);
                }
                let next_ip = call.do_fcall_ip + 1;
                inlined_calls.insert(ip, call);
                ip = next_ip;
            }
            Opcode::InitDynamicCall => {
                let call = analyze_inlined_dynamic_call(vm, fi, oa, ip, backedge_ip)?;
                for &arg in &call.arg_ops {
                    note_read(arg, &mut read_cvs);
                }
                let next_ip = call.do_fcall_ip + 1;
                inlined_calls.insert(ip, call);
                ip = next_ip;
            }
            Opcode::Concat => {
                let Operand::Const(prefix_ci) = op.op1 else {
                    return None;
                };
                let Some(Zval::Str(prefix)) = literals.get(prefix_ci as usize) else {
                    return None;
                };
                if prefix.len() > 40 {
                    return None;
                }
                let Operand::Tmp(t_cat) = op.result else {
                    return None;
                };
                let assign_op = ops.get(ip + 1)?;
                if assign_op.code != Opcode::Assign
                    || assign_op.op2 != Operand::Tmp(t_cat)
                    || !assign_op.result.is_unused()
                {
                    return None;
                }
                let Operand::Cv(dst_cv) = assign_op.op1 else {
                    return None;
                };
                if !deferred_concat_cvs.insert(dst_cv) {
                    return None;
                }
                note_read(op.op2, &mut read_cvs);

                // Check for fused 8-op HashMap counter update:
                // `$k = "prefix" . $int; $map[$k] = ($map[$k] ?? default) + delta;`
                let mut hm_plan = None;
                if ip + 7 <= backedge_ip
                    && !prefix.is_empty()
                    && !prefix.as_bytes()[0].is_ascii_digit()
                    && prefix.as_bytes()[0] != b'-'
                    && ops[ip + 2].code == Opcode::FetchDimIs
                    && (ops[ip + 2].ext == 0 || ops[ip + 2].ext == 1)
                    && let Operand::Cv(arr_cv) = ops[ip + 2].op1
                    && arr_cv != dst_cv
                    && ops[ip + 2].op2 == Operand::Cv(dst_cv)
                    && let Operand::Tmp(t_dim) = ops[ip + 2].result
                    && ops[ip + 3].code == Opcode::Coalesce
                    && ops[ip + 3].op1 == Operand::Tmp(t_dim)
                    && ops[ip + 3].jmp as usize == ip + 5
                    && let Operand::Tmp(t_coal) = ops[ip + 3].result
                    && ops[ip + 4].code == Opcode::QmAssign
                    && ops[ip + 4].result == Operand::Tmp(t_coal)
                    && let Operand::Const(def_ci) = ops[ip + 4].op1
                    && let Some(Zval::Long(default_val)) = literals.get(def_ci as usize)
                    && ops[ip + 5].code == Opcode::Add
                    && let Operand::Tmp(t_add) = ops[ip + 5].result
                    && ops[ip + 6].code == Opcode::AssignDim
                    && ops[ip + 6].op1 == Operand::Cv(arr_cv)
                    && ops[ip + 6].op2 == Operand::Cv(dst_cv)
                    && ops[ip + 6].result.is_unused()
                    && ops[ip + 7].code == Opcode::OpData
                    && ops[ip + 7].op1 == Operand::Tmp(t_add)
                    && let Some(delta_val) = match (ops[ip + 5].op1, ops[ip + 5].op2) {
                        (Operand::Tmp(a), Operand::Const(ci))
                        | (Operand::Const(ci), Operand::Tmp(a))
                            if a == t_coal =>
                        {
                            match literals.get(ci as usize) {
                                Some(Zval::Long(d)) => Some(*d),
                                _ => None,
                            }
                        }
                        _ => None,
                    }
                {
                    hashmap_arr_cvs.insert(arr_cv);
                    hm_plan = Some(HashMapCounterPlan {
                        arr_cv,
                        default_val: *default_val,
                        delta_val,
                    });
                }

                let span = if hm_plan.is_some() { 8 } else { 2 };
                deferred_concats.insert(
                    ip,
                    DeferredConcatPlan {
                        dst_cv,
                        prefix_ci,
                        int_op: op.op2,
                        hashmap: hm_plan,
                    },
                );
                ip += span;
            }
            _ => return None,
        }
    }

    // Validate object-array foreach CV: never overwritten by non-FeFetchR ops,
    // never read as a scalar, and resolve all `$row->prop` reads on it!
    let mut fe_obj_prop_reads: HashMap<usize, (u32, usize)> = HashMap::new(); // op_ip -> (ce_id, prop_slot)
    if let Some((obj_val_cv, expected_ce_id)) = standalone_fe_obj_cv {
        if non_fe_written_cvs.contains(&obj_val_cv) || read_cvs.contains(&obj_val_cv) {
            return None;
        }
        let sample_ce = crate::class::class_by_id(expected_ce_id);
        let scope_id = frame.scope.as_ref().map(|s| s.id);
        for &p_ip in &prop_reads {
            if ops[p_ip].op1 == Operand::Cv(obj_val_cv) {
                let pop = &ops[p_ip];
                let slot = if pop.ext != 0
                    && let Some(s) = oa.property_cache.get(pop.ext, expected_ce_id, scope_id)
                {
                    s
                } else if let Operand::Const(pi) = pop.op2
                    && let Some(Zval::Str(pname)) = literals.get(pi as usize)
                    && let Some(info) = sample_ce.props.get(pname)
                    && !info.is_static()
                    && !info.has_hooks()
                    && (info.flags & acc::PUBLIC != 0 || scope_id == Some(info.ce))
                {
                    info.slot as usize
                } else {
                    return None;
                };
                fe_obj_prop_reads.insert(p_ip, (expected_ce_id, slot));
            }
        }
    }
    let fe_obj_cv_id = standalone_fe_obj_cv.map(|(cv, _)| cv);

    // A row loaded at the loop header dominates its uses but its buffer
    // changes on every iteration. All other array views remain invariant.
    let mut row_binding = None;
    for &cv in &array_read_cvs {
        if written_cvs.contains(&cv) {
            if row_binding.is_some() || read_cvs.contains(&cv) {
                return None;
            }
            let Zval::Arr(row) = frame.slots.get(cv as usize)? else {
                return None;
            };
            let fetch = row_fetch(&ops[header_ip..=backedge_ip], cv)?;
            let reads = ops[header_ip + fetch + 2..=backedge_ip]
                .iter()
                .filter(|op| op.code == Opcode::FetchDimR);
            // Packed rows can use several direct indices. For other rows,
            // project one invariant key at bind time and reuse the integer
            // until the next iteration. Never assume a fixed bucket order.
            let packed = row.is_packed();
            let mut column = None;
            for read in reads {
                let key = match read.op2 {
                    Operand::Const(i) => literals.get(i as usize)?,
                    Operand::Cv(i) => frame.slots.get(i as usize)?,
                    _ => return None,
                };
                if packed {
                    let Zval::Long(index) = key else { return None };
                    if !row.query_int(*index, |v| matches!(v, Zval::Long(_)))? {
                        return None;
                    }
                } else {
                    if matches!(read.op2, Operand::Cv(i) if written_cvs.contains(&i)) {
                        return None;
                    }
                    match column {
                        None => {
                            integer_column(row, key)?;
                            column = Some(read.op2);
                        }
                        Some(prev) if prev == read.op2 => {}
                        // Equal source literals can have separate table slots.
                        Some(Operand::Const(i)) if matches!(read.op2, Operand::Const(_)) => {
                            match (literals.get(i as usize)?, key) {
                                (Zval::Str(a), Zval::Str(b)) if a.as_bytes() == b.as_bytes() => {}
                                (Zval::Long(a), Zval::Long(b)) if a == b => {}
                                _ => return None,
                            }
                        }
                        _ => return None,
                    }
                }
            }
            row_binding = Some(RowBinding {
                fetch: header_ip + fetch,
                cv,
                column,
            });
        }
    }
    for &cv in array_write_cvs.iter().chain(array_count_cvs.iter()) {
        if written_cvs.contains(&cv) {
            return None;
        }
    }
    // Validate deferred concat / fused HashMap CVs.
    if !deferred_concats.is_empty() {
        if has_ticks {
            return None;
        }
        for &cv in &deferred_concat_cvs {
            if read_cvs.contains(&cv)
                || written_cvs.contains(&cv)
                || array_read_cvs.contains(&cv)
                || array_write_cvs.contains(&cv)
                || array_count_cvs.contains(&cv)
                || hashmap_arr_cvs.contains(&cv)
            {
                return None;
            }
        }
        for &cv in &hashmap_arr_cvs {
            if read_cvs.contains(&cv)
                || written_cvs.contains(&cv)
                || array_read_cvs.contains(&cv)
                || array_write_cvs.contains(&cv)
                || array_count_cvs.contains(&cv)
            {
                return None;
            }
        }
    }
    for &p_ip in prop_reads
        .iter()
        .chain(prop_dim_writes.iter())
        .chain(prop_writes.iter().map(|(i, _)| i))
    {
        if let Operand::Cv(cv) = ops[p_ip].op1
            && Some(cv) != fe_obj_cv_id
            && written_cvs.contains(&cv)
        {
            return None;
        }
    }
    for (&call_ip, call) in &inlined_calls {
        if ops[call_ip].code == Opcode::InitMethodCall
            && let Operand::Cv(cv) = ops[call_ip].op1
            && written_cvs.contains(&cv)
        {
            return None;
        }
        if ops[call_ip].code == Opcode::InitDynamicCall
            && let Operand::Cv(cv) = ops[call_ip].op2
            && written_cvs.contains(&cv)
        {
            return None;
        }
        if let InlinedKind::Count { arr_cv } = call.kind
            && written_cvs.contains(&arr_cv)
        {
            return None;
        }
    }
    // Don't alias a written array CV with a read array CV unless using the same writable view.
    for &cv in &array_write_cvs {
        array_read_cvs.remove(&cv);
    }

    // The sample selects a specialization only. Every read guards its actual tag.
    #[derive(Clone, Copy)]
    enum PackedSample {
        Float,
        Bool,
        String,
        Other,
    }
    let classify = |value: &Zval| match value {
        Zval::Double(_) => PackedSample::Float,
        Zval::Bool(_) => PackedSample::Bool,
        Zval::Str(_) => PackedSample::String,
        _ => PackedSample::Other,
    };
    let mut samples = HashMap::new();
    for &arr_cv in array_read_cvs.iter().chain(array_write_cvs.iter()) {
        if row_binding.is_some_and(|row| row.cv == arr_cv) {
            continue;
        }
        let first = crate::array::Key::Int(0);
        let sample = match frame.slots.get(arr_cv as usize) {
            Some(Zval::Arr(arr)) => arr.query(&first, classify),
            Some(Zval::Ref(r)) => r.0.val.try_borrow().ok().and_then(|v| match &*v {
                Zval::Arr(arr) => arr.query(&first, classify),
                _ => None,
            }),
            _ => None,
        };
        if let Some(sample) = sample {
            samples.insert(arr_cv, sample);
        }
    }

    // ---- Pass 2: Infer CV types from live frame slots & allocate registers ----
    let mut all_scalar_cvs: Vec<u32> = read_cvs
        .iter()
        .chain(written_cvs.iter())
        .copied()
        .filter(|cv| {
            !array_read_cvs.contains(cv)
                && !array_write_cvs.contains(cv)
                && !array_count_cvs.contains(cv)
        })
        .collect();
    all_scalar_cvs.sort_unstable();
    all_scalar_cvs.dedup();

    // Filter out object receiver CVs (not scalar).
    let mut obj_cvs: HashSet<u32> = HashSet::new();
    for &p_ip in prop_reads
        .iter()
        .chain(prop_dim_writes.iter())
        .chain(prop_writes.iter().map(|(i, _)| i))
    {
        if let Operand::Cv(cv) = ops[p_ip].op1 {
            obj_cvs.insert(cv);
        }
    }
    for &call_ip in inlined_calls.keys() {
        if ops[call_ip].code == Opcode::InitMethodCall
            && let Operand::Cv(cv) = ops[call_ip].op1
        {
            obj_cvs.insert(cv);
        } else if ops[call_ip].code == Opcode::InitDynamicCall
            && let Operand::Cv(cv) = ops[call_ip].op2
        {
            obj_cvs.insert(cv);
        }
    }
    if let Some(cv) = fe_obj_cv_id {
        obj_cvs.insert(cv);
    }
    all_scalar_cvs.retain(|cv| !obj_cvs.contains(cv));

    // Also include CVs read by `Strlen` if they are strings (kept in slots, not unboxed).
    let mut str_cvs: HashSet<u32> = HashSet::new();
    for ip in header_ip..=backedge_ip {
        if ops[ip].code == Opcode::Strlen
            && let Operand::Cv(cv) = ops[ip].op1
        {
            str_cvs.insert(cv);
        }
    }
    // The column helper checks the boxed key on every entry, including
    // cached loops invoked with a different key or key type.
    let column_key = row_binding.and_then(|row| row.column);
    all_scalar_cvs.retain(|cv| {
        column_key != Some(Operand::Cv(*cv))
            && !str_cvs.contains(cv)
            && !deferred_concat_cvs.contains(cv)
            && !hashmap_arr_cvs.contains(cv)
    });
    for &cv in &deferred_concat_cvs {
        if obj_cvs.contains(&cv) || str_cvs.contains(&cv) {
            return None;
        }
    }
    for &cv in &hashmap_arr_cvs {
        if obj_cvs.contains(&cv) || str_cvs.contains(&cv) {
            return None;
        }
    }

    let mut fa = FrameAlloc::new();

    // Prioritize written CVs first for GPR/FPR allocation so loop counters & accumulators
    // ALWAYS live in hardware registers!
    all_scalar_cvs.sort_by_key(|cv| (!written_cvs.contains(cv), *cv));

    let mut cv_map: HashMap<u32, CvInfo> = HashMap::new();
    for cv in all_scalar_cvs {
        let val = frame.slots.get(cv as usize)?;
        let ty = match val {
            Zval::Long(_) if !float_cvs.contains(&cv) => ValType::Int,
            Zval::Double(_) => ValType::Float,
            Zval::Long(_) => ValType::Float,
            Zval::Bool(_) if !written_cvs.contains(&cv) => ValType::Bool,
            _ => return None,
        };
        let loc = match ty {
            ValType::Int | ValType::Bool => fa.gpr(),
            ValType::Float => fa.fpr(),
        };
        cv_map.insert(
            cv,
            CvInfo {
                ty,
                loc,
                written: written_cvs.contains(&cv),
            },
        );
    }

    // If any loop body statement performs a C-ABI helper call, verify no Float CVs
    // (XMM registers are caller-saved on System V AMD64) and no TMP lives across a C call.
    let has_body_c_calls =
        row_binding.is_some() || deferred_concats.values().any(|p| p.hashmap.is_some());
    if has_body_c_calls {
        if cv_map.values().any(|c| c.ty == ValType::Float) {
            return None;
        }
        for (&span_ip, plan) in &deferred_concats {
            if plan.hashmap.is_none() {
                continue;
            }
            let mut written_before: HashSet<u32> = HashSet::new();
            for j in header_ip..span_ip {
                if let Operand::Tmp(t) = ops[j].result {
                    written_before.insert(t);
                }
            }
            for j in (span_ip + 8)..=backedge_ip {
                let mop = &ops[j];
                for opr in [mop.op1, mop.op2] {
                    if let Operand::Tmp(t) = opr
                        && written_before.contains(&t)
                    {
                        return None;
                    }
                }
            }
        }
    }

    // Allocate callee-saved/stack state for deferred concat & HashMap spans.
    let mut deferred_states: HashMap<usize, DeferredConcatState> = HashMap::new();
    let mut deferred_list: Vec<DeferredConcatState> = Vec::new();
    let mut concat_ips: Vec<usize> = deferred_concats.keys().copied().collect();
    concat_ips.sort_unstable();
    for cip in concat_ips {
        let plan = &deferred_concats[&cip];
        let val_loc = fa.gpr();
        let written_loc = fa.gpr();
        let call_arg_save_loc = if plan.hashmap.is_some() {
            Some(Loc::Stack(fa.stack(8)))
        } else {
            None
        };
        let st = DeferredConcatState {
            dst_cv: plan.dst_cv,
            prefix_ci: plan.prefix_ci,
            val_loc,
            written_loc,
            call_arg_save_loc,
        };
        deferred_states.insert(cip, st);
        deferred_list.push(st);
    }

    // Allocate hoisted resources.
    let mut hoisted: Vec<Hoisted> = Vec::new();
    let mut packed_views: HashMap<u32, (Loc, Loc, bool)> = HashMap::new(); // arr_cv -> (ptr, len, writable)
    for &arr_cv in &array_write_cvs {
        let ptr_loc = fa.gpr();
        let len_loc = fa.gpr();
        packed_views.insert(arr_cv, (ptr_loc, len_loc, true));
        hoisted.push(Hoisted::PackedWrite {
            arr_cv,
            ptr_loc,
            len_loc,
        });
    }
    let column_value = column_key.map(|_| fa.gpr());
    for &arr_cv in &array_read_cvs {
        if column_value.is_some() && row_binding.is_some_and(|row| row.cv == arr_cv) {
            continue;
        }
        let ptr_loc = fa.gpr();
        let len_loc = fa.gpr();
        packed_views.insert(arr_cv, (ptr_loc, len_loc, false));
        if row_binding.is_some_and(|row| row.cv == arr_cv) {
            continue;
        }
        hoisted.push(Hoisted::PackedRead {
            arr_cv,
            ptr_loc,
            len_loc,
        });
    }
    let mut count_locs: HashMap<u32, Loc> = HashMap::new();
    for &arr_cv in &array_count_cvs {
        let count_loc = fa.gpr();
        count_locs.insert(arr_cv, count_loc);
        hoisted.push(Hoisted::ArrayCount { arr_cv, count_loc });
    }
    let mut prop_read_locs: HashMap<usize, Loc> = HashMap::new();
    for &p_ip in &prop_reads {
        if fe_obj_prop_reads.contains_key(&p_ip) {
            continue;
        }
        let ptr_loc = fa.gpr();
        prop_read_locs.insert(p_ip, ptr_loc);
        hoisted.push(Hoisted::DeclaredProp {
            op_ip: p_ip,
            write_mask: 0,
            ptr_loc,
        });
    }
    let fe_obj_val_loc: Option<(u32, Loc)> = fe_obj_cv_id.map(|cv| (cv, fa.gpr()));
    let mut prop_write_locs: HashMap<usize, (Loc, bool)> = HashMap::new();
    for &(p_ip, is_dyn) in &prop_writes {
        let ptr_loc = fa.gpr();
        prop_write_locs.insert(p_ip, (ptr_loc, is_dyn));
        if is_dyn {
            hoisted.push(Hoisted::DynamicProp {
                op_ip: p_ip,
                ptr_loc,
            });
        } else {
            let rhs_op = ops[p_ip + 1].op1;
            let write_mask = if let Operand::Const(ci) = rhs_op {
                match literals.get(ci as usize)? {
                    Zval::Long(_) => mask::LONG,
                    Zval::Double(_) => mask::DOUBLE,
                    Zval::Bool(true) => mask::TRUE,
                    Zval::Bool(false) => mask::FALSE,
                    Zval::Null => mask::NULL,
                    _ => return None,
                }
            } else if let Operand::Cv(cv) = rhs_op {
                match cv_map.get(&cv)?.ty {
                    ValType::Int => mask::LONG,
                    ValType::Float => mask::DOUBLE,
                    ValType::Bool => mask::TRUE | mask::FALSE,
                }
            } else {
                mask::LONG
            };
            hoisted.push(Hoisted::DeclaredProp {
                op_ip: p_ip,
                write_mask,
                ptr_loc,
            });
        }
    }
    let mut prop_dim_locs: HashMap<usize, (Loc, Loc)> = HashMap::new();
    for &b_ip in &prop_dim_writes {
        let ptr_loc = fa.gpr();
        let len_loc = fa.gpr();
        prop_dim_locs.insert(b_ip, (ptr_loc, len_loc));
        hoisted.push(Hoisted::PropPackedWrite {
            begin_ip: b_ip,
            ptr_loc,
            len_loc,
        });
    }
    let mut static_write_locs: HashMap<usize, Loc> = HashMap::new();
    for &s_ip in &static_prop_writes {
        let ptr_loc = fa.gpr();
        static_write_locs.insert(s_ip, ptr_loc);
        let rhs_op = ops[s_ip + 1].op1;
        let write_mask = if let Operand::Const(ci) = rhs_op {
            match literals.get(ci as usize)? {
                Zval::Long(_) => mask::LONG,
                Zval::Double(_) => mask::DOUBLE,
                Zval::Bool(true) => mask::TRUE,
                Zval::Bool(false) => mask::FALSE,
                Zval::Null => mask::NULL,
                _ => return None,
            }
        } else if let Operand::Cv(cv) = rhs_op {
            match cv_map.get(&cv)?.ty {
                ValType::Int => mask::LONG,
                ValType::Float => mask::DOUBLE,
                ValType::Bool => mask::TRUE | mask::FALSE,
            }
        } else {
            mask::LONG
        };
        hoisted.push(Hoisted::StaticProp {
            op_ip: s_ip,
            write_mask,
            ptr_loc,
        });
    }
    let mut static_read_locs: HashMap<usize, Loc> = HashMap::new();
    for &s_ip in &static_prop_reads {
        let ptr_loc = fa.gpr();
        static_read_locs.insert(s_ip, ptr_loc);
        hoisted.push(Hoisted::StaticProp {
            op_ip: s_ip,
            write_mask: 0,
            ptr_loc,
        });
    }

    // Hoisted call guards & method `$this->prop` slots.
    let mut call_ips: Vec<usize> = inlined_calls.keys().copied().collect();
    call_ips.sort_unstable();
    for call_ip in call_ips {
        let op = &ops[call_ip];
        let call = inlined_calls.get_mut(&call_ip).unwrap();
        if matches!(op.code, Opcode::InitFcallByName | Opcode::InitNsFcallByName) {
            let func = oa.cached_function(call_ip)?;
            hoisted.push(Hoisted::VerifyFn {
                call_ip,
                expected_func: (&*func as *const crate::func::Func) as usize,
            });
        } else if op.code == Opcode::InitMethodCall {
            let (recv_cv, is_this) = match op.op1 {
                Operand::Unused => (0, true),
                Operand::Cv(cv) => (cv, false),
                _ => return None,
            };
            let obj = if is_this {
                frame.this.as_ref()?
            } else {
                match frame.slots.get(recv_cv as usize)? {
                    Zval::Obj(o) => o,
                    _ => return None,
                }
            };
            let expected_ce_id = obj.ce().id;
            let mut prop_slots = Vec::new();
            if let InlinedKind::UserFunc {
                ref func,
                ref mut this_props,
                ..
            } = call.kind
                && let FuncBody::User(callee_oa) = &func.body
            {
                let callee_scope = func.scope;
                for cop in callee_oa.ops.iter() {
                    if matches!(cop.code, Opcode::FetchObjR | Opcode::FetchObjIs)
                        && cop.op1.is_unused()
                        && cop.ext != 0
                    {
                        let slot = if let Some(slot) =
                            callee_oa
                                .property_cache
                                .get(cop.ext, expected_ce_id, callee_scope)
                        {
                            slot
                        } else if let Operand::Const(pi) = cop.op2
                            && let Some(Zval::Str(pname)) = callee_oa.literals.get(pi as usize)
                            && let Some(info) = obj.ce().props.get(pname)
                            && !info.is_static()
                            && !info.has_hooks()
                            && obj.slot_flag(info.slot as usize) == 0
                        {
                            info.slot as usize
                        } else {
                            return None;
                        };
                        if let std::collections::hash_map::Entry::Vacant(e) = this_props.entry(slot)
                        {
                            let loc = fa.gpr();
                            e.insert(loc);
                            prop_slots.push((slot, loc));
                        }
                    }
                }
            }
            hoisted.push(Hoisted::VerifyMethod {
                recv_cv,
                is_this,
                expected_ce_id,
                prop_slots,
            });
        } else if op.code == Opcode::InitDynamicCall
            && let InlinedKind::UserFunc {
                ref func,
                ref captures,
                closure_cv: Some(cv),
                ..
            } = call.kind
        {
            let mut expected_caps = Vec::with_capacity(captures.len());
            for &(static_idx, ref val) in captures.values() {
                let cap = match val {
                    CapturedVal::Long(n) => ExpectedCapture {
                        idx: static_idx,
                        kind: 0,
                        value: *n as u64,
                    },
                    CapturedVal::Double(f) => ExpectedCapture {
                        idx: static_idx,
                        kind: 1,
                        value: f.to_bits(),
                    },
                    CapturedVal::Closure(inner) => {
                        let extra = inner.extra.borrow();
                        let Extra::Closure(icl) = &*extra else {
                            return None;
                        };
                        if !icl.statics.borrow().is_empty() {
                            return None;
                        }
                        ExpectedCapture {
                            idx: static_idx,
                            kind: 2,
                            value: (&*icl.func as *const crate::func::Func) as usize as u64,
                        }
                    }
                };
                expected_caps.push(cap);
            }
            hoisted.push(Hoisted::VerifyClosure {
                cv,
                expected_func: (&**func as *const crate::func::Func) as usize,
                expected_caps,
            });
        }
    }

    // Hoisted standalone foreach view.
    let standalone_fe = standalone_fe_tmp.map(|iter_tmp| {
        let ptr_loc = fa.gpr();
        let len_loc = fa.gpr();
        let pos_loc = fa.gpr();
        hoisted.push(Hoisted::StandaloneForeach {
            iter_tmp,
            ptr_loc,
            len_loc,
            pos_loc,
        });
        (iter_tmp, ptr_loc, len_loc, pos_loc)
    });

    // Nested foreach position registers.
    let mut nested_fe_pos: HashMap<u32, (u32, Loc)> = HashMap::new(); // iter_tmp -> (arr_cv, pos_loc)
    for (&iter_tmp, &(_reset_ip, arr_cv)) in &nested_foreach_resets {
        let pos_loc = fa.gpr();
        nested_fe_pos.insert(iter_tmp, (arr_cv, pos_loc));
    }

    // Reserve scratch 24 bytes for ForeachView return if needed.
    let fe_view_scratch = if standalone_fe.is_some() {
        fa.stack(24)
    } else {
        0
    };

    // Pre-allocate scratch stack space for any TMPs beyond register count.
    let mut tmp_ids: Vec<u32> = Vec::new();
    for ip in header_ip..=backedge_ip {
        if let Operand::Tmp(t) = ops[ip].result {
            tmp_ids.push(t);
        }
    }
    tmp_ids.sort_unstable();
    tmp_ids.dedup();
    let live_in = loop_live_tmps(&ops[header_ip..=backedge_ip], header_ip, &tmp_ids)?;
    let tmp_stack_cap = (tmp_ids.len() as u32 + 32) * 8;
    let tmp_stack_base = fa.stack(tmp_stack_cap);
    let mut tmps = TmpAlloc::new(tmp_stack_base, tmp_stack_cap);

    // Collect all internal jump targets so branch fusion never skips a target label.
    let mut internal_targets: HashSet<usize> = HashSet::new();
    for check_ip in header_ip..=backedge_ip {
        let cop = &ops[check_ip];
        if loop_branch(cop.code) {
            let tgt = cop.jmp as usize;
            if tgt >= header_ip && tgt <= backedge_ip {
                internal_targets.insert(tgt);
            }
        }
    }

    // Reject any internal jump landing inside a deferred concat / HashMap fused span
    // or inside an inlined call span (e.g. fused `f()[0] = $i`).
    for (&cip, plan) in &deferred_concats {
        let span = if plan.hashmap.is_some() { 8 } else { 2 };
        for j in (cip + 1)..(cip + span) {
            if internal_targets.contains(&j) {
                return None;
            }
        }
    }
    for (&cip, call) in &inlined_calls {
        for j in (cip + 1)..=call.do_fcall_ip {
            if internal_targets.contains(&j) {
                return None;
            }
        }
    }

    let frame_size = align_frame_size(fa.next_stack_off);
    if frame_size >= 4080 {
        return None;
    }

    // ---- Pass 3: Code Generation (AArch64 / x86_64) ----
    let mut a = Assembler::new();

    // Prologue: save callee-saved registers and input arguments.
    a.emit_loop_prologue(frame_size);

    // Save arguments: ARG0=vm, ARG1=slots, ARG2=literals, ARG3=oa, ARG4=fi, ARG5=timeout.
    a.str(ARG0, SP, OFF_VM);
    a.mov(REG_SLOTS, ARG1);
    a.str(ARG2, SP, OFF_LITERALS);
    a.str(ARG3, SP, OFF_OA);
    a.str(ARG4, SP, OFF_FI);
    a.mov(REG_TIMEOUT, ARG5);

    let preheader_deopt = a.label();
    let epilogue = a.label();

    // Pre-header: resolve & guard all hoisted resources FIRST (uses C calls).
    for item in &hoisted {
        match item {
            Hoisted::PackedRead {
                arr_cv,
                ptr_loc,
                len_loc,
            } => {
                a.slot_addr(ARG0, REG_SLOTS, *arr_cv);
                a.call_abs(SCR_CALL, jit_packed_read_view as *const () as usize);
                a.cbz(RET0, preheader_deopt);
                store_gpr(&mut a, *ptr_loc, RET0);
                store_gpr(&mut a, *len_loc, RET1);
            }
            Hoisted::PackedWrite {
                arr_cv,
                ptr_loc,
                len_loc,
            } => {
                a.slot_addr(ARG0, REG_SLOTS, *arr_cv);
                a.call_abs(SCR_CALL, jit_packed_write_view as *const () as usize);
                a.cbz(RET0, preheader_deopt);
                store_gpr(&mut a, *ptr_loc, RET0);
                store_gpr(&mut a, *len_loc, RET1);
            }
            Hoisted::ArrayCount { arr_cv, count_loc } => {
                a.slot_addr(ARG0, REG_SLOTS, *arr_cv);
                a.call_abs(SCR_CALL, jit_array_count as *const () as usize);
                a.tbnz(RET0, 63, preheader_deopt);
                store_gpr(&mut a, *count_loc, RET0);
            }
            Hoisted::DeclaredProp {
                op_ip,
                write_mask,
                ptr_loc,
            } => {
                a.ldr(ARG0, SP, OFF_VM);
                a.ldr(ARG1, SP, OFF_FI);
                a.ldr(ARG2, SP, OFF_OA);
                a.mov_imm64(ARG3, *op_ip as u64);
                a.mov_imm64(ARG4, *write_mask as u64);
                a.call_abs(SCR_CALL, jit_resolve_declared_prop as *const () as usize);
                a.cbz(RET0, preheader_deopt);
                store_gpr(&mut a, *ptr_loc, RET0);
            }
            Hoisted::DynamicProp { op_ip, ptr_loc } => {
                a.ldr(ARG0, SP, OFF_VM);
                a.ldr(ARG1, SP, OFF_FI);
                a.ldr(ARG2, SP, OFF_OA);
                a.mov_imm64(ARG3, *op_ip as u64);
                a.call_abs(SCR_CALL, jit_resolve_dynamic_prop as *const () as usize);
                a.cbz(RET0, preheader_deopt);
                store_gpr(&mut a, *ptr_loc, RET0);
            }
            Hoisted::PropPackedWrite {
                begin_ip,
                ptr_loc,
                len_loc,
            } => {
                a.ldr(ARG0, SP, OFF_VM);
                a.ldr(ARG1, SP, OFF_FI);
                a.ldr(ARG2, SP, OFF_OA);
                a.mov_imm64(ARG3, *begin_ip as u64);
                a.call_abs(
                    SCR_CALL,
                    jit_resolve_prop_packed_write as *const () as usize,
                );
                a.cbz(RET0, preheader_deopt);
                store_gpr(&mut a, *ptr_loc, RET0);
                store_gpr(&mut a, *len_loc, RET1);
            }
            Hoisted::StaticProp {
                op_ip,
                write_mask,
                ptr_loc,
            } => {
                a.ldr(ARG0, SP, OFF_VM);
                a.ldr(ARG1, SP, OFF_FI);
                a.ldr(ARG2, SP, OFF_OA);
                a.mov_imm64(ARG3, *op_ip as u64);
                a.mov_imm64(ARG4, *write_mask as u64);
                a.call_abs(SCR_CALL, jit_resolve_static_prop as *const () as usize);
                a.cbz(RET0, preheader_deopt);
                store_gpr(&mut a, *ptr_loc, RET0);
            }
            Hoisted::VerifyFn {
                call_ip,
                expected_func,
            } => {
                a.ldr(ARG0, SP, OFF_OA);
                a.mov_imm64(ARG1, *call_ip as u64);
                a.mov_imm64(ARG2, *expected_func as u64);
                a.call_abs(SCR_CALL, jit_verify_fn_cache as *const () as usize);
                a.cbz(RET0, preheader_deopt);
            }
            Hoisted::VerifyMethod {
                recv_cv,
                is_this,
                expected_ce_id,
                prop_slots,
                ..
            } => {
                a.ldr(ARG0, SP, OFF_VM);
                a.ldr(ARG1, SP, OFF_FI);
                a.mov_imm64(ARG2, *recv_cv as u64);
                a.mov_imm64(ARG3, u64::from(*is_this));
                a.mov_imm64(ARG4, *expected_ce_id as u64);
                a.call_abs(SCR_CALL, jit_check_obj_class as *const () as usize);
                a.cbz(RET0, preheader_deopt);
                if !prop_slots.is_empty() {
                    let last_idx = prop_slots.len() - 1;
                    let obj_save_loc = prop_slots[last_idx].1;
                    store_gpr(&mut a, obj_save_loc, RET0);
                    for &(slot_idx, dst_loc) in &prop_slots[..last_idx] {
                        load_gpr(&mut a, ARG0, obj_save_loc);
                        a.mov_imm64(ARG1, slot_idx as u64);
                        a.call_abs(SCR_CALL, jit_obj_prop_ptr as *const () as usize);
                        a.cbz(RET0, preheader_deopt);
                        store_gpr(&mut a, dst_loc, RET0);
                    }
                    let (last_slot, last_loc) = prop_slots[last_idx];
                    load_gpr(&mut a, ARG0, obj_save_loc);
                    a.mov_imm64(ARG1, last_slot as u64);
                    a.call_abs(SCR_CALL, jit_obj_prop_ptr as *const () as usize);
                    a.cbz(RET0, preheader_deopt);
                    store_gpr(&mut a, last_loc, RET0);
                }
            }
            Hoisted::VerifyClosure {
                cv,
                expected_func,
                expected_caps,
            } => {
                // Leak the tiny `ExpectedCapture` table alongside the JIT code (only a few bytes).
                let (caps_ptr, caps_len) = if expected_caps.is_empty() {
                    (0usize, 0usize)
                } else {
                    let _pause = crate::mem::pause();
                    let leaked: &'static [ExpectedCapture] =
                        Box::leak(expected_caps.clone().into_boxed_slice());
                    (leaked.as_ptr() as usize, leaked.len())
                };
                a.ldr(ARG0, SP, OFF_VM);
                a.ldr(ARG1, SP, OFF_FI);
                a.mov_imm64(ARG2, *cv as u64);
                a.mov_imm64(ARG3, *expected_func as u64);
                a.mov_imm64(ARG4, caps_ptr as u64);
                a.mov_imm64(ARG5, caps_len as u64);
                a.call_abs(SCR_CALL, jit_verify_closure as *const () as usize);
                a.cbz(RET0, preheader_deopt);
            }
            Hoisted::StandaloneForeach {
                iter_tmp,
                ptr_loc,
                len_loc,
                pos_loc,
            } => {
                a.ldr(ARG0, SP, OFF_VM);
                a.ldr(ARG1, SP, OFF_FI);
                a.mov_imm64(ARG2, *iter_tmp as u64);
                a.add_imm(ARG3, SP, fe_view_scratch as u16);
                a.call_abs(SCR_CALL, jit_foreach_enter as *const () as usize);
                a.cbz(RET0, preheader_deopt);
                a.ldr(SCR0, SP, fe_view_scratch);
                store_gpr(&mut a, *ptr_loc, SCR0);
                a.ldr(SCR0, SP, fe_view_scratch + 8);
                store_gpr(&mut a, *len_loc, SCR0);
                a.ldr(SCR0, SP, fe_view_scratch + 16);
                store_gpr(&mut a, *pos_loc, SCR0);
            }
        }
    }

    // Pre-header: unbox & guard all promoted CVs!
    let mut sorted_cvs: Vec<(u32, CvInfo)> = cv_map.iter().map(|(&k, &v)| (k, v)).collect();
    sorted_cvs.sort_unstable_by_key(|(cv, _)| *cv);
    for &(cv, info) in &sorted_cvs {
        a.ldrb_slot(SCR0, REG_SLOTS, cv, SCR2);
        match info.ty {
            ValType::Int => {
                a.cmp_w_imm(SCR0, abi.tag_long as u16);
                a.b_cond(Cond::Ne, preheader_deopt);
                a.ldr_slot_payload(SCR1, REG_SLOTS, cv, SCR2);
                store_gpr(&mut a, info.loc, SCR1);
            }
            ValType::Float => {
                a.cmp_w_imm(SCR0, abi.tag_double as u16);
                a.b_cond(Cond::Ne, preheader_deopt);
                a.ldr_slot_f64(FSCR0, REG_SLOTS, cv, SCR2);
                store_fpr(&mut a, info.loc, FSCR0);
            }
            ValType::Bool => {
                a.cmp_w_imm(SCR0, abi.tag_bool as u16);
                a.b_cond(Cond::Ne, preheader_deopt);
                a.slot_addr(SCR2, REG_SLOTS, cv);
                a.ldrb(SCR1, SCR2, abi.bool_byte_offset);
                store_gpr(&mut a, info.loc, SCR1);
            }
        }
    }

    // Pre-header: guard deferred concat target CVs (must hold Str or non-owning scalar
    // so overwriting on exit has no Ref or __destruct side effect) and HashMap array CVs.
    for st in &deferred_list {
        let ok_lbl = a.label();
        a.ldrb_slot(SCR0, REG_SLOTS, st.dst_cv, SCR2);
        a.cmp_w_imm(SCR0, abi.str_tag_limit as u16);
        a.b_cond(Cond::Lo, ok_lbl);
        a.cmp_w_imm(SCR0, 32);
        a.b_cond(Cond::Hs, preheader_deopt);
        a.mov_imm64(SCR3, abi.scalar_tag_mask as u64);
        a.test_bit_zero(SCR3, SCR0, preheader_deopt);
        a.bind(ok_lbl);
        a.movz(SCR0, 0, 0);
        store_gpr(&mut a, st.val_loc, SCR0);
        store_gpr(&mut a, st.written_loc, SCR0);
    }
    let mut sorted_hm_arrs: Vec<u32> = hashmap_arr_cvs.iter().copied().collect();
    sorted_hm_arrs.sort_unstable();
    for arr_cv in sorted_hm_arrs {
        a.ldrb_slot(SCR0, REG_SLOTS, arr_cv, SCR2);
        a.cmp_w_imm(SCR0, abi.tag_arr as u16);
        a.b_cond(Cond::Ne, preheader_deopt);
    }

    // Create a label for every bytecode IP in `[header_ip ..= backedge_ip]`.
    let region_len = backedge_ip - header_ip + 1;
    let ip_labels: Vec<Label> = (0..region_len).map(|_| a.label()).collect();
    let mut external_exits: HashMap<usize, Label> = HashMap::new();
    let mut deopt_sites: Vec<DeoptSite> = Vec::new();

    let mut get_target_label = |target: usize, a: &mut Assembler| -> Label {
        if target >= header_ip && target <= backedge_ip {
            ip_labels[target - header_ip]
        } else {
            *external_exits.entry(target).or_insert_with(|| a.label())
        }
    };

    let mut make_deopt = |exit_ip: usize,
                          nested_fe: Option<(u32, u32, Loc)>,
                          live_tmps: Vec<(u32, Loc, ValType)>,
                          a: &mut Assembler|
     -> Label {
        let lbl = a.label();
        deopt_sites.push(DeoptSite {
            label: lbl,
            exit_ip,
            nested_fe,
            live_tmps,
        });
        lbl
    };

    // Track active nested foreach scope (if any) for mid-foreach deopt materialization.
    let mut active_nested_fe: Option<(u32, u32, Loc)> = None;

    // ---- Main Loop Body Emission ----
    let mut ip = header_ip;
    while ip <= backedge_ip {
        a.bind(ip_labels[ip - header_ip]);
        #[cfg(feature = "jit-profile")]
        a.region("body", Some(ip));
        let op = &ops[ip];

        let mut deopt_here = |a: &mut Assembler| {
            let mut mask = live_in[ip - header_ip];
            let mut live = Vec::with_capacity(mask.count_ones() as usize);
            while mask != 0 {
                let slot = tmp_ids[mask.trailing_zeros() as usize];
                mask &= mask - 1;
                // Iterators are materialized separately from scalar TMPs.
                if let Some(&(loc, ty)) = tmps.locs.get(&slot) {
                    live.push((slot, loc, ty));
                }
            }
            make_deopt(ip, active_nested_fe, live, a)
        };
        let mut test_truth = |a: &mut Assembler| {
            let ty = operand_type(op.op1, literals, &cv_map, &tmps.locs)?;
            let nan_exit = (ty == ValType::Float).then(|| deopt_here(a));
            emit_truthy_test(a, op.op1, ty, literals, &cv_map, &tmps.locs, nan_exit)
        };

        match op.code {
            Opcode::Nop | Opcode::Free | Opcode::Ticks => {
                ip += 1;
            }
            Opcode::CopyTmp => {
                let Operand::Tmp(dst) = op.result else {
                    return None;
                };
                let ty = operand_type(op.op1, literals, &cv_map, &tmps.locs)?;
                let dst_loc = tmps.alloc(dst, ty);
                emit_copy_operand(&mut a, op.op1, ty, dst_loc, literals, &cv_map, &tmps.locs)?;
                ip += 1;
            }
            Opcode::QmAssign => {
                let Operand::Tmp(dst) = op.result else {
                    return None;
                };
                let ty = operand_type(op.op1, literals, &cv_map, &tmps.locs)?;
                let dst_loc = tmps.alloc(dst, ty);
                emit_copy_operand(&mut a, op.op1, ty, dst_loc, literals, &cv_map, &tmps.locs)?;
                ip += 1;
            }
            Opcode::Assign => {
                let Operand::Cv(dst) = op.op1 else {
                    return None;
                };
                let info = *cv_map.get(&dst)?;
                emit_copy_operand(
                    &mut a, op.op2, info.ty, info.loc, literals, &cv_map, &tmps.locs,
                )?;
                if let Operand::Tmp(res) = op.result {
                    let res_loc = tmps.alloc(res, info.ty);
                    emit_copy_loc(&mut a, info.loc, res_loc, info.ty);
                }
                ip += 1;
            }
            Opcode::AssignOp => {
                let Operand::Cv(dst) = op.op1 else {
                    return None;
                };
                let info = *cv_map.get(&dst)?;
                let bin_code = crate::vm::paths::opcode_from_ext(op.ext);
                let deopt = deopt_here(&mut a);
                emit_binop(
                    &mut a, bin_code, op.op1, op.op2, info.ty, info.loc, deopt, literals, &cv_map,
                    &tmps.locs,
                )?;
                if let Operand::Tmp(res) = op.result {
                    let res_loc = tmps.alloc(res, info.ty);
                    emit_copy_loc(&mut a, info.loc, res_loc, info.ty);
                }
                ip += 1;
            }
            Opcode::PreInc | Opcode::PostInc | Opcode::PreDec | Opcode::PostDec => {
                let Operand::Cv(dst) = op.op1 else {
                    return None;
                };
                let info = *cv_map.get(&dst)?;
                let is_inc = matches!(op.code, Opcode::PreInc | Opcode::PostInc);
                let is_post = matches!(op.code, Opcode::PostInc | Opcode::PostDec);
                match info.ty {
                    ValType::Int => {
                        let deopt = deopt_here(&mut a);
                        load_gpr(&mut a, SCR0, info.loc);
                        if is_post && let Operand::Tmp(res) = op.result {
                            let res_loc = tmps.alloc(res, ValType::Int);
                            store_gpr(&mut a, res_loc, SCR0);
                        }
                        if is_inc {
                            a.adds_imm(SCR1, SCR0, 1);
                        } else {
                            a.subs_imm(SCR1, SCR0, 1);
                        }
                        a.b_cond(Cond::Vs, deopt);
                        store_gpr(&mut a, info.loc, SCR1);
                        if !is_post && let Operand::Tmp(res) = op.result {
                            let res_loc = tmps.alloc(res, ValType::Int);
                            store_gpr(&mut a, res_loc, SCR1);
                        }
                    }
                    ValType::Float => {
                        load_fpr(&mut a, FSCR0, info.loc);
                        if is_post && let Operand::Tmp(res) = op.result {
                            let res_loc = tmps.alloc(res, ValType::Float);
                            store_fpr(&mut a, res_loc, FSCR0);
                        }
                        a.fmov_imm(FSCR1, SCR0, 1.0);
                        if is_inc {
                            a.fadd_d(FSCR0, FSCR0, FSCR1);
                        } else {
                            a.fsub_d(FSCR0, FSCR0, FSCR1);
                        }
                        store_fpr(&mut a, info.loc, FSCR0);
                        if !is_post && let Operand::Tmp(res) = op.result {
                            let res_loc = tmps.alloc(res, ValType::Float);
                            store_fpr(&mut a, res_loc, FSCR0);
                        }
                    }
                    ValType::Bool => return None,
                }
                ip += 1;
            }
            Opcode::Add
            | Opcode::Sub
            | Opcode::Mul
            | Opcode::Div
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
                let effective_code = match op.code {
                    Opcode::FusedBitAndFetchDim | Opcode::FusedBitAndFetchDimAdd => Opcode::BwAnd,
                    other => other,
                };
                let t1 = operand_type(op.op1, literals, &cv_map, &tmps.locs)?;
                let t2 = operand_type(op.op2, literals, &cv_map, &tmps.locs)?;
                let res_ty = if matches!(
                    effective_code,
                    Opcode::BwAnd
                        | Opcode::BwOr
                        | Opcode::BwXor
                        | Opcode::Sl
                        | Opcode::Sr
                        | Opcode::Mod
                ) {
                    if t1 != ValType::Int || t2 != ValType::Int {
                        return None;
                    }
                    ValType::Int
                } else if effective_code == Opcode::Div {
                    // Only emit fdiv when at least one operand is already Float,
                    // preserving PHP's exact `4 / 2 === int(2)` semantics.
                    if t1 != ValType::Float && t2 != ValType::Float {
                        return None;
                    }
                    ValType::Float
                } else if t1 == ValType::Float || t2 == ValType::Float {
                    ValType::Float
                } else {
                    ValType::Int
                };
                let deopt = deopt_here(&mut a);
                // Fuse `BinOp -> Tmp(dst); Assign(Cv(cv), Tmp(dst))` directly into `cv`
                // to eliminate intermediate tmp writes/reads on hot arithmetic chains!
                let fused_assign_cv = if ip < backedge_ip
                    && !internal_targets.contains(&(ip + 1))
                    && ops[ip + 1].code == Opcode::Assign
                    && ops[ip + 1].op2 == op.result
                    && ops[ip + 1].result.is_unused()
                    && let Operand::Cv(cv) = ops[ip + 1].op1
                    && cv_map.get(&cv).is_some_and(|c| c.ty == res_ty)
                {
                    Some(cv)
                } else {
                    None
                };
                if let Some(cv) = fused_assign_cv {
                    let dst_loc = cv_map[&cv].loc;
                    emit_binop(
                        &mut a,
                        effective_code,
                        op.op1,
                        op.op2,
                        res_ty,
                        dst_loc,
                        deopt,
                        literals,
                        &cv_map,
                        &tmps.locs,
                    )?;
                    ip += 2;
                } else {
                    let dst_loc = tmps.alloc(dst, res_ty);
                    emit_binop(
                        &mut a,
                        effective_code,
                        op.op1,
                        op.op2,
                        res_ty,
                        dst_loc,
                        deopt,
                        literals,
                        &cv_map,
                        &tmps.locs,
                    )?;
                    ip += 1;
                }
            }
            Opcode::BwNot => {
                let Operand::Tmp(dst) = op.result else {
                    return None;
                };
                if operand_type(op.op1, literals, &cv_map, &tmps.locs)? != ValType::Int {
                    return None;
                }
                load_int_operand(&mut a, SCR0, op.op1, literals, &cv_map, &tmps.locs)?;
                a.mvn(SCR0, SCR0);
                let dst_loc = tmps.alloc(dst, ValType::Int);
                store_gpr(&mut a, dst_loc, SCR0);
                ip += 1;
            }
            Opcode::Bool | Opcode::BoolNot => {
                let Operand::Tmp(dst) = op.result else {
                    return None;
                };
                test_truth(&mut a)?;
                let cond = if op.code == Opcode::Bool {
                    Cond::Ne
                } else {
                    Cond::Eq
                };
                a.cset(SCR0, cond);
                let dst_loc = tmps.alloc(dst, ValType::Bool);
                store_gpr(&mut a, dst_loc, SCR0);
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
                let t1 = operand_type(op.op1, literals, &cv_map, &tmps.locs)?;
                let t2 = operand_type(op.op2, literals, &cv_map, &tmps.locs)?;
                // Check if immediately followed by JmpZ/JmpNz consuming `dst`!
                let next_branch = if ip < backedge_ip
                    && !internal_targets.contains(&(ip + 1))
                    && matches!(ops[ip + 1].code, Opcode::JmpZ | Opcode::JmpNz)
                    && ops[ip + 1].op1 == op.result
                {
                    Some(&ops[ip + 1])
                } else {
                    None
                };

                let cond = emit_compare(
                    &mut a, op.code, op.op1, op.op2, t1, t2, literals, &cv_map, &tmps.locs,
                )?;

                if let Some(branch) = next_branch {
                    let take_cond = if branch.code == Opcode::JmpNz {
                        cond
                    } else {
                        cond.invert()
                    };
                    let target = branch.jmp as usize;
                    if target <= ip + 1 {
                        // Backedge! Decrement timeout only when taken.
                        let skip_lbl = a.label();
                        a.b_cond(take_cond.invert(), skip_lbl);
                        let deopt_timeout =
                            make_deopt(target, active_nested_fe, Vec::new(), &mut a);
                        a.subs_imm(REG_TIMEOUT, REG_TIMEOUT, 1);
                        a.b_cond(Cond::Le, deopt_timeout);
                        let tgt_lbl = get_target_label(target, &mut a);
                        a.b(tgt_lbl);
                        a.bind(skip_lbl);
                    } else {
                        let tgt_lbl = get_target_label(target, &mut a);
                        a.b_cond(take_cond, tgt_lbl);
                    }
                    // Bind ip+1 label too in case anything jumped straight to the branch.
                    ip += 2;
                } else if ip < backedge_ip
                    && !internal_targets.contains(&(ip + 1))
                    && matches!(ops[ip + 1].code, Opcode::JmpZEx | Opcode::JmpNzEx)
                    && ops[ip + 1].op1 == op.result
                    && let Operand::Tmp(ex_dst) = ops[ip + 1].result
                {
                    let ex = &ops[ip + 1];
                    a.cset(SCR0, cond);
                    let dst_loc = tmps.alloc(ex_dst, ValType::Bool);
                    store_gpr(&mut a, dst_loc, SCR0);
                    let take_cond = if ex.code == Opcode::JmpNzEx {
                        cond
                    } else {
                        cond.invert()
                    };
                    let tgt_lbl = get_target_label(ex.jmp as usize, &mut a);
                    a.b_cond(take_cond, tgt_lbl);
                    ip += 2;
                } else if ip < backedge_ip
                    && !internal_targets.contains(&(ip + 1))
                    && ops[ip + 1].code == Opcode::Bool
                    && ops[ip + 1].op1 == op.result
                    && let Operand::Tmp(bool_dst) = ops[ip + 1].result
                {
                    // `Compare -> t; Bool(t) -> b`: compare already produces a 0/1 Bool!
                    a.cset(SCR0, cond);
                    let dst_loc = tmps.alloc(bool_dst, ValType::Bool);
                    store_gpr(&mut a, dst_loc, SCR0);
                    ip += 2;
                } else {
                    a.cset(SCR0, cond);
                    let dst_loc = tmps.alloc(dst, ValType::Bool);
                    store_gpr(&mut a, dst_loc, SCR0);
                    ip += 1;
                }
            }
            Opcode::Jmp => {
                let target = op.jmp as usize;
                if target <= ip {
                    let deopt_timeout = make_deopt(target, active_nested_fe, Vec::new(), &mut a);
                    a.subs_imm(REG_TIMEOUT, REG_TIMEOUT, 1);
                    a.b_cond(Cond::Le, deopt_timeout);
                }
                let tgt_lbl = get_target_label(target, &mut a);
                a.b(tgt_lbl);
                ip += 1;
            }
            Opcode::JmpZ | Opcode::JmpNz => {
                test_truth(&mut a)?;
                let take_cond = if op.code == Opcode::JmpNz {
                    Cond::Ne
                } else {
                    Cond::Eq
                };
                let target = op.jmp as usize;
                if target <= ip {
                    let skip_lbl = a.label();
                    a.b_cond(take_cond.invert(), skip_lbl);
                    let deopt_timeout = make_deopt(target, active_nested_fe, Vec::new(), &mut a);
                    a.subs_imm(REG_TIMEOUT, REG_TIMEOUT, 1);
                    a.b_cond(Cond::Le, deopt_timeout);
                    let tgt_lbl = get_target_label(target, &mut a);
                    a.b(tgt_lbl);
                    a.bind(skip_lbl);
                } else {
                    let tgt_lbl = get_target_label(target, &mut a);
                    a.b_cond(take_cond, tgt_lbl);
                }
                ip += 1;
            }
            Opcode::JmpZEx | Opcode::JmpNzEx => {
                let Operand::Tmp(dst) = op.result else {
                    return None;
                };
                test_truth(&mut a)?;
                a.cset(SCR0, Cond::Ne);
                let dst_loc = tmps.alloc(dst, ValType::Bool);
                store_gpr(&mut a, dst_loc, SCR0);
                let take_cond = if op.code == Opcode::JmpNzEx {
                    Cond::Ne
                } else {
                    Cond::Eq
                };
                let target = op.jmp as usize;
                let tgt_lbl = get_target_label(target, &mut a);
                a.b_cond(take_cond, tgt_lbl);
                ip += 1;
            }
            Opcode::FetchDimR | Opcode::FetchDimIs => {
                let Operand::Cv(arr_cv) = op.op1 else {
                    return None;
                };
                let Operand::Tmp(dst) = op.result else {
                    return None;
                };
                if let Some(value) = column_value
                    && row_binding.is_some_and(|row| row.cv == arr_cv)
                {
                    load_gpr(&mut a, SCR0, value);
                    store_gpr(&mut a, tmps.alloc(dst, ValType::Int), SCR0);
                    ip += 1;
                    continue;
                }
                let &(ptr_loc, len_loc, _) = packed_views.get(&arr_cv)?;
                if operand_type(op.op2, literals, &cv_map, &tmps.locs)? != ValType::Int {
                    return None;
                }
                let bind = row_binding.filter(|row| row.fetch == ip);
                let deopt = if bind.is_some() {
                    // Only a pure index calculation can precede the binding.
                    // Restart it instead of recovering a caller-saved TMP.
                    make_deopt(header_ip, None, Vec::new(), &mut a)
                } else {
                    deopt_here(&mut a)
                };
                load_int_operand(&mut a, SCR0, op.op2, literals, &cv_map, &tmps.locs)?;
                load_gpr(&mut a, SCR1, len_loc);
                // Unsigned compare `idx >= len` catches both negative and out-of-bounds!
                a.cmp(SCR0, SCR1);
                a.b_cond(Cond::Hs, deopt);
                load_gpr(&mut a, SCR1, ptr_loc);
                a.add_lsl(SCR1, SCR1, SCR0, 4); // &ptr[idx]
                if let Some(row) = bind {
                    a.mov(ARG0, SCR1);
                    a.slot_addr(ARG1, REG_SLOTS, row.cv);
                    if let Some(key) = row.column {
                        match key {
                            Operand::Cv(i) => a.slot_addr(ARG2, REG_SLOTS, i),
                            Operand::Const(i) => {
                                a.ldr(ARG2, SP, OFF_LITERALS);
                                a.slot_addr(ARG2, ARG2, i);
                            }
                            _ => return None,
                        }
                        a.call_abs(SCR_CALL, jit_bind_row_column as *const () as usize);
                        a.cbz(RET0, deopt);
                        store_gpr(&mut a, column_value?, RET1);
                    } else {
                        let &(row_ptr, row_len, _) = packed_views.get(&row.cv)?;
                        a.call_abs(SCR_CALL, jit_bind_packed_row as *const () as usize);
                        a.cbz(RET0, deopt);
                        store_gpr(&mut a, row_ptr, RET0);
                        store_gpr(&mut a, row_len, RET1);
                    }
                    ip += 2; // FetchDimR + Assign
                    continue;
                }
                a.ldrb(SCR2, SCR1, 0);

                // A directly consumed condition never needs an owned string TMP.
                let truth_only = ip < backedge_ip
                    && !internal_targets.contains(&(ip + 1))
                    && matches!(
                        ops[ip + 1].code,
                        Opcode::JmpZ | Opcode::JmpNz | Opcode::Bool | Opcode::BoolNot
                    )
                    && ops[ip + 1].op1 == op.result;
                let sample = samples.get(&arr_cv);
                if truth_only && matches!(sample, Some(PackedSample::Bool)) {
                    a.cmp_w_imm(SCR2, abi.slot_tag_bool as u16);
                    a.b_cond(Cond::Ne, deopt);
                    a.ldrb(SCR0, SCR1, abi.slot_bool_byte_offset);
                    store_gpr(&mut a, tmps.alloc(dst, ValType::Bool), SCR0);
                } else if truth_only && matches!(sample, Some(PackedSample::String)) {
                    emit_packed_string_truth(&mut a, abi, deopt);
                    store_gpr(&mut a, tmps.alloc(dst, ValType::Bool), SCR0);
                } else if matches!(sample, Some(PackedSample::Float)) {
                    // Float packed-array read (fast path for `matmul` `$a[...] * $b[...]`).
                    a.cmp_w_imm(SCR2, abi.slot_tag_double as u16);
                    a.b_cond(Cond::Ne, deopt);
                    a.ldr_d(FSCR0, SCR1, 8);
                    let dst_loc = tmps.alloc(dst, ValType::Float);
                    store_fpr(&mut a, dst_loc, FSCR0);
                } else {
                    // Default: expect Int element (fast path for `array_access`, reductions).
                    a.cmp_w_imm(SCR2, abi.slot_tag_long as u16);
                    a.b_cond(Cond::Ne, deopt);
                    a.ldr(SCR0, SCR1, 8);
                    let dst_loc = tmps.alloc(dst, ValType::Int);
                    store_gpr(&mut a, dst_loc, SCR0);
                }
                ip += 1;
            }
            Opcode::AssignDim => {
                let Operand::Cv(arr_cv) = op.op1 else {
                    return None;
                };
                let data_op = &ops[ip + 1];
                let &(ptr_loc, len_loc, writable) = packed_views.get(&arr_cv)?;
                if !writable {
                    return None;
                }
                if operand_type(op.op2, literals, &cv_map, &tmps.locs)? != ValType::Int {
                    return None;
                }
                let deopt = deopt_here(&mut a);
                emit_packed_slot_write(
                    &mut a,
                    abi,
                    ptr_loc,
                    len_loc,
                    op.op2,
                    data_op.op1,
                    deopt,
                    literals,
                    &cv_map,
                    &tmps.locs,
                )?;
                ip += 2;
            }
            Opcode::PathBegin => {
                // `$obj->items[key] = scalar`
                let &(ptr_loc, len_loc) = prop_dim_locs.get(&ip)?;
                let dim_op = &ops[ip + 2];
                let data_op = &ops[ip + 3];
                if operand_type(dim_op.op2, literals, &cv_map, &tmps.locs)? != ValType::Int {
                    return None;
                }
                let deopt = deopt_here(&mut a);
                emit_packed_slot_write(
                    &mut a,
                    abi,
                    ptr_loc,
                    len_loc,
                    dim_op.op2,
                    data_op.op1,
                    deopt,
                    literals,
                    &cv_map,
                    &tmps.locs,
                )?;
                ip += 4;
            }
            Opcode::FetchObjR | Opcode::FetchObjIs => {
                let Operand::Tmp(dst) = op.result else {
                    return None;
                };
                if let Some(&(expected_ce_id, prop_slot)) = fe_obj_prop_reads.get(&ip) {
                    let (_, obj_loc) = fe_obj_val_loc?;
                    let deopt = deopt_here(&mut a);
                    const BLOCKED: u32 = oflags::LAZY_GHOST
                        | oflags::LAZY_PROXY
                        | oflags::LAZY_UNINIT
                        | oflags::PROPS_FROZEN;
                    load_gpr(&mut a, SCR1, obj_loc);
                    // Guard receiver class, flags, and unborrowed ObjectProps.
                    a.ldr(SCR2, SCR1, abi.zobj_ce_off);
                    a.ldr_w(SCR2, SCR2, abi.ce_rc_id_off);
                    a.mov_imm64(SCR3, expected_ce_id as u64);
                    a.cmp_w(SCR2, SCR3);
                    a.b_cond(Cond::Ne, deopt);
                    a.ldr_w(SCR2, SCR1, abi.zobj_flags_off);
                    a.mov_imm64(SCR3, BLOCKED as u64);
                    a.tst_w(SCR2, SCR3);
                    a.b_cond(Cond::Ne, deopt);
                    a.ldr(SCR2, SCR1, abi.zobj_props_borrow_off);
                    a.cbnz(SCR2, deopt);
                    if prop_slot < 4 {
                        let heap_lbl = a.label();
                        let done_lbl = a.label();
                        a.ldrb(SCR2, SCR1, abi.zobj_props_tag_off);
                        a.cmp_w_imm(SCR2, 5);
                        a.b_cond(Cond::Eq, heap_lbl);
                        a.cmp_w_imm(SCR2, (prop_slot + 1) as u16);
                        a.b_cond(Cond::Lo, deopt);
                        let off = abi.zobj_props_inline_off + (prop_slot as u32) * 16;
                        a.ldrb(SCR2, SCR1, off);
                        a.cmp_w_imm(SCR2, abi.tag_long as u16);
                        a.b_cond(Cond::Ne, deopt);
                        a.ldr(SCR0, SCR1, off + 8);
                        a.b(done_lbl);
                        a.bind(heap_lbl);
                        a.ldr(SCR2, SCR1, abi.zobj_props_len_off);
                        a.cmp_imm(SCR2, (prop_slot + 1) as u16);
                        a.b_cond(Cond::Lo, deopt);
                        a.ldr(SCR2, SCR1, abi.zobj_props_ptr_off);
                        a.ldrb_slot(SCR3, SCR2, prop_slot as u32, SCR0);
                        a.cmp_w_imm(SCR3, abi.tag_long as u16);
                        a.b_cond(Cond::Ne, deopt);
                        a.ldr_slot_payload(SCR0, SCR2, prop_slot as u32, SCR3);
                        a.bind(done_lbl);
                    } else {
                        a.ldrb(SCR2, SCR1, abi.zobj_props_tag_off);
                        a.cmp_w_imm(SCR2, 5);
                        a.b_cond(Cond::Ne, deopt);
                        a.ldr(SCR2, SCR1, abi.zobj_props_len_off);
                        a.cmp_imm(SCR2, (prop_slot + 1) as u16);
                        a.b_cond(Cond::Lo, deopt);
                        a.ldr(SCR2, SCR1, abi.zobj_props_ptr_off);
                        a.ldrb_slot(SCR3, SCR2, prop_slot as u32, SCR0);
                        a.cmp_w_imm(SCR3, abi.tag_long as u16);
                        a.b_cond(Cond::Ne, deopt);
                        a.ldr_slot_payload(SCR0, SCR2, prop_slot as u32, SCR3);
                    }
                    let dst_loc = tmps.alloc(dst, ValType::Int);
                    store_gpr(&mut a, dst_loc, SCR0);
                    ip += 1;
                } else {
                    let &ptr_loc = prop_read_locs.get(&ip)?;
                    let deopt = deopt_here(&mut a);
                    load_gpr(&mut a, SCR1, ptr_loc);
                    a.ldrb(SCR2, SCR1, 0);
                    a.cmp_w_imm(SCR2, abi.tag_long as u16);
                    a.b_cond(Cond::Ne, deopt);
                    a.ldr(SCR0, SCR1, 8);
                    let dst_loc = tmps.alloc(dst, ValType::Int);
                    store_gpr(&mut a, dst_loc, SCR0);
                    ip += 1;
                }
            }
            Opcode::AssignObj => {
                let data_op = &ops[ip + 1];
                let &(ptr_loc, is_dyn) = prop_write_locs.get(&ip)?;
                let deopt = deopt_here(&mut a);
                if is_dyn {
                    emit_slot_scalar_store(
                        &mut a,
                        abi,
                        ptr_loc,
                        data_op.op1,
                        true,
                        deopt,
                        literals,
                        &cv_map,
                        &tmps.locs,
                    )?;
                } else {
                    emit_slot_scalar_store(
                        &mut a,
                        abi,
                        ptr_loc,
                        data_op.op1,
                        false,
                        deopt,
                        literals,
                        &cv_map,
                        &tmps.locs,
                    )?;
                }
                ip += 2;
            }
            Opcode::AssignStaticProp => {
                let data_op = &ops[ip + 1];
                let &ptr_loc = static_write_locs.get(&ip)?;
                let deopt = deopt_here(&mut a);
                emit_slot_scalar_store(
                    &mut a,
                    abi,
                    ptr_loc,
                    data_op.op1,
                    false,
                    deopt,
                    literals,
                    &cv_map,
                    &tmps.locs,
                )?;
                ip += 2;
            }
            Opcode::FetchStaticPropR => {
                let Operand::Tmp(dst) = op.result else {
                    return None;
                };
                let &ptr_loc = static_read_locs.get(&ip)?;
                let deopt = deopt_here(&mut a);
                load_gpr(&mut a, SCR1, ptr_loc);
                a.ldrb(SCR2, SCR1, 0);
                a.cmp_w_imm(SCR2, abi.tag_long as u16);
                a.b_cond(Cond::Ne, deopt);
                a.ldr(SCR0, SCR1, 8);
                let dst_loc = tmps.alloc(dst, ValType::Int);
                store_gpr(&mut a, dst_loc, SCR0);
                ip += 1;
            }
            Opcode::Strlen => {
                let Operand::Tmp(dst) = op.result else {
                    return None;
                };
                let deopt = deopt_here(&mut a);
                let dst_loc = tmps.alloc(dst, ValType::Int);
                emit_strlen(&mut a, abi, op.op1, dst_loc, deopt, literals)?;
                ip += 1;
            }
            Opcode::Count => {
                let Operand::Cv(arr_cv) = op.op1 else {
                    return None;
                };
                let Operand::Tmp(dst) = op.result else {
                    return None;
                };
                let &count_loc = count_locs.get(&arr_cv)?;
                let dst_loc = tmps.alloc(dst, ValType::Int);
                emit_copy_loc(&mut a, count_loc, dst_loc, ValType::Int);
                ip += 1;
            }
            Opcode::TypeCheck => {
                let Operand::Tmp(dst) = op.result else {
                    return None;
                };
                let dst_loc = tmps.alloc(dst, ValType::Bool);
                let ty = operand_type(op.op1, literals, &cv_map, &tmps.locs)?;
                let matches = match ty {
                    ValType::Int => op.ext & mask::LONG != 0,
                    ValType::Float => op.ext & mask::DOUBLE != 0,
                    ValType::Bool => {
                        op.ext & (mask::FALSE | mask::TRUE) == (mask::FALSE | mask::TRUE)
                    }
                };
                a.movz(SCR0, u16::from(matches), 0);
                store_gpr(&mut a, dst_loc, SCR0);
                ip += 1;
            }
            Opcode::FeResetR => {
                let Operand::Tmp(iter_tmp) = op.result else {
                    return None;
                };
                let &(arr_cv, pos_loc) = nested_fe_pos.get(&iter_tmp)?;
                let &(_ptr_loc, len_loc, _) = packed_views.get(&arr_cv)?;
                // pos = 0; if len == 0 -> jump to op.jmp (exit_ip).
                a.movz(SCR0, 0, 0);
                store_gpr(&mut a, pos_loc, SCR0);
                load_gpr(&mut a, SCR1, len_loc);
                let end_lbl = get_target_label(op.jmp as usize, &mut a);
                a.cbz(SCR1, end_lbl);
                active_nested_fe = Some((iter_tmp, arr_cv, pos_loc));
                ip += 1;
            }
            Opcode::FeFetchR | Opcode::FusedFeFetchAdd => {
                let Operand::Tmp(iter_tmp) = op.op1 else {
                    return None;
                };
                let Operand::Cv(val_cv) = op.op2 else {
                    return None;
                };
                let (ptr_loc, len_loc, pos_loc) =
                    if let Some(&(arr_cv, pos_loc)) = nested_fe_pos.get(&iter_tmp) {
                        let &(ptr_loc, len_loc, _) = packed_views.get(&arr_cv)?;
                        (ptr_loc, len_loc, pos_loc)
                    } else if let Some((st_tmp, ptr_loc, len_loc, pos_loc)) = standalone_fe
                        && st_tmp == iter_tmp
                    {
                        (ptr_loc, len_loc, pos_loc)
                    } else {
                        return None;
                    };
                let deopt = deopt_here(&mut a);
                load_gpr(&mut a, SCR0, pos_loc);
                load_gpr(&mut a, SCR1, len_loc);
                let end_lbl = get_target_label(op.jmp as usize, &mut a);
                a.cmp(SCR0, SCR1);
                a.b_cond(Cond::Hs, end_lbl);
                load_gpr(&mut a, SCR1, ptr_loc);
                a.add_lsl(SCR1, SCR1, SCR0, 4);
                a.ldrb(SCR2, SCR1, 0);
                if let Some((obj_cv, obj_loc)) = fe_obj_val_loc
                    && obj_cv == val_cv
                {
                    a.cmp_w_imm(SCR2, abi.slot_tag_obj as u16);
                    a.b_cond(Cond::Ne, deopt);
                    a.ldr(SCR2, SCR1, 8);
                    a.add_imm(SCR2, SCR2, abi.zobj_rc_delta as u16);
                    store_gpr(&mut a, obj_loc, SCR2);
                } else {
                    let val_info = *cv_map.get(&val_cv)?;
                    if val_info.ty != ValType::Int {
                        return None;
                    }
                    a.cmp_w_imm(SCR2, abi.slot_tag_long as u16);
                    a.b_cond(Cond::Ne, deopt);
                    a.ldr(SCR2, SCR1, 8);
                    store_gpr(&mut a, val_info.loc, SCR2);
                }
                if let Operand::Cv(key_cv) = op.result {
                    let key_info = *cv_map.get(&key_cv)?;
                    if key_info.ty != ValType::Int {
                        return None;
                    }
                    store_gpr(&mut a, key_info.loc, SCR0);
                }
                a.add_imm(SCR0, SCR0, 1);
                store_gpr(&mut a, pos_loc, SCR0);
                ip += 1;
            }
            Opcode::FeFree => {
                active_nested_fe = None;
                ip += 1;
            }
            Opcode::InitFcallByName
            | Opcode::InitNsFcallByName
            | Opcode::InitMethodCall
            | Opcode::InitDynamicCall => {
                let call = inlined_calls.get(&ip)?;
                let deopt = deopt_here(&mut a);
                match &call.kind {
                    InlinedKind::Strlen => {
                        if let Operand::Tmp(dst) = call.result_op {
                            let dst_loc = tmps.alloc(dst, ValType::Int);
                            emit_strlen(&mut a, abi, call.arg_ops[0], dst_loc, deopt, literals)?;
                        }
                    }
                    InlinedKind::Count { arr_cv } => {
                        if let Operand::Tmp(dst) = call.result_op {
                            let &count_loc = count_locs.get(arr_cv)?;
                            let dst_loc = tmps.alloc(dst, ValType::Int);
                            emit_copy_loc(&mut a, count_loc, dst_loc, ValType::Int);
                        }
                    }
                    InlinedKind::TypeCheck { type_mask } => {
                        if let Operand::Tmp(dst) = call.result_op {
                            let dst_loc = tmps.alloc(dst, ValType::Bool);
                            let ty = operand_type(call.arg_ops[0], literals, &cv_map, &tmps.locs)?;
                            let matches = match ty {
                                ValType::Int => type_mask & mask::LONG != 0,
                                ValType::Float => type_mask & mask::DOUBLE != 0,
                                ValType::Bool => {
                                    type_mask & (mask::FALSE | mask::TRUE)
                                        == (mask::FALSE | mask::TRUE)
                                }
                            };
                            a.movz(SCR0, u16::from(matches), 0);
                            store_gpr(&mut a, dst_loc, SCR0);
                        }
                    }
                    InlinedKind::UserFunc {
                        func,
                        this_props,
                        captures,
                        nested_calls,
                        ret_kind,
                        dead_write_rhs,
                        ..
                    } => {
                        if let Some(rhs) = *dead_write_rhs {
                            // Verify the discarded write RHS is a valid scalar operand.
                            operand_type(rhs, literals, &cv_map, &tmps.locs)?;
                        }
                        let FuncBody::User(callee_oa) = &func.body else {
                            return None;
                        };
                        emit_inlined_user_body(
                            &mut a,
                            abi,
                            func,
                            callee_oa,
                            &call.arg_ops,
                            call.result_op,
                            this_props,
                            captures,
                            nested_calls,
                            *ret_kind,
                            deopt,
                            literals,
                            &cv_map,
                            &mut tmps,
                            0,
                        )?;
                    }
                }
                ip = call.do_fcall_ip + 1;
            }
            Opcode::Concat => {
                let plan = deferred_concats.get(&ip)?;
                let st = deferred_states.get(&ip)?;
                if operand_type(plan.int_op, literals, &cv_map, &tmps.locs)? != ValType::Int {
                    return None;
                }
                if let Some(hm) = plan.hashmap {
                    let save_loc = st.call_arg_save_loc?;
                    load_int_operand(&mut a, SCR0, plan.int_op, literals, &cv_map, &tmps.locs)?;
                    store_gpr(&mut a, save_loc, SCR0);
                    let live_before = if let Operand::Tmp(t) = plan.int_op {
                        vec![(t, save_loc, ValType::Int)]
                    } else {
                        Vec::new()
                    };
                    let deopt_before = make_deopt(ip, active_nested_fe, live_before, &mut a);
                    let deopt_after = make_deopt(ip + 8, active_nested_fe, Vec::new(), &mut a);

                    a.slot_addr(ARG0, REG_SLOTS, hm.arr_cv);
                    a.ldr(ARG1, SP, OFF_LITERALS);
                    a.mov_imm64(ARG2, plan.prefix_ci as u64);
                    load_gpr(&mut a, ARG3, save_loc);
                    a.mov_imm64(ARG4, hm.default_val as u64);
                    a.mov_imm64(ARG5, hm.delta_val as u64);
                    a.call_abs(SCR_CALL, jit_hashmap_prefix_int_add as *const () as usize);
                    a.cbz(RET0, deopt_before);
                    load_gpr(&mut a, SCR0, save_loc);
                    store_gpr(&mut a, st.val_loc, SCR0);
                    a.movz(SCR1, 1, 0);
                    store_gpr(&mut a, st.written_loc, SCR1);
                    a.cmp_imm(RET0, 2);
                    a.b_cond(Cond::Eq, deopt_after);
                    ip += 8;
                } else {
                    load_int_operand(&mut a, SCR0, plan.int_op, literals, &cv_map, &tmps.locs)?;
                    store_gpr(&mut a, st.val_loc, SCR0);
                    a.movz(SCR1, 1, 0);
                    store_gpr(&mut a, st.written_loc, SCR1);
                    ip += 2;
                }
            }
            _ => return None,
        }
    }

    // Fallthrough right past `backedge_ip` -> normal exit to `backedge_ip + 1`!
    let fallthrough_lbl = get_target_label(backedge_ip + 1, &mut a);
    a.b(fallthrough_lbl);

    // ---- Emit Normal External Exits ----
    #[cfg(feature = "jit-profile")]
    a.region("return", None);
    let mut sorted_exits: Vec<(usize, Label)> = external_exits.into_iter().collect();
    sorted_exits.sort_unstable_by_key(|(target, _)| *target);
    for (target_ip, lbl) in sorted_exits {
        a.bind(lbl);
        emit_sync_written_cvs(&mut a, abi, &sorted_cvs);
        emit_sync_deferred_concats(&mut a, &deferred_list);
        if let Some((iter_tmp, _, _, pos_loc)) = standalone_fe {
            a.ldr(ARG0, SP, OFF_VM);
            a.ldr(ARG1, SP, OFF_FI);
            a.mov_imm64(ARG2, iter_tmp as u64);
            load_gpr(&mut a, ARG3, pos_loc);
            if let Some((obj_cv, _)) = fe_obj_val_loc {
                a.mov_imm64(ARG4, obj_cv as u64);
                a.call_abs(SCR_CALL, jit_foreach_sync_obj as *const () as usize);
            } else {
                a.call_abs(SCR_CALL, jit_foreach_sync as *const () as usize);
            }
        }
        a.mov_imm64(RET0, target_ip as u64);
        a.mov(RET1, REG_TIMEOUT);
        a.b(epilogue);
    }

    // ---- Emit Deoptimization Side-Exits ----
    for site in deopt_sites {
        a.bind(site.label);
        #[cfg(feature = "jit-profile")]
        a.region("slow", Some(site.exit_ip));
        emit_sync_written_cvs(&mut a, abi, &sorted_cvs);
        for &(tmp_slot, loc, ty) in &site.live_tmps {
            emit_store_zval_to_slot(&mut a, abi, tmp_slot, loc, ty);
        }
        emit_sync_deferred_concats(&mut a, &deferred_list);
        if let Some((iter_tmp, _, _, pos_loc)) = standalone_fe {
            a.ldr(ARG0, SP, OFF_VM);
            a.ldr(ARG1, SP, OFF_FI);
            a.mov_imm64(ARG2, iter_tmp as u64);
            load_gpr(&mut a, ARG3, pos_loc);
            if let Some((obj_cv, _)) = fe_obj_val_loc {
                a.mov_imm64(ARG4, obj_cv as u64);
                a.call_abs(SCR_CALL, jit_foreach_sync_obj as *const () as usize);
            } else {
                a.call_abs(SCR_CALL, jit_foreach_sync as *const () as usize);
            }
        }
        if let Some((iter_tmp, arr_cv, pos_loc)) = site.nested_fe {
            a.ldr(ARG0, SP, OFF_VM);
            a.ldr(ARG1, SP, OFF_FI);
            a.mov_imm64(ARG2, iter_tmp as u64);
            a.mov_imm64(ARG3, arr_cv as u64);
            load_gpr(&mut a, ARG4, pos_loc);
            a.call_abs(SCR_CALL, jit_materialize_foreach_iter as *const () as usize);
        }
        a.mov_imm64(RET0, site.exit_ip as u64);
        a.mov(RET1, REG_TIMEOUT);
        a.b(epilogue);
    }

    // ---- Pre-header Deopt (zero slots modified!) ----
    a.bind(preheader_deopt);
    #[cfg(feature = "jit-profile")]
    a.region("slow", Some(header_ip));
    a.mov_imm64(RET0, header_ip as u64);
    a.mov(RET1, REG_TIMEOUT);

    // ---- Shared Epilogue ----
    a.bind(epilogue);
    #[cfg(feature = "jit-profile")]
    a.region("return", None);
    a.emit_loop_epilogue(frame_size);

    if tmps.stack_next > tmps.stack_limit {
        return None;
    }
    #[cfg(feature = "jit-profile")]
    let map = std::mem::take(&mut a.profile);
    let words = a.finish()?;
    let (ptr, _size) = emit_code(words)?;
    #[cfg(feature = "jit-profile")]
    map.publish(ptr, _size, "loop", &frame.func, oa);
    Some(unsafe { std::mem::transmute::<*const u8, LoopEntryFn>(ptr) })
}

// ---- Helper Analysis Functions ---------------------------------------------

#[derive(Clone, Copy)]
struct RowBinding {
    fetch: usize,
    cv: u32,
    column: Option<Operand>,
}

/// Prove that the body binds one read-only row before any use. No branch
/// can enter the binding or skip it. Requiring each temporary to be consumed
/// immediately keeps caller-saved registers dead across the helper and makes
/// the existing operand-only side-exit maps sufficient for later reads.
fn row_fetch(body: &[Op], row: u32) -> Option<usize> {
    use Opcode::*;
    let row = Operand::Cv(row);
    let fetch = usize::from(body.first()?.code == FusedBitAndFetchDim);
    let load = body.get(fetch)?;
    let assign = body.get(fetch + 1)?;
    if load.code != FetchDimR
        || load.op1 == row
        || !matches!(load.result, Operand::Tmp(_))
        || assign.code != Assign
        || assign.op1 != row
        || assign.op2 != load.result
        || !assign.result.is_unused()
    {
        return None;
    }
    let mut pending = None;
    for (i, op) in body.iter().enumerate() {
        for operand in [op.op1, op.op2] {
            if matches!(operand, Operand::Tmp(_)) && pending.take() != Some(operand) {
                return None;
            }
        }
        if pending.is_some() {
            return None;
        }
        pending = matches!(op.result, Operand::Tmp(_)).then_some(op.result);
        if i <= fetch + 1 {
            continue;
        }
        match op.code {
            FetchDimR if op.op1 == row => {}
            Assign if op.op1 != row && op.result.is_unused() => {}
            AssignOp if op.numeric_target().is_some() => {}
            PreInc | PostInc | PreDec | PostDec if op.result.is_unused() => {}
            Add | Sub | Mul | BwAnd | BwOr | BwXor | IsSmaller | IsSmallerOrEqual => {}
            Jmp | JmpZ | JmpNz if i + 1 == body.len() => {}
            _ => return None,
        }
    }
    pending.is_none().then_some(fetch)
}

fn note_read(op: Operand, read_cvs: &mut HashSet<u32>) {
    if let Operand::Cv(cv) = op {
        read_cvs.insert(cv);
    }
}

fn is_float_const(literals: &[Zval], op: Operand) -> bool {
    matches!(op, Operand::Const(i) if matches!(literals.get(i as usize), Some(Zval::Double(_))))
}

fn operand_type(
    op: Operand,
    literals: &[Zval],
    cv_map: &HashMap<u32, CvInfo>,
    tmp_locs: &HashMap<u32, (Loc, ValType)>,
) -> Option<ValType> {
    match op {
        Operand::Cv(cv) => cv_map.get(&cv).map(|c| c.ty),
        Operand::Tmp(t) => tmp_locs.get(&t).map(|&(_, ty)| ty),
        Operand::Const(i) => match literals.get(i as usize)? {
            Zval::Long(_) => Some(ValType::Int),
            Zval::Double(_) => Some(ValType::Float),
            Zval::Bool(_) => Some(ValType::Bool),
            _ => None,
        },
        _ => None,
    }
}

fn loop_branch(code: Opcode) -> bool {
    matches!(
        code,
        Opcode::Jmp
            | Opcode::JmpZ
            | Opcode::JmpNz
            | Opcode::JmpZEx
            | Opcode::JmpNzEx
            | Opcode::FeResetR
            | Opcode::FeFetchR
            | Opcode::FusedFeFetchAdd
    )
}

/// A side exit resumes at the current instruction. Its operands alone miss
/// outer expression values, e.g. the product's left side in (i+1) * (a[i] ? x : y).
/// Index bits by the region's sorted result slots, independent of frame size.
fn loop_live_tmps(body: &[Op], header: usize, slots: &[u32]) -> Option<Vec<u128>> {
    if slots.len() > u128::BITS as usize {
        return None;
    }
    let bit = |operand| match operand {
        Operand::Tmp(t) => slots.binary_search(&t).map_or(0, |idx| 1u128 << idx),
        _ => 0,
    };
    let mut live = vec![0; body.len()];
    loop {
        let mut changed = false;
        let mut next = 0;
        for (i, op) in body.iter().enumerate().rev() {
            if op.code == Opcode::Jmp {
                next = 0;
            }
            if loop_branch(op.code)
                && let Some(target) = (op.jmp as usize).checked_sub(header)
                && let Some(&taken) = live.get(target)
            {
                next |= taken;
            }
            next = (next & !bit(op.result)) | bit(op.op1) | bit(op.op2);
            changed |= live[i] != next;
            live[i] = next;
        }
        if !changed {
            return Some(live);
        }
    }
}

fn analyze_inlined_func_call(
    oa: &OpArray,
    call_ip: usize,
    backedge_ip: usize,
    array_count_cvs: &mut HashSet<u32>,
) -> Option<InlinedCall> {
    let ops = &oa.ops;
    let func = oa.cached_function(call_ip)?;
    if func.flags & (acc::DEPRECATED | acc::NODISCARD | acc::ABSTRACT) != 0 {
        return None;
    }
    let mut arg_ops = Vec::new();
    let mut cur = call_ip + 1;
    while cur <= backedge_ip {
        match ops[cur].code {
            Opcode::SendVal | Opcode::SendVar | Opcode::SendVarEx => {
                if !ops[cur].op2.is_unused() {
                    return None; // named arg
                }
                arg_ops.push(ops[cur].op1);
                cur += 1;
            }
            Opcode::DoFcall => break,
            _ => return None,
        }
    }
    if cur > backedge_ip || ops[cur].code != Opcode::DoFcall {
        return None;
    }
    let result_op = ops[cur].result;

    // Fast builtins first.
    if let Some(fb) = func.fast_builtin()
        && func.accepts_positional_values(arg_ops.len())
    {
        match (fb, arg_ops.as_slice()) {
            (FastBuiltin::Strlen, [_]) => {
                return Some(InlinedCall {
                    do_fcall_ip: cur,
                    result_op,
                    arg_ops,
                    kind: InlinedKind::Strlen,
                });
            }
            (FastBuiltin::Count | FastBuiltin::Sizeof, [Operand::Cv(arr_cv)]) => {
                let arr_cv = *arr_cv;
                array_count_cvs.insert(arr_cv);
                return Some(InlinedCall {
                    do_fcall_ip: cur,
                    result_op,
                    arg_ops,
                    kind: InlinedKind::Count { arr_cv },
                });
            }
            (_, [_]) if fb.typecheck_mask().is_some() => {
                return Some(InlinedCall {
                    do_fcall_ip: cur,
                    result_op,
                    arg_ops,
                    kind: InlinedKind::TypeCheck {
                        type_mask: fb.typecheck_mask().unwrap(),
                    },
                });
            }
            _ => {}
        }
    }

    // Small pure user function?
    let (captures, nested_calls, ret_kind) =
        analyze_user_func_body(&func, None, arg_ops.len(), oa.strict_types, 0)?;
    let (final_ip, final_res, dead_write_rhs) = if ret_kind == InlinedReturn::SingleArrayInt {
        consume_single_array_call(ops, &oa.literals, cur, backedge_ip)?
    } else {
        (cur, result_op, None)
    };
    Some(InlinedCall {
        do_fcall_ip: final_ip,
        result_op: final_res,
        arg_ops,
        kind: InlinedKind::UserFunc {
            func,
            this_props: HashMap::new(),
            captures,
            nested_calls,
            closure_cv: None,
            ret_kind,
            dead_write_rhs,
        },
    })
}

/// Match a non-escaping consumption of a `SingleArrayInt` call result immediately
/// after `DoFcall` (`f()[0]` read or dead `f()[int] = scalar` write).
fn consume_single_array_call(
    ops: &[Op],
    literals: &[Zval],
    do_fcall_ip: usize,
    end_ip: usize,
) -> Option<(usize, Operand, Option<Operand>)> {
    let Operand::Tmp(arr_tmp) = ops[do_fcall_ip].result else {
        return None;
    };
    // Helper: confirm `arr_tmp` is never read after `consumed_ip`.
    let tmp_dead_after = |consumed_ip: usize| -> bool {
        for op in &ops[(consumed_ip + 1)..=end_ip] {
            if op.op1 == Operand::Tmp(arr_tmp) || op.op2 == Operand::Tmp(arr_tmp) {
                return false;
            }
            if op.result == Operand::Tmp(arr_tmp) {
                return true; // overwritten
            }
        }
        true
    };

    // Case 1: `f(...)[0]` (`FetchDimR(Tmp(arr_tmp), Const(0)) -> dst`).
    if do_fcall_ip < end_ip {
        let next = &ops[do_fcall_ip + 1];
        if next.code == Opcode::FetchDimR
            && next.op1 == Operand::Tmp(arr_tmp)
            && let Operand::Const(ci) = next.op2
            && matches!(literals.get(ci as usize), Some(Zval::Long(0)))
            && tmp_dead_after(do_fcall_ip + 1)
        {
            return Some((do_fcall_ip + 1, next.result, None));
        }
    }

    // Case 2a: `f(...)[int] = rhs` (`AssignDim(Tmp(arr_tmp), Const(int), Unused); OpData(rhs)`).
    if do_fcall_ip + 2 <= end_ip {
        let dim = &ops[do_fcall_ip + 1];
        let data = &ops[do_fcall_ip + 2];
        if dim.code == Opcode::AssignDim
            && dim.op1 == Operand::Tmp(arr_tmp)
            && dim.result.is_unused()
            && let Operand::Const(ci) = dim.op2
            && matches!(literals.get(ci as usize), Some(Zval::Long(_)))
            && data.code == Opcode::OpData
            && tmp_dead_after(do_fcall_ip + 2)
        {
            return Some((do_fcall_ip + 2, Operand::Unused, Some(data.op1)));
        }
    }

    // Case 2b: `PathBegin(Tmp(arr_tmp), VAR); AssignDim(Path, Const(int), Unused); OpData(rhs)`.
    if do_fcall_ip + 3 <= end_ip {
        let pb = &ops[do_fcall_ip + 1];
        let dim = &ops[do_fcall_ip + 2];
        let data = &ops[do_fcall_ip + 3];
        if pb.code == Opcode::PathBegin
            && pb.op1 == Operand::Tmp(arr_tmp)
            && pb.ext == path_base::VAR
            && dim.code == Opcode::AssignDim
            && dim.op1 == Operand::Path
            && dim.result.is_unused()
            && let Operand::Const(ci) = dim.op2
            && matches!(literals.get(ci as usize), Some(Zval::Long(_)))
            && data.code == Opcode::OpData
            && tmp_dead_after(do_fcall_ip + 3)
        {
            return Some((do_fcall_ip + 3, Operand::Unused, Some(data.op1)));
        }
    }

    None
}

fn analyze_inlined_method_call(
    vm: &Vm<'_>,
    fi: usize,
    oa: &OpArray,
    call_ip: usize,
    backedge_ip: usize,
) -> Option<InlinedCall> {
    let ops = &oa.ops;
    let init = &ops[call_ip];
    let frame = &vm.frames[fi];
    let obj = match init.op1 {
        Operand::Unused => frame.this.as_ref()?,
        Operand::Cv(cv) => match frame.slots.get(cv as usize)? {
            Zval::Obj(o) => o,
            _ => return None,
        },
        _ => return None,
    };
    let site = init.ext & !crate::opcode::METHOD_NAME_LOWERCASE;
    if site == 0 {
        return None;
    }
    let scope_id = frame.scope.as_ref().map(|s| s.id);
    let method_idx = oa.method_cache.get_scoped(site, obj.ce().id, scope_id)?;
    let (_, func) = obj.ce().methods.get_index(method_idx)?;
    let func = func.clone();
    if func.flags & (acc::DEPRECATED | acc::NODISCARD | acc::ABSTRACT | acc::STATIC) != 0 {
        return None;
    }
    let mut arg_ops = Vec::new();
    let mut cur = call_ip + 1;
    while cur <= backedge_ip {
        match ops[cur].code {
            Opcode::SendVal | Opcode::SendVar | Opcode::SendVarEx => {
                if !ops[cur].op2.is_unused() {
                    return None;
                }
                arg_ops.push(ops[cur].op1);
                cur += 1;
            }
            Opcode::DoFcall => break,
            _ => return None,
        }
    }
    if cur > backedge_ip || ops[cur].code != Opcode::DoFcall {
        return None;
    }
    let (captures, nested_calls, ret_kind) =
        analyze_user_func_body(&func, None, arg_ops.len(), oa.strict_types, 0)?;
    if ret_kind == InlinedReturn::SingleArrayInt {
        return None;
    }
    Some(InlinedCall {
        do_fcall_ip: cur,
        result_op: ops[cur].result,
        arg_ops,
        kind: InlinedKind::UserFunc {
            func,
            this_props: HashMap::new(),
            captures,
            nested_calls,
            closure_cv: None,
            ret_kind,
            dead_write_rhs: None,
        },
    })
}

fn analyze_inlined_dynamic_call(
    vm: &Vm<'_>,
    fi: usize,
    oa: &OpArray,
    call_ip: usize,
    backedge_ip: usize,
) -> Option<InlinedCall> {
    let abi = ZvalAbi::get();
    if !abi.zobj_fast_layout {
        return None;
    }
    let ops = &oa.ops;
    let init = &ops[call_ip];
    let Operand::Cv(cl_cv) = init.op2 else {
        return None;
    };
    let frame = &vm.frames[fi];
    let Some(Zval::Obj(cl_obj)) = frame.slots.get(cl_cv as usize) else {
        return None;
    };
    let func = {
        let extra = cl_obj.extra.borrow();
        let Extra::Closure(cl) = &*extra else {
            return None;
        };
        if cl.fake || cl.magic_name.is_some() || cl.this.is_some() {
            return None;
        }
        cl.func.clone()
    };
    let mut arg_ops = Vec::new();
    let mut cur = call_ip + 1;
    while cur <= backedge_ip {
        match ops[cur].code {
            Opcode::SendVal | Opcode::SendVar | Opcode::SendVarEx => {
                if !ops[cur].op2.is_unused() {
                    return None;
                }
                arg_ops.push(ops[cur].op1);
                cur += 1;
            }
            Opcode::DoFcall => break,
            _ => return None,
        }
    }
    if cur > backedge_ip || ops[cur].code != Opcode::DoFcall {
        return None;
    }
    let (captures, nested_calls, ret_kind) =
        analyze_user_func_body(&func, Some(cl_obj), arg_ops.len(), oa.strict_types, 0)?;
    if ret_kind != InlinedReturn::Int {
        // Outer loop expects int/float; keep outer inlined closures returning int for now.
        return None;
    }
    Some(InlinedCall {
        do_fcall_ip: cur,
        result_op: ops[cur].result,
        arg_ops,
        kind: InlinedKind::UserFunc {
            func,
            this_props: HashMap::new(),
            captures,
            nested_calls,
            closure_cv: Some(cl_cv),
            ret_kind,
            dead_write_rhs: None,
        },
    })
}

/// Analyzed captures, nested inlined calls, and return kind for an inlined user body.
type AnalyzedUserBody = (
    HashMap<u32, (usize, CapturedVal)>,
    HashMap<usize, InlinedCall>,
    InlinedReturn,
);

/// Analyze a small straight-line user function, method, or closure body for inlining,
/// optionally resolving by-value closure captures and up to 2 levels of nested calls!
fn analyze_user_func_body(
    func: &FuncRef,
    closure_obj: Option<&ZObj>,
    argc: usize,
    caller_strict: bool,
    depth: u8,
) -> Option<AnalyzedUserBody> {
    if depth > 2
        || func.is_variadic()
        || func.flags & (acc::RETURN_REFERENCE | acc::DEPRECATED | acc::NODISCARD | acc::ABSTRACT)
            != 0
        || argc < func.required as usize
    {
        return None;
    }
    for (i, p) in func.params.iter().enumerate() {
        if p.by_ref || i >= argc {
            return None;
        }
        if let Some(ty) = &p.ty {
            let allows_int = ty.mask & mask::LONG != 0;
            let allows_float = !caller_strict && ty.mask & mask::DOUBLE != 0;
            if !allows_int && !allows_float {
                return None;
            }
        }
    }
    let mut ret_kind = InlinedReturn::Int;
    let mut explicit_array_ret = false;
    if let Some(rt) = &func.ret_type {
        if rt.mask & mask::LONG != 0 {
            ret_kind = InlinedReturn::Int;
        } else if rt.mask & mask::DOUBLE != 0 {
            ret_kind = InlinedReturn::Float;
        } else if rt.mask & mask::ARRAY != 0 {
            ret_kind = InlinedReturn::SingleArrayInt;
            explicit_array_ret = true;
        } else {
            return None;
        }
    }
    let FuncBody::User(oa) = &func.body else {
        return None;
    };
    if oa.is_generator
        || !oa.try_catch.is_empty()
        || !oa.auto_globals.is_empty()
        || oa.ops.len() > 28
    {
        return None;
    }
    if closure_obj.is_none() && !oa.statics.is_empty() {
        return None;
    }

    let mut captures: HashMap<u32, (usize, CapturedVal)> = HashMap::new();
    let mut nested_calls: HashMap<usize, InlinedCall> = HashMap::new();
    let mut array_tmps: HashSet<u32> = HashSet::new();
    let ops = &oa.ops;
    let mut ip = 0usize;
    let mut saw_return = false;
    while ip < ops.len() {
        let op = &ops[ip];
        match op.code {
            Opcode::Recv
            | Opcode::Nop
            | Opcode::Free
            | Opcode::Assign
            | Opcode::AssignOp
            | Opcode::Add
            | Opcode::Sub
            | Opcode::Mul
            | Opcode::BwAnd
            | Opcode::BwOr
            | Opcode::BwXor
            | Opcode::Sl
            | Opcode::Sr
            | Opcode::PreInc
            | Opcode::PostInc
            | Opcode::PreDec
            | Opcode::PostDec
            | Opcode::QmAssign
            | Opcode::CopyTmp => {
                ip += 1;
            }
            Opcode::VerifyReturnType => {
                if let (Operand::Tmp(src), Operand::Tmp(dst)) = (op.op1, op.result)
                    && array_tmps.contains(&src)
                {
                    array_tmps.insert(dst);
                }
                ip += 1;
            }
            Opcode::InitArray => {
                if !op.op2.is_unused()
                    || op.ext != 0
                    || op.op1.is_unused()
                    || !array_tmps.is_empty()
                {
                    return None;
                }
                let Operand::Tmp(dst) = op.result else {
                    return None;
                };
                array_tmps.insert(dst);
                ip += 1;
            }
            Opcode::Cast if op.ext == CAST_LONG || op.ext == CAST_DOUBLE => {
                ip += 1;
            }
            Opcode::FetchObjR | Opcode::FetchObjIs
                if closure_obj.is_none() && op.op1.is_unused() && op.ext != 0 =>
            {
                ip += 1;
            }
            Opcode::BindStatic => {
                let cl_obj = closure_obj?;
                if op.ext & (STATIC_BIND_REF | STATIC_ASSIGN_INIT) != 0 {
                    return None;
                }
                let Operand::Cv(cv) = op.op1 else {
                    return None;
                };
                let idx = (op.ext & STATIC_IDX_MASK) as usize;
                let extra = cl_obj.extra.borrow();
                let Extra::Closure(cl) = &*extra else {
                    return None;
                };
                let statics = cl.statics.borrow();
                let cap = match statics.get(idx)? {
                    Zval::Long(n) => CapturedVal::Long(*n),
                    Zval::Double(f) => CapturedVal::Double(*f),
                    Zval::Obj(o) if matches!(&*o.extra.borrow(), Extra::Closure(_)) => {
                        CapturedVal::Closure(o.clone())
                    }
                    _ => return None,
                };
                captures.insert(cv, (idx, cap));
                ip += 1;
            }
            Opcode::InitFcallByName | Opcode::InitNsFcallByName if depth < 2 => {
                let sub_func = oa.cached_function(ip)?;
                let mut sub_args = Vec::new();
                let mut cur = ip + 1;
                while cur < ops.len() {
                    match ops[cur].code {
                        Opcode::SendVal | Opcode::SendVar | Opcode::SendVarEx => {
                            if !ops[cur].op2.is_unused() {
                                return None;
                            }
                            sub_args.push(ops[cur].op1);
                            cur += 1;
                        }
                        Opcode::DoFcall => break,
                        _ => return None,
                    }
                }
                if cur >= ops.len() || ops[cur].code != Opcode::DoFcall {
                    return None;
                }
                let (sub_caps, sub_nested, sub_ret_kind) = analyze_user_func_body(
                    &sub_func,
                    None,
                    sub_args.len(),
                    oa.strict_types,
                    depth + 1,
                )?;
                let (final_ip, final_res, dead_write_rhs) =
                    if sub_ret_kind == InlinedReturn::SingleArrayInt {
                        consume_single_array_call(ops, &oa.literals, cur, ops.len() - 1)?
                    } else {
                        (cur, ops[cur].result, None)
                    };
                nested_calls.insert(
                    ip,
                    InlinedCall {
                        do_fcall_ip: final_ip,
                        result_op: final_res,
                        arg_ops: sub_args,
                        kind: InlinedKind::UserFunc {
                            func: sub_func,
                            this_props: HashMap::new(),
                            captures: sub_caps,
                            nested_calls: sub_nested,
                            closure_cv: None,
                            ret_kind: sub_ret_kind,
                            dead_write_rhs,
                        },
                    },
                );
                ip = final_ip + 1;
            }
            Opcode::InitDynamicCall if depth < 2 => {
                let Operand::Cv(sub_cv) = op.op2 else {
                    return None;
                };
                let (_, CapturedVal::Closure(sub_cl)) = captures.get(&sub_cv)?.clone() else {
                    return None;
                };
                let sub_func = {
                    let extra = sub_cl.extra.borrow();
                    let Extra::Closure(cl) = &*extra else {
                        return None;
                    };
                    if cl.fake || cl.magic_name.is_some() || cl.this.is_some() {
                        return None;
                    }
                    cl.func.clone()
                };
                let mut sub_args = Vec::new();
                let mut cur = ip + 1;
                while cur < ops.len() {
                    match ops[cur].code {
                        Opcode::SendVal | Opcode::SendVar | Opcode::SendVarEx => {
                            if !ops[cur].op2.is_unused() {
                                return None;
                            }
                            sub_args.push(ops[cur].op1);
                            cur += 1;
                        }
                        Opcode::DoFcall => break,
                        _ => return None,
                    }
                }
                if cur >= ops.len() || ops[cur].code != Opcode::DoFcall {
                    return None;
                }
                let (sub_caps, sub_nested, sub_ret_kind) = analyze_user_func_body(
                    &sub_func,
                    Some(&sub_cl),
                    sub_args.len(),
                    oa.strict_types,
                    depth + 1,
                )?;
                if sub_ret_kind == InlinedReturn::SingleArrayInt {
                    return None;
                }
                nested_calls.insert(
                    ip,
                    InlinedCall {
                        do_fcall_ip: cur,
                        result_op: ops[cur].result,
                        arg_ops: sub_args,
                        kind: InlinedKind::UserFunc {
                            func: sub_func,
                            this_props: HashMap::new(),
                            captures: sub_caps,
                            nested_calls: sub_nested,
                            closure_cv: None,
                            ret_kind: sub_ret_kind,
                            dead_write_rhs: None,
                        },
                    },
                );
                ip = cur + 1;
            }
            Opcode::Return => {
                if let Operand::Tmp(t) = op.op1
                    && array_tmps.contains(&t)
                {
                    ret_kind = InlinedReturn::SingleArrayInt;
                } else if let Operand::Const(ci) = op.op1
                    && let Some(Zval::Arr(arr)) = oa.literals.get(ci as usize)
                    && !arr.is_empty()
                    && arr.query(&crate::array::Key::Int(0), |v| matches!(v, Zval::Long(_)))
                        == Some(true)
                {
                    ret_kind = InlinedReturn::SingleArrayInt;
                } else if explicit_array_ret || !array_tmps.is_empty() {
                    return None;
                }
                saw_return = true;
                break;
            }
            _ => return None,
        }
    }
    saw_return.then_some((captures, nested_calls, ret_kind))
}

// ---- Low-level AArch64 Emission Helpers ------------------------------------

fn load_gpr(a: &mut Assembler, dst: Reg, loc: Loc) {
    match loc {
        Loc::Gpr(r) if r != dst => a.mov(dst, r),
        Loc::Gpr(_) => {}
        Loc::Stack(off) => a.ldr(dst, SP, off),
        Loc::Fpr(_) => unreachable!("GPR load from FPR"),
    }
}

fn store_gpr(a: &mut Assembler, loc: Loc, src: Reg) {
    match loc {
        Loc::Gpr(r) if r != src => a.mov(r, src),
        Loc::Gpr(_) => {}
        Loc::Stack(off) => a.str(src, SP, off),
        Loc::Fpr(_) => unreachable!("GPR store to FPR"),
    }
}

fn load_fpr(a: &mut Assembler, dst: FReg, loc: Loc) {
    match loc {
        Loc::Fpr(r) if r != dst => a.fmov_d(dst, r),
        Loc::Fpr(_) => {}
        Loc::Stack(off) => a.ldr_d(dst, SP, off),
        Loc::Gpr(_) => unreachable!("FPR load from GPR"),
    }
}

fn store_fpr(a: &mut Assembler, loc: Loc, src: FReg) {
    match loc {
        Loc::Fpr(r) if r != src => a.fmov_d(r, src),
        Loc::Fpr(_) => {}
        Loc::Stack(off) => a.str_d(src, SP, off),
        Loc::Gpr(_) => unreachable!("FPR store to GPR"),
    }
}

fn emit_copy_loc(a: &mut Assembler, src: Loc, dst: Loc, ty: ValType) {
    if src == dst {
        return;
    }
    match ty {
        ValType::Int | ValType::Bool => {
            load_gpr(a, SCR0, src);
            store_gpr(a, dst, SCR0);
        }
        ValType::Float => {
            load_fpr(a, FSCR0, src);
            store_fpr(a, dst, FSCR0);
        }
    }
}

fn load_int_operand(
    a: &mut Assembler,
    dst: Reg,
    op: Operand,
    literals: &[Zval],
    cv_map: &HashMap<u32, CvInfo>,
    tmp_locs: &HashMap<u32, (Loc, ValType)>,
) -> Option<()> {
    match op {
        Operand::Cv(cv) => {
            let info = cv_map.get(&cv)?;
            if info.ty != ValType::Int {
                return None;
            }
            load_gpr(a, dst, info.loc);
            Some(())
        }
        Operand::Tmp(t) => {
            let &(loc, ty) = tmp_locs.get(&t)?;
            if ty != ValType::Int {
                return None;
            }
            load_gpr(a, dst, loc);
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

/// Return the hardware `FReg` directly if `op` is already a register-resident
/// `ValType::Float` CV or TMP; otherwise load/convert it into `fallback` and return `fallback`.
fn resolve_float_reg(
    a: &mut Assembler,
    fallback: FReg,
    op: Operand,
    literals: &[Zval],
    cv_map: &HashMap<u32, CvInfo>,
    tmp_locs: &HashMap<u32, (Loc, ValType)>,
) -> Option<FReg> {
    match op {
        Operand::Cv(cv) => {
            let info = cv_map.get(&cv)?;
            if info.ty == ValType::Float
                && let Loc::Fpr(r) = info.loc
            {
                return Some(r);
            }
            load_float_operand(a, fallback, op, literals, cv_map, tmp_locs)?;
            Some(fallback)
        }
        Operand::Tmp(t) => {
            let &(loc, ty) = tmp_locs.get(&t)?;
            if ty == ValType::Float
                && let Loc::Fpr(r) = loc
            {
                return Some(r);
            }
            load_float_operand(a, fallback, op, literals, cv_map, tmp_locs)?;
            Some(fallback)
        }
        _ => {
            load_float_operand(a, fallback, op, literals, cv_map, tmp_locs)?;
            Some(fallback)
        }
    }
}

fn load_float_operand(
    a: &mut Assembler,
    dst: FReg,
    op: Operand,
    literals: &[Zval],
    cv_map: &HashMap<u32, CvInfo>,
    tmp_locs: &HashMap<u32, (Loc, ValType)>,
) -> Option<()> {
    match op {
        Operand::Cv(cv) => {
            let info = cv_map.get(&cv)?;
            match info.ty {
                ValType::Float => load_fpr(a, dst, info.loc),
                ValType::Int => {
                    load_gpr(a, SCR2, info.loc);
                    a.scvtf_d_x(dst, SCR2);
                }
                ValType::Bool => return None,
            }
            Some(())
        }
        Operand::Tmp(t) => {
            let &(loc, ty) = tmp_locs.get(&t)?;
            match ty {
                ValType::Float => load_fpr(a, dst, loc),
                ValType::Int => {
                    load_gpr(a, SCR2, loc);
                    a.scvtf_d_x(dst, SCR2);
                }
                ValType::Bool => return None,
            }
            Some(())
        }
        Operand::Const(i) => match literals.get(i as usize)? {
            Zval::Double(v) => {
                a.fmov_imm(dst, SCR2, *v);
                Some(())
            }
            Zval::Long(v) => {
                a.fmov_imm(dst, SCR2, *v as f64);
                Some(())
            }
            _ => None,
        },
        _ => None,
    }
}

fn emit_copy_operand(
    a: &mut Assembler,
    op: Operand,
    dst_ty: ValType,
    dst_loc: Loc,
    literals: &[Zval],
    cv_map: &HashMap<u32, CvInfo>,
    tmp_locs: &HashMap<u32, (Loc, ValType)>,
) -> Option<()> {
    match dst_ty {
        ValType::Int => {
            load_int_operand(a, SCR0, op, literals, cv_map, tmp_locs)?;
            store_gpr(a, dst_loc, SCR0);
            Some(())
        }
        ValType::Float => {
            load_float_operand(a, FSCR0, op, literals, cv_map, tmp_locs)?;
            store_fpr(a, dst_loc, FSCR0);
            Some(())
        }
        ValType::Bool => {
            match op {
                Operand::Cv(cv) => {
                    let info = cv_map.get(&cv)?;
                    if info.ty != ValType::Bool {
                        return None;
                    }
                    load_gpr(a, SCR0, info.loc);
                }
                Operand::Tmp(t) => {
                    let &(loc, ty) = tmp_locs.get(&t)?;
                    if ty != ValType::Bool {
                        return None;
                    }
                    load_gpr(a, SCR0, loc);
                }
                Operand::Const(i) => {
                    let Zval::Bool(b) = literals.get(i as usize)? else {
                        return None;
                    };
                    a.movz(SCR0, u16::from(*b), 0);
                }
                _ => return None,
            }
            store_gpr(a, dst_loc, SCR0);
            Some(())
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_binop(
    a: &mut Assembler,
    code: Opcode,
    op1: Operand,
    op2: Operand,
    res_ty: ValType,
    dst_loc: Loc,
    deopt: Label,
    literals: &[Zval],
    cv_map: &HashMap<u32, CvInfo>,
    tmp_locs: &HashMap<u32, (Loc, ValType)>,
) -> Option<()> {
    match res_ty {
        ValType::Int => {
            load_int_operand(a, SCR0, op1, literals, cv_map, tmp_locs)?;
            load_int_operand(a, SCR1, op2, literals, cv_map, tmp_locs)?;
            match code {
                Opcode::Add => {
                    a.adds(SCR0, SCR0, SCR1);
                    a.b_cond(Cond::Vs, deopt);
                }
                Opcode::Sub => {
                    a.subs(SCR0, SCR0, SCR1);
                    a.b_cond(Cond::Vs, deopt);
                }
                Opcode::Mul => {
                    a.mul_checked(SCR0, SCR0, SCR1, SCR2, SCR3, SCR0, deopt);
                }
                Opcode::Mod => {
                    // Guard divisor == 0 or (MIN % -1).
                    a.smod_checked(SCR0, SCR0, SCR1, SCR2, deopt);
                }
                Opcode::BwAnd => a.and(SCR0, SCR0, SCR1),
                Opcode::BwOr => a.orr(SCR0, SCR0, SCR1),
                Opcode::BwXor => a.eor(SCR0, SCR0, SCR1),
                Opcode::Sl => {
                    // PHP: negative shift throws ArithmeticError; shift >= 64 returns 0.
                    a.tbnz(SCR1, 63, deopt);
                    a.cmp_imm(SCR1, 64);
                    let zero_lbl = a.label();
                    let done_lbl = a.label();
                    a.b_cond(Cond::Hs, zero_lbl);
                    a.lslv(SCR0, SCR0, SCR1);
                    a.b(done_lbl);
                    a.bind(zero_lbl);
                    a.movz(SCR0, 0, 0);
                    a.bind(done_lbl);
                }
                Opcode::Sr => {
                    a.tbnz(SCR1, 63, deopt);
                    a.cmp_imm(SCR1, 64);
                    let big_lbl = a.label();
                    let done_lbl = a.label();
                    a.b_cond(Cond::Hs, big_lbl);
                    a.asrv(SCR0, SCR0, SCR1);
                    a.b(done_lbl);
                    a.bind(big_lbl);
                    a.asr_imm(SCR0, SCR0, 63);
                    a.bind(done_lbl);
                }
                _ => return None,
            }
            store_gpr(a, dst_loc, SCR0);
            Some(())
        }
        ValType::Float => {
            // Read register-resident float operands directly without bouncing through
            // FSCR0/FSCR1, and write directly into `dst_loc` when it is an FPR!
            let lhs = resolve_float_reg(a, FSCR0, op1, literals, cv_map, tmp_locs)?;
            let rhs = resolve_float_reg(a, FSCR1, op2, literals, cv_map, tmp_locs)?;
            let direct_dst = match dst_loc {
                Loc::Fpr(rd) => {
                    // For 2-address non-commutative x86_64 ops (`Sub`/`Div`), avoid `rd == rhs && rd != lhs`.
                    if matches!(code, Opcode::Sub | Opcode::Div) && rd == rhs && rd != lhs {
                        FSCR0
                    } else {
                        rd
                    }
                }
                _ => FSCR0,
            };
            match code {
                Opcode::Add => a.fadd_d(direct_dst, lhs, rhs),
                Opcode::Sub => a.fsub_d(direct_dst, lhs, rhs),
                Opcode::Mul => a.fmul_d(direct_dst, lhs, rhs),
                Opcode::Div => {
                    // Division by 0.0 throws DivisionByZeroError in PHP 8!
                    a.fcmp_zero_test(rhs, SCR0);
                    a.b_cond(Cond::Eq, deopt);
                    a.fdiv_d(direct_dst, lhs, rhs);
                }
                _ => return None,
            }
            if Loc::Fpr(direct_dst) != dst_loc {
                store_fpr(a, dst_loc, direct_dst);
            }
            Some(())
        }
        ValType::Bool => None,
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_compare(
    a: &mut Assembler,
    code: Opcode,
    op1: Operand,
    op2: Operand,
    t1: ValType,
    t2: ValType,
    literals: &[Zval],
    cv_map: &HashMap<u32, CvInfo>,
    tmp_locs: &HashMap<u32, (Loc, ValType)>,
) -> Option<Cond> {
    if t1 == ValType::Int && t2 == ValType::Int {
        load_int_operand(a, SCR0, op1, literals, cv_map, tmp_locs)?;
        load_int_operand(a, SCR1, op2, literals, cv_map, tmp_locs)?;
        a.cmp(SCR0, SCR1);
        return Some(match code {
            Opcode::IsSmaller => Cond::Lt,
            Opcode::IsSmallerOrEqual => Cond::Le,
            Opcode::IsIdentical | Opcode::IsEqual => Cond::Eq,
            Opcode::IsNotIdentical | Opcode::IsNotEqual => Cond::Ne,
            _ => return None,
        });
    }
    if (t1 == ValType::Float || t2 == ValType::Float) && t1 != ValType::Bool && t2 != ValType::Bool
    {
        if matches!(code, Opcode::IsIdentical | Opcode::IsNotIdentical) && t1 != t2 {
            // Int === Float is always false.
            a.cmp_always_true();
            return Some(if code == Opcode::IsIdentical {
                Cond::Ne
            } else {
                Cond::Eq
            });
        }
        let lhs = resolve_float_reg(a, FSCR0, op1, literals, cv_map, tmp_locs)?;
        let rhs = resolve_float_reg(a, FSCR1, op2, literals, cv_map, tmp_locs)?;
        return a.fcmp_cond(code, lhs, rhs, SCR0, SCR1);
    }
    None
}

fn emit_truthy_test(
    a: &mut Assembler,
    op: Operand,
    ty: ValType,
    literals: &[Zval],
    cv_map: &HashMap<u32, CvInfo>,
    tmp_locs: &HashMap<u32, (Loc, ValType)>,
    nan_exit: Option<Label>,
) -> Option<()> {
    match ty {
        ValType::Int => {
            load_int_operand(a, SCR0, op, literals, cv_map, tmp_locs)?;
            a.cmp_imm(SCR0, 0);
            Some(())
        }
        ValType::Bool => {
            emit_copy_operand(
                a,
                op,
                ValType::Bool,
                Loc::Gpr(SCR0),
                literals,
                cv_map,
                tmp_locs,
            )?;
            a.cmp_w_imm(SCR0, 0);
            Some(())
        }
        ValType::Float => {
            load_float_operand(a, FSCR0, op, literals, cv_map, tmp_locs)?;
            // Resume before consuming the operand so the warning handler can run.
            let unordered = a.fcmp_cond(Opcode::IsNotEqual, FSCR0, FSCR0, SCR0, SCR1)?;
            a.b_cond(unordered, nan_exit?);
            a.fcmp_zero_test(FSCR0, SCR0);
            Some(())
        }
    }
}

/// Write a scalar operand (`Int`, `Float`, `Bool`, or `Null`) into a packed
/// `ArraySlot<Zval>` buffer `ptr[idx]` after bounds-checking `idx < len` and
/// verifying the existing slot is an inline scalar (no Drop/Read/Hole).
#[allow(clippy::too_many_arguments)]
fn emit_packed_slot_write(
    a: &mut Assembler,
    abi: &ZvalAbi,
    ptr_loc: Loc,
    len_loc: Loc,
    key_op: Operand,
    val_op: Operand,
    deopt: Label,
    literals: &[Zval],
    cv_map: &HashMap<u32, CvInfo>,
    tmp_locs: &HashMap<u32, (Loc, ValType)>,
) -> Option<()> {
    load_int_operand(a, SCR0, key_op, literals, cv_map, tmp_locs)?;
    load_gpr(a, SCR1, len_loc);
    a.cmp(SCR0, SCR1);
    a.b_cond(Cond::Hs, deopt);
    load_gpr(a, SCR1, ptr_loc);
    a.add_lsl(SCR1, SCR1, SCR0, 4); // SCR1 = &ptr[idx]
    emit_slot_scalar_store_addr(
        a, abi, SCR1, val_op, true, deopt, literals, cv_map, tmp_locs,
    )
}

#[allow(clippy::too_many_arguments)]
fn emit_slot_scalar_store(
    a: &mut Assembler,
    abi: &ZvalAbi,
    ptr_loc: Loc,
    val_op: Operand,
    is_array_slot: bool,
    deopt: Label,
    literals: &[Zval],
    cv_map: &HashMap<u32, CvInfo>,
    tmp_locs: &HashMap<u32, (Loc, ValType)>,
) -> Option<()> {
    load_gpr(a, SCR1, ptr_loc);
    emit_slot_scalar_store_addr(
        a,
        abi,
        SCR1,
        val_op,
        is_array_slot,
        deopt,
        literals,
        cv_map,
        tmp_locs,
    )
}

/// Store a scalar value into the 16-byte `Zval` or `ArraySlot<Zval>` at `addr_reg` (`SCR1`),
/// after guarding that the old slot tag is in `scalar_tag_mask` (safe overwrite without Drop).
#[allow(clippy::too_many_arguments)]
fn emit_slot_scalar_store_addr(
    a: &mut Assembler,
    abi: &ZvalAbi,
    addr_reg: Reg,
    val_op: Operand,
    is_array_slot: bool,
    deopt: Label,
    literals: &[Zval],
    cv_map: &HashMap<u32, CvInfo>,
    tmp_locs: &HashMap<u32, (Loc, ValType)>,
) -> Option<()> {
    let mask = if is_array_slot {
        abi.slot_scalar_tag_mask
    } else {
        abi.scalar_tag_mask
    };
    // Guard old slot is a non-owning scalar (also rejects ArraySlot::Read/Hole & Zval::Ref!).
    a.ldrb(SCR2, addr_reg, 0);
    a.cmp_w_imm(SCR2, 32);
    a.b_cond(Cond::Hs, deopt);
    a.mov_imm64(SCR3, mask as u64);
    a.test_bit_zero(SCR3, SCR2, deopt);

    // Handle Null literal directly.
    if let Operand::Const(ci) = val_op
        && matches!(literals.get(ci as usize), Some(Zval::Null))
    {
        let raw = if is_array_slot {
            abi.slot_raw_null
        } else {
            abi.raw_null
        };
        a.mov_imm64(SCR2, raw[0]);
        a.mov_imm64(SCR3, raw[1]);
        a.stp(SCR2, SCR3, addr_reg, 0);
        return Some(());
    }

    let ty = operand_type(val_op, literals, cv_map, tmp_locs)?;
    match ty {
        ValType::Int => {
            load_int_operand(a, SCR0, val_op, literals, cv_map, tmp_locs)?;
            let tag_word = if is_array_slot {
                abi.slot_raw_long_tag_word
            } else {
                abi.raw_long_tag_word
            };
            a.mov_imm64(SCR2, tag_word);
            a.stp(SCR2, SCR0, addr_reg, 0);
            Some(())
        }
        ValType::Float => {
            load_float_operand(a, FSCR0, val_op, literals, cv_map, tmp_locs)?;
            a.fmov_x_from_d(SCR0, FSCR0);
            let tag_word = if is_array_slot {
                abi.slot_raw_double_tag_word
            } else {
                abi.raw_double_tag_word
            };
            a.mov_imm64(SCR2, tag_word);
            a.stp(SCR2, SCR0, addr_reg, 0);
            Some(())
        }
        ValType::Bool => {
            if let Operand::Const(ci) = val_op
                && let Some(Zval::Bool(b)) = literals.get(ci as usize)
            {
                let raw = match (is_array_slot, *b) {
                    (true, true) => abi.slot_raw_bool_true,
                    (true, false) => abi.slot_raw_bool_false,
                    (false, true) => abi.raw_bool_true,
                    (false, false) => abi.raw_bool_false,
                };
                a.mov_imm64(SCR2, raw[0]);
                a.mov_imm64(SCR3, raw[1]);
                a.stp(SCR2, SCR3, addr_reg, 0);
                return Some(());
            }
            emit_copy_operand(
                a,
                val_op,
                ValType::Bool,
                Loc::Gpr(SCR0),
                literals,
                cv_map,
                tmp_locs,
            )?;
            let raw_false = if is_array_slot {
                abi.slot_raw_bool_false
            } else {
                abi.raw_bool_false
            };
            let bool_off = if is_array_slot {
                abi.slot_bool_byte_offset
            } else {
                abi.bool_byte_offset
            };
            a.mov_imm64(SCR2, raw_false[0]);
            a.mov_imm64(SCR3, raw_false[1]);
            a.stp(SCR2, SCR3, addr_reg, 0);
            a.strb(SCR0, addr_reg, bool_off);
            Some(())
        }
    }
}

/// SCR1 points to the guarded packed slot, SCR2 holds its tag. Return
/// the truth value in SCR0, or restart the fetch without consuming its key.
fn emit_packed_string_truth(a: &mut Assembler, abi: &ZvalAbi, deopt: Label) {
    use crate::kernel::string::{BUFFER_BIN, HEADER_SIZE, PhpStringHeader};

    a.cmp_w_imm(SCR2, abi.str_tag_limit as u16);
    a.b_cond(Cond::Hs, deopt);
    a.ldr(SCR1, SCR1, 8);
    a.ldr_w(
        SCR0,
        SCR1,
        std::mem::offset_of!(PhpStringHeader, len) as u32,
    );
    let use_length = a.label();
    let done = a.label();
    a.cmp_w_imm(SCR0, 1);
    a.b_cond(Cond::Ne, use_length);
    // Transferred buffers do not store bytes immediately after the header.
    a.ldrb(
        SCR2,
        SCR1,
        std::mem::offset_of!(PhpStringHeader, bin) as u32,
    );
    a.cmp_w_imm(SCR2, u16::from(BUFFER_BIN));
    a.b_cond(Cond::Eq, deopt);
    a.ldrb(SCR0, SCR1, HEADER_SIZE as u32);
    a.cmp_w_imm(SCR0, u16::from(b'0'));
    a.b(done);
    a.bind(use_length);
    a.cmp_w_imm(SCR0, 0);
    a.bind(done);
    a.cset(SCR0, Cond::Ne);
}

fn emit_strlen(
    a: &mut Assembler,
    abi: &ZvalAbi,
    src_op: Operand,
    dst_loc: Loc,
    deopt: Label,
    literals: &[Zval],
) -> Option<()> {
    match src_op {
        Operand::Const(ci) => {
            let Zval::Str(s) = literals.get(ci as usize)? else {
                return None;
            };
            a.mov_imm64(SCR0, s.len() as u64);
            store_gpr(a, dst_loc, SCR0);
            Some(())
        }
        Operand::Cv(cv) => {
            a.ldrb_slot(SCR0, REG_SLOTS, cv, SCR2);
            a.cmp_w_imm(SCR0, abi.str_tag_limit as u16);
            a.b_cond(Cond::Hs, deopt);
            a.ldr_slot_payload(SCR1, REG_SLOTS, cv, SCR2);
            // PhpStringHeader::len is a u32 at offset 16.
            a.ldr_w(SCR0, SCR1, 16);
            store_gpr(a, dst_loc, SCR0);
            Some(())
        }
        _ => None,
    }
}

/// Inline a straight-line user function, method, or closure body (including
/// captured lexical variables, extra discarded arguments, int<->float casts,
/// and up to 2 levels of nested calls!) directly into the caller loop.
#[allow(clippy::too_many_arguments)]
fn emit_inlined_user_body(
    a: &mut Assembler,
    abi: &ZvalAbi,
    func: &FuncRef,
    callee_oa: &OpArray,
    arg_ops: &[Operand],
    result_op: Operand,
    this_props: &HashMap<usize, Loc>,
    captures: &HashMap<u32, (usize, CapturedVal)>,
    nested_calls: &HashMap<usize, InlinedCall>,
    ret_kind: InlinedReturn,
    deopt: Label,
    caller_literals: &[Zval],
    caller_cvs: &HashMap<u32, CvInfo>,
    tmps: &mut TmpAlloc,
    depth: u8,
) -> Option<()> {
    let returns_float = ret_kind == InlinedReturn::Float;
    let mut callee_cvs: HashMap<u32, CvInfo> = HashMap::new();
    let mut callee_tmps: HashMap<u32, (Loc, ValType)> = HashMap::new();
    let mut next_id = 10000u32 + (depth as u32) * 4096 + (tmps.locs.len() as u32) * 32;

    // Bind formal parameters (extra positional arguments beyond `func.params.len()`
    // are validated as scalar operands and discarded, matching PHP).
    let nparams = func.params.len();
    for (idx, &arg) in arg_ops.iter().enumerate() {
        let arg_ty = operand_type(arg, caller_literals, caller_cvs, &tmps.locs)?;
        if idx >= nparams {
            continue;
        }
        let param_ty = if let Some(ty) = &func.params[idx].ty
            && ty.mask & mask::LONG == 0
            && ty.mask & mask::DOUBLE != 0
        {
            ValType::Float
        } else {
            arg_ty
        };
        if param_ty == ValType::Bool {
            return None;
        }
        let loc = tmps.alloc(next_id, param_ty);
        next_id += 1;
        emit_copy_operand(
            a,
            arg,
            param_ty,
            loc,
            caller_literals,
            caller_cvs,
            &tmps.locs,
        )?;
        callee_cvs.insert(
            idx as u32,
            CvInfo {
                ty: param_ty,
                loc,
                written: false,
            },
        );
    }

    let clits = &callee_oa.literals;
    let cops = &callee_oa.ops;
    let mut cip = 0usize;
    while cip < cops.len() {
        let cop = &cops[cip];
        match cop.code {
            Opcode::Recv | Opcode::Nop | Opcode::Free => {
                cip += 1;
            }
            Opcode::BindStatic => {
                let Operand::Cv(dst) = cop.op1 else {
                    return None;
                };
                match &captures.get(&dst)?.1 {
                    CapturedVal::Long(v) => {
                        let loc = tmps.alloc(next_id, ValType::Int);
                        next_id += 1;
                        a.mov_imm64(SCR0, *v as u64);
                        store_gpr(a, loc, SCR0);
                        callee_cvs.insert(
                            dst,
                            CvInfo {
                                ty: ValType::Int,
                                loc,
                                written: false,
                            },
                        );
                    }
                    CapturedVal::Double(v) => {
                        let loc = tmps.alloc(next_id, ValType::Float);
                        next_id += 1;
                        a.fmov_imm(FSCR0, SCR0, *v);
                        store_fpr(a, loc, FSCR0);
                        callee_cvs.insert(
                            dst,
                            CvInfo {
                                ty: ValType::Float,
                                loc,
                                written: false,
                            },
                        );
                    }
                    CapturedVal::Closure(_) => {
                        // Consumed by nested `InitDynamicCall`.
                    }
                }
                cip += 1;
            }
            Opcode::InitArray => {
                let Operand::Tmp(dst) = cop.result else {
                    return None;
                };
                if operand_type(cop.op1, clits, &callee_cvs, &callee_tmps)? != ValType::Int {
                    return None;
                }
                let loc = tmps.alloc(next_id, ValType::Int);
                next_id += 1;
                emit_copy_operand(
                    a,
                    cop.op1,
                    ValType::Int,
                    loc,
                    clits,
                    &callee_cvs,
                    &callee_tmps,
                )?;
                callee_tmps.insert(dst, (loc, ValType::Int));
                cip += 1;
            }
            Opcode::VerifyReturnType => {
                if !cop.op1.is_unused()
                    && let Operand::Tmp(dst) = cop.result
                {
                    let ty = operand_type(cop.op1, clits, &callee_cvs, &callee_tmps)?;
                    let dst_ty = if returns_float { ValType::Float } else { ty };
                    let loc = tmps.alloc(next_id, dst_ty);
                    next_id += 1;
                    emit_copy_operand(a, cop.op1, dst_ty, loc, clits, &callee_cvs, &callee_tmps)?;
                    callee_tmps.insert(dst, (loc, dst_ty));
                }
                cip += 1;
            }
            Opcode::Cast => {
                let Operand::Tmp(dst) = cop.result else {
                    return None;
                };
                let src_ty = operand_type(cop.op1, clits, &callee_cvs, &callee_tmps)?;
                match (cop.ext, src_ty) {
                    (CAST_LONG, ValType::Int) => {
                        let loc = tmps.alloc(next_id, ValType::Int);
                        next_id += 1;
                        emit_copy_operand(
                            a,
                            cop.op1,
                            ValType::Int,
                            loc,
                            clits,
                            &callee_cvs,
                            &callee_tmps,
                        )?;
                        callee_tmps.insert(dst, (loc, ValType::Int));
                    }
                    (CAST_LONG, ValType::Float) => {
                        load_float_operand(a, FSCR0, cop.op1, clits, &callee_cvs, &callee_tmps)?;
                        a.f64_to_i64_checked(SCR0, FSCR0, FSCR1, SCR1, deopt);
                        let loc = tmps.alloc(next_id, ValType::Int);
                        next_id += 1;
                        store_gpr(a, loc, SCR0);
                        callee_tmps.insert(dst, (loc, ValType::Int));
                    }
                    (CAST_DOUBLE, ValType::Int | ValType::Float) => {
                        let loc = tmps.alloc(next_id, ValType::Float);
                        next_id += 1;
                        emit_copy_operand(
                            a,
                            cop.op1,
                            ValType::Float,
                            loc,
                            clits,
                            &callee_cvs,
                            &callee_tmps,
                        )?;
                        callee_tmps.insert(dst, (loc, ValType::Float));
                    }
                    _ => return None,
                }
                cip += 1;
            }
            Opcode::InitFcallByName | Opcode::InitNsFcallByName | Opcode::InitDynamicCall => {
                let sub = nested_calls.get(&cip)?;
                let InlinedKind::UserFunc {
                    func: ref sub_func,
                    this_props: ref sub_props,
                    captures: ref sub_caps,
                    nested_calls: ref sub_nested,
                    ret_kind: sub_ret_kind,
                    dead_write_rhs: sub_dead_rhs,
                    ..
                } = sub.kind
                else {
                    return None;
                };
                if let Some(rhs) = sub_dead_rhs {
                    operand_type(rhs, clits, &callee_cvs, &callee_tmps)?;
                }
                let FuncBody::User(sub_oa) = &sub_func.body else {
                    return None;
                };
                // Save caller tmps map around recursive inline so `tmps.locs` exposes
                // `callee_tmps` to the child call!
                let saved_locs = std::mem::replace(&mut tmps.locs, callee_tmps);
                let sub_res = emit_inlined_user_body(
                    a,
                    abi,
                    sub_func,
                    sub_oa,
                    &sub.arg_ops,
                    sub.result_op,
                    sub_props,
                    sub_caps,
                    sub_nested,
                    sub_ret_kind,
                    deopt,
                    clits,
                    &callee_cvs,
                    tmps,
                    depth + 1,
                );
                callee_tmps = std::mem::replace(&mut tmps.locs, saved_locs);
                sub_res?;
                cip = sub.do_fcall_ip + 1;
            }
            Opcode::FetchObjR | Opcode::FetchObjIs => {
                let Operand::Tmp(dst) = cop.result else {
                    return None;
                };
                if this_props.len() != 1 {
                    return None;
                }
                let &ptr_loc = this_props.values().next()?;
                load_gpr(a, SCR1, ptr_loc);
                a.ldrb(SCR2, SCR1, 0);
                a.cmp_w_imm(SCR2, abi.tag_long as u16);
                a.b_cond(Cond::Ne, deopt);
                a.ldr(SCR0, SCR1, 8);
                let loc = tmps.alloc(next_id, ValType::Int);
                next_id += 1;
                store_gpr(a, loc, SCR0);
                callee_tmps.insert(dst, (loc, ValType::Int));
                cip += 1;
            }
            Opcode::Assign => {
                let Operand::Cv(dst) = cop.op1 else {
                    return None;
                };
                let rhs_ty = operand_type(cop.op2, clits, &callee_cvs, &callee_tmps)?;
                let loc = if let Some(info) = callee_cvs.get(&dst) {
                    if info.ty != rhs_ty {
                        return None;
                    }
                    info.loc
                } else {
                    let loc = tmps.alloc(next_id, rhs_ty);
                    next_id += 1;
                    callee_cvs.insert(
                        dst,
                        CvInfo {
                            ty: rhs_ty,
                            loc,
                            written: true,
                        },
                    );
                    loc
                };
                emit_copy_operand(a, cop.op2, rhs_ty, loc, clits, &callee_cvs, &callee_tmps)?;
                cip += 1;
            }
            Opcode::AssignOp => {
                let Operand::Cv(dst) = cop.op1 else {
                    return None;
                };
                let info = *callee_cvs.get(&dst)?;
                let bin_code = crate::vm::paths::opcode_from_ext(cop.ext);
                emit_binop(
                    a,
                    bin_code,
                    cop.op1,
                    cop.op2,
                    info.ty,
                    info.loc,
                    deopt,
                    clits,
                    &callee_cvs,
                    &callee_tmps,
                )?;
                cip += 1;
            }
            Opcode::Add
            | Opcode::Sub
            | Opcode::Mul
            | Opcode::BwAnd
            | Opcode::BwOr
            | Opcode::BwXor
            | Opcode::Sl
            | Opcode::Sr => {
                let Operand::Tmp(dst) = cop.result else {
                    return None;
                };
                let t1 = operand_type(cop.op1, clits, &callee_cvs, &callee_tmps)?;
                let t2 = operand_type(cop.op2, clits, &callee_cvs, &callee_tmps)?;
                let res_ty = if t1 == ValType::Float || t2 == ValType::Float {
                    ValType::Float
                } else {
                    ValType::Int
                };
                let loc = tmps.alloc(next_id, res_ty);
                next_id += 1;
                emit_binop(
                    a,
                    cop.code,
                    cop.op1,
                    cop.op2,
                    res_ty,
                    loc,
                    deopt,
                    clits,
                    &callee_cvs,
                    &callee_tmps,
                )?;
                callee_tmps.insert(dst, (loc, res_ty));
                cip += 1;
            }
            Opcode::QmAssign | Opcode::CopyTmp => {
                let Operand::Tmp(dst) = cop.result else {
                    return None;
                };
                let ty = operand_type(cop.op1, clits, &callee_cvs, &callee_tmps)?;
                let loc = tmps.alloc(next_id, ty);
                next_id += 1;
                emit_copy_operand(a, cop.op1, ty, loc, clits, &callee_cvs, &callee_tmps)?;
                callee_tmps.insert(dst, (loc, ty));
                cip += 1;
            }
            Opcode::Return => {
                if let Operand::Tmp(res) = result_op {
                    if ret_kind == InlinedReturn::SingleArrayInt
                        && let Operand::Const(ci) = cop.op1
                        && let Some(Zval::Arr(arr)) = clits.get(ci as usize)
                    {
                        let elem0 = arr.query(&crate::array::Key::Int(0), |v| match v {
                            Zval::Long(n) => Some(*n),
                            _ => None,
                        })??;
                        let res_loc = tmps.alloc(res, ValType::Int);
                        a.mov_imm64(SCR0, elem0 as u64);
                        store_gpr(a, res_loc, SCR0);
                    } else {
                        let ret_ty = if returns_float {
                            ValType::Float
                        } else {
                            operand_type(cop.op1, clits, &callee_cvs, &callee_tmps)?
                        };
                        let res_loc = tmps.alloc(res, ret_ty);
                        emit_copy_operand(
                            a,
                            cop.op1,
                            ret_ty,
                            res_loc,
                            clits,
                            &callee_cvs,
                            &callee_tmps,
                        )?;
                    }
                }
                return Some(());
            }
            _ => return None,
        }
    }
    None
}

fn emit_sync_written_cvs(a: &mut Assembler, abi: &ZvalAbi, sorted_cvs: &[(u32, CvInfo)]) {
    for &(cv, info) in sorted_cvs {
        if !info.written {
            continue;
        }
        emit_store_zval_to_slot(a, abi, cv, info.loc, info.ty);
    }
}

fn emit_sync_deferred_concats(a: &mut Assembler, deferred_list: &[DeferredConcatState]) {
    for st in deferred_list {
        let skip = a.label();
        load_gpr(a, SCR0, st.written_loc);
        a.cbz(SCR0, skip);
        a.slot_addr(ARG0, REG_SLOTS, st.dst_cv);
        a.ldr(ARG1, SP, OFF_LITERALS);
        a.mov_imm64(ARG2, st.prefix_ci as u64);
        load_gpr(a, ARG3, st.val_loc);
        a.call_abs(SCR_CALL, jit_concat_prefix_int as *const () as usize);
        a.bind(skip);
    }
}

fn emit_store_zval_to_slot(a: &mut Assembler, abi: &ZvalAbi, slot: u32, loc: Loc, ty: ValType) {
    match ty {
        ValType::Int => {
            a.mov_imm64(SCR0, abi.raw_long_tag_word);
            load_gpr(a, SCR1, loc);
            a.stp_slot(SCR0, SCR1, REG_SLOTS, slot, SCR2);
        }
        ValType::Float => {
            a.mov_imm64(SCR0, abi.raw_double_tag_word);
            load_fpr(a, FSCR0, loc);
            a.fmov_x_from_d(SCR1, FSCR0);
            a.stp_slot(SCR0, SCR1, REG_SLOTS, slot, SCR2);
        }
        ValType::Bool => {
            load_gpr(a, SCR1, loc);
            a.mov_imm64(SCR0, abi.raw_bool_false[0]);
            a.mov_imm64(SCR3, abi.raw_bool_false[1]);
            a.stp_slot(SCR0, SCR3, REG_SLOTS, slot, SCR2);
            a.slot_addr(SCR2, REG_SLOTS, slot);
            a.strb(SCR1, SCR2, abi.bool_byte_offset);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Operand::{Const, Cv, Tmp, Unused};

    #[test]
    fn exit_preserves_outer_values_across_both_ternary_arms() {
        let mut body = [
            Op::new(Opcode::Add, Cv(0), Const(0), Tmp(7), 1),
            Op::new(Opcode::FetchDimR, Cv(1), Cv(0), Tmp(9), 1),
            Op::new(Opcode::JmpZ, Tmp(9), Unused, Unused, 1),
            Op::new(Opcode::QmAssign, Const(1), Unused, Tmp(9), 1),
            Op::new(Opcode::Jmp, Unused, Unused, Unused, 1),
            Op::new(Opcode::QmAssign, Const(2), Unused, Tmp(9), 1),
            Op::new(Opcode::Mul, Tmp(7), Tmp(9), Tmp(11), 1),
            Op::new(Opcode::JmpNz, Tmp(11), Unused, Unused, 1),
        ];
        body[2].jmp = 15;
        body[4].jmp = 16;
        body[7].jmp = 10;
        let live = loop_live_tmps(&body, 10, &[7, 9, 11]).unwrap();
        assert_eq!(live, [0, 1, 3, 1, 3, 1, 3, 4]);
    }
}
