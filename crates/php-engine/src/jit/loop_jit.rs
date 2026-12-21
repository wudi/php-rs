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
    ExpectedCapture, LoopExit, ZvalAbi, jit_array_count, jit_check_obj_class, jit_foreach_enter,
    jit_foreach_sync, jit_foreach_sync_obj, jit_materialize_foreach_iter, jit_obj_prop_ptr,
    jit_packed_read_view, jit_packed_write_view, jit_resolve_declared_prop,
    jit_resolve_dynamic_prop, jit_resolve_prop_packed_write, jit_resolve_static_prop,
    jit_verify_closure, jit_verify_fn_cache,
};
use super::asm_arm64::{Assembler, Cond, FReg, Label, Reg};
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

// Callee-saved registers reserved across the loop body.
const REG_SLOTS: Reg = Reg::X19;
const REG_TIMEOUT: Reg = Reg::X20;
const CV_GPRS: [Reg; 8] = [
    Reg::X21,
    Reg::X22,
    Reg::X23,
    Reg::X24,
    Reg::X25,
    Reg::X26,
    Reg::X27,
    Reg::X28,
];
const CV_FPRS: [FReg; 8] = [
    FReg::D8,
    FReg::D9,
    FReg::D10,
    FReg::D11,
    FReg::D12,
    FReg::D13,
    FReg::D14,
    FReg::D15,
];
// Scratch / virtual TMP registers (free throughout loop body; never live across C calls).
const TMP_GPRS: [Reg; 12] = [
    Reg::X0,
    Reg::X1,
    Reg::X2,
    Reg::X3,
    Reg::X4,
    Reg::X5,
    Reg::X6,
    Reg::X7,
    Reg::X12,
    Reg::X13,
    Reg::X14,
    Reg::X15,
];
const TMP_FPRS: [FReg; 6] = [FReg::D2, FReg::D3, FReg::D4, FReg::D5, FReg::D6, FReg::D7];
// Dedicated per-instruction lowering scratches.
const SCR0: Reg = Reg::X9;
const SCR1: Reg = Reg::X10;
const SCR2: Reg = Reg::X11;
const SCR_CALL: Reg = Reg::X16;
const SCR3: Reg = Reg::X17;
const FSCR0: FReg = FReg::D0;
const FSCR1: FReg = FReg::D1;

// Fixed stack frame offsets (above saved X29/X30, X19..X28, D8..D15).
const OFF_VM: u32 = 160;
const OFF_LITERALS: u32 = 168;
const OFF_OA: u32 = 176;
const OFF_FI: u32 = 184;
const OFF_LOCALS_BASE: u32 = 192;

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
        /// Whether this body returns `Float` instead of `Int`.
        returns_float: bool,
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
        if let Some(&(loc, existing_ty)) = self.locs.get(&t)
            && ((existing_ty == ValType::Float) == (ty == ValType::Float))
        {
            return loc;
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

    // First scan for written CVs and recognized multi-op spans.
    let mut ip = header_ip;
    while ip <= backedge_ip {
        let op = &ops[ip];
        match op.code {
            Opcode::Nop | Opcode::Free | Opcode::CopyTmp | Opcode::Ticks => {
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

    // Verify all hoisted array/object CVs are truly loop-invariant (never reassigned in loop).
    for &cv in array_read_cvs
        .iter()
        .chain(array_write_cvs.iter())
        .chain(array_count_cvs.iter())
    {
        if written_cvs.contains(&cv) {
            return None;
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

    // Sample live packed arrays to detect `float` arrays (e.g. `matmul` `$a[$i*$n+$k] * $b[...]`).
    let mut float_array_cvs: HashSet<u32> = HashSet::new();
    for &arr_cv in array_read_cvs.iter().chain(array_write_cvs.iter()) {
        let is_float_arr = match frame.slots.get(arr_cv as usize) {
            Some(Zval::Arr(arr)) => arr
                .query(&crate::array::Key::Int(0), |v| matches!(v, Zval::Double(_)))
                .unwrap_or(false),
            Some(Zval::Ref(r)) => r.0.val.try_borrow().ok().is_some_and(|v| {
                matches!(&*v, Zval::Arr(arr) if arr.query(&crate::array::Key::Int(0), |e| matches!(e, Zval::Double(_))).unwrap_or(false))
            }),
            _ => false,
        };
        if is_float_arr {
            float_array_cvs.insert(arr_cv);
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
    all_scalar_cvs.retain(|cv| !str_cvs.contains(cv));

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
    for &arr_cv in &array_read_cvs {
        let ptr_loc = fa.gpr();
        let len_loc = fa.gpr();
        packed_views.insert(arr_cv, (ptr_loc, len_loc, false));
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
                            && obj.slot_flags.borrow().get(info.slot as usize).copied() == Some(0)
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
    let tmp_stack_cap = (tmp_ids.len() as u32 + 32) * 8;
    let tmp_stack_base = fa.stack(tmp_stack_cap);
    let mut tmps = TmpAlloc::new(tmp_stack_base, tmp_stack_cap);

    // Collect all internal jump targets so branch fusion never skips a target label.
    let mut internal_targets: HashSet<usize> = HashSet::new();
    for check_ip in header_ip..=backedge_ip {
        let cop = &ops[check_ip];
        if matches!(
            cop.code,
            Opcode::Jmp
                | Opcode::JmpZ
                | Opcode::JmpNz
                | Opcode::JmpZEx
                | Opcode::JmpNzEx
                | Opcode::FeResetR
                | Opcode::FeFetchR
                | Opcode::FusedFeFetchAdd
        ) {
            let tgt = cop.jmp as usize;
            if tgt >= header_ip && tgt <= backedge_ip {
                internal_targets.insert(tgt);
            }
        }
    }

    let frame_size = fa.next_stack_off.next_multiple_of(16);
    if frame_size >= 4080 {
        return None;
    }

    // ---- Pass 3: Code Generation (AArch64) ----
    let mut a = Assembler::new();

    // Prologue: save FP/LR, X19..X28, D8..D15, and input arguments.
    a.sub_imm(Reg::SpZr, Reg::SpZr, frame_size as u16);
    a.stp(Reg::Fp, Reg::Lr, Reg::SpZr, 0);
    a.mov_sp(Reg::Fp, Reg::SpZr);
    a.stp(Reg::X19, Reg::X20, Reg::SpZr, 16);
    a.stp(Reg::X21, Reg::X22, Reg::SpZr, 32);
    a.stp(Reg::X23, Reg::X24, Reg::SpZr, 48);
    a.stp(Reg::X25, Reg::X26, Reg::SpZr, 64);
    a.stp(Reg::X27, Reg::X28, Reg::SpZr, 80);
    a.stp_d(FReg::D8, FReg::D9, Reg::SpZr, 96);
    a.stp_d(FReg::D10, FReg::D11, Reg::SpZr, 112);
    a.stp_d(FReg::D12, FReg::D13, Reg::SpZr, 128);
    a.stp_d(FReg::D14, FReg::D15, Reg::SpZr, 144);

    // Save arguments: X0=vm, X1=slots, X2=literals, X3=oa, X4=fi, X5=timeout.
    a.str(Reg::X0, Reg::SpZr, OFF_VM);
    a.mov(REG_SLOTS, Reg::X1);
    a.str(Reg::X2, Reg::SpZr, OFF_LITERALS);
    a.str(Reg::X3, Reg::SpZr, OFF_OA);
    a.str(Reg::X4, Reg::SpZr, OFF_FI);
    a.mov(REG_TIMEOUT, Reg::X5);

    let preheader_deopt = a.label();
    let epilogue = a.label();

    // Pre-header: resolve & guard all hoisted resources FIRST (uses C calls, clobbering X0..X17).
    for item in &hoisted {
        match item {
            Hoisted::PackedRead {
                arr_cv,
                ptr_loc,
                len_loc,
            } => {
                a.slot_addr(Reg::X0, REG_SLOTS, *arr_cv);
                a.call_abs(SCR_CALL, jit_packed_read_view as *const () as usize);
                a.cbz(Reg::X0, preheader_deopt);
                store_gpr(&mut a, *ptr_loc, Reg::X0);
                store_gpr(&mut a, *len_loc, Reg::X1);
            }
            Hoisted::PackedWrite {
                arr_cv,
                ptr_loc,
                len_loc,
            } => {
                a.slot_addr(Reg::X0, REG_SLOTS, *arr_cv);
                a.call_abs(SCR_CALL, jit_packed_write_view as *const () as usize);
                a.cbz(Reg::X0, preheader_deopt);
                store_gpr(&mut a, *ptr_loc, Reg::X0);
                store_gpr(&mut a, *len_loc, Reg::X1);
            }
            Hoisted::ArrayCount { arr_cv, count_loc } => {
                a.slot_addr(Reg::X0, REG_SLOTS, *arr_cv);
                a.call_abs(SCR_CALL, jit_array_count as *const () as usize);
                a.tbnz(Reg::X0, 63, preheader_deopt);
                store_gpr(&mut a, *count_loc, Reg::X0);
            }
            Hoisted::DeclaredProp {
                op_ip,
                write_mask,
                ptr_loc,
            } => {
                a.ldr(Reg::X0, Reg::SpZr, OFF_VM);
                a.ldr(Reg::X1, Reg::SpZr, OFF_FI);
                a.ldr(Reg::X2, Reg::SpZr, OFF_OA);
                a.mov_imm64(Reg::X3, *op_ip as u64);
                a.mov_imm64(Reg::X4, *write_mask as u64);
                a.call_abs(SCR_CALL, jit_resolve_declared_prop as *const () as usize);
                a.cbz(Reg::X0, preheader_deopt);
                store_gpr(&mut a, *ptr_loc, Reg::X0);
            }
            Hoisted::DynamicProp { op_ip, ptr_loc } => {
                a.ldr(Reg::X0, Reg::SpZr, OFF_VM);
                a.ldr(Reg::X1, Reg::SpZr, OFF_FI);
                a.ldr(Reg::X2, Reg::SpZr, OFF_OA);
                a.mov_imm64(Reg::X3, *op_ip as u64);
                a.call_abs(SCR_CALL, jit_resolve_dynamic_prop as *const () as usize);
                a.cbz(Reg::X0, preheader_deopt);
                store_gpr(&mut a, *ptr_loc, Reg::X0);
            }
            Hoisted::PropPackedWrite {
                begin_ip,
                ptr_loc,
                len_loc,
            } => {
                a.ldr(Reg::X0, Reg::SpZr, OFF_VM);
                a.ldr(Reg::X1, Reg::SpZr, OFF_FI);
                a.ldr(Reg::X2, Reg::SpZr, OFF_OA);
                a.mov_imm64(Reg::X3, *begin_ip as u64);
                a.call_abs(
                    SCR_CALL,
                    jit_resolve_prop_packed_write as *const () as usize,
                );
                a.cbz(Reg::X0, preheader_deopt);
                store_gpr(&mut a, *ptr_loc, Reg::X0);
                store_gpr(&mut a, *len_loc, Reg::X1);
            }
            Hoisted::StaticProp {
                op_ip,
                write_mask,
                ptr_loc,
            } => {
                a.ldr(Reg::X0, Reg::SpZr, OFF_VM);
                a.ldr(Reg::X1, Reg::SpZr, OFF_FI);
                a.ldr(Reg::X2, Reg::SpZr, OFF_OA);
                a.mov_imm64(Reg::X3, *op_ip as u64);
                a.mov_imm64(Reg::X4, *write_mask as u64);
                a.call_abs(SCR_CALL, jit_resolve_static_prop as *const () as usize);
                a.cbz(Reg::X0, preheader_deopt);
                store_gpr(&mut a, *ptr_loc, Reg::X0);
            }
            Hoisted::VerifyFn {
                call_ip,
                expected_func,
            } => {
                a.ldr(Reg::X0, Reg::SpZr, OFF_OA);
                a.mov_imm64(Reg::X1, *call_ip as u64);
                a.mov_imm64(Reg::X2, *expected_func as u64);
                a.call_abs(SCR_CALL, jit_verify_fn_cache as *const () as usize);
                a.cbz(Reg::X0, preheader_deopt);
            }
            Hoisted::VerifyMethod {
                recv_cv,
                is_this,
                expected_ce_id,
                prop_slots,
                ..
            } => {
                a.ldr(Reg::X0, Reg::SpZr, OFF_VM);
                a.ldr(Reg::X1, Reg::SpZr, OFF_FI);
                a.mov_imm64(Reg::X2, *recv_cv as u64);
                a.mov_imm64(Reg::X3, u64::from(*is_this));
                a.mov_imm64(Reg::X4, *expected_ce_id as u64);
                a.call_abs(SCR_CALL, jit_check_obj_class as *const () as usize);
                a.cbz(Reg::X0, preheader_deopt);
                if !prop_slots.is_empty() {
                    // Save obj_ptr across prop lookups using SCR3? No, X17 is caller-saved!
                    // Keep obj_ptr in first prop_loc temporarily if needed, or reload!
                    // Simply store obj_ptr at the first prop_loc, then resolve each in reverse
                    // or call jit_check_obj_class/store in a scratch slot. Even simpler:
                    // keep obj_ptr in the LAST prop_loc while resolving earlier ones, then resolve last!
                    let last_idx = prop_slots.len() - 1;
                    let obj_save_loc = prop_slots[last_idx].1;
                    store_gpr(&mut a, obj_save_loc, Reg::X0);
                    for &(slot_idx, dst_loc) in &prop_slots[..last_idx] {
                        load_gpr(&mut a, Reg::X0, obj_save_loc);
                        a.mov_imm64(Reg::X1, slot_idx as u64);
                        a.call_abs(SCR_CALL, jit_obj_prop_ptr as *const () as usize);
                        a.cbz(Reg::X0, preheader_deopt);
                        store_gpr(&mut a, dst_loc, Reg::X0);
                    }
                    let (last_slot, last_loc) = prop_slots[last_idx];
                    load_gpr(&mut a, Reg::X0, obj_save_loc);
                    a.mov_imm64(Reg::X1, last_slot as u64);
                    a.call_abs(SCR_CALL, jit_obj_prop_ptr as *const () as usize);
                    a.cbz(Reg::X0, preheader_deopt);
                    store_gpr(&mut a, last_loc, Reg::X0);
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
                a.ldr(Reg::X0, Reg::SpZr, OFF_VM);
                a.ldr(Reg::X1, Reg::SpZr, OFF_FI);
                a.mov_imm64(Reg::X2, *cv as u64);
                a.mov_imm64(Reg::X3, *expected_func as u64);
                a.mov_imm64(Reg::X4, caps_ptr as u64);
                a.mov_imm64(Reg::X5, caps_len as u64);
                a.call_abs(SCR_CALL, jit_verify_closure as *const () as usize);
                a.cbz(Reg::X0, preheader_deopt);
            }
            Hoisted::StandaloneForeach {
                iter_tmp,
                ptr_loc,
                len_loc,
                pos_loc,
            } => {
                a.ldr(Reg::X0, Reg::SpZr, OFF_VM);
                a.ldr(Reg::X1, Reg::SpZr, OFF_FI);
                a.mov_imm64(Reg::X2, *iter_tmp as u64);
                a.add_imm(Reg::X3, Reg::SpZr, fe_view_scratch as u16);
                a.call_abs(SCR_CALL, jit_foreach_enter as *const () as usize);
                a.cbz(Reg::X0, preheader_deopt);
                a.ldr(SCR0, Reg::SpZr, fe_view_scratch);
                store_gpr(&mut a, *ptr_loc, SCR0);
                a.ldr(SCR0, Reg::SpZr, fe_view_scratch + 8);
                store_gpr(&mut a, *len_loc, SCR0);
                a.ldr(SCR0, Reg::SpZr, fe_view_scratch + 16);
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
        let op = &ops[ip];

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
                let live = collect_live_tmps_for_op(op, &tmps.locs);
                let deopt = make_deopt(ip, active_nested_fe, live, &mut a);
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
                        let deopt = make_deopt(ip, active_nested_fe, Vec::new(), &mut a);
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
                let dst_loc = tmps.alloc(dst, res_ty);
                let live = collect_live_tmps_for_op(op, &tmps.locs);
                let deopt = make_deopt(ip, active_nested_fe, live, &mut a);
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
                let ty = operand_type(op.op1, literals, &cv_map, &tmps.locs)?;
                emit_truthy_test(&mut a, op.op1, ty, literals, &cv_map, &tmps.locs)?;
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
                let ty = operand_type(op.op1, literals, &cv_map, &tmps.locs)?;
                emit_truthy_test(&mut a, op.op1, ty, literals, &cv_map, &tmps.locs)?;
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
                let ty = operand_type(op.op1, literals, &cv_map, &tmps.locs)?;
                emit_truthy_test(&mut a, op.op1, ty, literals, &cv_map, &tmps.locs)?;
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
                let &(ptr_loc, len_loc, _) = packed_views.get(&arr_cv)?;
                if operand_type(op.op2, literals, &cv_map, &tmps.locs)? != ValType::Int {
                    return None;
                }
                let live = collect_live_tmps_for_op(op, &tmps.locs);
                let deopt = make_deopt(ip, active_nested_fe, live, &mut a);
                load_int_operand(&mut a, SCR0, op.op2, literals, &cv_map, &tmps.locs)?;
                load_gpr(&mut a, SCR1, len_loc);
                // Unsigned compare `idx >= len` catches both negative and out-of-bounds!
                a.cmp(SCR0, SCR1);
                a.b_cond(Cond::Hs, deopt);
                load_gpr(&mut a, SCR1, ptr_loc);
                a.add_lsl(SCR1, SCR1, SCR0, 4); // &ptr[idx]
                a.ldrb(SCR2, SCR1, 0);

                // Peek consumer to see if Bool or Int or Float is expected!
                let expect_bool = ip < backedge_ip
                    && matches!(
                        ops[ip + 1].code,
                        Opcode::JmpZ | Opcode::JmpNz | Opcode::Bool | Opcode::BoolNot
                    )
                    && ops[ip + 1].op1 == op.result;
                if expect_bool {
                    // Accept Bool directly (fast path for sieve `$a[$i]`) or Int.
                    a.cmp_w_imm(SCR2, abi.slot_tag_bool as u16);
                    a.b_cond(Cond::Ne, deopt);
                    a.ldrb(SCR0, SCR1, abi.slot_bool_byte_offset);
                    let dst_loc = tmps.alloc(dst, ValType::Bool);
                    store_gpr(&mut a, dst_loc, SCR0);
                } else if float_array_cvs.contains(&arr_cv) {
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
                let live = collect_live_tmps_for_pair(op, data_op, &tmps.locs);
                let deopt = make_deopt(ip, active_nested_fe, live, &mut a);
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
                let live = collect_live_tmps_for_pair(dim_op, data_op, &tmps.locs);
                let deopt = make_deopt(ip, active_nested_fe, live, &mut a);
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
                    let deopt = make_deopt(ip, active_nested_fe, Vec::new(), &mut a);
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
                    if prop_slot < 2 {
                        let heap_lbl = a.label();
                        let done_lbl = a.label();
                        a.ldrb(SCR2, SCR1, abi.zobj_props_tag_off);
                        a.cmp_w_imm(SCR2, 3);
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
                        a.cmp_w_imm(SCR2, 3);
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
                    let deopt = make_deopt(ip, active_nested_fe, Vec::new(), &mut a);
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
                let live = collect_live_tmps_for_op(data_op, &tmps.locs);
                let deopt = make_deopt(ip, active_nested_fe, live, &mut a);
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
                let live = collect_live_tmps_for_op(data_op, &tmps.locs);
                let deopt = make_deopt(ip, active_nested_fe, live, &mut a);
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
                let deopt = make_deopt(ip, active_nested_fe, Vec::new(), &mut a);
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
                let dst_loc = tmps.alloc(dst, ValType::Int);
                let deopt = make_deopt(ip, active_nested_fe, Vec::new(), &mut a);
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
                let deopt = make_deopt(ip, active_nested_fe, Vec::new(), &mut a);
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
                let mut live = Vec::new();
                for &arg in &call.arg_ops {
                    if let Operand::Tmp(t) = arg
                        && let Some(&(loc, ty)) = tmps.locs.get(&t)
                        && !live.iter().any(|&(id, _, _)| id == t)
                    {
                        live.push((t, loc, ty));
                    }
                }
                let deopt = make_deopt(ip, active_nested_fe, live, &mut a);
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
                        returns_float,
                        ..
                    } => {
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
                            *returns_float,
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
            _ => return None,
        }
    }

    // Fallthrough right past `backedge_ip` -> normal exit to `backedge_ip + 1`!
    let fallthrough_lbl = get_target_label(backedge_ip + 1, &mut a);
    a.b(fallthrough_lbl);

    // ---- Emit Normal External Exits ----
    let mut sorted_exits: Vec<(usize, Label)> = external_exits.into_iter().collect();
    sorted_exits.sort_unstable_by_key(|(target, _)| *target);
    for (target_ip, lbl) in sorted_exits {
        a.bind(lbl);
        emit_sync_written_cvs(&mut a, abi, &sorted_cvs);
        if let Some((iter_tmp, _, _, pos_loc)) = standalone_fe {
            a.ldr(Reg::X0, Reg::SpZr, OFF_VM);
            a.ldr(Reg::X1, Reg::SpZr, OFF_FI);
            a.mov_imm64(Reg::X2, iter_tmp as u64);
            load_gpr(&mut a, Reg::X3, pos_loc);
            if let Some((obj_cv, _)) = fe_obj_val_loc {
                a.mov_imm64(Reg::X4, obj_cv as u64);
                a.call_abs(SCR_CALL, jit_foreach_sync_obj as *const () as usize);
            } else {
                a.call_abs(SCR_CALL, jit_foreach_sync as *const () as usize);
            }
        }
        a.mov_imm64(Reg::X0, target_ip as u64);
        a.mov(Reg::X1, REG_TIMEOUT);
        a.b(epilogue);
    }

    // ---- Emit Deoptimization Side-Exits ----
    for site in deopt_sites {
        a.bind(site.label);
        emit_sync_written_cvs(&mut a, abi, &sorted_cvs);
        for &(tmp_slot, loc, ty) in &site.live_tmps {
            emit_store_zval_to_slot(&mut a, abi, tmp_slot, loc, ty);
        }
        if let Some((iter_tmp, _, _, pos_loc)) = standalone_fe {
            a.ldr(Reg::X0, Reg::SpZr, OFF_VM);
            a.ldr(Reg::X1, Reg::SpZr, OFF_FI);
            a.mov_imm64(Reg::X2, iter_tmp as u64);
            load_gpr(&mut a, Reg::X3, pos_loc);
            if let Some((obj_cv, _)) = fe_obj_val_loc {
                a.mov_imm64(Reg::X4, obj_cv as u64);
                a.call_abs(SCR_CALL, jit_foreach_sync_obj as *const () as usize);
            } else {
                a.call_abs(SCR_CALL, jit_foreach_sync as *const () as usize);
            }
        }
        if let Some((iter_tmp, arr_cv, pos_loc)) = site.nested_fe {
            a.ldr(Reg::X0, Reg::SpZr, OFF_VM);
            a.ldr(Reg::X1, Reg::SpZr, OFF_FI);
            a.mov_imm64(Reg::X2, iter_tmp as u64);
            a.mov_imm64(Reg::X3, arr_cv as u64);
            load_gpr(&mut a, Reg::X4, pos_loc);
            a.call_abs(SCR_CALL, jit_materialize_foreach_iter as *const () as usize);
        }
        a.mov_imm64(Reg::X0, site.exit_ip as u64);
        a.mov(Reg::X1, REG_TIMEOUT);
        a.b(epilogue);
    }

    // ---- Pre-header Deopt (zero slots modified!) ----
    a.bind(preheader_deopt);
    a.mov_imm64(Reg::X0, header_ip as u64);
    a.mov(Reg::X1, REG_TIMEOUT);

    // ---- Shared Epilogue ----
    a.bind(epilogue);
    a.ldp_d(FReg::D14, FReg::D15, Reg::SpZr, 144);
    a.ldp_d(FReg::D12, FReg::D13, Reg::SpZr, 128);
    a.ldp_d(FReg::D10, FReg::D11, Reg::SpZr, 112);
    a.ldp_d(FReg::D8, FReg::D9, Reg::SpZr, 96);
    a.ldp(Reg::X27, Reg::X28, Reg::SpZr, 80);
    a.ldp(Reg::X25, Reg::X26, Reg::SpZr, 64);
    a.ldp(Reg::X23, Reg::X24, Reg::SpZr, 48);
    a.ldp(Reg::X21, Reg::X22, Reg::SpZr, 32);
    a.ldp(Reg::X19, Reg::X20, Reg::SpZr, 16);
    a.ldp(Reg::Fp, Reg::Lr, Reg::SpZr, 0);
    a.add_imm(Reg::SpZr, Reg::SpZr, frame_size as u16);
    a.ret();

    if tmps.stack_next > tmps.stack_limit {
        return None;
    }
    let words = a.finish()?;
    let ptr = emit_code(&words)?;
    Some(unsafe { std::mem::transmute::<*const u8, LoopEntryFn>(ptr) })
}

// ---- Helper Analysis Functions ---------------------------------------------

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

fn collect_live_tmps_for_op(
    op: &Op,
    tmp_locs: &HashMap<u32, (Loc, ValType)>,
) -> Vec<(u32, Loc, ValType)> {
    let mut out = Vec::new();
    for operand in [op.op1, op.op2] {
        if let Operand::Tmp(t) = operand
            && let Some(&(loc, ty)) = tmp_locs.get(&t)
            && !out.iter().any(|&(id, _, _)| id == t)
        {
            out.push((t, loc, ty));
        }
    }
    out
}

fn collect_live_tmps_for_pair(
    a_op: &Op,
    b_op: &Op,
    tmp_locs: &HashMap<u32, (Loc, ValType)>,
) -> Vec<(u32, Loc, ValType)> {
    let mut out = collect_live_tmps_for_op(a_op, tmp_locs);
    for operand in [b_op.op1, b_op.op2] {
        if let Operand::Tmp(t) = operand
            && let Some(&(loc, ty)) = tmp_locs.get(&t)
            && !out.iter().any(|&(id, _, _)| id == t)
        {
            out.push((t, loc, ty));
        }
    }
    out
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
    let (captures, nested_calls, returns_float) =
        analyze_user_func_body(&func, None, arg_ops.len(), oa.strict_types, 0)?;
    Some(InlinedCall {
        do_fcall_ip: cur,
        result_op,
        arg_ops,
        kind: InlinedKind::UserFunc {
            func,
            this_props: HashMap::new(),
            captures,
            nested_calls,
            closure_cv: None,
            returns_float,
        },
    })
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
    let (captures, nested_calls, returns_float) =
        analyze_user_func_body(&func, None, arg_ops.len(), oa.strict_types, 0)?;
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
            returns_float,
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
    let (captures, nested_calls, returns_float) =
        analyze_user_func_body(&func, Some(cl_obj), arg_ops.len(), oa.strict_types, 0)?;
    if returns_float {
        // Outer loop expects int/float; keep outer inlined calls returning int for now.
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
            returns_float,
        },
    })
}

/// Analyzed captures, nested inlined calls, and float-return flag for an inlined user body.
type AnalyzedUserBody = (
    HashMap<u32, (usize, CapturedVal)>,
    HashMap<usize, InlinedCall>,
    bool,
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
    let mut returns_float = false;
    if let Some(rt) = &func.ret_type {
        if rt.mask & mask::LONG != 0 {
            returns_float = false;
        } else if rt.mask & mask::DOUBLE != 0 {
            returns_float = true;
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
            | Opcode::CopyTmp
            | Opcode::VerifyReturnType => {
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
                let (sub_caps, sub_nested, sub_ret_f) = analyze_user_func_body(
                    &sub_func,
                    None,
                    sub_args.len(),
                    oa.strict_types,
                    depth + 1,
                )?;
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
                            returns_float: sub_ret_f,
                        },
                    },
                );
                ip = cur + 1;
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
                let (sub_caps, sub_nested, sub_ret_f) = analyze_user_func_body(
                    &sub_func,
                    Some(&sub_cl),
                    sub_args.len(),
                    oa.strict_types,
                    depth + 1,
                )?;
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
                            returns_float: sub_ret_f,
                        },
                    },
                );
                ip = cur + 1;
            }
            Opcode::Return => {
                saw_return = true;
                break;
            }
            _ => return None,
        }
    }
    saw_return.then_some((captures, nested_calls, returns_float))
}

// ---- Low-level AArch64 Emission Helpers ------------------------------------

fn load_gpr(a: &mut Assembler, dst: Reg, loc: Loc) {
    match loc {
        Loc::Gpr(r) if r != dst => a.mov(dst, r),
        Loc::Gpr(_) => {}
        Loc::Stack(off) => a.ldr(dst, Reg::SpZr, off),
        Loc::Fpr(_) => unreachable!("GPR load from FPR"),
    }
}

fn store_gpr(a: &mut Assembler, loc: Loc, src: Reg) {
    match loc {
        Loc::Gpr(r) if r != src => a.mov(r, src),
        Loc::Gpr(_) => {}
        Loc::Stack(off) => a.str(src, Reg::SpZr, off),
        Loc::Fpr(_) => unreachable!("GPR store to FPR"),
    }
}

fn load_fpr(a: &mut Assembler, dst: FReg, loc: Loc) {
    match loc {
        Loc::Fpr(r) if r != dst => a.fmov_d(dst, r),
        Loc::Fpr(_) => {}
        Loc::Stack(off) => a.ldr_d(dst, Reg::SpZr, off),
        Loc::Gpr(_) => unreachable!("FPR load from GPR"),
    }
}

fn store_fpr(a: &mut Assembler, loc: Loc, src: FReg) {
    match loc {
        Loc::Fpr(r) if r != src => a.fmov_d(r, src),
        Loc::Fpr(_) => {}
        Loc::Stack(off) => a.str_d(src, Reg::SpZr, off),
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
                    a.mul(SCR2, SCR0, SCR1);
                    a.smulh(SCR3, SCR0, SCR1);
                    a.asr_imm(SCR0, SCR2, 63);
                    a.cmp(SCR3, SCR0);
                    a.b_cond(Cond::Ne, deopt);
                    a.mov(SCR0, SCR2);
                }
                Opcode::Mod => {
                    // Guard divisor == 0 or (MIN % -1).
                    a.cbz(SCR1, deopt);
                    a.cmn_one_check_min(SCR0, SCR1, deopt);
                    a.sdiv(SCR2, SCR0, SCR1);
                    a.msub(SCR0, SCR2, SCR1, SCR0);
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
            load_float_operand(a, FSCR0, op1, literals, cv_map, tmp_locs)?;
            load_float_operand(a, FSCR1, op2, literals, cv_map, tmp_locs)?;
            match code {
                Opcode::Add => a.fadd_d(FSCR0, FSCR0, FSCR1),
                Opcode::Sub => a.fsub_d(FSCR0, FSCR0, FSCR1),
                Opcode::Mul => a.fmul_d(FSCR0, FSCR0, FSCR1),
                Opcode::Div => {
                    // Division by 0.0 throws DivisionByZeroError in PHP 8!
                    a.fcmp_d_zero(FSCR1);
                    a.b_cond(Cond::Eq, deopt);
                    a.fdiv_d(FSCR0, FSCR0, FSCR1);
                }
                _ => return None,
            }
            store_fpr(a, dst_loc, FSCR0);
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
            a.cmp(Reg::SpZr, Reg::SpZr); // Eq true
            return Some(if code == Opcode::IsIdentical {
                Cond::Ne
            } else {
                Cond::Eq
            });
        }
        load_float_operand(a, FSCR0, op1, literals, cv_map, tmp_locs)?;
        load_float_operand(a, FSCR1, op2, literals, cv_map, tmp_locs)?;
        a.fcmp_d(FSCR0, FSCR1);
        // For AArch64 FCMP: Mi = less than, Ls = less than or equal, Eq = equal, Ne = not equal/NaN.
        return Some(match code {
            Opcode::IsSmaller => Cond::Mi,
            Opcode::IsSmallerOrEqual => Cond::Ls,
            Opcode::IsIdentical | Opcode::IsEqual => Cond::Eq,
            Opcode::IsNotIdentical | Opcode::IsNotEqual => Cond::Ne,
            _ => return None,
        });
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
            a.fcmp_d_zero(FSCR0);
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
    a.lsrv_w(SCR3, SCR3, SCR2);
    a.tbz(SCR3, 0, deopt);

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
    returns_float: bool,
    deopt: Label,
    caller_literals: &[Zval],
    caller_cvs: &HashMap<u32, CvInfo>,
    tmps: &mut TmpAlloc,
    depth: u8,
) -> Option<()> {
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
                        // Guard finite & within exact i64 range `[-2^63, 2^63)`:
                        // NaN sets C=1,V=1 so `Lt` (N!=V) or `Hs` (C=1) deopts!
                        a.fmov_imm(FSCR1, SCR0, -9223372036854775808.0_f64);
                        a.fcmp_d(FSCR0, FSCR1);
                        a.b_cond(Cond::Lt, deopt);
                        a.fmov_imm(FSCR1, SCR0, 9223372036854775808.0_f64);
                        a.fcmp_d(FSCR0, FSCR1);
                        a.b_cond(Cond::Hs, deopt);
                        a.fcvtzs_x_d(SCR0, FSCR0);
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
                    returns_float: sub_ret_f,
                    ..
                } = sub.kind
                else {
                    return None;
                };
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
                    sub_ret_f,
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

trait AssemblerExt {
    fn cmn_one_check_min(&mut self, dividend: Reg, divisor: Reg, deopt: Label);
}

impl AssemblerExt for Assembler {
    fn cmn_one_check_min(&mut self, dividend: Reg, divisor: Reg, deopt: Label) {
        // Deopt if divisor == -1 and dividend == i64::MIN.
        let ok = self.label();
        self.adds_imm(SCR2, divisor, 1);
        self.b_cond(Cond::Ne, ok);
        self.mov_imm64(SCR2, i64::MIN as u64);
        self.cmp(dividend, SCR2);
        self.b_cond(Cond::Eq, deopt);
        self.bind(ok);
    }
}
