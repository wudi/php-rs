//! Cranelift Tier-11 Hybrid JIT (`ValTy::Any` boxed `Zval` slots + inline
//! native fast paths + direct C-ABI VM callouts).
//!
//! Compiles arbitrary non-generator PHP `OpArray`s that fall outside the
//! specialized unboxed Tier-1..10 JIT (mixed types, `null`, polymorphic OOP,
//! associative `foreach`, `preg_match`, `InitArray`, `New`, arbitrary calls).
//!
//! Operates directly on the live `Frame::slots` (`*mut Zval`, 16-byte
//! `#[repr(C, u8)]` layout: `u8` tag at `+0`, 8-byte payload at `+8`):
//! - Zero entry/exit marshaling and zero deoptimization frame reconstruction.
//! - Multi-entry `br_table` prologue allows O(1) native resume after `DoFcall`,
//!   `Catch`, `FastRet`, or OSR loop back-edge handoff.
//! - 100% VM-independent machine code (depends only on `OpArray` bytecode
//!   fingerprint `oa_fp`), shared across all worker threads via `PROCESS_JIT`.

use std::sync::OnceLock;

use cranelift_codegen::Context;
use cranelift_codegen::ir::condcodes::{FloatCC, IntCC};
use cranelift_codegen::ir::{
    AbiParam, Block, FuncRef, InstBuilder, JumpTableData, MemFlagsData, Type, Value, types,
};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext, Variable};
use cranelift_jit::{JITBuilder, JITModule};
use cranelift_module::{Linkage, Module};

use crate::opcode::{FastPropSlot, Op, OpArray, Opcode, Operand};
use crate::types::mask;
use crate::vm::Vm;
use crate::zval::{Zval, ztag};

use super::SharedCodeOwner;

/// Runtime-probed byte offsets for zero-UB native Cranelift IR loads/stores
/// into `Rc`, `Vec`, `RefCell`, `ZObject`, `ClassEntry`, `ZArray`, and `Bucket`.
#[derive(Clone, Copy, Debug)]
struct LayoutOffsets {
    rc_val_off: i32,
    vec_u8_ptr_off: i32,
    vec_u8_len_off: i32,
    vec_zval_ptr_off: i32,
    vec_bucket_ptr_off: i32,
    vec_bucket_len_off: i32,
    obj_ce_off: i32,
    obj_flags_off: i32,
    obj_props_borrow_off: i32,
    obj_props_vec_off: i32,
    ce_id_off: i32,
    arr_data_off: i32,
    arr_n_live_off: i32,
    arr_packed_off: i32,
    bucket_size: i32,
    bucket_val_off: i32,
}

fn vec_ptr_len_offsets<T>(v: &Vec<T>) -> (i32, i32) {
    assert_eq!(
        std::mem::size_of::<Vec<T>>(),
        3 * std::mem::size_of::<usize>()
    );
    let words: [usize; 3] = unsafe { std::mem::transmute_copy(v) };
    let ptr_val = v.as_ptr() as usize;
    let len_val = v.len();
    let cap_val = v.capacity();
    assert!(len_val != cap_val && ptr_val != len_val && ptr_val != cap_val);
    let ptr_idx = words.iter().position(|&w| w == ptr_val).unwrap();
    let len_idx = words.iter().position(|&w| w == len_val).unwrap();
    (
        (ptr_idx * std::mem::size_of::<usize>()) as i32,
        (len_idx * std::mem::size_of::<usize>()) as i32,
    )
}

fn layout_offsets() -> &'static LayoutOffsets {
    static OFFSETS: OnceLock<LayoutOffsets> = OnceLock::new();
    OFFSETS.get_or_init(|| {
        let _pause = crate::mem::pause();
        // Probe `Rc<T>` inner value offset on an 8-byte-aligned type (matching ZArray/ZObject/ClassEntry).
        let rc_arr = std::rc::Rc::new(crate::array::ZArray::new());
        let raw_rc: usize = unsafe { std::mem::transmute_copy(&rc_arr) };
        let val_ptr = std::rc::Rc::as_ptr(&rc_arr) as usize;
        let rc_val_off = (val_ptr - raw_rc) as i32;

        // Probe `Vec<u8>` ptr/len offsets.
        let mut v_u8 = Vec::<u8>::with_capacity(17);
        v_u8.extend_from_slice(&[1, 2, 3, 4, 5]);
        let (vec_u8_ptr_off, vec_u8_len_off) = vec_ptr_len_offsets(&v_u8);

        // Probe `Vec<Zval>` ptr offset.
        let mut v_zv = Vec::<Zval>::with_capacity(17);
        for _ in 0..5 {
            v_zv.push(Zval::Null);
        }
        let (vec_zval_ptr_off, _) = vec_ptr_len_offsets(&v_zv);

        // Probe `Vec<Bucket>` ptr/len offsets.
        let mut v_bk = Vec::<crate::array::Bucket>::with_capacity(17);
        for i in 0..5 {
            v_bk.push(crate::array::Bucket {
                key: crate::array::Key::Int(i),
                val: Zval::Null,
            });
        }
        let (vec_bucket_ptr_off, vec_bucket_len_off) = vec_ptr_len_offsets(&v_bk);

        // Probe `RefCell<Vec<Zval>>` borrow word and inner `Vec<Zval>` offsets.
        let rc_cell = std::cell::RefCell::new(Vec::<Zval>::with_capacity(17));
        let base = &rc_cell as *const _ as usize;
        let inner_ptr = rc_cell.as_ptr() as usize;
        let rc_vec_off = (inner_ptr - base) as i32;
        assert_eq!(
            std::mem::size_of::<std::cell::RefCell<Vec<Zval>>>(),
            4 * std::mem::size_of::<usize>()
        );
        let mut before = [0usize; 4];
        let mut during = [0usize; 4];
        unsafe {
            std::ptr::copy_nonoverlapping(base as *const usize, before.as_mut_ptr(), 4);
            let _g = rc_cell.borrow();
            std::ptr::copy_nonoverlapping(base as *const usize, during.as_mut_ptr(), 4);
        }
        let borrow_idx = (0..4)
            .find(|&i| before[i] == 0 && during[i] == 1)
            .expect("RefCell<Vec<Zval>> borrow word");
        let rc_borrow_off = (borrow_idx * std::mem::size_of::<usize>()) as i32;

        let obj_props_base = std::mem::offset_of!(crate::object::ZObject, props) as i32;
        LayoutOffsets {
            rc_val_off,
            vec_u8_ptr_off,
            vec_u8_len_off,
            vec_zval_ptr_off,
            vec_bucket_ptr_off,
            vec_bucket_len_off,
            obj_ce_off: std::mem::offset_of!(crate::object::ZObject, ce) as i32,
            obj_flags_off: std::mem::offset_of!(crate::object::ZObject, flags) as i32,
            obj_props_borrow_off: obj_props_base + rc_borrow_off,
            obj_props_vec_off: obj_props_base + rc_vec_off,
            ce_id_off: std::mem::offset_of!(crate::class::ClassEntry, id) as i32,
            arr_data_off: std::mem::offset_of!(crate::array::ZArray, data) as i32,
            arr_n_live_off: std::mem::offset_of!(crate::array::ZArray, n_live) as i32,
            arr_packed_off: std::mem::offset_of!(crate::array::ZArray, packed) as i32,
            bucket_size: std::mem::size_of::<crate::array::Bucket>() as i32,
            bucket_val_off: std::mem::offset_of!(crate::array::Bucket, val) as i32,
        }
    })
}

/// Minimum and maximum opcode lengths eligible for Tier-11 Hybrid compilation.
pub const HYBRID_MIN_OPS: usize = 6;
pub const HYBRID_MAX_OPS: usize = 256;

/// Call count before a loop-free `OpArray` compiles in Tier-11 Hybrid mode.
/// Kept high enough that short CLI runs avoid compile latency on lukewarm
/// loop-free methods while hot CLI paths and long-lived servers compile once
/// into `PROCESS_JIT`.
pub const HYBRID_JIT_THRESHOLD: u32 = 1024;
/// Call count before a loop-bearing `OpArray` compiles on function entry in
/// Tier-11 Hybrid mode (hot single-call loops still compile on backedge at
/// `LOOP_JIT_THRESHOLD = 32` via `try_jit_loop -> try_jit_hybrid`).
pub const HYBRID_LOOP_FUNC_THRESHOLD: u32 = 128;

/// Classify a foldable `InitFcallByName` / `InitNsFcallByName` + `Send*` + `DoFcall`
/// intrinsic call sequence, returning `(kind, n_args)` if eligible for native lowering.
#[derive(Clone, Copy, PartialEq, Eq)]
enum HybridIntrinsic {
    Strlen,
    Ord,
    Strpos,
    Strspn,
    Strcspn,
    Substr,
}

fn match_hybrid_intrinsic(
    oa: &OpArray,
    ip: usize,
    jump_targets: Option<&[bool]>,
) -> Option<(HybridIntrinsic, usize, bool)> {
    let op = oa.ops.get(ip)?;
    let (is_ns, name_op) = match op.code {
        Opcode::InitFcallByName => (false, op.op2),
        Opcode::InitNsFcallByName => (true, op.op1),
        _ => return None,
    };
    let Operand::Const(name_lit) = name_op else {
        return None;
    };
    let Some(Zval::Str(fname)) = oa.literals.get(name_lit as usize) else {
        return None;
    };
    let nb = fname.as_bytes();
    let kind = if nb.eq_ignore_ascii_case(b"strlen") {
        HybridIntrinsic::Strlen
    } else if nb.eq_ignore_ascii_case(b"ord") {
        HybridIntrinsic::Ord
    } else if nb.eq_ignore_ascii_case(b"strpos") {
        HybridIntrinsic::Strpos
    } else if nb.eq_ignore_ascii_case(b"strspn") {
        HybridIntrinsic::Strspn
    } else if nb.eq_ignore_ascii_case(b"strcspn") {
        HybridIntrinsic::Strcspn
    } else if nb.eq_ignore_ascii_case(b"substr") {
        HybridIntrinsic::Substr
    } else {
        return None;
    };
    let (min_args, max_args) = match kind {
        HybridIntrinsic::Strlen | HybridIntrinsic::Ord => (1, 1),
        HybridIntrinsic::Strpos | HybridIntrinsic::Substr => (2, 3),
        HybridIntrinsic::Strspn | HybridIntrinsic::Strcspn => (2, 4),
    };
    let mut n_args = 0usize;
    while n_args < max_args {
        let send_ip = ip + 1 + n_args;
        let Some(send_op) = oa.ops.get(send_ip) else {
            return None;
        };
        if let Some(jt) = jump_targets
            && jt[send_ip]
        {
            return None;
        }
        if matches!(send_op.code, Opcode::SendVal | Opcode::SendVarEx)
            && send_op.op2 == Operand::Unused
            && (send_op.ext & crate::compile::expr::SEND_ARGS) as usize == n_args + 1
            && matches!(
                send_op.op1,
                Operand::Const(_) | Operand::Cv(_) | Operand::Tmp(_)
            )
        {
            n_args += 1;
        } else {
            break;
        }
    }
    if n_args < min_args {
        return None;
    }
    let call_ip = ip + 1 + n_args;
    if let Some(jt) = jump_targets
        && jt.get(call_ip).copied().unwrap_or(true)
    {
        return None;
    }
    let call_op = oa.ops.get(call_ip)?;
    if call_op.code != Opcode::DoFcall
        || !matches!(call_op.result, Operand::Cv(_) | Operand::Tmp(_))
    {
        return None;
    }
    Some((kind, n_args, is_ns))
}

/// Profitability heuristic: only compile an `OpArray` in Tier-11 Hybrid mode
/// when a majority of its active opcodes lower to native inline IR rather than
/// C-ABI glue callouts (otherwise callout overhead + Cranelift compile time
/// exceeds VM dispatch).
pub fn is_hybrid_profitable(oa: &OpArray, has_loop: bool) -> bool {
    let n = oa.ops.len();
    if oa.is_generator || n < HYBRID_MIN_OPS || n > HYBRID_MAX_OPS {
        return false;
    }
    let mut inline_ops = 0usize;
    let mut active_ops = 0usize;
    let mut ip = 0usize;
    while ip < n {
        let code = oa.ops[ip].code;
        if matches!(code, Opcode::Nop | Opcode::OpData) {
            ip += 1;
            continue;
        }
        if let Some((_, n_args, _)) = match_hybrid_intrinsic(oa, ip, None) {
            let span = n_args + 2;
            inline_ops += span;
            active_ops += span;
            ip += span;
            continue;
        }
        active_ops += 1;
        use Opcode::*;
        if matches!(
            code,
            Jmp | JmpZ
                | JmpNz
                | JmpZEx
                | JmpNzEx
                | JmpNull
                | Bool
                | BoolNot
                | Free
                | CopyTmp
                | Assign
                | AssignOp
                | AssignObj
                | AssignObjOp
                | FetchObjR
                | FetchObjIs
                | FetchDimR
                | FetchDimIs
                | FetchDimFuncArg
                | IssetIsEmptyPropObj
                | IssetIsEmptyDimObj
                | QmAssign
                | Coalesce
                | PreInc
                | PreDec
                | PostInc
                | PostDec
                | PreIncObj
                | PreDecObj
                | PostIncObj
                | PostDecObj
                | Count
                | Add
                | Sub
                | Mul
                | Mod
                | BwAnd
                | BwOr
                | BwXor
                | IsIdentical
                | IsNotIdentical
                | IsEqual
                | IsNotEqual
                | IsSmaller
                | IsSmallerOrEqual
                | Spaceship
                | Case
                | CaseStrict
                | IssetIsEmptyCv
                | TypeCheck
        ) {
            inline_ops += 1;
        }
        ip += 1;
    }
    let min_pct = if has_loop { 45 } else { 60 };
    inline_ops >= 6 && active_ops > 0 && inline_ops * 100 >= active_ops * min_pct
}

/// Status returned by hybrid C-ABI callout helpers.
const HYB_CONTINUE: u32 = 0;
const HYB_EXIT: u32 = 1;
const HYB_JUMP: u32 = 2;

/// Native entry signature for a Tier-11 Hybrid compiled `OpArray` (8 register args on ARM64):
/// `(vm, fi, slots_ptr, lits_ptr, oa_ptr, fast_props_ptr, this_obj_ptr, entry_and_scope) -> u32`.
/// `entry_and_scope` packs `(frame_scope_id as u64) << 32 | (entry_ip as u64)`.
pub type HybridEntryFn = unsafe extern "C" fn(
    *mut Vm,
    usize,
    *mut Zval,
    *const Zval,
    *const OpArray,
    *const FastPropSlot,
    *const crate::object::ZObject,
    u64,
) -> u32;

/// Compiled Tier-11 Hybrid artifact (100% VM-independent and `PROCESS_JIT`-shareable).
#[derive(Clone)]
pub struct CompiledHybrid {
    pub entry_fn: HybridEntryFn,
    /// `PROCESS_JIT` generation ID (`0` when owned by a request-local `JitRuntime`).
    pub(crate) gen_id: u64,
    pub(crate) _code_owner: Option<SharedCodeOwner>,
}

/// Register all Tier-11 Hybrid C-ABI helper symbols on a `JITBuilder`.
pub fn register_symbols(builder: &mut JITBuilder) {
    builder.symbol("phprs_hyb_exec_op", phprs_hyb_exec_op as *const u8);
    builder.symbol("phprs_hyb_send_val", phprs_hyb_send_val as *const u8);
    builder.symbol("phprs_hyb_do_fcall", phprs_hyb_do_fcall as *const u8);
    builder.symbol("phprs_hyb_init_fcall", phprs_hyb_init_fcall as *const u8);
    builder.symbol("phprs_hyb_init_method", phprs_hyb_init_method as *const u8);
    builder.symbol(
        "phprs_hyb_init_static_method",
        phprs_hyb_init_static_method as *const u8,
    );
    builder.symbol("phprs_hyb_fetch_obj", phprs_hyb_fetch_obj as *const u8);
    builder.symbol("phprs_hyb_assign_obj", phprs_hyb_assign_obj as *const u8);
    builder.symbol("phprs_hyb_fetch_dim", phprs_hyb_fetch_dim as *const u8);
    builder.symbol("phprs_hyb_isset_dim", phprs_hyb_isset_dim as *const u8);
    builder.symbol("phprs_hyb_isset_prop", phprs_hyb_isset_prop as *const u8);
    builder.symbol("phprs_hyb_fetch_const", phprs_hyb_fetch_const as *const u8);
    builder.symbol(
        "phprs_hyb_fetch_class_const",
        phprs_hyb_fetch_class_const as *const u8,
    );
    builder.symbol(
        "phprs_hyb_init_add_array",
        phprs_hyb_init_add_array as *const u8,
    );
    builder.symbol("phprs_hyb_count", phprs_hyb_count as *const u8);
    builder.symbol("phprs_hyb_concat", phprs_hyb_concat as *const u8);
    builder.symbol("phprs_hyb_fe_fetch", phprs_hyb_fe_fetch as *const u8);
    builder.symbol(
        "phprs_hyb_copy_rc_slot",
        phprs_hyb_copy_rc_slot as *const u8,
    );
    builder.symbol("phprs_hyb_recv", phprs_hyb_recv as *const u8);
    builder.symbol("phprs_hyb_return", phprs_hyb_return as *const u8);
    builder.symbol("phprs_hyb_verify_ret", phprs_hyb_verify_ret as *const u8);
    builder.symbol(
        "phprs_hyb_free_str_slot",
        phprs_hyb_free_str_slot as *const u8,
    );
    builder.symbol(
        "phprs_hyb_free_str_ptr",
        phprs_hyb_free_str_ptr as *const u8,
    );
    builder.symbol(
        "phprs_hyb_make_byte_str",
        phprs_hyb_make_byte_str as *const u8,
    );
    builder.symbol("phprs_hyb_strpos", phprs_hyb_strpos as *const u8);
    builder.symbol("phprs_hyb_strspn", phprs_hyb_strspn as *const u8);
    builder.symbol("phprs_hyb_substr", phprs_hyb_substr as *const u8);
    builder.symbol("phprs_hyb_free_slot", phprs_hyb_free_slot as *const u8);
    builder.symbol(
        "phprs_hyb_poll_backedge",
        phprs_hyb_poll_backedge as *const u8,
    );
    builder.symbol("phprs_hyb_get_ip", phprs_hyb_get_ip as *const u8);
}

// ---- C-ABI VM Callout Helpers ------------------------------------------------------------------

/// Shared post-dispatch safepoint check matching `Vm::run_ops` semantics exactly.
#[inline(always)]
unsafe fn post_op_check(vm: &mut Vm, fi: usize, oa: &OpArray, op: &Op, ip: usize) -> u32 {
    if vm.frames.len() != fi + 1 {
        return HYB_EXIT;
    }
    let pending = unsafe { (*vm.pending_cell).get() };
    if pending != 0 && pending & crate::mem::PENDING_DTORS != 0 {
        vm.run_dtors();
        if vm.exception.is_some() || vm.exiting || vm.bailout || vm.frames.len() != fi + 1 {
            return HYB_EXIT;
        }
    }
    if vm.exception.is_some() {
        if op.code == Opcode::Catch && op.ext & 1 == 0 {
            return HYB_CONTINUE;
        }
        return HYB_EXIT;
    }
    if vm.exiting || vm.bailout {
        return HYB_EXIT;
    }
    if crate::builtins::pcntl::interrupt_pending() {
        crate::builtins::pcntl::dispatch_interrupt(vm);
        if vm.exception.is_some() || vm.exiting || vm.bailout || vm.frames.len() != fi + 1 {
            return HYB_EXIT;
        }
    }
    if unsafe { (*vm.pending_cell).get() } & crate::mem::PENDING_OVERFLOW != 0 {
        vm.memory_overflow();
        let before = if matches!(
            op.code,
            Opcode::AssignDim
                | Opcode::AssignDimOp
                | Opcode::Clone
                | Opcode::DoFcall
                | Opcode::New
                | Opcode::AssignOp
        ) {
            (oa.filename.clone(), op.line)
        } else {
            let line = oa
                .ops
                .get(ip.saturating_sub(1))
                .map_or(oa.line_start, |previous| previous.line);
            (oa.filename.clone(), line)
        };
        vm.queue_delayed_oom_at(before);
    }
    let next_seq = ip as u32 + 1;
    let cur_ip = vm.frames[fi].ip;
    if vm.delayed_oom.is_some()
        && (cur_ip != next_seq || matches!(op.code, Opcode::Jmp | Opcode::FastCall))
    {
        vm.handle_delayed_oom();
        return HYB_EXIT;
    }
    if cur_ip != next_seq {
        HYB_JUMP
    } else {
        HYB_CONTINUE
    }
}

/// Universal C-ABI callout executing any single PHP opcode with full `run_ops` semantics.
pub unsafe extern "C" fn phprs_hyb_exec_op(
    vm_ptr: *mut Vm,
    fi: usize,
    oa_ptr: *const OpArray,
    ip: u32,
) -> u32 {
    let vm = unsafe { &mut *vm_ptr };
    let oa = unsafe { &*oa_ptr };
    let ip_u = ip as usize;
    let op = unsafe { oa.ops.get_unchecked(ip_u) };
    vm.frames[fi].ip = ip + 1;
    vm.dispatch(fi, op, ip_u);
    unsafe { post_op_check(vm, fi, oa, op, ip_u) }
}

/// Specialized C-ABI callout for `SendVal` / `SendVarEx` (bypasses `Vm::dispatch`).
pub unsafe extern "C" fn phprs_hyb_send_val(
    vm_ptr: *mut Vm,
    fi: usize,
    oa_ptr: *const OpArray,
    ip: u32,
) -> u32 {
    let vm = unsafe { &mut *vm_ptr };
    let oa = unsafe { &*oa_ptr };
    let ip_u = ip as usize;
    let op = unsafe { oa.ops.get_unchecked(ip_u) };
    vm.frames[fi].ip = ip + 1;
    if !vm.try_send_value(fi, op) {
        vm.op_send(fi, op);
    }
    if vm.exception.is_none()
        && !vm.exiting
        && !vm.bailout
        && vm.frames.len() == fi + 1
        && unsafe { (*vm.pending_cell).get() } == 0
        && !crate::builtins::pcntl::interrupt_pending()
    {
        return HYB_CONTINUE;
    }
    unsafe { post_op_check(vm, fi, oa, op, ip_u) }
}

/// Specialized C-ABI callout for `DoFcall` (bypasses `Vm::dispatch` and fast-returns on
/// clean builtin/frameless calls without running full `post_op_check`).
pub unsafe extern "C" fn phprs_hyb_do_fcall(
    vm_ptr: *mut Vm,
    fi: usize,
    oa_ptr: *const OpArray,
    ip: u32,
) -> u32 {
    let vm = unsafe { &mut *vm_ptr };
    let oa = unsafe { &*oa_ptr };
    let ip_u = ip as usize;
    let op = unsafe { oa.ops.get_unchecked(ip_u) };
    vm.frames[fi].ip = ip + 1;
    vm.op_do_fcall(fi, op);
    if vm.frames.len() != fi + 1 {
        return HYB_EXIT;
    }
    if vm.exception.is_none()
        && !vm.exiting
        && !vm.bailout
        && vm.delayed_oom.is_none()
        && unsafe { (*vm.pending_cell).get() } == 0
        && !crate::builtins::pcntl::interrupt_pending()
        && vm.frames[fi].ip == ip + 1
    {
        return HYB_CONTINUE;
    }
    unsafe { post_op_check(vm, fi, oa, op, ip_u) }
}

/// Specialized C-ABI callout for `InitFcallByName` / `InitNsFcallByName`
/// with direct `OpCache::Func` hit (zero `Vm::dispatch`, zero `post_op_check`).
pub unsafe extern "C" fn phprs_hyb_init_fcall(
    vm_ptr: *mut Vm,
    fi: usize,
    oa_ptr: *const OpArray,
    ip: u32,
) -> u32 {
    let vm = unsafe { &mut *vm_ptr };
    let oa = unsafe { &*oa_ptr };
    let ip_u = ip as usize;
    if let Some(f) = oa.cached_function(ip_u) {
        let call = vm.new_call(f);
        vm.frames[fi].calls.push(call);
        return HYB_CONTINUE;
    }
    let op = unsafe { oa.ops.get_unchecked(ip_u) };
    vm.frames[fi].ip = ip + 1;
    vm.op_init_fcall(fi, op);
    unsafe { post_op_check(vm, fi, oa, op, ip_u) }
}

/// Specialized C-ABI callout for `InitMethodCall` with direct `OpCache::Method` hit
/// on `$this->m()` or `$obj->m()` (zero `Vm::dispatch`, zero `post_op_check`).
pub unsafe extern "C" fn phprs_hyb_init_method(
    vm_ptr: *mut Vm,
    fi: usize,
    oa_ptr: *const OpArray,
    ip: u32,
) -> u32 {
    let vm = unsafe { &mut *vm_ptr };
    let oa = unsafe { &*oa_ptr };
    let ip_u = ip as usize;
    let op = unsafe { oa.ops.get_unchecked(ip_u) };
    if matches!(op.op2, Operand::Const(_)) {
        let cached_hit = {
            let frame = &vm.frames[fi];
            let obj_ref = match op.op1 {
                Operand::Unused => frame.this.as_ref(),
                Operand::Cv(ci) => match unsafe { frame.slots.get_unchecked(ci as usize) } {
                    Zval::Obj(o) => Some(o),
                    _ => None,
                },
                _ => None,
            };
            if let Some(o) = obj_ref {
                let scope_id = frame.scope.as_ref().map(|s| s.id);
                match &*oa.op_cache[ip_u].borrow() {
                    crate::opcode::OpCache::Method {
                        ce_id,
                        scope_id: cached_scope,
                        func,
                        wants_this,
                    } if o.ce().id == *ce_id && *cached_scope == scope_id => Some((
                        func.clone(),
                        if *wants_this { Some(o.clone()) } else { None },
                        o.ce().clone(),
                    )),
                    _ => None,
                }
            } else {
                None
            }
        };
        if let Some((func, this, ce)) = cached_hit {
            let mut c = vm.new_call(func);
            c.this = this;
            c.called_scope = Some(ce);
            vm.frames[fi].calls.push(c);
            return HYB_CONTINUE;
        }
    }
    vm.frames[fi].ip = ip + 1;
    vm.op_init_method_call(fi, op);
    unsafe { post_op_check(vm, fi, oa, op, ip_u) }
}

/// Specialized C-ABI callout for `InitStaticMethodCall` with direct `OpCache::StaticMethod` hit.
pub unsafe extern "C" fn phprs_hyb_init_static_method(
    vm_ptr: *mut Vm,
    fi: usize,
    oa_ptr: *const OpArray,
    ip: u32,
) -> u32 {
    let vm = unsafe { &mut *vm_ptr };
    let oa = unsafe { &*oa_ptr };
    let ip_u = ip as usize;
    let op = unsafe { oa.ops.get_unchecked(ip_u) };
    if op.ext & crate::opcode::PARENT_HOOK == 0
        && matches!(op.op1, Operand::Const(_) | Operand::Unused)
        && matches!(op.op2, Operand::Const(_))
    {
        let kind = op.ext & 0xff;
        let hit = {
            let frame = &vm.frames[fi];
            let expected_ce_id = match op.op1 {
                Operand::Const(_) => None,
                Operand::Unused => match kind {
                    crate::opcode::fetch_class::SELF => frame.scope.as_ref().map(|s| s.id),
                    crate::opcode::fetch_class::PARENT => frame
                        .scope
                        .as_ref()
                        .and_then(|s| s.parent.as_ref())
                        .map(|p| p.id),
                    _ => frame.called_scope.as_ref().map(|s| s.id),
                },
                _ => None,
            };
            let scope_id = frame.scope.as_ref().map(|s| s.id);
            match &*oa.op_cache[ip_u].borrow() {
                crate::opcode::OpCache::StaticMethod {
                    ce_id,
                    scope_id: cached_scope,
                    ce,
                    func,
                } if *cached_scope == scope_id && expected_ce_id.is_none_or(|id| id == *ce_id) => {
                    Some((ce.clone(), func.clone()))
                }
                _ => None,
            }
        };
        if let Some((ce, func)) = hit {
            if func.is_static() {
                let mut c = vm.new_call(func);
                if matches!(op.op1, Operand::Unused) && kind != crate::opcode::fetch_class::STATIC {
                    if let Some(cs) = vm.frames[fi].called_scope.clone() {
                        if cs.instance_of(&ce) {
                            c.called_scope = Some(cs);
                        } else {
                            c.called_scope = Some(ce);
                        }
                    } else {
                        c.called_scope = Some(ce);
                    }
                } else {
                    c.called_scope = Some(ce);
                }
                vm.frames[fi].calls.push(c);
                return HYB_CONTINUE;
            } else if let Some(t) = vm.frames[fi].this.clone()
                && t.ce().instance_of(&ce)
            {
                let mut c = vm.new_call(func);
                c.called_scope = Some(t.ce().clone());
                c.this = Some(t);
                vm.frames[fi].calls.push(c);
                return HYB_CONTINUE;
            }
        }
    }
    vm.frames[fi].ip = ip + 1;
    vm.op_init_static_method_call(fi, op);
    unsafe { post_op_check(vm, fi, oa, op, ip_u) }
}

/// Specialized C-ABI callout for plain `AssignObj` (`$this->p = $v` / `$o->p = $v`)
/// with direct `OpCache::Prop` hit.
pub unsafe extern "C" fn phprs_hyb_assign_obj(
    vm_ptr: *mut Vm,
    fi: usize,
    oa_ptr: *const OpArray,
    ip: u32,
) -> u32 {
    let vm = unsafe { &mut *vm_ptr };
    let oa = unsafe { &*oa_ptr };
    let ip_u = ip as usize;
    let op = unsafe { oa.ops.get_unchecked(ip_u) };
    if op.ext == 0 && matches!(op.op2, Operand::Const(_)) {
        let data = unsafe { oa.ops.get_unchecked(ip_u + 1).op1 };
        // Verify OpCache::Prop + target object + value type by borrow BEFORE cloning/moving
        // so a cache miss never clones+drops a ZObj (preserving exact Zend GC root order).
        let can_fast = {
            let frame = &vm.frames[fi];
            let obj_ref = match op.op1 {
                Operand::Unused => frame.this.as_ref(),
                Operand::Cv(ci) => match unsafe { frame.slots.get_unchecked(ci as usize) } {
                    Zval::Obj(o) => Some(o),
                    _ => None,
                },
                _ => None,
            };
            let val_ref = match data {
                Operand::Const(ci) => Some(unsafe { oa.literals.get_unchecked(ci as usize) }),
                Operand::Cv(si) | Operand::Tmp(si) => {
                    let s = unsafe { frame.slots.get_unchecked(si as usize) };
                    (!matches!(s, Zval::Undef | Zval::Ref(_))).then_some(s)
                }
                _ => None,
            };
            if let (Some(o), Some(vref)) = (obj_ref, val_ref)
                && o.flags()
                    & (crate::object::oflags::LAZY_PROXY | crate::object::oflags::LAZY_GHOST)
                    == 0
            {
                let scope_id = frame.scope.as_ref().map(|s| s.id);
                match &*oa.op_cache[ip_u].borrow() {
                    crate::opcode::OpCache::Prop {
                        ce_id,
                        scope_id: cached_scope,
                        slot,
                        info,
                        write_ok: true,
                    } if o.ce().id == *ce_id
                        && *cached_scope == scope_id
                        && info
                            .ty
                            .as_ref()
                            .is_none_or(|t| crate::vm::calls::accepts_plain_value(t, vref)) =>
                    {
                        let slot = *slot;
                        let props = o.props.borrow();
                        let cur = &props[slot];
                        let ok = !matches!(cur, Zval::Ref(_))
                            && (!cur.is_undef()
                                || o.ce().magic.set.is_none()
                                || o.slot_flags.borrow()[slot] & crate::object::SLOT_UNSET == 0);
                        ok.then_some(slot)
                    }
                    _ => None,
                }
            } else {
                None
            }
        };
        if let Some(slot) = can_fast {
            let v = match data {
                Operand::Const(ci) => unsafe { oa.literals.get_unchecked(ci as usize) }.clone(),
                Operand::Cv(si) => {
                    unsafe { vm.frames[fi].slots.get_unchecked(si as usize) }.clone()
                }
                Operand::Tmp(si) => {
                    let s = unsafe { vm.frames[fi].slots.get_unchecked_mut(si as usize) };
                    std::mem::replace(s, Zval::Undef)
                }
                _ => unreachable!(),
            };
            let (had_dtor_risk, res_val) = {
                let frame = &vm.frames[fi];
                let o = match op.op1 {
                    Operand::Unused => frame.this.as_ref().unwrap(),
                    Operand::Cv(ci) => match unsafe { frame.slots.get_unchecked(ci as usize) } {
                        Zval::Obj(o) => o,
                        _ => unreachable!(),
                    },
                    _ => unreachable!(),
                };
                {
                    let mut sf = o.slot_flags.borrow_mut();
                    let clear = crate::object::SLOT_UNSET | crate::object::SLOT_REINIT;
                    if sf[slot] & clear != 0 {
                        sf[slot] &= !clear;
                    }
                }
                let mut props = o.props.borrow_mut();
                let had_dtor_risk = matches!(
                    props[slot],
                    Zval::Arr(_) | Zval::Obj(_) | Zval::Ref(_) | Zval::Resource(_)
                );
                if op.result.is_unused() {
                    let old = std::mem::replace(&mut props[slot], v);
                    drop(props);
                    drop(old);
                    (had_dtor_risk, None)
                } else {
                    let old = std::mem::replace(&mut props[slot], v.clone());
                    drop(props);
                    drop(old);
                    (had_dtor_risk, Some(v))
                }
            };
            if let Some(res) = res_val {
                let st = unsafe { store_result_fast(vm, fi, op.result, res, ip + 1) };
                if st != HYB_CONTINUE {
                    return st;
                }
            }
            if had_dtor_risk
                && (unsafe { (*vm.pending_cell).get() } & crate::mem::PENDING_DTORS != 0)
            {
                vm.frames[fi].ip = ip + 1;
                vm.run_dtors();
                if vm.exception.is_some() || vm.exiting || vm.bailout || vm.frames.len() != fi + 1 {
                    return HYB_EXIT;
                }
            }
            return HYB_CONTINUE;
        }
    }
    vm.frames[fi].ip = ip + 1;
    vm.op_assign_obj(fi, op, ip_u);
    unsafe { post_op_check(vm, fi, oa, op, ip_u) }
}

/// Specialized C-ABI callout for `IssetIsEmptyDimObj` on plain `Zval::Arr`.
pub unsafe extern "C" fn phprs_hyb_isset_dim(
    vm_ptr: *mut Vm,
    fi: usize,
    oa_ptr: *const OpArray,
    ip: u32,
) -> u32 {
    let vm = unsafe { &mut *vm_ptr };
    let oa = unsafe { &*oa_ptr };
    let ip_u = ip as usize;
    let op = unsafe { oa.ops.get_unchecked(ip_u) };
    let is_empty = (op.ext & 1) != 0;
    if let Operand::Cv(ai) = op.op1
        && let Zval::Arr(a) = unsafe { vm.frames[fi].slots.get_unchecked(ai as usize) }
    {
        let key_ref = match op.op2 {
            Operand::Const(ki) => Some(unsafe { oa.literals.get_unchecked(ki as usize) }),
            Operand::Cv(ki) => Some(unsafe { vm.frames[fi].slots.get_unchecked(ki as usize) }),
            _ => None,
        };
        let hit = match key_ref {
            Some(Zval::Long(idx)) => Some(a.get_int(*idx)),
            Some(Zval::Str(name)) => Some(match crate::array::numeric_key(name) {
                Some(idx) => a.get_int(idx),
                None => a.get_str(name),
            }),
            _ => None,
        };
        if let Some(found) = hit {
            let r_opt = match found {
                Some(Zval::Ref(rf)) => {
                    let v = rf.get();
                    if is_empty {
                        if matches!(v, Zval::Obj(_)) || matches!(v, Zval::Double(f) if f.is_nan()) {
                            None
                        } else {
                            Some(!crate::vm::ops::truthy(&v))
                        }
                    } else {
                        Some(!v.is_null())
                    }
                }
                Some(v) => {
                    if is_empty {
                        if matches!(v, Zval::Obj(_)) || matches!(v, Zval::Double(f) if f.is_nan()) {
                            None
                        } else {
                            Some(!crate::vm::ops::truthy(v))
                        }
                    } else {
                        Some(!v.is_null())
                    }
                }
                None => Some(is_empty),
            };
            if let Some(r) = r_opt {
                return unsafe { store_result_fast(vm, fi, op.result, Zval::Bool(r), ip + 1) };
            }
        }
    }
    vm.frames[fi].ip = ip + 1;
    vm.dispatch(fi, op, ip_u);
    unsafe { post_op_check(vm, fi, oa, op, ip_u) }
}

/// Specialized C-ABI callout for `IssetIsEmptyPropObj` with direct `OpCache::Prop` hit.
pub unsafe extern "C" fn phprs_hyb_isset_prop(
    vm_ptr: *mut Vm,
    fi: usize,
    oa_ptr: *const OpArray,
    ip: u32,
) -> u32 {
    let vm = unsafe { &mut *vm_ptr };
    let oa = unsafe { &*oa_ptr };
    let ip_u = ip as usize;
    let op = unsafe { oa.ops.get_unchecked(ip_u) };
    let is_empty = (op.ext & 1) != 0;
    if matches!(op.op2, Operand::Const(_)) {
        let cached_res = {
            let frame = &vm.frames[fi];
            let obj_ref = match op.op1 {
                Operand::Unused => frame.this.as_ref(),
                Operand::Cv(ci) => match unsafe { frame.slots.get_unchecked(ci as usize) } {
                    Zval::Obj(o) => Some(o),
                    _ => None,
                },
                _ => None,
            };
            if let Some(o) = obj_ref
                && o.flags()
                    & (crate::object::oflags::LAZY_PROXY | crate::object::oflags::LAZY_GHOST)
                    == 0
            {
                let scope_id = frame.scope.as_ref().map(|s| s.id);
                match &*oa.op_cache[ip_u].borrow() {
                    crate::opcode::OpCache::Prop {
                        ce_id,
                        scope_id: cached_scope,
                        slot,
                        ..
                    } if o.ce().id == *ce_id && *cached_scope == scope_id => {
                        let props = o.props.borrow();
                        let v = &props[*slot];
                        if !v.is_undef() {
                            let d = v.deref();
                            if is_empty {
                                if matches!(d, Zval::Obj(_))
                                    || matches!(d, Zval::Double(f) if f.is_nan())
                                {
                                    None
                                } else {
                                    Some(!crate::vm::ops::truthy(&d))
                                }
                            } else {
                                Some(!d.is_null())
                            }
                        } else {
                            None
                        }
                    }
                    _ => None,
                }
            } else {
                None
            }
        };
        if let Some(r) = cached_res {
            return unsafe { store_result_fast(vm, fi, op.result, Zval::Bool(r), ip + 1) };
        }
    }
    vm.frames[fi].ip = ip + 1;
    vm.dispatch(fi, op, ip_u);
    unsafe { post_op_check(vm, fi, oa, op, ip_u) }
}

/// Specialized C-ABI callout for `FetchConstant` with direct `OpCache::Const` hit.
pub unsafe extern "C" fn phprs_hyb_fetch_const(
    vm_ptr: *mut Vm,
    fi: usize,
    oa_ptr: *const OpArray,
    ip: u32,
) -> u32 {
    let vm = unsafe { &mut *vm_ptr };
    let oa = unsafe { &*oa_ptr };
    let ip_u = ip as usize;
    let op = unsafe { oa.ops.get_unchecked(ip_u) };
    let cached = match &*oa.op_cache[ip_u].borrow() {
        crate::opcode::OpCache::Const(v) => Some(v.clone()),
        _ => None,
    };
    if let Some(v) = cached {
        return unsafe { store_result_fast(vm, fi, op.result, v, ip + 1) };
    }
    vm.frames[fi].ip = ip + 1;
    vm.dispatch(fi, op, ip_u);
    unsafe { post_op_check(vm, fi, oa, op, ip_u) }
}

/// Specialized C-ABI callout for `FetchClassConstant` with direct `OpCache` hit.
pub unsafe extern "C" fn phprs_hyb_fetch_class_const(
    vm_ptr: *mut Vm,
    fi: usize,
    oa_ptr: *const OpArray,
    ip: u32,
) -> u32 {
    let vm = unsafe { &mut *vm_ptr };
    let oa = unsafe { &*oa_ptr };
    let ip_u = ip as usize;
    let op = unsafe { oa.ops.get_unchecked(ip_u) };
    if matches!(op.op1, Operand::Const(_) | Operand::Unused) && matches!(op.op2, Operand::Const(_))
    {
        let kind = op.ext & 0xff;
        let cached_val = {
            let frame = &vm.frames[fi];
            let scope_id = frame.scope.as_ref().map(|s| s.id);
            match &*oa.op_cache[ip_u].borrow() {
                crate::opcode::OpCache::StaticClassConst {
                    scope_id: cached_scope,
                    c,
                } if *cached_scope == scope_id => {
                    let v = c.value.borrow();
                    (!v.is_undef()).then(|| v.clone())
                }
                crate::opcode::OpCache::ClassConst {
                    ce_id,
                    scope_id: cached_scope,
                    c,
                } if *cached_scope == scope_id => {
                    let cur_ce_id = match kind {
                        crate::opcode::fetch_class::SELF => frame.scope.as_ref().map(|s| s.id),
                        crate::opcode::fetch_class::PARENT => frame
                            .scope
                            .as_ref()
                            .and_then(|s| s.parent.as_ref())
                            .map(|p| p.id),
                        _ => frame.called_scope.as_ref().map(|s| s.id),
                    };
                    if cur_ce_id == Some(*ce_id) {
                        let v = c.value.borrow();
                        (!v.is_undef()).then(|| v.clone())
                    } else {
                        None
                    }
                }
                _ => None,
            }
        };
        if let Some(v) = cached_val {
            return unsafe { store_result_fast(vm, fi, op.result, v, ip + 1) };
        }
    }
    vm.frames[fi].ip = ip + 1;
    vm.dispatch(fi, op, ip_u);
    unsafe { post_op_check(vm, fi, oa, op, ip_u) }
}

/// Specialized C-ABI callout for `InitArray` / `AddArrayElement` on plain by-value elements.
pub unsafe extern "C" fn phprs_hyb_init_add_array(
    vm_ptr: *mut Vm,
    fi: usize,
    oa_ptr: *const OpArray,
    ip: u32,
) -> u32 {
    let vm = unsafe { &mut *vm_ptr };
    let oa = unsafe { &*oa_ptr };
    let ip_u = ip as usize;
    let op = unsafe { oa.ops.get_unchecked(ip_u) };
    if op.code == Opcode::InitArray && op.op1.is_unused() {
        let st = unsafe { store_result_fast(vm, fi, op.result, Zval::new_arr(), ip + 1) };
        if st != HYB_CONTINUE {
            return st;
        }
        if unsafe { (*vm.pending_cell).get() } & crate::mem::PENDING_OVERFLOW == 0 {
            return HYB_CONTINUE;
        }
        vm.frames[fi].ip = ip + 1;
        return unsafe { post_op_check(vm, fi, oa, op, ip_u) };
    }
    if op.ext & 1 == 0
        && let Operand::Tmp(t) = op.result
        && (op.code == Opcode::InitArray
            || matches!(
                unsafe { vm.frames[fi].slots.get_unchecked(t as usize) },
                Zval::Arr(_)
            ))
    {
        let key_opt: Option<Option<crate::array::Key>> = match op.op2 {
            Operand::Unused => Some(None),
            Operand::Const(ki) => match unsafe { oa.literals.get_unchecked(ki as usize) } {
                Zval::Long(n) => Some(Some(crate::array::Key::Int(*n))),
                Zval::Str(s) => Some(Some(crate::array::Key::from_zstr(s))),
                _ => None,
            },
            Operand::Cv(ki) => match unsafe { vm.frames[fi].slots.get_unchecked(ki as usize) } {
                Zval::Long(n) => Some(Some(crate::array::Key::Int(*n))),
                Zval::Str(s) => Some(Some(crate::array::Key::from_zstr(s))),
                _ => None,
            },
            _ => None,
        };
        if let Some(key) = key_opt {
            let val_opt = match op.op1 {
                Operand::Const(vi) => {
                    Some(unsafe { oa.literals.get_unchecked(vi as usize) }.clone())
                }
                Operand::Cv(vi) => {
                    match unsafe { vm.frames[fi].slots.get_unchecked(vi as usize) } {
                        Zval::Undef | Zval::Ref(_) => None,
                        v => Some(v.clone()),
                    }
                }
                Operand::Tmp(vi) if vi != t => {
                    let slot = unsafe { vm.frames[fi].slots.get_unchecked_mut(vi as usize) };
                    if matches!(slot, Zval::Undef | Zval::Ref(_)) {
                        None
                    } else {
                        Some(std::mem::replace(slot, Zval::Undef))
                    }
                }
                _ => None,
            };
            if let Some(val) = val_opt {
                if op.code == Opcode::InitArray {
                    let mut arr = crate::array::ZArray::new();
                    let ok = match key {
                        Some(k) => {
                            arr.set(k, val);
                            true
                        }
                        None => arr.push(val).is_some(),
                    };
                    if ok {
                        let st =
                            unsafe { store_result_fast(vm, fi, op.result, Zval::arr(arr), ip + 1) };
                        if st != HYB_CONTINUE {
                            return st;
                        }
                        if unsafe { (*vm.pending_cell).get() } & crate::mem::PENDING_OVERFLOW == 0 {
                            return HYB_CONTINUE;
                        }
                        vm.frames[fi].ip = ip + 1;
                        return unsafe { post_op_check(vm, fi, oa, op, ip_u) };
                    }
                } else if let Zval::Arr(a) =
                    unsafe { vm.frames[fi].slots.get_unchecked_mut(t as usize) }
                {
                    let a = std::rc::Rc::make_mut(a);
                    let ok = match key {
                        Some(k) => {
                            a.set(k, val);
                            true
                        }
                        None => a.push(val).is_some(),
                    };
                    if ok {
                        if unsafe { (*vm.pending_cell).get() } & crate::mem::PENDING_OVERFLOW == 0 {
                            return HYB_CONTINUE;
                        }
                        vm.frames[fi].ip = ip + 1;
                        return unsafe { post_op_check(vm, fi, oa, op, ip_u) };
                    }
                    vm.frames[fi].ip = ip + 1;
                    vm.plain_error(
                        "Cannot add element to the array as the next element is already occupied",
                    );
                    return unsafe { post_op_check(vm, fi, oa, op, ip_u) };
                } else if let Operand::Tmp(vi) = op.op1 {
                    vm.frames[fi].slots[vi as usize] = val;
                }
            }
        }
    }
    vm.frames[fi].ip = ip + 1;
    vm.dispatch(fi, op, ip_u);
    unsafe { post_op_check(vm, fi, oa, op, ip_u) }
}

/// Specialized C-ABI callout for `Count` on plain `Zval::Arr`.
pub unsafe extern "C" fn phprs_hyb_count(
    vm_ptr: *mut Vm,
    fi: usize,
    oa_ptr: *const OpArray,
    ip: u32,
) -> u32 {
    let vm = unsafe { &mut *vm_ptr };
    let oa = unsafe { &*oa_ptr };
    let ip_u = ip as usize;
    let op = unsafe { oa.ops.get_unchecked(ip_u) };
    let size = match op.op1 {
        Operand::Cv(i) => match unsafe { vm.frames[fi].slots.get_unchecked(i as usize) } {
            Zval::Arr(a) => Some(a.len() as i64),
            _ => None,
        },
        Operand::Const(i) => match unsafe { oa.literals.get_unchecked(i as usize) } {
            Zval::Arr(a) => Some(a.len() as i64),
            _ => None,
        },
        _ => None,
    };
    if let Some(n) = size {
        return unsafe { store_result_fast(vm, fi, op.result, Zval::Long(n), ip + 1) };
    }
    vm.frames[fi].ip = ip + 1;
    vm.dispatch(fi, op, ip_u);
    unsafe { post_op_check(vm, fi, oa, op, ip_u) }
}

/// Write `val` into `op.result` and drain any destructor queued by overwriting an object.
#[inline(always)]
unsafe fn store_result_fast(vm: &mut Vm, fi: usize, res: Operand, val: Zval, next_ip: u32) -> u32 {
    if let Operand::Tmp(d) | Operand::Cv(d) = res {
        let slot = unsafe { vm.frames[fi].slots.get_unchecked_mut(d as usize) };
        let had_dtor_risk = matches!(
            slot,
            Zval::Arr(_) | Zval::Obj(_) | Zval::Ref(_) | Zval::Resource(_)
        );
        *slot = val;
        if had_dtor_risk && (unsafe { (*vm.pending_cell).get() } & crate::mem::PENDING_DTORS != 0) {
            vm.frames[fi].ip = next_ip;
            vm.run_dtors();
            if vm.exception.is_some() || vm.exiting || vm.bailout || vm.frames.len() != fi + 1 {
                return HYB_EXIT;
            }
        }
    }
    HYB_CONTINUE
}

/// Specialized C-ABI callout for `FetchObjR` / `FetchObjIs` with direct `OpCache::Prop` hit.
pub unsafe extern "C" fn phprs_hyb_fetch_obj(
    vm_ptr: *mut Vm,
    fi: usize,
    oa_ptr: *const OpArray,
    ip: u32,
) -> u32 {
    let vm = unsafe { &mut *vm_ptr };
    let oa = unsafe { &*oa_ptr };
    let ip_u = ip as usize;
    let op = unsafe { oa.ops.get_unchecked(ip_u) };
    if matches!(op.op2, Operand::Const(_)) {
        let cached_val = {
            let frame = &vm.frames[fi];
            let obj_ref = match op.op1 {
                Operand::Unused => frame.this.as_ref(),
                Operand::Cv(ci) => match unsafe { frame.slots.get_unchecked(ci as usize) } {
                    Zval::Obj(o) => Some(o),
                    _ => None,
                },
                _ => None,
            };
            if let Some(o) = obj_ref
                && o.flags()
                    & (crate::object::oflags::LAZY_PROXY | crate::object::oflags::LAZY_GHOST)
                    == 0
            {
                let scope_id = frame.scope.as_ref().map(|s| s.id);
                match &*oa.op_cache[ip_u].borrow() {
                    crate::opcode::OpCache::Prop {
                        ce_id,
                        scope_id: cached_scope,
                        slot,
                        ..
                    } if o.ce().id == *ce_id && *cached_scope == scope_id => {
                        let props = o.props.borrow();
                        let v = &props[*slot];
                        (!v.is_undef()).then(|| v.deref())
                    }
                    _ => None,
                }
            } else {
                None
            }
        };
        if let Some(val) = cached_val {
            return unsafe { store_result_fast(vm, fi, op.result, val, ip + 1) };
        }
    }
    vm.frames[fi].ip = ip + 1;
    vm.dispatch(fi, op, ip_u);
    unsafe { post_op_check(vm, fi, oa, op, ip_u) }
}

/// Specialized C-ABI callout for `FetchDimR` / `FetchDimIs` / `FetchDimFuncArg`.
pub unsafe extern "C" fn phprs_hyb_fetch_dim(
    vm_ptr: *mut Vm,
    fi: usize,
    oa_ptr: *const OpArray,
    ip: u32,
) -> u32 {
    let vm = unsafe { &mut *vm_ptr };
    let oa = unsafe { &*oa_ptr };
    let ip_u = ip as usize;
    let op = unsafe { oa.ops.get_unchecked(ip_u) };
    if let Operand::Cv(ai) = op.op1
        && let Zval::Arr(a) = unsafe { vm.frames[fi].slots.get_unchecked(ai as usize) }
    {
        let key_ref = match op.op2 {
            Operand::Const(ki) => Some(unsafe { oa.literals.get_unchecked(ki as usize) }),
            Operand::Cv(ki) => Some(unsafe { vm.frames[fi].slots.get_unchecked(ki as usize) }),
            _ => None,
        };
        let fast = match key_ref {
            Some(Zval::Long(idx)) => Some(a.get_int(*idx).map(Zval::deref)),
            Some(Zval::Str(name)) => {
                let hit = match crate::array::numeric_key(name) {
                    Some(idx) => a.get_int(idx),
                    None => a.get_str(name),
                };
                Some(hit.map(Zval::deref))
            }
            _ => None,
        };
        match fast {
            Some(Some(val)) => {
                return unsafe { store_result_fast(vm, fi, op.result, val, ip + 1) };
            }
            Some(None) if op.code == Opcode::FetchDimIs => {
                return unsafe { store_result_fast(vm, fi, op.result, Zval::Null, ip + 1) };
            }
            _ => {}
        }
    }
    vm.frames[fi].ip = ip + 1;
    vm.dispatch(fi, op, ip_u);
    unsafe { post_op_check(vm, fi, oa, op, ip_u) }
}

/// Specialized C-ABI callout for `Concat` on two plain `Zval::Str` operands.
pub unsafe extern "C" fn phprs_hyb_concat(
    vm_ptr: *mut Vm,
    fi: usize,
    oa_ptr: *const OpArray,
    ip: u32,
) -> u32 {
    let vm = unsafe { &mut *vm_ptr };
    let oa = unsafe { &*oa_ptr };
    let ip_u = ip as usize;
    let op = unsafe { oa.ops.get_unchecked(ip_u) };
    let fast_str = {
        let slots = &vm.frames[fi].slots;
        let get_str = |o: Operand| -> Option<&crate::zval::ZStr> {
            match o {
                Operand::Const(c) => match unsafe { oa.literals.get_unchecked(c as usize) } {
                    Zval::Str(s) => Some(s),
                    _ => None,
                },
                Operand::Cv(i) => match unsafe { slots.get_unchecked(i as usize) } {
                    Zval::Str(s) => Some(s),
                    _ => None,
                },
                Operand::Tmp(i) => match unsafe { slots.get_unchecked(i as usize) } {
                    Zval::Str(s) => Some(s),
                    _ => None,
                },
                _ => None,
            }
        };
        if let (Some(a), Some(b)) = (get_str(op.op1), get_str(op.op2)) {
            let valid = a.is_valid_utf8() && b.is_valid_utf8();
            let mut out = Vec::with_capacity(a.len() + b.len());
            out.extend_from_slice(a.as_bytes());
            out.extend_from_slice(b.as_bytes());
            Some(if valid {
                crate::zval::ZStr::new_valid_utf8(out)
            } else {
                crate::zval::ZStr::new(out)
            })
        } else {
            None
        }
    };
    if let Some(s) = fast_str {
        if let Operand::Tmp(t) = op.op1 {
            vm.frames[fi].slots[t as usize] = Zval::Undef;
        }
        if let Operand::Tmp(t) = op.op2 {
            vm.frames[fi].slots[t as usize] = Zval::Undef;
        }
        if unsafe { (*vm.pending_cell).get() } & crate::mem::PENDING_OVERFLOW == 0 {
            return unsafe { store_result_fast(vm, fi, op.result, Zval::Str(s), ip + 1) };
        }
        // OOM triggered during string allocation: store and run full post_op_check.
        vm.set(fi, op.result, Zval::Str(s));
        vm.frames[fi].ip = ip + 1;
        return unsafe { post_op_check(vm, fi, oa, op, ip_u) };
    }
    vm.frames[fi].ip = ip + 1;
    vm.dispatch(fi, op, ip_u);
    unsafe { post_op_check(vm, fi, oa, op, ip_u) }
}

/// Specialized C-ABI callout for `FeFetchR` / `FeFetchRw` bypassing `Vm::dispatch`.
pub unsafe extern "C" fn phprs_hyb_fe_fetch(
    vm_ptr: *mut Vm,
    fi: usize,
    oa_ptr: *const OpArray,
    ip: u32,
) -> u32 {
    let vm = unsafe { &mut *vm_ptr };
    let oa = unsafe { &*oa_ptr };
    let ip_u = ip as usize;
    let op = unsafe { oa.ops.get_unchecked(ip_u) };
    vm.frames[fi].ip = ip + 1;
    vm.op_fe_fetch(fi, op);
    if vm.exception.is_none()
        && !vm.exiting
        && !vm.bailout
        && vm.frames.len() == fi + 1
        && unsafe { (*vm.pending_cell).get() } == 0
        && !crate::builtins::pcntl::interrupt_pending()
    {
        return if vm.frames[fi].ip != ip + 1 {
            HYB_JUMP
        } else {
            HYB_CONTINUE
        };
    }
    unsafe { post_op_check(vm, fi, oa, op, ip_u) }
}

/// Clone a refcounted `Zval` (`Str`/`Arr`/`Obj`) into a plain (non-Ref, tag <= DOUBLE) destination slot.
pub unsafe extern "C" fn phprs_hyb_copy_rc_slot(src: *const Zval, dst: *mut Zval) {
    // SAFETY: caller verified `dst` holds a trivially-droppable `Zval` (`tag <= DOUBLE`)
    // and `src` points to a live non-Undef, non-Ref `Zval`.
    unsafe {
        std::ptr::write(dst, (*src).clone());
    }
}

/// Specialized C-ABI callout for `Recv` / `RecvInit` / `RecvVariadic`.
pub unsafe extern "C" fn phprs_hyb_recv(
    vm_ptr: *mut Vm,
    fi: usize,
    oa_ptr: *const OpArray,
    ip: u32,
) -> u32 {
    let vm = unsafe { &mut *vm_ptr };
    let oa = unsafe { &*oa_ptr };
    let ip_u = ip as usize;
    let op = unsafe { oa.ops.get_unchecked(ip_u) };
    vm.frames[fi].ip = ip + 1;
    vm.op_recv(fi, op);
    if vm.exception.is_none()
        && !vm.exiting
        && !vm.bailout
        && vm.frames.len() == fi + 1
        && unsafe { (*vm.pending_cell).get() } == 0
        && !crate::builtins::pcntl::interrupt_pending()
    {
        return HYB_CONTINUE;
    }
    unsafe { post_op_check(vm, fi, oa, op, ip_u) }
}

/// Specialized C-ABI callout for `VerifyReturnType`.
pub unsafe extern "C" fn phprs_hyb_verify_ret(
    vm_ptr: *mut Vm,
    fi: usize,
    oa_ptr: *const OpArray,
    ip: u32,
) -> u32 {
    let vm = unsafe { &mut *vm_ptr };
    let oa = unsafe { &*oa_ptr };
    let ip_u = ip as usize;
    let op = unsafe { oa.ops.get_unchecked(ip_u) };
    vm.frames[fi].ip = ip + 1;
    vm.op_verify_return_type(fi, op);
    if vm.exception.is_none()
        && !vm.exiting
        && !vm.bailout
        && vm.frames.len() == fi + 1
        && unsafe { (*vm.pending_cell).get() } == 0
        && !crate::builtins::pcntl::interrupt_pending()
    {
        return HYB_CONTINUE;
    }
    unsafe { post_op_check(vm, fi, oa, op, ip_u) }
}

/// Specialized C-ABI callout for `Return` / `ReturnByRef`. Always exits frame.
pub unsafe extern "C" fn phprs_hyb_return(
    vm_ptr: *mut Vm,
    fi: usize,
    oa_ptr: *const OpArray,
    ip: u32,
) -> u32 {
    let vm = unsafe { &mut *vm_ptr };
    let oa = unsafe { &*oa_ptr };
    let ip_u = ip as usize;
    let op = unsafe { oa.ops.get_unchecked(ip_u) };
    vm.frames[fi].ip = ip + 1;
    vm.op_return(fi, op);
    HYB_EXIT
}

/// Fast drop for a `Zval::Str` slot (cannot queue destructors or throw).
pub unsafe extern "C" fn phprs_hyb_free_str_slot(slots_ptr: *mut Zval, slot_idx: u32) {
    // SAFETY: `slots_ptr` points to live `Frame::slots` and `slot_idx < oa.num_slots`.
    unsafe {
        let slot = slots_ptr.add(slot_idx as usize);
        let old = std::ptr::replace(slot, Zval::Undef);
        drop(old);
    }
}

/// Fast drop for a `Zval::Str` at an arbitrary `*mut Zval` (e.g. `&mut o.props[slot]`).
pub unsafe extern "C" fn phprs_hyb_free_str_ptr(ptr: *mut Zval) {
    // SAFETY: caller verified `ptr` holds a live `Zval::Str` and is exclusively accessible.
    unsafe {
        let old = std::ptr::replace(ptr, Zval::Undef);
        drop(old);
    }
}

/// Write an interned single-byte `Zval::Str` (`ZSTR_CHAR(byte)`) into a plain `dst` slot.
pub unsafe extern "C" fn phprs_hyb_make_byte_str(byte: u8, dst: *mut Zval) {
    // SAFETY: caller verified `dst` holds a trivially-droppable `Zval` (`tag <= DOUBLE`).
    unsafe {
        std::ptr::write(dst, Zval::Str(crate::zval::ZStr::one_byte(byte)));
    }
}

/// Zero-CallSlot leaf helper for `strpos($h, $n [, $off])`.
/// Returns `>= 0` on match, `-1` when not found, or `-2` if `off` is negative/out-of-range
/// (signalling the caller to branch to the slow path before mutating anything).
pub unsafe extern "C" fn phprs_hyb_strpos(
    h_vec: *const Vec<u8>,
    n_vec: *const Vec<u8>,
    off: i64,
) -> i64 {
    let h = unsafe { (&*h_vec).as_slice() };
    let n = unsafe { (&*n_vec).as_slice() };
    if off < 0 || (off as usize) > h.len() {
        return -2;
    }
    let from = off as usize;
    if n.is_empty() {
        return from as i64;
    }
    if n.len() > h.len() - from {
        return -1;
    }
    match memchr::memmem::find(&h[from..], n) {
        Some(p) => (p + from) as i64,
        None => -1,
    }
}

/// Zero-CallSlot leaf helper for `strspn` (`accept != 0`) and `strcspn` (`accept == 0`).
pub unsafe extern "C" fn phprs_hyb_strspn(
    s_vec: *const Vec<u8>,
    mask_vec: *const Vec<u8>,
    off: i64,
    has_len: u8,
    len_arg: i64,
    accept: u8,
) -> i64 {
    let st = unsafe { (&*s_vec).as_slice() };
    let m = unsafe { (&*mask_vec).as_slice() };
    let slen = st.len() as i64;
    let start = if off < 0 {
        (slen + off).max(0)
    } else {
        off.min(slen)
    } as usize;
    let end = if has_len != 0 {
        if len_arg < 0 {
            ((slen + len_arg).max(start as i64)) as usize
        } else {
            start + len_arg.min(slen - start as i64) as usize
        }
    } else {
        slen as usize
    };
    let seg = &st[start..end.max(start)];
    let acc = accept != 0;
    let n = match (m, acc) {
        ([], false) => seg.len(),
        ([], true) => 0,
        ([a], false) => memchr::memchr(*a, seg).unwrap_or(seg.len()),
        ([a, b], false) => memchr::memchr2(*a, *b, seg).unwrap_or(seg.len()),
        ([a, b, c], false) => memchr::memchr3(*a, *b, *c, seg).unwrap_or(seg.len()),
        ([a], true) => seg.iter().take_while(|c| *c == a).count(),
        (mask, _) if seg.len() >= 16 && mask.len() >= 4 => {
            let mut contains = [false; 256];
            for &byte in mask {
                contains[byte as usize] = true;
            }
            seg.iter()
                .take_while(|&&byte| contains[byte as usize] == acc)
                .count()
        }
        (mask, _) => seg.iter().take_while(|c| mask.contains(c) == acc).count(),
    };
    n as i64
}

/// Zero-CallSlot leaf helper for `substr($s, $start [, $len])` into a plain `dst` slot.
pub unsafe extern "C" fn phprs_hyb_substr(
    s_vec: *const Vec<u8>,
    start: i64,
    has_len: u8,
    len_arg: i64,
    dst: *mut Zval,
) {
    let st = unsafe { (&*s_vec).as_slice() };
    let slen = st.len() as i64;
    let (a, e) = if start > slen {
        (st.len(), st.len())
    } else {
        let s = if start < 0 {
            (slen + start).max(0)
        } else {
            start
        };
        let end = if has_len == 0 {
            slen
        } else if len_arg < 0 {
            (slen + len_arg).max(s)
        } else {
            (s + len_arg).min(slen)
        };
        (s as usize, end.max(s) as usize)
    };
    let out = match e - a {
        0 => crate::zval::ZStr::interned_empty(),
        1 => crate::zval::ZStr::one_byte(st[a]),
        _ => crate::zval::ZStr::from_slice(&st[a..e]),
    };
    // SAFETY: caller verified `dst` holds a trivially-droppable `Zval` (`tag <= DOUBLE`).
    unsafe {
        std::ptr::write(dst, Zval::Str(out));
    }
}

/// Drop a refcounted `Zval` slot (`Arr`/`Obj`/`Ref`/`Resource`) and drain any queued dtors.
pub unsafe extern "C" fn phprs_hyb_free_slot(
    vm_ptr: *mut Vm,
    fi: usize,
    slots_ptr: *mut Zval,
    slot_idx: u32,
    next_ip: u32,
) -> u32 {
    let vm = unsafe { &mut *vm_ptr };
    vm.frames[fi].ip = next_ip;
    unsafe {
        let slot = slots_ptr.add(slot_idx as usize);
        let old = std::ptr::replace(slot, Zval::Undef);
        drop(old);
    }
    if unsafe { (*vm.pending_cell).get() } & crate::mem::PENDING_DTORS != 0 {
        vm.run_dtors();
        if vm.exception.is_some() || vm.exiting || vm.bailout || vm.frames.len() != fi + 1 {
            return HYB_EXIT;
        }
    }
    HYB_CONTINUE
}

/// Back-edge timer + async signal poll.
pub unsafe extern "C" fn phprs_hyb_poll_backedge(
    vm_ptr: *mut Vm,
    fi: usize,
    target_ip: u32,
) -> u32 {
    let vm = unsafe { &mut *vm_ptr };
    vm.frames[fi].ip = target_ip;
    if crate::builtins::pcntl::interrupt_pending() {
        crate::builtins::pcntl::dispatch_interrupt(vm);
        if vm.exception.is_some() || vm.exiting || vm.bailout || vm.frames.len() != fi + 1 {
            return HYB_EXIT;
        }
    }
    if !vm.timer_tick() {
        return HYB_EXIT;
    }
    HYB_CONTINUE
}

/// Fetch `vm.frames[fi].ip` after a dynamic-target jump (`FastRet`, `Catch`, etc.).
pub unsafe extern "C" fn phprs_hyb_get_ip(vm_ptr: *mut Vm, fi: usize) -> u32 {
    unsafe { (&*vm_ptr).frames[fi].ip }
}

// ---- Cranelift Tier-11 Hybrid Lowerer ----------------------------------------------------------

struct HybridHelpers {
    exec_op: FuncRef,
    send_val: FuncRef,
    do_fcall: FuncRef,
    init_fcall: FuncRef,
    init_method: FuncRef,
    init_static_method: FuncRef,
    fetch_obj: FuncRef,
    assign_obj: FuncRef,
    fetch_dim: FuncRef,
    isset_dim: FuncRef,
    isset_prop: FuncRef,
    fetch_const: FuncRef,
    fetch_class_const: FuncRef,
    init_add_array: FuncRef,
    count: FuncRef,
    concat: FuncRef,
    fe_fetch: FuncRef,
    copy_rc_slot: FuncRef,
    recv: FuncRef,
    ret: FuncRef,
    verify_ret: FuncRef,
    free_str_slot: FuncRef,
    free_str_ptr: FuncRef,
    make_byte_str: FuncRef,
    strpos: FuncRef,
    strspn: FuncRef,
    substr: FuncRef,
    free_slot: FuncRef,
    poll_backedge: FuncRef,
    get_ip: FuncRef,
    str_eq: FuncRef,
}

impl HybridHelpers {
    fn declare(module: &mut JITModule, func: &mut cranelift_codegen::ir::Function) -> Option<Self> {
        let ptr_ty = module.target_config().pointer_type();
        let mut decl = |name: &str, params: &[Type], ret: Option<Type>| -> Option<FuncRef> {
            let mut sig = module.make_signature();
            for &p in params {
                sig.params.push(AbiParam::new(p));
            }
            if let Some(r) = ret {
                sig.returns.push(AbiParam::new(r));
            }
            let fid = module.declare_function(name, Linkage::Import, &sig).ok()?;
            Some(module.declare_func_in_func(fid, func))
        };
        let op_sig = [ptr_ty, ptr_ty, ptr_ty, types::I32];
        Some(Self {
            exec_op: decl("phprs_hyb_exec_op", &op_sig, Some(types::I32))?,
            send_val: decl("phprs_hyb_send_val", &op_sig, Some(types::I32))?,
            do_fcall: decl("phprs_hyb_do_fcall", &op_sig, Some(types::I32))?,
            init_fcall: decl("phprs_hyb_init_fcall", &op_sig, Some(types::I32))?,
            init_method: decl("phprs_hyb_init_method", &op_sig, Some(types::I32))?,
            init_static_method: decl("phprs_hyb_init_static_method", &op_sig, Some(types::I32))?,
            fetch_obj: decl("phprs_hyb_fetch_obj", &op_sig, Some(types::I32))?,
            assign_obj: decl("phprs_hyb_assign_obj", &op_sig, Some(types::I32))?,
            fetch_dim: decl("phprs_hyb_fetch_dim", &op_sig, Some(types::I32))?,
            isset_dim: decl("phprs_hyb_isset_dim", &op_sig, Some(types::I32))?,
            isset_prop: decl("phprs_hyb_isset_prop", &op_sig, Some(types::I32))?,
            fetch_const: decl("phprs_hyb_fetch_const", &op_sig, Some(types::I32))?,
            fetch_class_const: decl("phprs_hyb_fetch_class_const", &op_sig, Some(types::I32))?,
            init_add_array: decl("phprs_hyb_init_add_array", &op_sig, Some(types::I32))?,
            count: decl("phprs_hyb_count", &op_sig, Some(types::I32))?,
            concat: decl("phprs_hyb_concat", &op_sig, Some(types::I32))?,
            fe_fetch: decl("phprs_hyb_fe_fetch", &op_sig, Some(types::I32))?,
            copy_rc_slot: decl("phprs_hyb_copy_rc_slot", &[ptr_ty, ptr_ty], None)?,
            recv: decl("phprs_hyb_recv", &op_sig, Some(types::I32))?,
            ret: decl("phprs_hyb_return", &op_sig, Some(types::I32))?,
            verify_ret: decl("phprs_hyb_verify_ret", &op_sig, Some(types::I32))?,
            free_str_slot: decl("phprs_hyb_free_str_slot", &[ptr_ty, types::I32], None)?,
            free_str_ptr: decl("phprs_hyb_free_str_ptr", &[ptr_ty], None)?,
            make_byte_str: decl("phprs_hyb_make_byte_str", &[types::I8, ptr_ty], None)?,
            strpos: decl(
                "phprs_hyb_strpos",
                &[ptr_ty, ptr_ty, types::I64],
                Some(types::I64),
            )?,
            strspn: decl(
                "phprs_hyb_strspn",
                &[ptr_ty, ptr_ty, types::I64, types::I8, types::I64, types::I8],
                Some(types::I64),
            )?,
            substr: decl(
                "phprs_hyb_substr",
                &[ptr_ty, types::I64, types::I8, types::I64, ptr_ty],
                None,
            )?,
            free_slot: decl(
                "phprs_hyb_free_slot",
                &[ptr_ty, ptr_ty, ptr_ty, types::I32, types::I32],
                Some(types::I32),
            )?,
            poll_backedge: decl(
                "phprs_hyb_poll_backedge",
                &[ptr_ty, ptr_ty, types::I32],
                Some(types::I32),
            )?,
            get_ip: decl("phprs_hyb_get_ip", &[ptr_ty, ptr_ty], Some(types::I32))?,
            str_eq: decl("phprs_jit_str_eq", &[ptr_ty, ptr_ty], Some(types::I8))?,
        })
    }
}

/// Compile an `OpArray` into a multi-entry Tier-11 Hybrid native function.
pub fn compile_hybrid_op_array(
    module: &mut JITModule,
    ctx: &mut Context,
    fb_ctx: &mut FunctionBuilderContext,
    oa: &OpArray,
    unique_id: u64,
) -> Option<CompiledHybrid> {
    let n_ops = oa.ops.len();
    if oa.is_generator || n_ops < HYBRID_MIN_OPS || n_ops > HYBRID_MAX_OPS {
        return None;
    }

    let ptr_ty = module.target_config().pointer_type();
    module.clear_context(ctx);
    ctx.func.signature.params.push(AbiParam::new(ptr_ty)); // vm
    ctx.func.signature.params.push(AbiParam::new(ptr_ty)); // fi (usize)
    ctx.func.signature.params.push(AbiParam::new(ptr_ty)); // slots_ptr
    ctx.func.signature.params.push(AbiParam::new(ptr_ty)); // lits_ptr
    ctx.func.signature.params.push(AbiParam::new(ptr_ty)); // oa_ptr
    ctx.func.signature.params.push(AbiParam::new(ptr_ty)); // fast_props_ptr
    ctx.func.signature.params.push(AbiParam::new(ptr_ty)); // this_obj_ptr
    ctx.func.signature.params.push(AbiParam::new(types::I64)); // entry_and_scope
    ctx.func.signature.returns.push(AbiParam::new(types::I32));

    let func_id = module
        .declare_function(
            &format!("phprs_hyb_{unique_id}"),
            Linkage::Local,
            &ctx.func.signature,
        )
        .ok()?;
    let helpers = HybridHelpers::declare(module, &mut ctx.func)?;
    let layout = *layout_offsets();

    // Mark jump and exception targets so multi-op intrinsic folds (`strlen`/`ord`)
    // never skip across a control-flow merge point.
    let mut jump_targets = vec![false; n_ops];
    for op in &oa.ops {
        use Opcode::*;
        if matches!(
            op.code,
            Jmp | JmpZ
                | JmpNz
                | JmpZEx
                | JmpNzEx
                | JmpSet
                | Coalesce
                | JmpNull
                | FeResetR
                | FeResetRw
                | FeFetchR
                | FeFetchRw
                | FastCall
                | Catch
                | AssertCheck
        ) && (op.jmp as usize) < n_ops
        {
            jump_targets[op.jmp as usize] = true;
        }
    }
    for tc in &oa.try_catch {
        for t in [tc.try_op, tc.catch_op, tc.finally_op, tc.finally_end] {
            if (t as usize) < n_ops {
                jump_targets[t as usize] = true;
            }
        }
    }

    {
        let mut b = FunctionBuilder::new(&mut ctx.func, fb_ctx);
        let entry = b.create_block();
        b.append_block_params_for_function_params(entry);
        b.switch_to_block(entry);
        b.seal_block(entry);

        let params = b.block_params(entry);
        let vm_ptr = params[0];
        let fi_val = params[1];
        let slots_ptr = params[2];
        let lits_ptr = params[3];
        let oa_ptr = params[4];
        let fast_props_ptr = params[5];
        let this_obj_ptr = params[6];
        let entry_and_scope = params[7];
        let entry_ip = b.ins().ireduce(types::I32, entry_and_scope);
        let shift32 = b.ins().iconst(types::I64, 32);
        let scope_shifted = b.ins().ushr(entry_and_scope, shift32);
        let frame_scope_id = b.ins().ireduce(types::I32, scope_shifted);

        let countdown = b.declare_var(types::I64);
        let init_cd = b
            .ins()
            .iconst(types::I64, crate::timer::POLL_INTERVAL as i64);
        b.def_var(countdown, init_cd);

        let ip_blocks: Vec<Block> = (0..n_ops).map(|_| b.create_block()).collect();
        let exit_block = b.create_block();
        let dispatch_block = b.create_block();
        b.append_block_param(dispatch_block, types::I32);

        // Jump straight to `dispatch_block(entry_ip)`.
        b.ins().jump(dispatch_block, &[entry_ip.into()]);

        // Central O(1) `br_table` dispatcher for entry_ip and dynamic intra-frame jumps.
        b.switch_to_block(dispatch_block);
        let disp_ip = b.block_params(dispatch_block)[0];
        let jt_targets: Vec<_> = ip_blocks
            .iter()
            .map(|&blk| b.func.dfg.block_call(blk, &[]))
            .collect();
        let default_call = b.func.dfg.block_call(exit_block, &[]);
        let jt = b.create_jump_table(JumpTableData::new(default_call, &jt_targets));
        b.ins().br_table(disp_ip, jt);

        // Exit block: return 0 to `Vm::run_ops`.
        b.switch_to_block(exit_block);
        let zero_ret = b.ins().iconst(types::I32, 0);
        b.ins().return_(&[zero_ret]);

        let mut lowerer = HybridLowerer {
            b: &mut b,
            oa,
            vm_ptr,
            fi_val,
            slots_ptr,
            lits_ptr,
            oa_ptr,
            fast_props_ptr,
            this_obj_ptr,
            frame_scope_id,
            layout,
            jump_targets: &jump_targets,
            countdown,
            ip_blocks: &ip_blocks,
            exit_block,
            dispatch_block,
            helpers,
        };

        for ip in 0..n_ops {
            lowerer.lower_ip(ip);
        }

        b.seal_all_blocks();
        b.finalize(module.target_config());
    }

    module.define_function(func_id, ctx).ok()?;
    module.clear_context(ctx);
    module.finalize_definitions().ok()?;
    let code_ptr = module.get_finalized_function(func_id);
    // SAFETY: finalized signature matches `HybridEntryFn`.
    let entry_fn: HybridEntryFn = unsafe { std::mem::transmute(code_ptr) };
    Some(CompiledHybrid {
        entry_fn,
        gen_id: 0,
        _code_owner: None,
    })
}

struct HybridLowerer<'a, 'b> {
    b: &'a mut FunctionBuilder<'b>,
    oa: &'a OpArray,
    vm_ptr: Value,
    fi_val: Value,
    slots_ptr: Value,
    lits_ptr: Value,
    oa_ptr: Value,
    fast_props_ptr: Value,
    this_obj_ptr: Value,
    frame_scope_id: Value,
    layout: LayoutOffsets,
    jump_targets: &'a [bool],
    countdown: Variable,
    ip_blocks: &'a [Block],
    exit_block: Block,
    dispatch_block: Block,
    helpers: HybridHelpers,
}

impl<'a, 'b> HybridLowerer<'a, 'b> {
    #[inline]
    fn slot_tag_off(slot: u32) -> i32 {
        (slot as i32) * 16
    }

    #[inline]
    fn slot_pay_off(slot: u32) -> i32 {
        (slot as i32) * 16 + 8
    }

    #[inline]
    fn load_slot_tag(&mut self, slot: u32) -> Value {
        self.b.ins().load(
            types::I8,
            MemFlagsData::trusted(),
            self.slots_ptr,
            Self::slot_tag_off(slot),
        )
    }

    #[inline]
    fn load_slot_bool(&mut self, slot: u32) -> Value {
        self.b.ins().load(
            types::I8,
            MemFlagsData::trusted(),
            self.slots_ptr,
            Self::slot_pay_off(slot),
        )
    }

    #[inline]
    fn load_slot_pay(&mut self, slot: u32) -> Value {
        self.b.ins().load(
            types::I64,
            MemFlagsData::trusted(),
            self.slots_ptr,
            Self::slot_pay_off(slot),
        )
    }

    #[inline]
    fn store_slot_tag(&mut self, slot: u32, tag: Value) {
        self.b.ins().store(
            MemFlagsData::trusted(),
            tag,
            self.slots_ptr,
            Self::slot_tag_off(slot),
        );
    }

    #[inline]
    fn store_slot_pay(&mut self, slot: u32, pay: Value) {
        self.b.ins().store(
            MemFlagsData::trusted(),
            pay,
            self.slots_ptr,
            Self::slot_pay_off(slot),
        );
    }

    #[inline]
    fn store_slot_bool(&mut self, slot: u32, bval_i8: Value) {
        let tag = self.b.ins().iconst(types::I8, ztag::BOOL as i64);
        let pay = self.b.ins().uextend(types::I64, bval_i8);
        self.store_slot_tag(slot, tag);
        self.store_slot_pay(slot, pay);
    }

    #[inline]
    fn store_slot_long(&mut self, slot: u32, n: Value) {
        let tag = self.b.ins().iconst(types::I8, ztag::LONG as i64);
        self.store_slot_tag(slot, tag);
        self.store_slot_pay(slot, n);
    }

    #[inline]
    fn clear_tmp_if_tmp(&mut self, o: Operand) {
        if let Operand::Tmp(t) = o {
            let undef = self.b.ins().iconst(types::I8, ztag::UNDEF as i64);
            self.store_slot_tag(t, undef);
        }
    }

    #[inline]
    fn jump_next(&mut self, ip: usize) {
        let next = ip + 1;
        if next < self.ip_blocks.len() {
            self.b.ins().jump(self.ip_blocks[next], &[]);
        } else {
            self.b.ins().jump(self.exit_block, &[]);
        }
    }

    /// Jump to `target_ip`, inserting a batched back-edge poll when `target_ip <= ip`.
    fn jump_to(&mut self, ip: usize, target_ip: usize) {
        if target_ip >= self.ip_blocks.len() {
            self.b.ins().jump(self.exit_block, &[]);
            return;
        }
        if target_ip <= ip {
            let cd = self.b.use_var(self.countdown);
            let next_cd = self.b.ins().iadd_imm_s(cd, -1);
            self.b.def_var(self.countdown, next_cd);
            let expired = self.b.ins().icmp_imm_s(IntCC::Equal, next_cd, 0);
            let poll_blk = self.b.create_block();
            self.b
                .ins()
                .brif(expired, poll_blk, &[], self.ip_blocks[target_ip], &[]);
            self.b.switch_to_block(poll_blk);
            let reset = self
                .b
                .ins()
                .iconst(types::I64, crate::timer::POLL_INTERVAL as i64);
            self.b.def_var(self.countdown, reset);
            let tip = self.b.ins().iconst(types::I32, target_ip as i64);
            let call = self
                .b
                .ins()
                .call(self.helpers.poll_backedge, &[self.vm_ptr, self.fi_val, tip]);
            let st = self.b.inst_results(call)[0];
            let ok = self
                .b
                .ins()
                .icmp_imm_s(IntCC::Equal, st, HYB_CONTINUE as i64);
            self.b
                .ins()
                .brif(ok, self.ip_blocks[target_ip], &[], self.exit_block, &[]);
        } else {
            self.b.ins().jump(self.ip_blocks[target_ip], &[]);
        }
    }

    /// Emit a C-ABI helper callout (`exec_op` or specialized helper) and route its status.
    fn emit_callout(&mut self, ip: usize, helper: FuncRef, static_jmp: Option<usize>) {
        let ip_val = self.b.ins().iconst(types::I32, ip as i64);
        let call = self
            .b
            .ins()
            .call(helper, &[self.vm_ptr, self.fi_val, self.oa_ptr, ip_val]);
        let st = self.b.inst_results(call)[0];
        let is_cont = self
            .b
            .ins()
            .icmp_imm_s(IntCC::Equal, st, HYB_CONTINUE as i64);
        let next_blk = if ip + 1 < self.ip_blocks.len() {
            self.ip_blocks[ip + 1]
        } else {
            self.exit_block
        };
        let non_cont = self.b.create_block();
        self.b.ins().brif(is_cont, next_blk, &[], non_cont, &[]);
        self.b.switch_to_block(non_cont);
        let is_jmp = self.b.ins().icmp_imm_s(IntCC::Equal, st, HYB_JUMP as i64);
        let jmp_blk = self.b.create_block();
        self.b
            .ins()
            .brif(is_jmp, jmp_blk, &[], self.exit_block, &[]);
        self.b.switch_to_block(jmp_blk);
        if let Some(target) = static_jmp {
            self.jump_to(ip, target);
        } else {
            let gc = self
                .b
                .ins()
                .call(self.helpers.get_ip, &[self.vm_ptr, self.fi_val]);
            let new_ip = self.b.inst_results(gc)[0];
            self.b.ins().jump(self.dispatch_block, &[new_ip.into()]);
        }
    }

    /// Guard that `dst` (if `Cv` or `Tmp`) currently holds a non-refcounted, non-Ref value (`tag <= DOUBLE`).
    fn guard_dst_plain(&mut self, dst: Operand, slow_blk: Block) {
        if let Operand::Cv(s) | Operand::Tmp(s) = dst {
            let tag = self.load_slot_tag(s);
            let plain =
                self.b
                    .ins()
                    .icmp_imm_s(IntCC::UnsignedLessThanOrEqual, tag, ztag::DOUBLE as i64);
            let cont = self.b.create_block();
            self.b.ins().brif(plain, cont, &[], slow_blk, &[]);
            self.b.switch_to_block(cont);
        }
    }

    /// Guard that `dst` holds a plain scalar (`tag <= DOUBLE`) or a `Zval::Str`,
    /// releasing any existing `Zval::Str` in-place (cannot throw or queue dtors).
    /// Must ONLY be called after all source guards have succeeded and `dst` does
    /// not alias the source slot.
    fn prepare_dst_plain_or_str(&mut self, dst: u32, slow_blk: Block) {
        let tag = self.load_slot_tag(dst);
        let plain =
            self.b
                .ins()
                .icmp_imm_s(IntCC::UnsignedLessThanOrEqual, tag, ztag::DOUBLE as i64);
        let ready = self.b.create_block();
        let chk_str = self.b.create_block();
        self.b.ins().brif(plain, ready, &[], chk_str, &[]);

        self.b.switch_to_block(chk_str);
        let is_str = self.b.ins().icmp_imm_s(IntCC::Equal, tag, ztag::STR as i64);
        let free_str = self.b.create_block();
        self.b.ins().brif(is_str, free_str, &[], slow_blk, &[]);

        self.b.switch_to_block(free_str);
        let s_val = self.b.ins().iconst(types::I32, dst as i64);
        self.b
            .ins()
            .call(self.helpers.free_str_slot, &[self.slots_ptr, s_val]);
        self.b.ins().jump(ready, &[]);

        self.b.switch_to_block(ready);
    }

    /// Try to emit a fast-path load of a plain integer operand into an `i64`.
    /// Branches to `slow_blk` if the runtime tag is not `TAG_LONG`.
    fn load_long_or_slow(&mut self, o: Operand, slow_blk: Block) -> Option<Value> {
        match o {
            Operand::Const(c) => match self.oa.literals.get(c as usize) {
                Some(Zval::Long(n)) => Some(self.b.ins().iconst(types::I64, *n)),
                _ => None,
            },
            Operand::Cv(s) | Operand::Tmp(s) => {
                let tag = self.load_slot_tag(s);
                let is_long = self
                    .b
                    .ins()
                    .icmp_imm_s(IntCC::Equal, tag, ztag::LONG as i64);
                let cont = self.b.create_block();
                self.b.ins().brif(is_long, cont, &[], slow_blk, &[]);
                self.b.switch_to_block(cont);
                Some(self.load_slot_pay(s))
            }
            _ => None,
        }
    }

    fn lower_ip(&mut self, ip: usize) {
        self.b.switch_to_block(self.ip_blocks[ip]);
        let op = &self.oa.ops[ip];
        use Opcode::*;

        match op.code {
            Nop | OpData | CheckFuncArg | CheckUndefArgs => {
                self.jump_next(ip);
            }
            Jmp => {
                self.jump_to(ip, op.jmp as usize);
            }
            JmpZ | JmpNz => {
                let nz = op.code == JmpNz;
                if let Operand::Cv(s) | Operand::Tmp(s) = op.op1 {
                    let slow = self.b.create_block();
                    let tag = self.load_slot_tag(s);
                    let is_bool = self
                        .b
                        .ins()
                        .icmp_imm_s(IntCC::Equal, tag, ztag::BOOL as i64);
                    let b_blk = self.b.create_block();
                    let not_bool = self.b.create_block();
                    self.b.ins().brif(is_bool, b_blk, &[], not_bool, &[]);

                    // Fast Bool path (load only byte +8; bytes +9..+15 are padding!)
                    self.b.switch_to_block(b_blk);
                    let bpay = self.load_slot_bool(s);
                    self.clear_tmp_if_tmp(op.op1);
                    let bcond = if nz {
                        self.b.ins().icmp_imm_s(IntCC::NotEqual, bpay, 0)
                    } else {
                        self.b.ins().icmp_imm_s(IntCC::Equal, bpay, 0)
                    };
                    let taken_blk = self.b.create_block();
                    let fall_blk = self.b.create_block();
                    self.b.ins().brif(bcond, taken_blk, &[], fall_blk, &[]);

                    // Check Long or Null
                    self.b.switch_to_block(not_bool);
                    let is_long = self
                        .b
                        .ins()
                        .icmp_imm_s(IntCC::Equal, tag, ztag::LONG as i64);
                    let l_blk = self.b.create_block();
                    let not_long = self.b.create_block();
                    self.b.ins().brif(is_long, l_blk, &[], not_long, &[]);

                    self.b.switch_to_block(l_blk);
                    let lpay = self.load_slot_pay(s);
                    self.clear_tmp_if_tmp(op.op1);
                    let lcond = if nz {
                        self.b.ins().icmp_imm_s(IntCC::NotEqual, lpay, 0)
                    } else {
                        self.b.ins().icmp_imm_s(IntCC::Equal, lpay, 0)
                    };
                    self.b.ins().brif(lcond, taken_blk, &[], fall_blk, &[]);

                    self.b.switch_to_block(not_long);
                    let is_null = self
                        .b
                        .ins()
                        .icmp_imm_s(IntCC::Equal, tag, ztag::NULL as i64);
                    let n_blk = self.b.create_block();
                    self.b.ins().brif(is_null, n_blk, &[], slow, &[]);

                    self.b.switch_to_block(n_blk);
                    self.clear_tmp_if_tmp(op.op1);
                    if nz {
                        self.b.ins().jump(fall_blk, &[]);
                    } else {
                        self.b.ins().jump(taken_blk, &[]);
                    }

                    self.b.switch_to_block(taken_blk);
                    self.jump_to(ip, op.jmp as usize);

                    self.b.switch_to_block(fall_blk);
                    self.jump_next(ip);

                    self.b.switch_to_block(slow);
                    self.emit_callout(ip, self.helpers.exec_op, Some(op.jmp as usize));
                } else {
                    self.emit_callout(ip, self.helpers.exec_op, Some(op.jmp as usize));
                }
            }
            JmpZEx | JmpNzEx => {
                let nz = op.code == JmpNzEx;
                if let (Operand::Cv(s) | Operand::Tmp(s), Operand::Cv(d) | Operand::Tmp(d)) =
                    (op.op1, op.result)
                {
                    let slow = self.b.create_block();
                    self.guard_dst_plain(op.result, slow);
                    let tag = self.load_slot_tag(s);
                    let is_bool = self
                        .b
                        .ins()
                        .icmp_imm_s(IntCC::Equal, tag, ztag::BOOL as i64);
                    let b_blk = self.b.create_block();
                    let not_bool = self.b.create_block();
                    self.b.ins().brif(is_bool, b_blk, &[], not_bool, &[]);

                    let done_blk = self.b.create_block();
                    self.b.append_block_param(done_blk, types::I8);

                    self.b.switch_to_block(b_blk);
                    let bpay = self.load_slot_bool(s);
                    let btrue = self.b.ins().icmp_imm_s(IntCC::NotEqual, bpay, 0);
                    self.b.ins().jump(done_blk, &[btrue.into()]);

                    self.b.switch_to_block(not_bool);
                    let is_long = self
                        .b
                        .ins()
                        .icmp_imm_s(IntCC::Equal, tag, ztag::LONG as i64);
                    let l_blk = self.b.create_block();
                    let not_long = self.b.create_block();
                    self.b.ins().brif(is_long, l_blk, &[], not_long, &[]);

                    self.b.switch_to_block(l_blk);
                    let lpay = self.load_slot_pay(s);
                    let ltrue = self.b.ins().icmp_imm_s(IntCC::NotEqual, lpay, 0);
                    self.b.ins().jump(done_blk, &[ltrue.into()]);

                    self.b.switch_to_block(not_long);
                    let is_null = self
                        .b
                        .ins()
                        .icmp_imm_s(IntCC::Equal, tag, ztag::NULL as i64);
                    let n_blk = self.b.create_block();
                    self.b.ins().brif(is_null, n_blk, &[], slow, &[]);

                    self.b.switch_to_block(n_blk);
                    let z0 = self.b.ins().iconst(types::I8, 0);
                    self.b.ins().jump(done_blk, &[z0.into()]);

                    self.b.switch_to_block(done_blk);
                    let t = self.b.block_params(done_blk)[0];
                    self.clear_tmp_if_tmp(op.op1);
                    self.store_slot_bool(d, t);
                    let take = if nz {
                        self.b.ins().icmp_imm_s(IntCC::NotEqual, t, 0)
                    } else {
                        self.b.ins().icmp_imm_s(IntCC::Equal, t, 0)
                    };
                    let taken_blk = self.b.create_block();
                    let fall_blk = self.b.create_block();
                    self.b.ins().brif(take, taken_blk, &[], fall_blk, &[]);
                    self.b.switch_to_block(taken_blk);
                    self.jump_to(ip, op.jmp as usize);
                    self.b.switch_to_block(fall_blk);
                    self.jump_next(ip);

                    self.b.switch_to_block(slow);
                    self.emit_callout(ip, self.helpers.exec_op, Some(op.jmp as usize));
                } else {
                    self.emit_callout(ip, self.helpers.exec_op, Some(op.jmp as usize));
                }
            }
            Bool | BoolNot => {
                let invert = op.code == BoolNot;
                if let (Operand::Cv(s) | Operand::Tmp(s), Operand::Cv(d) | Operand::Tmp(d)) =
                    (op.op1, op.result)
                {
                    let slow = self.b.create_block();
                    self.guard_dst_plain(op.result, slow);
                    let tag = self.load_slot_tag(s);
                    let is_bool = self
                        .b
                        .ins()
                        .icmp_imm_s(IntCC::Equal, tag, ztag::BOOL as i64);
                    let b_blk = self.b.create_block();
                    let not_bool = self.b.create_block();
                    self.b.ins().brif(is_bool, b_blk, &[], not_bool, &[]);

                    let done_blk = self.b.create_block();
                    self.b.append_block_param(done_blk, types::I8);

                    self.b.switch_to_block(b_blk);
                    let bpay = self.load_slot_bool(s);
                    let res = if invert {
                        self.b.ins().icmp_imm_s(IntCC::Equal, bpay, 0)
                    } else {
                        self.b.ins().icmp_imm_s(IntCC::NotEqual, bpay, 0)
                    };
                    self.b.ins().jump(done_blk, &[res.into()]);

                    self.b.switch_to_block(not_bool);
                    let is_long = self
                        .b
                        .ins()
                        .icmp_imm_s(IntCC::Equal, tag, ztag::LONG as i64);
                    let l_blk = self.b.create_block();
                    let not_long = self.b.create_block();
                    self.b.ins().brif(is_long, l_blk, &[], not_long, &[]);

                    self.b.switch_to_block(l_blk);
                    let lpay = self.load_slot_pay(s);
                    let res = if invert {
                        self.b.ins().icmp_imm_s(IntCC::Equal, lpay, 0)
                    } else {
                        self.b.ins().icmp_imm_s(IntCC::NotEqual, lpay, 0)
                    };
                    self.b.ins().jump(done_blk, &[res.into()]);

                    self.b.switch_to_block(not_long);
                    let is_null = self
                        .b
                        .ins()
                        .icmp_imm_s(IntCC::Equal, tag, ztag::NULL as i64);
                    let n_blk = self.b.create_block();
                    self.b.ins().brif(is_null, n_blk, &[], slow, &[]);

                    self.b.switch_to_block(n_blk);
                    let nv = self.b.ins().iconst(types::I8, invert as i64);
                    self.b.ins().jump(done_blk, &[nv.into()]);

                    self.b.switch_to_block(done_blk);
                    let r = self.b.block_params(done_blk)[0];
                    self.clear_tmp_if_tmp(op.op1);
                    self.store_slot_bool(d, r);
                    self.jump_next(ip);

                    self.b.switch_to_block(slow);
                    self.emit_callout(ip, self.helpers.exec_op, None);
                } else {
                    self.emit_callout(ip, self.helpers.exec_op, None);
                }
            }
            Free => {
                if let Operand::Tmp(s) = op.op1 {
                    let tag = self.load_slot_tag(s);
                    let plain = self.b.ins().icmp_imm_s(
                        IntCC::UnsignedLessThanOrEqual,
                        tag,
                        ztag::DOUBLE as i64,
                    );
                    let plain_blk = self.b.create_block();
                    let rc_blk = self.b.create_block();
                    self.b.ins().brif(plain, plain_blk, &[], rc_blk, &[]);

                    self.b.switch_to_block(plain_blk);
                    let undef = self.b.ins().iconst(types::I8, ztag::UNDEF as i64);
                    self.store_slot_tag(s, undef);
                    self.jump_next(ip);

                    self.b.switch_to_block(rc_blk);
                    let is_str = self.b.ins().icmp_imm_s(IntCC::Equal, tag, ztag::STR as i64);
                    let str_blk = self.b.create_block();
                    let obj_blk = self.b.create_block();
                    self.b.ins().brif(is_str, str_blk, &[], obj_blk, &[]);

                    self.b.switch_to_block(str_blk);
                    let s_val = self.b.ins().iconst(types::I32, s as i64);
                    self.b
                        .ins()
                        .call(self.helpers.free_str_slot, &[self.slots_ptr, s_val]);
                    self.jump_next(ip);

                    self.b.switch_to_block(obj_blk);
                    let s_val2 = self.b.ins().iconst(types::I32, s as i64);
                    let next_ip = self.b.ins().iconst(types::I32, (ip + 1) as i64);
                    let call = self.b.ins().call(
                        self.helpers.free_slot,
                        &[self.vm_ptr, self.fi_val, self.slots_ptr, s_val2, next_ip],
                    );
                    let st = self.b.inst_results(call)[0];
                    let ok = self
                        .b
                        .ins()
                        .icmp_imm_s(IntCC::Equal, st, HYB_CONTINUE as i64);
                    let next_blk = if ip + 1 < self.ip_blocks.len() {
                        self.ip_blocks[ip + 1]
                    } else {
                        self.exit_block
                    };
                    self.b.ins().brif(ok, next_blk, &[], self.exit_block, &[]);
                } else {
                    self.jump_next(ip);
                }
            }
            Assign => {
                if op.result.is_unused()
                    && op.op2 != Operand::Path
                    && let Operand::Cv(dst) = op.op1
                {
                    let slow = self.b.create_block();
                    let handled = match op.op2 {
                        Operand::Const(c) => match self.oa.literals.get(c as usize) {
                            Some(Zval::Null) => {
                                self.prepare_dst_plain_or_str(dst, slow);
                                let t = self.b.ins().iconst(types::I8, ztag::NULL as i64);
                                self.store_slot_tag(dst, t);
                                true
                            }
                            Some(Zval::Bool(bv)) => {
                                self.prepare_dst_plain_or_str(dst, slow);
                                let b8 = self.b.ins().iconst(types::I8, *bv as i64);
                                self.store_slot_bool(dst, b8);
                                true
                            }
                            Some(Zval::Long(n)) => {
                                self.prepare_dst_plain_or_str(dst, slow);
                                let v = self.b.ins().iconst(types::I64, *n);
                                self.store_slot_long(dst, v);
                                true
                            }
                            Some(Zval::Double(d)) => {
                                self.prepare_dst_plain_or_str(dst, slow);
                                let t = self.b.ins().iconst(types::I8, ztag::DOUBLE as i64);
                                let p = self.b.ins().iconst(types::I64, d.to_bits() as i64);
                                self.store_slot_tag(dst, t);
                                self.store_slot_pay(dst, p);
                                true
                            }
                            Some(Zval::Str(_)) => {
                                self.prepare_dst_plain_or_str(dst, slow);
                                let src_p = self.b.ins().iadd_imm_s(self.lits_ptr, (c as i64) * 16);
                                let dst_p =
                                    self.b.ins().iadd_imm_s(self.slots_ptr, (dst as i64) * 16);
                                self.b
                                    .ins()
                                    .call(self.helpers.copy_rc_slot, &[src_p, dst_p]);
                                true
                            }
                            _ => false,
                        },
                        Operand::Tmp(src) => {
                            // Zero-refcount 16-byte move for ANY non-Undef, non-Ref Tmp
                            // into a plain scalar or Zval::Str CV slot!
                            let st = self.load_slot_tag(src);
                            let not_undef =
                                self.b
                                    .ins()
                                    .icmp_imm_s(IntCC::NotEqual, st, ztag::UNDEF as i64);
                            let not_ref =
                                self.b
                                    .ins()
                                    .icmp_imm_s(IntCC::NotEqual, st, ztag::REF as i64);
                            let ok = self.b.ins().band(not_undef, not_ref);
                            let move_blk = self.b.create_block();
                            self.b.ins().brif(ok, move_blk, &[], slow, &[]);
                            self.b.switch_to_block(move_blk);
                            let sp = self.load_slot_pay(src);
                            self.prepare_dst_plain_or_str(dst, slow);
                            self.store_slot_tag(dst, st);
                            self.store_slot_pay(dst, sp);
                            let undef = self.b.ins().iconst(types::I8, ztag::UNDEF as i64);
                            self.store_slot_tag(src, undef);
                            true
                        }
                        Operand::Cv(src) if src == dst => {
                            let st = self.load_slot_tag(src);
                            let not_undef =
                                self.b
                                    .ins()
                                    .icmp_imm_s(IntCC::NotEqual, st, ztag::UNDEF as i64);
                            let not_ref =
                                self.b
                                    .ins()
                                    .icmp_imm_s(IntCC::NotEqual, st, ztag::REF as i64);
                            let ok = self.b.ins().band(not_undef, not_ref);
                            let noop_blk = self.b.create_block();
                            self.b.ins().brif(ok, noop_blk, &[], slow, &[]);
                            self.b.switch_to_block(noop_blk);
                            true
                        }
                        Operand::Cv(src) => {
                            let st = self.load_slot_tag(src);
                            let ge_null = self.b.ins().icmp_imm_s(
                                IntCC::UnsignedGreaterThanOrEqual,
                                st,
                                ztag::NULL as i64,
                            );
                            let le_obj = self.b.ins().icmp_imm_s(
                                IntCC::UnsignedLessThanOrEqual,
                                st,
                                ztag::OBJ as i64,
                            );
                            let ok = self.b.ins().band(ge_null, le_obj);
                            let copy_blk = self.b.create_block();
                            self.b.ins().brif(ok, copy_blk, &[], slow, &[]);
                            self.b.switch_to_block(copy_blk);
                            self.prepare_dst_plain_or_str(dst, slow);
                            let is_plain = self.b.ins().icmp_imm_s(
                                IntCC::UnsignedLessThanOrEqual,
                                st,
                                ztag::DOUBLE as i64,
                            );
                            let plain_blk = self.b.create_block();
                            let rc_blk = self.b.create_block();
                            let done_blk = self.b.create_block();
                            self.b.ins().brif(is_plain, plain_blk, &[], rc_blk, &[]);

                            self.b.switch_to_block(plain_blk);
                            let sp = self.load_slot_pay(src);
                            self.store_slot_tag(dst, st);
                            self.store_slot_pay(dst, sp);
                            self.b.ins().jump(done_blk, &[]);

                            self.b.switch_to_block(rc_blk);
                            let src_p = self.b.ins().iadd_imm_s(self.slots_ptr, (src as i64) * 16);
                            let dst_p = self.b.ins().iadd_imm_s(self.slots_ptr, (dst as i64) * 16);
                            self.b
                                .ins()
                                .call(self.helpers.copy_rc_slot, &[src_p, dst_p]);
                            self.b.ins().jump(done_blk, &[]);

                            self.b.switch_to_block(done_blk);
                            true
                        }
                        _ => false,
                    };
                    if handled {
                        self.jump_next(ip);
                        self.b.switch_to_block(slow);
                        self.emit_callout(ip, self.helpers.exec_op, None);
                    } else {
                        self.b.ins().jump(slow, &[]);
                        self.b.switch_to_block(slow);
                        self.emit_callout(ip, self.helpers.exec_op, None);
                    }
                } else {
                    self.emit_callout(ip, self.helpers.exec_op, None);
                }
            }
            CopyTmp => {
                if let (Operand::Cv(src) | Operand::Tmp(src), Operand::Cv(dst) | Operand::Tmp(dst)) =
                    (op.op1, op.result)
                    && src != dst
                {
                    let slow = self.b.create_block();
                    self.guard_dst_plain(op.result, slow);
                    let st = self.load_slot_tag(src);
                    let le_obj = self.b.ins().icmp_imm_s(
                        IntCC::UnsignedLessThanOrEqual,
                        st,
                        ztag::OBJ as i64,
                    );
                    let ok_blk = self.b.create_block();
                    self.b.ins().brif(le_obj, ok_blk, &[], slow, &[]);
                    self.b.switch_to_block(ok_blk);
                    let is_plain = self.b.ins().icmp_imm_s(
                        IntCC::UnsignedLessThanOrEqual,
                        st,
                        ztag::DOUBLE as i64,
                    );
                    let plain_blk = self.b.create_block();
                    let rc_blk = self.b.create_block();
                    self.b.ins().brif(is_plain, plain_blk, &[], rc_blk, &[]);

                    self.b.switch_to_block(plain_blk);
                    let sp = self.load_slot_pay(src);
                    self.store_slot_tag(dst, st);
                    self.store_slot_pay(dst, sp);
                    self.jump_next(ip);

                    self.b.switch_to_block(rc_blk);
                    let src_p = self.b.ins().iadd_imm_s(self.slots_ptr, (src as i64) * 16);
                    let dst_p = self.b.ins().iadd_imm_s(self.slots_ptr, (dst as i64) * 16);
                    self.b
                        .ins()
                        .call(self.helpers.copy_rc_slot, &[src_p, dst_p]);
                    self.jump_next(ip);

                    self.b.switch_to_block(slow);
                    self.emit_callout(ip, self.helpers.exec_op, None);
                } else {
                    self.emit_callout(ip, self.helpers.exec_op, None);
                }
            }
            AssignOp => {
                if op.result.is_unused()
                    && let Operand::Cv(dst) = op.op1
                    && matches!(
                        crate::vm::paths::opcode_from_ext(op.ext),
                        Add | Sub | Mul | BwAnd | BwOr | BwXor
                    )
                {
                    let slow = self.b.create_block();
                    let dtag = self.load_slot_tag(dst);
                    let dst_long = self
                        .b
                        .ins()
                        .icmp_imm_s(IntCC::Equal, dtag, ztag::LONG as i64);
                    let c1 = self.b.create_block();
                    self.b.ins().brif(dst_long, c1, &[], slow, &[]);
                    self.b.switch_to_block(c1);
                    if let Some(rhs) = self.load_long_or_slow(op.op2, slow) {
                        let lhs = self.load_slot_pay(dst);
                        let res = match crate::vm::paths::opcode_from_ext(op.ext) {
                            Add => {
                                let (r, of) = self.b.ins().sadd_overflow(lhs, rhs);
                                let ok_blk = self.b.create_block();
                                self.b.ins().brif(of, slow, &[], ok_blk, &[]);
                                self.b.switch_to_block(ok_blk);
                                r
                            }
                            Sub => {
                                let (r, of) = self.b.ins().ssub_overflow(lhs, rhs);
                                let ok_blk = self.b.create_block();
                                self.b.ins().brif(of, slow, &[], ok_blk, &[]);
                                self.b.switch_to_block(ok_blk);
                                r
                            }
                            Mul => {
                                let (r, of) = self.b.ins().smul_overflow(lhs, rhs);
                                let ok_blk = self.b.create_block();
                                self.b.ins().brif(of, slow, &[], ok_blk, &[]);
                                self.b.switch_to_block(ok_blk);
                                r
                            }
                            BwAnd => self.b.ins().band(lhs, rhs),
                            BwOr => self.b.ins().bor(lhs, rhs),
                            BwXor => self.b.ins().bxor(lhs, rhs),
                            _ => unreachable!(),
                        };
                        self.clear_tmp_if_tmp(op.op2);
                        self.store_slot_pay(dst, res);
                        self.jump_next(ip);
                        self.b.switch_to_block(slow);
                        self.emit_callout(ip, self.helpers.exec_op, None);
                    } else {
                        self.b.ins().jump(slow, &[]);
                        self.b.switch_to_block(slow);
                        self.emit_callout(ip, self.helpers.exec_op, None);
                    }
                } else {
                    self.emit_callout(ip, self.helpers.exec_op, None);
                }
            }
            PreInc | PreDec | PostInc | PostDec => {
                if let Operand::Cv(s) = op.op1
                    && op.result != op.op1
                {
                    let slow = self.b.create_block();
                    self.guard_dst_plain(op.result, slow);
                    let tag = self.load_slot_tag(s);
                    let is_long = self
                        .b
                        .ins()
                        .icmp_imm_s(IntCC::Equal, tag, ztag::LONG as i64);
                    let c1 = self.b.create_block();
                    self.b.ins().brif(is_long, c1, &[], slow, &[]);
                    self.b.switch_to_block(c1);
                    let old = self.load_slot_pay(s);
                    let one = self.b.ins().iconst(types::I64, 1);
                    let (new, of) = if matches!(op.code, PreInc | PostInc) {
                        self.b.ins().sadd_overflow(old, one)
                    } else {
                        self.b.ins().ssub_overflow(old, one)
                    };
                    let ok_blk = self.b.create_block();
                    self.b.ins().brif(of, slow, &[], ok_blk, &[]);
                    self.b.switch_to_block(ok_blk);
                    self.store_slot_pay(s, new);
                    if let Operand::Cv(d) | Operand::Tmp(d) = op.result {
                        let out = if matches!(op.code, PreInc | PreDec) {
                            new
                        } else {
                            old
                        };
                        self.store_slot_long(d, out);
                    }
                    self.jump_next(ip);

                    self.b.switch_to_block(slow);
                    self.emit_callout(ip, self.helpers.exec_op, None);
                } else {
                    self.emit_callout(ip, self.helpers.exec_op, None);
                }
            }
            QmAssign => {
                if let Operand::Cv(dst) | Operand::Tmp(dst) = op.result {
                    let slow = self.b.create_block();
                    self.guard_dst_plain(op.result, slow);
                    let handled = match op.op1 {
                        Operand::Const(c) => match self.oa.literals.get(c as usize) {
                            Some(Zval::Null) => {
                                let t = self.b.ins().iconst(types::I8, ztag::NULL as i64);
                                self.store_slot_tag(dst, t);
                                true
                            }
                            Some(Zval::Bool(bv)) => {
                                let b8 = self.b.ins().iconst(types::I8, *bv as i64);
                                self.store_slot_bool(dst, b8);
                                true
                            }
                            Some(Zval::Long(n)) => {
                                let v = self.b.ins().iconst(types::I64, *n);
                                self.store_slot_long(dst, v);
                                true
                            }
                            Some(Zval::Double(d)) => {
                                let t = self.b.ins().iconst(types::I8, ztag::DOUBLE as i64);
                                let p = self.b.ins().iconst(types::I64, d.to_bits() as i64);
                                self.store_slot_tag(dst, t);
                                self.store_slot_pay(dst, p);
                                true
                            }
                            Some(Zval::Str(_)) => {
                                let src_p = self.b.ins().iadd_imm_s(self.lits_ptr, (c as i64) * 16);
                                let dst_p =
                                    self.b.ins().iadd_imm_s(self.slots_ptr, (dst as i64) * 16);
                                self.b
                                    .ins()
                                    .call(self.helpers.copy_rc_slot, &[src_p, dst_p]);
                                true
                            }
                            _ => false,
                        },
                        Operand::Tmp(src) => {
                            let st = self.load_slot_tag(src);
                            let not_undef =
                                self.b
                                    .ins()
                                    .icmp_imm_s(IntCC::NotEqual, st, ztag::UNDEF as i64);
                            let not_ref =
                                self.b
                                    .ins()
                                    .icmp_imm_s(IntCC::NotEqual, st, ztag::REF as i64);
                            let ok = self.b.ins().band(not_undef, not_ref);
                            let move_blk = self.b.create_block();
                            self.b.ins().brif(ok, move_blk, &[], slow, &[]);
                            self.b.switch_to_block(move_blk);
                            let sp = self.load_slot_pay(src);
                            self.store_slot_tag(dst, st);
                            self.store_slot_pay(dst, sp);
                            if src != dst {
                                let undef = self.b.ins().iconst(types::I8, ztag::UNDEF as i64);
                                self.store_slot_tag(src, undef);
                            }
                            true
                        }
                        Operand::Cv(src) => {
                            let st = self.load_slot_tag(src);
                            let ge_null = self.b.ins().icmp_imm_s(
                                IntCC::UnsignedGreaterThanOrEqual,
                                st,
                                ztag::NULL as i64,
                            );
                            let le_dbl = self.b.ins().icmp_imm_s(
                                IntCC::UnsignedLessThanOrEqual,
                                st,
                                ztag::DOUBLE as i64,
                            );
                            let ok = self.b.ins().band(ge_null, le_dbl);
                            let copy_blk = self.b.create_block();
                            self.b.ins().brif(ok, copy_blk, &[], slow, &[]);
                            self.b.switch_to_block(copy_blk);
                            let sp = self.load_slot_pay(src);
                            self.store_slot_tag(dst, st);
                            self.store_slot_pay(dst, sp);
                            true
                        }
                        _ => false,
                    };
                    if handled {
                        self.jump_next(ip);
                        self.b.switch_to_block(slow);
                        self.emit_callout(ip, self.helpers.exec_op, None);
                    } else {
                        self.b.ins().jump(slow, &[]);
                        self.b.switch_to_block(slow);
                        self.emit_callout(ip, self.helpers.exec_op, None);
                    }
                } else {
                    self.emit_callout(ip, self.helpers.exec_op, None);
                }
            }
            Add | Sub | Mul | Mod | BwAnd | BwOr | BwXor | IsEqual | IsNotEqual | IsSmaller
            | IsSmallerOrEqual | Spaceship => {
                if let Operand::Cv(dst) | Operand::Tmp(dst) = op.result {
                    let slow = self.b.create_block();
                    self.guard_dst_plain(op.result, slow);
                    if let (Some(lhs), Some(rhs)) = (
                        self.load_long_or_slow(op.op1, slow),
                        self.load_long_or_slow(op.op2, slow),
                    ) {
                        match op.code {
                            Add | Sub | Mul => {
                                let (r, of) = match op.code {
                                    Add => self.b.ins().sadd_overflow(lhs, rhs),
                                    Sub => self.b.ins().ssub_overflow(lhs, rhs),
                                    Mul => self.b.ins().smul_overflow(lhs, rhs),
                                    _ => unreachable!(),
                                };
                                let ok_blk = self.b.create_block();
                                self.b.ins().brif(of, slow, &[], ok_blk, &[]);
                                self.b.switch_to_block(ok_blk);
                                self.clear_tmp_if_tmp(op.op1);
                                self.clear_tmp_if_tmp(op.op2);
                                self.store_slot_long(dst, r);
                            }
                            Mod => {
                                let is_zero = self.b.ins().icmp_imm_s(IntCC::Equal, rhs, 0);
                                let is_neg1 = self.b.ins().icmp_imm_s(IntCC::Equal, rhs, -1);
                                let is_min = self.b.ins().icmp_imm_s(IntCC::Equal, lhs, i64::MIN);
                                let min_ov = self.b.ins().band(is_neg1, is_min);
                                let bad = self.b.ins().bor(is_zero, min_ov);
                                let ok_blk = self.b.create_block();
                                self.b.ins().brif(bad, slow, &[], ok_blk, &[]);
                                self.b.switch_to_block(ok_blk);
                                let r = self.b.ins().srem(lhs, rhs);
                                self.clear_tmp_if_tmp(op.op1);
                                self.clear_tmp_if_tmp(op.op2);
                                self.store_slot_long(dst, r);
                            }
                            BwAnd | BwOr | BwXor => {
                                let r = match op.code {
                                    BwAnd => self.b.ins().band(lhs, rhs),
                                    BwOr => self.b.ins().bor(lhs, rhs),
                                    BwXor => self.b.ins().bxor(lhs, rhs),
                                    _ => unreachable!(),
                                };
                                self.clear_tmp_if_tmp(op.op1);
                                self.clear_tmp_if_tmp(op.op2);
                                self.store_slot_long(dst, r);
                            }
                            IsEqual | IsNotEqual | IsSmaller | IsSmallerOrEqual => {
                                let cc = match op.code {
                                    IsEqual => IntCC::Equal,
                                    IsNotEqual => IntCC::NotEqual,
                                    IsSmaller => IntCC::SignedLessThan,
                                    IsSmallerOrEqual => IntCC::SignedLessThanOrEqual,
                                    _ => unreachable!(),
                                };
                                let b8 = self.b.ins().icmp(cc, lhs, rhs);
                                self.clear_tmp_if_tmp(op.op1);
                                self.clear_tmp_if_tmp(op.op2);
                                self.store_slot_bool(dst, b8);
                            }
                            Spaceship => {
                                let gt = self.b.ins().icmp(IntCC::SignedGreaterThan, lhs, rhs);
                                let lt = self.b.ins().icmp(IntCC::SignedLessThan, lhs, rhs);
                                let gt64 = self.b.ins().uextend(types::I64, gt);
                                let lt64 = self.b.ins().uextend(types::I64, lt);
                                let r = self.b.ins().isub(gt64, lt64);
                                self.clear_tmp_if_tmp(op.op1);
                                self.clear_tmp_if_tmp(op.op2);
                                self.store_slot_long(dst, r);
                            }
                            _ => unreachable!(),
                        }
                        self.jump_next(ip);
                        self.b.switch_to_block(slow);
                        self.emit_callout(ip, self.helpers.exec_op, None);
                    } else {
                        self.b.ins().jump(slow, &[]);
                        self.b.switch_to_block(slow);
                        self.emit_callout(ip, self.helpers.exec_op, None);
                    }
                } else {
                    self.emit_callout(ip, self.helpers.exec_op, None);
                }
            }
            IsIdentical | IsNotIdentical | CaseStrict => {
                self.lower_is_identical(ip, op);
            }
            Case => {
                // `switch ($x) { case 'word': ... }`: for non-numeric string literal
                // cases against a string, loose `==` equals `===` in PHP 8.
                if super::analyze::is_non_numeric_str_lit(self.oa, op.op2) {
                    self.lower_is_identical(ip, op);
                } else {
                    self.emit_callout(ip, self.helpers.exec_op, None);
                }
            }
            IssetIsEmptyCv => {
                if let (Operand::Cv(s), Operand::Cv(d) | Operand::Tmp(d)) = (op.op1, op.result) {
                    let is_empty = (op.ext & 1) != 0;
                    let slow = self.b.create_block();
                    self.guard_dst_plain(op.result, slow);
                    let tag = self.load_slot_tag(s);
                    let is_ref = self.b.ins().icmp_imm_s(IntCC::Equal, tag, ztag::REF as i64);
                    let non_ref = self.b.create_block();
                    self.b.ins().brif(is_ref, slow, &[], non_ref, &[]);
                    self.b.switch_to_block(non_ref);
                    if !is_empty {
                        // `isset($cv)`: true iff tag >= BOOL (i.e. not Undef, not Null).
                        let r = self.b.ins().icmp_imm_s(
                            IntCC::UnsignedGreaterThanOrEqual,
                            tag,
                            ztag::BOOL as i64,
                        );
                        self.store_slot_bool(d, r);
                        self.jump_next(ip);
                    } else {
                        // `empty($cv)`: fast path for Undef/Null/Bool/Long.
                        let le_null = self.b.ins().icmp_imm_s(
                            IntCC::UnsignedLessThanOrEqual,
                            tag,
                            ztag::NULL as i64,
                        );
                        let empty_true = self.b.create_block();
                        let check_bl = self.b.create_block();
                        self.b.ins().brif(le_null, empty_true, &[], check_bl, &[]);

                        self.b.switch_to_block(empty_true);
                        let t1 = self.b.ins().iconst(types::I8, 1);
                        self.store_slot_bool(d, t1);
                        self.jump_next(ip);

                        self.b.switch_to_block(check_bl);
                        let is_bool = self
                            .b
                            .ins()
                            .icmp_imm_s(IntCC::Equal, tag, ztag::BOOL as i64);
                        let b_blk = self.b.create_block();
                        let chk_l = self.b.create_block();
                        self.b.ins().brif(is_bool, b_blk, &[], chk_l, &[]);

                        self.b.switch_to_block(b_blk);
                        let bp = self.load_slot_bool(s);
                        let bz = self.b.ins().icmp_imm_s(IntCC::Equal, bp, 0);
                        self.store_slot_bool(d, bz);
                        self.jump_next(ip);

                        self.b.switch_to_block(chk_l);
                        let is_long = self
                            .b
                            .ins()
                            .icmp_imm_s(IntCC::Equal, tag, ztag::LONG as i64);
                        let bl_blk = self.b.create_block();
                        self.b.ins().brif(is_long, bl_blk, &[], slow, &[]);

                        self.b.switch_to_block(bl_blk);
                        let pay = self.load_slot_pay(s);
                        let is_z = self.b.ins().icmp_imm_s(IntCC::Equal, pay, 0);
                        self.store_slot_bool(d, is_z);
                        self.jump_next(ip);
                    }
                    self.b.switch_to_block(slow);
                    self.emit_callout(ip, self.helpers.exec_op, None);
                } else {
                    self.emit_callout(ip, self.helpers.exec_op, None);
                }
            }
            TypeCheck => {
                let m = op.ext;
                let single_tag = if m == mask::NULL {
                    Some(ztag::NULL)
                } else if m == mask::BOOL {
                    Some(ztag::BOOL)
                } else if m == mask::LONG {
                    Some(ztag::LONG)
                } else if m == mask::DOUBLE {
                    Some(ztag::DOUBLE)
                } else if m == mask::STRING {
                    Some(ztag::STR)
                } else if m == mask::ARRAY {
                    Some(ztag::ARR)
                } else if m == mask::OBJECT {
                    Some(ztag::OBJ)
                } else {
                    None
                };
                if let (Some(want), Operand::Cv(s), Operand::Cv(d) | Operand::Tmp(d)) =
                    (single_tag, op.op1, op.result)
                {
                    let slow = self.b.create_block();
                    self.guard_dst_plain(op.result, slow);
                    let tag = self.load_slot_tag(s);
                    let not_undef =
                        self.b
                            .ins()
                            .icmp_imm_s(IntCC::NotEqual, tag, ztag::UNDEF as i64);
                    let not_ref = self
                        .b
                        .ins()
                        .icmp_imm_s(IntCC::NotEqual, tag, ztag::REF as i64);
                    let ok = self.b.ins().band(not_undef, not_ref);
                    let fast = self.b.create_block();
                    self.b.ins().brif(ok, fast, &[], slow, &[]);
                    self.b.switch_to_block(fast);
                    let matched = self.b.ins().icmp_imm_s(IntCC::Equal, tag, want as i64);
                    self.store_slot_bool(d, matched);
                    self.jump_next(ip);

                    self.b.switch_to_block(slow);
                    self.emit_callout(ip, self.helpers.exec_op, None);
                } else {
                    self.emit_callout(ip, self.helpers.exec_op, None);
                }
            }
            InitFcallByName | InitNsFcallByName => {
                if !self.lower_init_fcall_intrinsic(ip, op) {
                    self.emit_callout(ip, self.helpers.init_fcall, None);
                }
            }
            InitMethodCall => {
                self.emit_callout(ip, self.helpers.init_method, None);
            }
            InitStaticMethodCall => {
                self.emit_callout(ip, self.helpers.init_static_method, None);
            }
            FetchObjR | FetchObjIs => {
                self.lower_fetch_obj(ip, op);
            }
            AssignObj => {
                self.lower_assign_obj(ip, op);
            }
            AssignObjOp => {
                self.lower_assign_obj_op(ip, op);
            }
            PreIncObj | PreDecObj | PostIncObj | PostDecObj => {
                self.lower_incdec_obj(ip, op);
            }
            FetchDimR | FetchDimIs | FetchDimFuncArg => {
                self.lower_fetch_dim(ip, op);
            }
            IssetIsEmptyDimObj => {
                self.lower_isset_dim(ip, op);
            }
            IssetIsEmptyPropObj => {
                self.lower_isset_prop(ip, op);
            }
            FetchConstant => {
                self.emit_callout(ip, self.helpers.fetch_const, None);
            }
            FetchClassConstant => {
                self.emit_callout(ip, self.helpers.fetch_class_const, None);
            }
            InitArray | AddArrayElement => {
                self.emit_callout(ip, self.helpers.init_add_array, None);
            }
            Count => {
                self.lower_count(ip, op);
            }
            Concat => {
                self.emit_callout(ip, self.helpers.concat, None);
            }
            SendVal | SendVarEx => {
                self.emit_callout(ip, self.helpers.send_val, None);
            }
            DoFcall => {
                self.emit_callout(ip, self.helpers.do_fcall, None);
            }
            Recv | RecvInit | RecvVariadic => {
                self.emit_callout(ip, self.helpers.recv, None);
            }
            VerifyReturnType => {
                self.emit_callout(ip, self.helpers.verify_ret, None);
            }
            Return | ReturnByRef => {
                let ip_val = self.b.ins().iconst(types::I32, ip as i64);
                let _ = self.b.ins().call(
                    self.helpers.ret,
                    &[self.vm_ptr, self.fi_val, self.oa_ptr, ip_val],
                );
                self.b.ins().jump(self.exit_block, &[]);
            }
            JmpNull => {
                if let Operand::Cv(s) | Operand::Tmp(s) = op.op1 {
                    let slow = self.b.create_block();
                    let tag = self.load_slot_tag(s);
                    let ge_bool = self.b.ins().icmp_imm_s(
                        IntCC::UnsignedGreaterThanOrEqual,
                        tag,
                        ztag::BOOL as i64,
                    );
                    let not_ref = self
                        .b
                        .ins()
                        .icmp_imm_s(IntCC::NotEqual, tag, ztag::REF as i64);
                    let non_null = self.b.ins().band(ge_bool, not_ref);
                    let fall_blk = self.b.create_block();
                    let maybe_null = self.b.create_block();
                    self.b.ins().brif(non_null, fall_blk, &[], maybe_null, &[]);

                    self.b.switch_to_block(fall_blk);
                    self.jump_next(ip);

                    self.b.switch_to_block(maybe_null);
                    let is_null = self
                        .b
                        .ins()
                        .icmp_imm_s(IntCC::Equal, tag, ztag::NULL as i64);
                    let null_blk = self.b.create_block();
                    self.b.ins().brif(is_null, null_blk, &[], slow, &[]);

                    self.b.switch_to_block(null_blk);
                    self.guard_dst_plain(op.result, slow);
                    self.clear_tmp_if_tmp(op.op1);
                    if let Operand::Cv(d) | Operand::Tmp(d) = op.result {
                        match op.ext & 3 {
                            crate::compile::expr::SC_ISSET => {
                                let z0 = self.b.ins().iconst(types::I8, 0);
                                self.store_slot_bool(d, z0);
                            }
                            crate::compile::expr::SC_EMPTY => {
                                let z1 = self.b.ins().iconst(types::I8, 1);
                                self.store_slot_bool(d, z1);
                            }
                            _ => {
                                let nt = self.b.ins().iconst(types::I8, ztag::NULL as i64);
                                self.store_slot_tag(d, nt);
                            }
                        }
                    }
                    self.jump_to(ip, op.jmp as usize);

                    self.b.switch_to_block(slow);
                    self.emit_callout(ip, self.helpers.exec_op, Some(op.jmp as usize));
                } else {
                    self.emit_callout(ip, self.helpers.exec_op, Some(op.jmp as usize));
                }
            }
            Coalesce => {
                if let (Operand::Cv(s) | Operand::Tmp(s), Operand::Cv(d) | Operand::Tmp(d)) =
                    (op.op1, op.result)
                {
                    let slow = self.b.create_block();
                    self.guard_dst_plain(op.result, slow);
                    let tag = self.load_slot_tag(s);
                    // Undef or Null -> fall through to RHS without jumping.
                    let is_nullish = self.b.ins().icmp_imm_s(
                        IntCC::UnsignedLessThanOrEqual,
                        tag,
                        ztag::NULL as i64,
                    );
                    let null_blk = self.b.create_block();
                    let non_null_blk = self.b.create_block();
                    self.b
                        .ins()
                        .brif(is_nullish, null_blk, &[], non_null_blk, &[]);

                    self.b.switch_to_block(null_blk);
                    self.clear_tmp_if_tmp(op.op1);
                    self.jump_next(ip);

                    self.b.switch_to_block(non_null_blk);
                    let ok = if matches!(op.op1, Operand::Tmp(_)) {
                        // Any non-Ref Tmp can be moved zero-copy to `dst`!
                        self.b
                            .ins()
                            .icmp_imm_s(IntCC::NotEqual, tag, ztag::REF as i64)
                    } else {
                        // Plain scalar Cv (Bool/Long/Double) copies directly with zero Rc touch.
                        self.b.ins().icmp_imm_s(
                            IntCC::UnsignedLessThanOrEqual,
                            tag,
                            ztag::DOUBLE as i64,
                        )
                    };
                    let take_blk = self.b.create_block();
                    self.b.ins().brif(ok, take_blk, &[], slow, &[]);
                    self.b.switch_to_block(take_blk);
                    let pay = self.load_slot_pay(s);
                    self.store_slot_tag(d, tag);
                    self.store_slot_pay(d, pay);
                    if let Operand::Tmp(ts) = op.op1
                        && ts != d
                    {
                        let undef = self.b.ins().iconst(types::I8, ztag::UNDEF as i64);
                        self.store_slot_tag(ts, undef);
                    }
                    self.jump_to(ip, op.jmp as usize);

                    self.b.switch_to_block(slow);
                    self.emit_callout(ip, self.helpers.exec_op, Some(op.jmp as usize));
                } else {
                    self.emit_callout(ip, self.helpers.exec_op, Some(op.jmp as usize));
                }
            }
            FeFetchR | FeFetchRw => {
                self.emit_callout(ip, self.helpers.fe_fetch, Some(op.jmp as usize));
            }
            FeResetR | FeResetRw | JmpSet | FastCall => {
                self.emit_callout(ip, self.helpers.exec_op, Some(op.jmp as usize));
            }
            _ => {
                self.emit_callout(ip, self.helpers.exec_op, None);
            }
        }
    }

    /// Load `*const ZObject` for `$this` (`Operand::Unused`) or a `Zval::Obj` CV slot,
    /// branching to `slow` if null or not an object.
    fn load_obj_ptr_or_slow(&mut self, op1: Operand, slow: Block) -> Option<Value> {
        match op1 {
            Operand::Unused => {
                let non_null = self
                    .b
                    .ins()
                    .icmp_imm_s(IntCC::NotEqual, self.this_obj_ptr, 0);
                let ok = self.b.create_block();
                self.b.ins().brif(non_null, ok, &[], slow, &[]);
                self.b.switch_to_block(ok);
                Some(self.this_obj_ptr)
            }
            Operand::Cv(ci) => {
                let tag = self.load_slot_tag(ci);
                let is_obj = self.b.ins().icmp_imm_s(IntCC::Equal, tag, ztag::OBJ as i64);
                let ok = self.b.create_block();
                self.b.ins().brif(is_obj, ok, &[], slow, &[]);
                self.b.switch_to_block(ok);
                let pay = self.load_slot_pay(ci);
                Some(self.b.ins().iadd_imm_s(pay, self.layout.rc_val_off as i64))
            }
            _ => None,
        }
    }

    /// Native inline fast path for `FetchObjR` / `FetchObjIs` via `FastPropSlot`
    /// (zero C-ABI call for plain scalars; direct `copy_rc_slot` for Str/Arr/Obj).
    fn lower_fetch_obj(&mut self, ip: usize, op: &Op) {
        let (Operand::Cv(dst) | Operand::Tmp(dst)) = op.result else {
            self.emit_callout(ip, self.helpers.fetch_obj, None);
            return;
        };
        if !matches!(op.op2, Operand::Const(_))
            || !matches!(op.op1, Operand::Unused | Operand::Cv(_))
        {
            self.emit_callout(ip, self.helpers.fetch_obj, None);
            return;
        }
        let slow = self.b.create_block();
        self.guard_dst_plain(op.result, slow);
        let Some(obj_ptr) = self.load_obj_ptr_or_slow(op.op1, slow) else {
            self.b.ins().jump(slow, &[]);
            self.b.switch_to_block(slow);
            self.emit_callout(ip, self.helpers.fetch_obj, None);
            return;
        };

        // Check non-lazy object flags.
        let flags = self.b.ins().load(
            types::I32,
            MemFlagsData::trusted(),
            obj_ptr,
            self.layout.obj_flags_off,
        );
        let lazy_mask =
            (crate::object::oflags::LAZY_PROXY | crate::object::oflags::LAZY_GHOST) as i64;
        let lazy_bits = self.b.ins().band_imm_s(flags, lazy_mask);
        let not_lazy = self.b.ins().icmp_imm_s(IntCC::Equal, lazy_bits, 0);
        let c1 = self.b.create_block();
        self.b.ins().brif(not_lazy, c1, &[], slow, &[]);
        self.b.switch_to_block(c1);

        // Verify `ClassEntry::id` and `Frame::scope` against `fast_prop_cache[ip]`.
        let ce_rc = self.b.ins().load(
            types::I64,
            MemFlagsData::trusted(),
            obj_ptr,
            self.layout.obj_ce_off,
        );
        let ce_ptr = self
            .b
            .ins()
            .iadd_imm_s(ce_rc, self.layout.rc_val_off as i64);
        let obj_ce_id = self.b.ins().load(
            types::I32,
            MemFlagsData::trusted(),
            ce_ptr,
            self.layout.ce_id_off,
        );
        let fp_off = (ip as i32) * 16;
        let cached_ce = self.b.ins().load(
            types::I32,
            MemFlagsData::trusted(),
            self.fast_props_ptr,
            fp_off,
        );
        let cached_scope = self.b.ins().load(
            types::I32,
            MemFlagsData::trusted(),
            self.fast_props_ptr,
            fp_off + 4,
        );
        let ce_ok = self.b.ins().icmp(IntCC::Equal, obj_ce_id, cached_ce);
        let sc_ok = self
            .b
            .ins()
            .icmp(IntCC::Equal, self.frame_scope_id, cached_scope);
        let cache_hit = self.b.ins().band(ce_ok, sc_ok);
        let c2 = self.b.create_block();
        self.b.ins().brif(cache_hit, c2, &[], slow, &[]);
        self.b.switch_to_block(c2);

        // Ensure `o.props` RefCell is not mutably borrowed (`borrow >= 0`).
        let borrow = self.b.ins().load(
            types::I64,
            MemFlagsData::trusted(),
            obj_ptr,
            self.layout.obj_props_borrow_off,
        );
        let read_ok = self
            .b
            .ins()
            .icmp_imm_s(IntCC::SignedGreaterThanOrEqual, borrow, 0);
        let c3 = self.b.create_block();
        self.b.ins().brif(read_ok, c3, &[], slow, &[]);
        self.b.switch_to_block(c3);

        // Compute `&o.props[slot]` and read tag.
        let prop_slot32 = self.b.ins().load(
            types::I32,
            MemFlagsData::trusted(),
            self.fast_props_ptr,
            fp_off + 8,
        );
        let prop_slot64 = self.b.ins().uextend(types::I64, prop_slot32);
        let sh4 = self.b.ins().iconst(types::I64, 4);
        let prop_bytes = self.b.ins().ishl(prop_slot64, sh4);
        let props_data = self.b.ins().load(
            types::I64,
            MemFlagsData::trusted(),
            obj_ptr,
            self.layout.obj_props_vec_off + self.layout.vec_zval_ptr_off,
        );
        let prop_ptr = self.b.ins().iadd(props_data, prop_bytes);
        let ptag = self
            .b
            .ins()
            .load(types::I8, MemFlagsData::trusted(), prop_ptr, 0);

        // Fast scalar path: `NULL..=DOUBLE` -> zero C-ABI call!
        let ge_null =
            self.b
                .ins()
                .icmp_imm_s(IntCC::UnsignedGreaterThanOrEqual, ptag, ztag::NULL as i64);
        let le_dbl =
            self.b
                .ins()
                .icmp_imm_s(IntCC::UnsignedLessThanOrEqual, ptag, ztag::DOUBLE as i64);
        let is_plain = self.b.ins().band(ge_null, le_dbl);
        let plain_blk = self.b.create_block();
        let rc_chk = self.b.create_block();
        self.b.ins().brif(is_plain, plain_blk, &[], rc_chk, &[]);

        self.b.switch_to_block(plain_blk);
        let ppay = self
            .b
            .ins()
            .load(types::I64, MemFlagsData::trusted(), prop_ptr, 8);
        self.store_slot_tag(dst, ptag);
        self.store_slot_pay(dst, ppay);
        self.jump_next(ip);

        // Refcounted non-Ref path (`Str`/`Arr`/`Obj`) -> tiny `copy_rc_slot`.
        self.b.switch_to_block(rc_chk);
        let ge_str =
            self.b
                .ins()
                .icmp_imm_s(IntCC::UnsignedGreaterThanOrEqual, ptag, ztag::STR as i64);
        let le_obj =
            self.b
                .ins()
                .icmp_imm_s(IntCC::UnsignedLessThanOrEqual, ptag, ztag::OBJ as i64);
        let is_rc = self.b.ins().band(ge_str, le_obj);
        let rc_blk = self.b.create_block();
        self.b.ins().brif(is_rc, rc_blk, &[], slow, &[]);

        self.b.switch_to_block(rc_blk);
        let dst_p = self.b.ins().iadd_imm_s(self.slots_ptr, (dst as i64) * 16);
        self.b
            .ins()
            .call(self.helpers.copy_rc_slot, &[prop_ptr, dst_p]);
        self.jump_next(ip);

        self.b.switch_to_block(slow);
        self.emit_callout(ip, self.helpers.fetch_obj, None);
    }

    /// Native inline fast path for `AssignObj` (`$this->p = scalar | str`) via `FastPropSlot`
    /// (zero C-ABI call for plain scalars and `Tmp(Str)` moves; `free_str_ptr` when overwriting
    /// an existing `Zval::Str`; `copy_rc_slot` for `Cv(Str)` / `Const(Str)`).
    fn lower_assign_obj(&mut self, ip: usize, op: &Op) {
        if op.ext != 0
            || !op.result.is_unused()
            || !matches!(op.op2, Operand::Const(_))
            || !matches!(op.op1, Operand::Unused | Operand::Cv(_))
            || ip + 1 >= self.oa.ops.len()
            || self.oa.ops[ip + 1].code != Opcode::OpData
        {
            self.emit_callout(ip, self.helpers.assign_obj, None);
            return;
        }
        let data_op = self.oa.ops[ip + 1].op1;
        let slow = self.b.create_block();

        enum AssignSrc {
            Plain(Value, Value),
            ConstStr(u32, Value),
            TmpPlainOrStr(u32, Value, Value),
            CvPlainOrStr(u32, Value, Value),
        }

        // Load source `(vtag, ...)` first (`Null..=Str`).
        let src = match data_op {
            Operand::Const(ci) => match self.oa.literals.get(ci as usize) {
                Some(Zval::Null) => Some(AssignSrc::Plain(
                    self.b.ins().iconst(types::I8, ztag::NULL as i64),
                    self.b.ins().iconst(types::I64, 0),
                )),
                Some(Zval::Bool(bv)) => Some(AssignSrc::Plain(
                    self.b.ins().iconst(types::I8, ztag::BOOL as i64),
                    self.b.ins().iconst(types::I64, *bv as i64),
                )),
                Some(Zval::Long(n)) => Some(AssignSrc::Plain(
                    self.b.ins().iconst(types::I8, ztag::LONG as i64),
                    self.b.ins().iconst(types::I64, *n),
                )),
                Some(Zval::Double(d)) => Some(AssignSrc::Plain(
                    self.b.ins().iconst(types::I8, ztag::DOUBLE as i64),
                    self.b.ins().iconst(types::I64, d.to_bits() as i64),
                )),
                Some(Zval::Str(_)) => Some(AssignSrc::ConstStr(
                    ci,
                    self.b.ins().iconst(types::I8, ztag::STR as i64),
                )),
                _ => None,
            },
            Operand::Tmp(si) => {
                let vt = self.load_slot_tag(si);
                let ge_null = self.b.ins().icmp_imm_s(
                    IntCC::UnsignedGreaterThanOrEqual,
                    vt,
                    ztag::NULL as i64,
                );
                let le_str =
                    self.b
                        .ins()
                        .icmp_imm_s(IntCC::UnsignedLessThanOrEqual, vt, ztag::STR as i64);
                let ok = self.b.ins().band(ge_null, le_str);
                let c = self.b.create_block();
                self.b.ins().brif(ok, c, &[], slow, &[]);
                self.b.switch_to_block(c);
                let vp = self.load_slot_pay(si);
                Some(AssignSrc::TmpPlainOrStr(si, vt, vp))
            }
            Operand::Cv(si) => {
                let vt = self.load_slot_tag(si);
                let ge_null = self.b.ins().icmp_imm_s(
                    IntCC::UnsignedGreaterThanOrEqual,
                    vt,
                    ztag::NULL as i64,
                );
                let le_str =
                    self.b
                        .ins()
                        .icmp_imm_s(IntCC::UnsignedLessThanOrEqual, vt, ztag::STR as i64);
                let ok = self.b.ins().band(ge_null, le_str);
                let c = self.b.create_block();
                self.b.ins().brif(ok, c, &[], slow, &[]);
                self.b.switch_to_block(c);
                let vp = self.load_slot_pay(si);
                Some(AssignSrc::CvPlainOrStr(si, vt, vp))
            }
            _ => None,
        };
        let Some(src) = src else {
            self.b.ins().jump(slow, &[]);
            self.b.switch_to_block(slow);
            self.emit_callout(ip, self.helpers.assign_obj, None);
            return;
        };
        let vtag = match src {
            AssignSrc::Plain(t, _)
            | AssignSrc::ConstStr(_, t)
            | AssignSrc::TmpPlainOrStr(_, t, _)
            | AssignSrc::CvPlainOrStr(_, t, _) => t,
        };

        let Some(obj_ptr) = self.load_obj_ptr_or_slow(op.op1, slow) else {
            self.b.ins().jump(slow, &[]);
            self.b.switch_to_block(slow);
            self.emit_callout(ip, self.helpers.assign_obj, None);
            return;
        };

        // Check non-lazy object flags.
        let flags = self.b.ins().load(
            types::I32,
            MemFlagsData::trusted(),
            obj_ptr,
            self.layout.obj_flags_off,
        );
        let lazy_mask =
            (crate::object::oflags::LAZY_PROXY | crate::object::oflags::LAZY_GHOST) as i64;
        let lazy_bits = self.b.ins().band_imm_s(flags, lazy_mask);
        let not_lazy = self.b.ins().icmp_imm_s(IntCC::Equal, lazy_bits, 0);
        let c1 = self.b.create_block();
        self.b.ins().brif(not_lazy, c1, &[], slow, &[]);
        self.b.switch_to_block(c1);

        // Verify `ClassEntry::id`, `Frame::scope`, and `write_tag_mask`.
        let ce_rc = self.b.ins().load(
            types::I64,
            MemFlagsData::trusted(),
            obj_ptr,
            self.layout.obj_ce_off,
        );
        let ce_ptr = self
            .b
            .ins()
            .iadd_imm_s(ce_rc, self.layout.rc_val_off as i64);
        let obj_ce_id = self.b.ins().load(
            types::I32,
            MemFlagsData::trusted(),
            ce_ptr,
            self.layout.ce_id_off,
        );
        let fp_off = (ip as i32) * 16;
        let cached_ce = self.b.ins().load(
            types::I32,
            MemFlagsData::trusted(),
            self.fast_props_ptr,
            fp_off,
        );
        let cached_scope = self.b.ins().load(
            types::I32,
            MemFlagsData::trusted(),
            self.fast_props_ptr,
            fp_off + 4,
        );
        let wmask = self.b.ins().load(
            types::I32,
            MemFlagsData::trusted(),
            self.fast_props_ptr,
            fp_off + 12,
        );
        let one32 = self.b.ins().iconst(types::I32, 1);
        let vtag32 = self.b.ins().uextend(types::I32, vtag);
        let vbit = self.b.ins().ishl(one32, vtag32);
        let wbit_ok = self.b.ins().band(wmask, vbit);
        let type_ok = self.b.ins().icmp_imm_s(IntCC::NotEqual, wbit_ok, 0);
        let ce_ok = self.b.ins().icmp(IntCC::Equal, obj_ce_id, cached_ce);
        let sc_ok = self
            .b
            .ins()
            .icmp(IntCC::Equal, self.frame_scope_id, cached_scope);
        let cs_ok = self.b.ins().band(ce_ok, sc_ok);
        let all_ok = self.b.ins().band(cs_ok, type_ok);
        let c2 = self.b.create_block();
        self.b.ins().brif(all_ok, c2, &[], slow, &[]);
        self.b.switch_to_block(c2);

        // Ensure `o.props` RefCell is completely unborrowed (`borrow == 0`).
        let borrow = self.b.ins().load(
            types::I64,
            MemFlagsData::trusted(),
            obj_ptr,
            self.layout.obj_props_borrow_off,
        );
        let unborrowed = self.b.ins().icmp_imm_s(IntCC::Equal, borrow, 0);
        let c3 = self.b.create_block();
        self.b.ins().brif(unborrowed, c3, &[], slow, &[]);
        self.b.switch_to_block(c3);

        // Ensure existing property slot holds an initialized scalar (`NULL..=DOUBLE`) or `STR`.
        let prop_slot32 = self.b.ins().load(
            types::I32,
            MemFlagsData::trusted(),
            self.fast_props_ptr,
            fp_off + 8,
        );
        let prop_slot64 = self.b.ins().uextend(types::I64, prop_slot32);
        let sh4 = self.b.ins().iconst(types::I64, 4);
        let prop_bytes = self.b.ins().ishl(prop_slot64, sh4);
        let props_data = self.b.ins().load(
            types::I64,
            MemFlagsData::trusted(),
            obj_ptr,
            self.layout.obj_props_vec_off + self.layout.vec_zval_ptr_off,
        );
        let prop_ptr = self.b.ins().iadd(props_data, prop_bytes);
        let cur_tag = self
            .b
            .ins()
            .load(types::I8, MemFlagsData::trusted(), prop_ptr, 0);
        let cur_ge_null = self.b.ins().icmp_imm_s(
            IntCC::UnsignedGreaterThanOrEqual,
            cur_tag,
            ztag::NULL as i64,
        );
        let cur_le_dbl =
            self.b
                .ins()
                .icmp_imm_s(IntCC::UnsignedLessThanOrEqual, cur_tag, ztag::DOUBLE as i64);
        let cur_plain = self.b.ins().band(cur_ge_null, cur_le_dbl);
        let store_blk = self.b.create_block();
        let chk_cur_str = self.b.create_block();
        self.b
            .ins()
            .brif(cur_plain, store_blk, &[], chk_cur_str, &[]);

        self.b.switch_to_block(chk_cur_str);
        let cur_is_str = self
            .b
            .ins()
            .icmp_imm_s(IntCC::Equal, cur_tag, ztag::STR as i64);
        let free_cur_str = self.b.create_block();
        self.b.ins().brif(cur_is_str, free_cur_str, &[], slow, &[]);

        // All guards have passed: safe to drop existing `Zval::Str` at `prop_ptr` (cannot throw/dtor).
        self.b.switch_to_block(free_cur_str);
        self.b.ins().call(self.helpers.free_str_ptr, &[prop_ptr]);
        self.b.ins().jump(store_blk, &[]);

        self.b.switch_to_block(store_blk);
        match src {
            AssignSrc::Plain(vt, vp) => {
                self.b.ins().store(MemFlagsData::trusted(), vt, prop_ptr, 0);
                self.b.ins().store(MemFlagsData::trusted(), vp, prop_ptr, 8);
            }
            AssignSrc::ConstStr(ci, _) => {
                let src_p = self.b.ins().iadd_imm_s(self.lits_ptr, (ci as i64) * 16);
                self.b
                    .ins()
                    .call(self.helpers.copy_rc_slot, &[src_p, prop_ptr]);
            }
            AssignSrc::TmpPlainOrStr(si, vt, vp) => {
                // Zero-refcount move from Frame::slots[si] into heap ZObject::props[slot].
                self.b.ins().store(MemFlagsData::trusted(), vt, prop_ptr, 0);
                self.b.ins().store(MemFlagsData::trusted(), vp, prop_ptr, 8);
                let undef = self.b.ins().iconst(types::I8, ztag::UNDEF as i64);
                self.store_slot_tag(si, undef);
            }
            AssignSrc::CvPlainOrStr(si, vt, vp) => {
                let is_str = self.b.ins().icmp_imm_s(IntCC::Equal, vt, ztag::STR as i64);
                let cv_str_blk = self.b.create_block();
                let cv_plain_blk = self.b.create_block();
                let done_blk = self.b.create_block();
                self.b
                    .ins()
                    .brif(is_str, cv_str_blk, &[], cv_plain_blk, &[]);

                self.b.switch_to_block(cv_plain_blk);
                self.b.ins().store(MemFlagsData::trusted(), vt, prop_ptr, 0);
                self.b.ins().store(MemFlagsData::trusted(), vp, prop_ptr, 8);
                self.b.ins().jump(done_blk, &[]);

                self.b.switch_to_block(cv_str_blk);
                let src_p = self.b.ins().iadd_imm_s(self.slots_ptr, (si as i64) * 16);
                self.b
                    .ins()
                    .call(self.helpers.copy_rc_slot, &[src_p, prop_ptr]);
                self.b.ins().jump(done_blk, &[]);

                self.b.switch_to_block(done_blk);
            }
        }
        self.jump_to(ip, ip + 2);

        self.b.switch_to_block(slow);
        self.emit_callout(ip, self.helpers.assign_obj, None);
    }

    /// Native inline fast path for integer `AssignObjOp` (`$this->p += $n`, `-=`, `*=`, `&=`, `|=`, `^=`)
    /// via `FastPropSlot` (zero C-ABI call, zero `RefCell::borrow_mut()`).
    fn lower_assign_obj_op(&mut self, ip: usize, op: &Op) {
        let bin_op = crate::vm::paths::opcode_from_ext(op.ext);
        if !matches!(
            bin_op,
            Opcode::Add | Opcode::Sub | Opcode::Mul | Opcode::BwAnd | Opcode::BwOr | Opcode::BwXor
        ) || !matches!(op.op2, Operand::Const(_))
            || !matches!(op.op1, Operand::Unused | Operand::Cv(_))
            || ip + 1 >= self.oa.ops.len()
            || self.oa.ops[ip + 1].code != Opcode::OpData
        {
            self.emit_callout(ip, self.helpers.assign_obj, None);
            return;
        }
        let data_op = self.oa.ops[ip + 1].op1;
        let slow = self.b.create_block();
        self.guard_dst_plain(op.result, slow);
        let Some(rhs) = self.load_long_or_slow(data_op, slow) else {
            self.b.ins().jump(slow, &[]);
            self.b.switch_to_block(slow);
            self.emit_callout(ip, self.helpers.assign_obj, None);
            return;
        };
        let Some(obj_ptr) = self.load_obj_ptr_or_slow(op.op1, slow) else {
            self.b.ins().jump(slow, &[]);
            self.b.switch_to_block(slow);
            self.emit_callout(ip, self.helpers.assign_obj, None);
            return;
        };

        let flags = self.b.ins().load(
            types::I32,
            MemFlagsData::trusted(),
            obj_ptr,
            self.layout.obj_flags_off,
        );
        let lazy_mask =
            (crate::object::oflags::LAZY_PROXY | crate::object::oflags::LAZY_GHOST) as i64;
        let lazy_bits = self.b.ins().band_imm_s(flags, lazy_mask);
        let not_lazy = self.b.ins().icmp_imm_s(IntCC::Equal, lazy_bits, 0);
        let c1 = self.b.create_block();
        self.b.ins().brif(not_lazy, c1, &[], slow, &[]);
        self.b.switch_to_block(c1);

        let ce_rc = self.b.ins().load(
            types::I64,
            MemFlagsData::trusted(),
            obj_ptr,
            self.layout.obj_ce_off,
        );
        let ce_ptr = self
            .b
            .ins()
            .iadd_imm_s(ce_rc, self.layout.rc_val_off as i64);
        let obj_ce_id = self.b.ins().load(
            types::I32,
            MemFlagsData::trusted(),
            ce_ptr,
            self.layout.ce_id_off,
        );
        let fp_off = (ip as i32) * 16;
        let cached_ce = self.b.ins().load(
            types::I32,
            MemFlagsData::trusted(),
            self.fast_props_ptr,
            fp_off,
        );
        let cached_scope = self.b.ins().load(
            types::I32,
            MemFlagsData::trusted(),
            self.fast_props_ptr,
            fp_off + 4,
        );
        let wmask = self.b.ins().load(
            types::I32,
            MemFlagsData::trusted(),
            self.fast_props_ptr,
            fp_off + 12,
        );
        let wbit_ok = self.b.ins().band_imm_s(wmask, (1u32 << ztag::LONG) as i64);
        let type_ok = self.b.ins().icmp_imm_s(IntCC::NotEqual, wbit_ok, 0);
        let ce_ok = self.b.ins().icmp(IntCC::Equal, obj_ce_id, cached_ce);
        let sc_ok = self
            .b
            .ins()
            .icmp(IntCC::Equal, self.frame_scope_id, cached_scope);
        let cs_ok = self.b.ins().band(ce_ok, sc_ok);
        let all_ok = self.b.ins().band(cs_ok, type_ok);
        let c2 = self.b.create_block();
        self.b.ins().brif(all_ok, c2, &[], slow, &[]);
        self.b.switch_to_block(c2);

        let borrow = self.b.ins().load(
            types::I64,
            MemFlagsData::trusted(),
            obj_ptr,
            self.layout.obj_props_borrow_off,
        );
        let unborrowed = self.b.ins().icmp_imm_s(IntCC::Equal, borrow, 0);
        let c3 = self.b.create_block();
        self.b.ins().brif(unborrowed, c3, &[], slow, &[]);
        self.b.switch_to_block(c3);

        let prop_slot32 = self.b.ins().load(
            types::I32,
            MemFlagsData::trusted(),
            self.fast_props_ptr,
            fp_off + 8,
        );
        let prop_slot64 = self.b.ins().uextend(types::I64, prop_slot32);
        let sh4 = self.b.ins().iconst(types::I64, 4);
        let prop_bytes = self.b.ins().ishl(prop_slot64, sh4);
        let props_data = self.b.ins().load(
            types::I64,
            MemFlagsData::trusted(),
            obj_ptr,
            self.layout.obj_props_vec_off + self.layout.vec_zval_ptr_off,
        );
        let prop_ptr = self.b.ins().iadd(props_data, prop_bytes);
        let cur_tag = self
            .b
            .ins()
            .load(types::I8, MemFlagsData::trusted(), prop_ptr, 0);
        let is_long = self
            .b
            .ins()
            .icmp_imm_s(IntCC::Equal, cur_tag, ztag::LONG as i64);
        let c4 = self.b.create_block();
        self.b.ins().brif(is_long, c4, &[], slow, &[]);
        self.b.switch_to_block(c4);

        let lhs = self
            .b
            .ins()
            .load(types::I64, MemFlagsData::trusted(), prop_ptr, 8);
        let res = match bin_op {
            Opcode::Add => {
                let (r, of) = self.b.ins().sadd_overflow(lhs, rhs);
                let ok_blk = self.b.create_block();
                self.b.ins().brif(of, slow, &[], ok_blk, &[]);
                self.b.switch_to_block(ok_blk);
                r
            }
            Opcode::Sub => {
                let (r, of) = self.b.ins().ssub_overflow(lhs, rhs);
                let ok_blk = self.b.create_block();
                self.b.ins().brif(of, slow, &[], ok_blk, &[]);
                self.b.switch_to_block(ok_blk);
                r
            }
            Opcode::Mul => {
                let (r, of) = self.b.ins().smul_overflow(lhs, rhs);
                let ok_blk = self.b.create_block();
                self.b.ins().brif(of, slow, &[], ok_blk, &[]);
                self.b.switch_to_block(ok_blk);
                r
            }
            Opcode::BwAnd => self.b.ins().band(lhs, rhs),
            Opcode::BwOr => self.b.ins().bor(lhs, rhs),
            Opcode::BwXor => self.b.ins().bxor(lhs, rhs),
            _ => unreachable!(),
        };
        self.b
            .ins()
            .store(MemFlagsData::trusted(), res, prop_ptr, 8);
        self.clear_tmp_if_tmp(data_op);
        if let Operand::Cv(d) | Operand::Tmp(d) = op.result {
            self.store_slot_long(d, res);
        }
        self.jump_to(ip, ip + 2);

        self.b.switch_to_block(slow);
        self.emit_callout(ip, self.helpers.assign_obj, None);
    }

    /// Native inline fast path for `PreIncObj` / `PreDecObj` / `PostIncObj` / `PostDecObj`
    /// (`$this->pos++`, `--$obj->depth`) via `FastPropSlot` (zero C-ABI call).
    fn lower_incdec_obj(&mut self, ip: usize, op: &Op) {
        if !matches!(op.op2, Operand::Const(_))
            || !matches!(op.op1, Operand::Unused | Operand::Cv(_))
        {
            self.emit_callout(ip, self.helpers.exec_op, None);
            return;
        }
        let slow = self.b.create_block();
        self.guard_dst_plain(op.result, slow);
        let Some(obj_ptr) = self.load_obj_ptr_or_slow(op.op1, slow) else {
            self.b.ins().jump(slow, &[]);
            self.b.switch_to_block(slow);
            self.emit_callout(ip, self.helpers.exec_op, None);
            return;
        };

        let flags = self.b.ins().load(
            types::I32,
            MemFlagsData::trusted(),
            obj_ptr,
            self.layout.obj_flags_off,
        );
        let lazy_mask =
            (crate::object::oflags::LAZY_PROXY | crate::object::oflags::LAZY_GHOST) as i64;
        let lazy_bits = self.b.ins().band_imm_s(flags, lazy_mask);
        let not_lazy = self.b.ins().icmp_imm_s(IntCC::Equal, lazy_bits, 0);
        let c1 = self.b.create_block();
        self.b.ins().brif(not_lazy, c1, &[], slow, &[]);
        self.b.switch_to_block(c1);

        let ce_rc = self.b.ins().load(
            types::I64,
            MemFlagsData::trusted(),
            obj_ptr,
            self.layout.obj_ce_off,
        );
        let ce_ptr = self
            .b
            .ins()
            .iadd_imm_s(ce_rc, self.layout.rc_val_off as i64);
        let obj_ce_id = self.b.ins().load(
            types::I32,
            MemFlagsData::trusted(),
            ce_ptr,
            self.layout.ce_id_off,
        );
        let fp_off = (ip as i32) * 16;
        let cached_ce = self.b.ins().load(
            types::I32,
            MemFlagsData::trusted(),
            self.fast_props_ptr,
            fp_off,
        );
        let cached_scope = self.b.ins().load(
            types::I32,
            MemFlagsData::trusted(),
            self.fast_props_ptr,
            fp_off + 4,
        );
        let wmask = self.b.ins().load(
            types::I32,
            MemFlagsData::trusted(),
            self.fast_props_ptr,
            fp_off + 12,
        );
        let wbit_ok = self.b.ins().band_imm_s(wmask, (1u32 << ztag::LONG) as i64);
        let type_ok = self.b.ins().icmp_imm_s(IntCC::NotEqual, wbit_ok, 0);
        let ce_ok = self.b.ins().icmp(IntCC::Equal, obj_ce_id, cached_ce);
        let sc_ok = self
            .b
            .ins()
            .icmp(IntCC::Equal, self.frame_scope_id, cached_scope);
        let cs_ok = self.b.ins().band(ce_ok, sc_ok);
        let all_ok = self.b.ins().band(cs_ok, type_ok);
        let c2 = self.b.create_block();
        self.b.ins().brif(all_ok, c2, &[], slow, &[]);
        self.b.switch_to_block(c2);

        let borrow = self.b.ins().load(
            types::I64,
            MemFlagsData::trusted(),
            obj_ptr,
            self.layout.obj_props_borrow_off,
        );
        let unborrowed = self.b.ins().icmp_imm_s(IntCC::Equal, borrow, 0);
        let c3 = self.b.create_block();
        self.b.ins().brif(unborrowed, c3, &[], slow, &[]);
        self.b.switch_to_block(c3);

        let prop_slot32 = self.b.ins().load(
            types::I32,
            MemFlagsData::trusted(),
            self.fast_props_ptr,
            fp_off + 8,
        );
        let prop_slot64 = self.b.ins().uextend(types::I64, prop_slot32);
        let sh4 = self.b.ins().iconst(types::I64, 4);
        let prop_bytes = self.b.ins().ishl(prop_slot64, sh4);
        let props_data = self.b.ins().load(
            types::I64,
            MemFlagsData::trusted(),
            obj_ptr,
            self.layout.obj_props_vec_off + self.layout.vec_zval_ptr_off,
        );
        let prop_ptr = self.b.ins().iadd(props_data, prop_bytes);
        let cur_tag = self
            .b
            .ins()
            .load(types::I8, MemFlagsData::trusted(), prop_ptr, 0);
        let is_long = self
            .b
            .ins()
            .icmp_imm_s(IntCC::Equal, cur_tag, ztag::LONG as i64);
        let c4 = self.b.create_block();
        self.b.ins().brif(is_long, c4, &[], slow, &[]);
        self.b.switch_to_block(c4);

        let old = self
            .b
            .ins()
            .load(types::I64, MemFlagsData::trusted(), prop_ptr, 8);
        let one = self.b.ins().iconst(types::I64, 1);
        let (new, of) = if matches!(op.code, Opcode::PreIncObj | Opcode::PostIncObj) {
            self.b.ins().sadd_overflow(old, one)
        } else {
            self.b.ins().ssub_overflow(old, one)
        };
        let ok_blk = self.b.create_block();
        self.b.ins().brif(of, slow, &[], ok_blk, &[]);
        self.b.switch_to_block(ok_blk);

        self.b
            .ins()
            .store(MemFlagsData::trusted(), new, prop_ptr, 8);
        if let Operand::Cv(d) | Operand::Tmp(d) = op.result {
            let out = if matches!(op.code, Opcode::PreIncObj | Opcode::PreDecObj) {
                new
            } else {
                old
            };
            self.store_slot_long(d, out);
        }
        self.jump_next(ip);

        self.b.switch_to_block(slow);
        self.emit_callout(ip, self.helpers.exec_op, None);
    }

    /// Native inline fast path for `Count` (`count($arr)` / `count($this->items)`) on a `Zval::Arr` slot.
    fn lower_count(&mut self, ip: usize, op: &Op) {
        let (Operand::Cv(s) | Operand::Tmp(s), Operand::Cv(d) | Operand::Tmp(d)) =
            (op.op1, op.result)
        else {
            self.emit_callout(ip, self.helpers.count, None);
            return;
        };
        let slow = self.b.create_block();
        self.guard_dst_plain(op.result, slow);
        let tag = self.load_slot_tag(s);
        let is_arr = self.b.ins().icmp_imm_s(IntCC::Equal, tag, ztag::ARR as i64);
        let fast = self.b.create_block();
        self.b.ins().brif(is_arr, fast, &[], slow, &[]);

        self.b.switch_to_block(fast);
        let arr_rc = self.load_slot_pay(s);
        let arr_ptr = self
            .b
            .ins()
            .iadd_imm_s(arr_rc, self.layout.rc_val_off as i64);
        let n_live = self.b.ins().load(
            types::I32,
            MemFlagsData::trusted(),
            arr_ptr,
            self.layout.arr_n_live_off,
        );
        let n64 = self.b.ins().uextend(types::I64, n_live);
        self.store_slot_long(d, n64);
        if let Operand::Tmp(ts) = op.op1 {
            let s_val = self.b.ins().iconst(types::I32, ts as i64);
            let next_ip = self.b.ins().iconst(types::I32, (ip + 1) as i64);
            let call = self.b.ins().call(
                self.helpers.free_slot,
                &[self.vm_ptr, self.fi_val, self.slots_ptr, s_val, next_ip],
            );
            let st = self.b.inst_results(call)[0];
            let ok = self
                .b
                .ins()
                .icmp_imm_s(IntCC::Equal, st, HYB_CONTINUE as i64);
            let cont = self.b.create_block();
            self.b.ins().brif(ok, cont, &[], self.exit_block, &[]);
            self.b.switch_to_block(cont);
        }
        self.jump_next(ip);

        self.b.switch_to_block(slow);
        self.emit_callout(ip, self.helpers.count, None);
    }

    /// Native inline fast path for packed `ZArray` integer indexing (`$arr[$i]` / `$this->items[$i]`)
    /// and single-byte `ZStr` indexing (`$str[$i]` / `$this->buf[$i]`).
    fn lower_fetch_dim(&mut self, ip: usize, op: &Op) {
        let (Operand::Cv(ai) | Operand::Tmp(ai), Operand::Cv(dst) | Operand::Tmp(dst)) =
            (op.op1, op.result)
        else {
            self.emit_callout(ip, self.helpers.fetch_dim, None);
            return;
        };
        let slow = self.b.create_block();
        // Because `guard_dst_plain` rejects `dst` with `tag > DOUBLE`, any `Tmp(ai)` holding
        // `Zval::Arr` or `Zval::Str` is guaranteed `ai != dst`.
        self.guard_dst_plain(op.result, slow);
        let Some(idx) = self.load_long_or_slow(op.op2, slow) else {
            self.b.ins().jump(slow, &[]);
            self.b.switch_to_block(slow);
            self.emit_callout(ip, self.helpers.fetch_dim, None);
            return;
        };
        let atag = self.load_slot_tag(ai);
        let is_arr = self
            .b
            .ins()
            .icmp_imm_s(IntCC::Equal, atag, ztag::ARR as i64);
        let arr_blk = self.b.create_block();
        let str_chk = self.b.create_block();
        self.b.ins().brif(is_arr, arr_blk, &[], str_chk, &[]);

        // ---- Packed ZArray path ----
        self.b.switch_to_block(arr_blk);
        let arr_rc = self.load_slot_pay(ai);
        let arr_ptr = self
            .b
            .ins()
            .iadd_imm_s(arr_rc, self.layout.rc_val_off as i64);
        let packed = self.b.ins().load(
            types::I8,
            MemFlagsData::trusted(),
            arr_ptr,
            self.layout.arr_packed_off,
        );
        let is_packed = self.b.ins().icmp_imm_s(IntCC::NotEqual, packed, 0);
        let c2 = self.b.create_block();
        self.b.ins().brif(is_packed, c2, &[], slow, &[]);
        self.b.switch_to_block(c2);

        let data_len = self.b.ins().load(
            types::I64,
            MemFlagsData::trusted(),
            arr_ptr,
            self.layout.arr_data_off + self.layout.vec_bucket_len_off,
        );
        let in_bounds = self.b.ins().icmp(IntCC::UnsignedLessThan, idx, data_len);
        let c3 = self.b.create_block();
        self.b.ins().brif(in_bounds, c3, &[], slow, &[]);
        self.b.switch_to_block(c3);

        let data_ptr = self.b.ins().load(
            types::I64,
            MemFlagsData::trusted(),
            arr_ptr,
            self.layout.arr_data_off + self.layout.vec_bucket_ptr_off,
        );
        let bsize = self
            .b
            .ins()
            .iconst(types::I64, self.layout.bucket_size as i64);
        let boff = self.b.ins().imul(idx, bsize);
        let bptr = self.b.ins().iadd(data_ptr, boff);
        let elem_ptr = self
            .b
            .ins()
            .iadd_imm_s(bptr, self.layout.bucket_val_off as i64);
        let etag = self
            .b
            .ins()
            .load(types::I8, MemFlagsData::trusted(), elem_ptr, 0);

        let ge_null =
            self.b
                .ins()
                .icmp_imm_s(IntCC::UnsignedGreaterThanOrEqual, etag, ztag::NULL as i64);
        let le_dbl =
            self.b
                .ins()
                .icmp_imm_s(IntCC::UnsignedLessThanOrEqual, etag, ztag::DOUBLE as i64);
        let is_plain = self.b.ins().band(ge_null, le_dbl);
        let plain_blk = self.b.create_block();
        let rc_chk = self.b.create_block();
        let arr_done = self.b.create_block();
        self.b.ins().brif(is_plain, plain_blk, &[], rc_chk, &[]);

        self.b.switch_to_block(plain_blk);
        let epay = self
            .b
            .ins()
            .load(types::I64, MemFlagsData::trusted(), elem_ptr, 8);
        self.clear_tmp_if_tmp(op.op2);
        self.store_slot_tag(dst, etag);
        self.store_slot_pay(dst, epay);
        self.b.ins().jump(arr_done, &[]);

        self.b.switch_to_block(rc_chk);
        let ge_str =
            self.b
                .ins()
                .icmp_imm_s(IntCC::UnsignedGreaterThanOrEqual, etag, ztag::STR as i64);
        let le_obj =
            self.b
                .ins()
                .icmp_imm_s(IntCC::UnsignedLessThanOrEqual, etag, ztag::OBJ as i64);
        let is_rc = self.b.ins().band(ge_str, le_obj);
        let rc_blk = self.b.create_block();
        self.b.ins().brif(is_rc, rc_blk, &[], slow, &[]);

        self.b.switch_to_block(rc_blk);
        self.clear_tmp_if_tmp(op.op2);
        let dst_p = self.b.ins().iadd_imm_s(self.slots_ptr, (dst as i64) * 16);
        self.b
            .ins()
            .call(self.helpers.copy_rc_slot, &[elem_ptr, dst_p]);
        self.b.ins().jump(arr_done, &[]);

        self.b.switch_to_block(arr_done);
        if let Operand::Tmp(tai) = op.op1 {
            let s_val = self.b.ins().iconst(types::I32, tai as i64);
            let next_ip = self.b.ins().iconst(types::I32, (ip + 1) as i64);
            let call = self.b.ins().call(
                self.helpers.free_slot,
                &[self.vm_ptr, self.fi_val, self.slots_ptr, s_val, next_ip],
            );
            let st = self.b.inst_results(call)[0];
            let ok = self
                .b
                .ins()
                .icmp_imm_s(IntCC::Equal, st, HYB_CONTINUE as i64);
            let cont = self.b.create_block();
            self.b.ins().brif(ok, cont, &[], self.exit_block, &[]);
            self.b.switch_to_block(cont);
        }
        self.jump_next(ip);

        // ---- Single-byte ZStr indexing path (`$s[$i]`, `0 <= $i < strlen($s)`) ----
        self.b.switch_to_block(str_chk);
        let is_str = self
            .b
            .ins()
            .icmp_imm_s(IntCC::Equal, atag, ztag::STR as i64);
        let str_blk = self.b.create_block();
        self.b.ins().brif(is_str, str_blk, &[], slow, &[]);

        self.b.switch_to_block(str_blk);
        let raw_pay = self.load_slot_pay(ai);
        let mask_ptr = self.b.ins().iconst(types::I64, !3i64);
        let s_vec_ptr = self.b.ins().band(raw_pay, mask_ptr);
        let slen = self.b.ins().load(
            types::I64,
            MemFlagsData::trusted(),
            s_vec_ptr,
            self.layout.vec_u8_len_off,
        );
        let s_in_bounds = self.b.ins().icmp(IntCC::UnsignedLessThan, idx, slen);
        let s_ok = self.b.create_block();
        self.b.ins().brif(s_in_bounds, s_ok, &[], slow, &[]);

        self.b.switch_to_block(s_ok);
        let s_data_ptr = self.b.ins().load(
            types::I64,
            MemFlagsData::trusted(),
            s_vec_ptr,
            self.layout.vec_u8_ptr_off,
        );
        let byte_ptr = self.b.ins().iadd(s_data_ptr, idx);
        let byte_val = self
            .b
            .ins()
            .load(types::I8, MemFlagsData::trusted(), byte_ptr, 0);
        let dst_p = self.b.ins().iadd_imm_s(self.slots_ptr, (dst as i64) * 16);
        self.b
            .ins()
            .call(self.helpers.make_byte_str, &[byte_val, dst_p]);
        self.clear_tmp_if_tmp(op.op2);
        if let Operand::Tmp(tai) = op.op1 {
            let s_val = self.b.ins().iconst(types::I32, tai as i64);
            self.b
                .ins()
                .call(self.helpers.free_str_slot, &[self.slots_ptr, s_val]);
        }
        self.jump_next(ip);

        self.b.switch_to_block(slow);
        self.emit_callout(ip, self.helpers.fetch_dim, None);
    }

    /// Evaluate PHP `empty(*val_ptr)` for `Null | Bool | Long | Double | Str | Arr`,
    /// branching to `slow` for `Undef | Obj | Ref | Resource`.
    fn emit_is_empty_at_ptr(&mut self, val_ptr: Value, vtag: Value, slow: Block) -> Value {
        let done = self.b.create_block();
        self.b.append_block_param(done, types::I8);

        let is_null = self
            .b
            .ins()
            .icmp_imm_s(IntCC::Equal, vtag, ztag::NULL as i64);
        let null_b = self.b.create_block();
        let c1 = self.b.create_block();
        self.b.ins().brif(is_null, null_b, &[], c1, &[]);
        self.b.switch_to_block(null_b);
        let t1 = self.b.ins().iconst(types::I8, 1);
        self.b.ins().jump(done, &[t1.into()]);

        self.b.switch_to_block(c1);
        let is_bool = self
            .b
            .ins()
            .icmp_imm_s(IntCC::Equal, vtag, ztag::BOOL as i64);
        let bool_b = self.b.create_block();
        let c2 = self.b.create_block();
        self.b.ins().brif(is_bool, bool_b, &[], c2, &[]);
        self.b.switch_to_block(bool_b);
        let bv = self
            .b
            .ins()
            .load(types::I8, MemFlagsData::trusted(), val_ptr, 8);
        let bempty = self.b.ins().icmp_imm_s(IntCC::Equal, bv, 0);
        self.b.ins().jump(done, &[bempty.into()]);

        self.b.switch_to_block(c2);
        let is_long = self
            .b
            .ins()
            .icmp_imm_s(IntCC::Equal, vtag, ztag::LONG as i64);
        let long_b = self.b.create_block();
        let c3 = self.b.create_block();
        self.b.ins().brif(is_long, long_b, &[], c3, &[]);
        self.b.switch_to_block(long_b);
        let lv = self
            .b
            .ins()
            .load(types::I64, MemFlagsData::trusted(), val_ptr, 8);
        let lempty = self.b.ins().icmp_imm_s(IntCC::Equal, lv, 0);
        self.b.ins().jump(done, &[lempty.into()]);

        self.b.switch_to_block(c3);
        let is_str = self
            .b
            .ins()
            .icmp_imm_s(IntCC::Equal, vtag, ztag::STR as i64);
        let str_b = self.b.create_block();
        let c4 = self.b.create_block();
        self.b.ins().brif(is_str, str_b, &[], c4, &[]);
        self.b.switch_to_block(str_b);
        let raw_pay = self
            .b
            .ins()
            .load(types::I64, MemFlagsData::trusted(), val_ptr, 8);
        let mask_ptr = self.b.ins().iconst(types::I64, !3i64);
        let s_vec_ptr = self.b.ins().band(raw_pay, mask_ptr);
        let slen = self.b.ins().load(
            types::I64,
            MemFlagsData::trusted(),
            s_vec_ptr,
            self.layout.vec_u8_len_off,
        );
        let s_zero = self.b.ins().icmp_imm_s(IntCC::Equal, slen, 0);
        let str_z = self.b.create_block();
        let str_nz = self.b.create_block();
        self.b.ins().brif(s_zero, str_z, &[], str_nz, &[]);
        self.b.switch_to_block(str_z);
        let s1 = self.b.ins().iconst(types::I8, 1);
        self.b.ins().jump(done, &[s1.into()]);
        self.b.switch_to_block(str_nz);
        let s_one = self.b.ins().icmp_imm_s(IntCC::Equal, slen, 1);
        let str_1 = self.b.create_block();
        let str_gt1 = self.b.create_block();
        self.b.ins().brif(s_one, str_1, &[], str_gt1, &[]);
        self.b.switch_to_block(str_gt1);
        let s0 = self.b.ins().iconst(types::I8, 0);
        self.b.ins().jump(done, &[s0.into()]);
        self.b.switch_to_block(str_1);
        let s_data_ptr = self.b.ins().load(
            types::I64,
            MemFlagsData::trusted(),
            s_vec_ptr,
            self.layout.vec_u8_ptr_off,
        );
        let b0 = self
            .b
            .ins()
            .load(types::I8, MemFlagsData::trusted(), s_data_ptr, 0);
        let is_zero_ch = self.b.ins().icmp_imm_s(IntCC::Equal, b0, b'0' as i64);
        self.b.ins().jump(done, &[is_zero_ch.into()]);

        self.b.switch_to_block(c4);
        let is_arr = self
            .b
            .ins()
            .icmp_imm_s(IntCC::Equal, vtag, ztag::ARR as i64);
        let arr_b = self.b.create_block();
        let c5 = self.b.create_block();
        self.b.ins().brif(is_arr, arr_b, &[], c5, &[]);
        self.b.switch_to_block(arr_b);
        let arr_rc = self
            .b
            .ins()
            .load(types::I64, MemFlagsData::trusted(), val_ptr, 8);
        let arr_ptr = self
            .b
            .ins()
            .iadd_imm_s(arr_rc, self.layout.rc_val_off as i64);
        let n_live = self.b.ins().load(
            types::I32,
            MemFlagsData::trusted(),
            arr_ptr,
            self.layout.arr_n_live_off,
        );
        let aempty = self.b.ins().icmp_imm_s(IntCC::Equal, n_live, 0);
        self.b.ins().jump(done, &[aempty.into()]);

        self.b.switch_to_block(c5);
        let is_dbl = self
            .b
            .ins()
            .icmp_imm_s(IntCC::Equal, vtag, ztag::DOUBLE as i64);
        let dbl_b = self.b.create_block();
        self.b.ins().brif(is_dbl, dbl_b, &[], slow, &[]);
        self.b.switch_to_block(dbl_b);
        let dp = self
            .b
            .ins()
            .load(types::I64, MemFlagsData::trusted(), val_ptr, 8);
        let fv = self.b.ins().bitcast(types::F64, MemFlagsData::new(), dp);
        let is_nan = self.b.ins().fcmp(FloatCC::Unordered, fv, fv);
        let dbl_ok = self.b.create_block();
        self.b.ins().brif(is_nan, slow, &[], dbl_ok, &[]);
        self.b.switch_to_block(dbl_ok);
        let fz = self.b.ins().f64const(0.0);
        let dempty = self.b.ins().fcmp(FloatCC::Equal, fv, fz);
        self.b.ins().jump(done, &[dempty.into()]);

        self.b.switch_to_block(done);
        self.b.block_params(done)[0]
    }

    /// Native inline fast path for `IssetIsEmptyPropObj` (`isset($this->p)` / `empty($this->p)`)
    /// via `FastPropSlot` (zero C-ABI call).
    fn lower_isset_prop(&mut self, ip: usize, op: &Op) {
        let (Operand::Cv(dst) | Operand::Tmp(dst)) = op.result else {
            self.emit_callout(ip, self.helpers.isset_prop, None);
            return;
        };
        if !matches!(op.op2, Operand::Const(_))
            || !matches!(op.op1, Operand::Unused | Operand::Cv(_))
        {
            self.emit_callout(ip, self.helpers.isset_prop, None);
            return;
        }
        let is_empty = (op.ext & 1) != 0;
        let slow = self.b.create_block();
        self.guard_dst_plain(op.result, slow);
        let Some(obj_ptr) = self.load_obj_ptr_or_slow(op.op1, slow) else {
            self.b.ins().jump(slow, &[]);
            self.b.switch_to_block(slow);
            self.emit_callout(ip, self.helpers.isset_prop, None);
            return;
        };

        let flags = self.b.ins().load(
            types::I32,
            MemFlagsData::trusted(),
            obj_ptr,
            self.layout.obj_flags_off,
        );
        let lazy_mask =
            (crate::object::oflags::LAZY_PROXY | crate::object::oflags::LAZY_GHOST) as i64;
        let lazy_bits = self.b.ins().band_imm_s(flags, lazy_mask);
        let not_lazy = self.b.ins().icmp_imm_s(IntCC::Equal, lazy_bits, 0);
        let c1 = self.b.create_block();
        self.b.ins().brif(not_lazy, c1, &[], slow, &[]);
        self.b.switch_to_block(c1);

        let ce_rc = self.b.ins().load(
            types::I64,
            MemFlagsData::trusted(),
            obj_ptr,
            self.layout.obj_ce_off,
        );
        let ce_ptr = self
            .b
            .ins()
            .iadd_imm_s(ce_rc, self.layout.rc_val_off as i64);
        let obj_ce_id = self.b.ins().load(
            types::I32,
            MemFlagsData::trusted(),
            ce_ptr,
            self.layout.ce_id_off,
        );
        let fp_off = (ip as i32) * 16;
        let cached_ce = self.b.ins().load(
            types::I32,
            MemFlagsData::trusted(),
            self.fast_props_ptr,
            fp_off,
        );
        let cached_scope = self.b.ins().load(
            types::I32,
            MemFlagsData::trusted(),
            self.fast_props_ptr,
            fp_off + 4,
        );
        let ce_ok = self.b.ins().icmp(IntCC::Equal, obj_ce_id, cached_ce);
        let sc_ok = self
            .b
            .ins()
            .icmp(IntCC::Equal, self.frame_scope_id, cached_scope);
        let cache_hit = self.b.ins().band(ce_ok, sc_ok);
        let c2 = self.b.create_block();
        self.b.ins().brif(cache_hit, c2, &[], slow, &[]);
        self.b.switch_to_block(c2);

        let borrow = self.b.ins().load(
            types::I64,
            MemFlagsData::trusted(),
            obj_ptr,
            self.layout.obj_props_borrow_off,
        );
        let read_ok = self
            .b
            .ins()
            .icmp_imm_s(IntCC::SignedGreaterThanOrEqual, borrow, 0);
        let c3 = self.b.create_block();
        self.b.ins().brif(read_ok, c3, &[], slow, &[]);
        self.b.switch_to_block(c3);

        let prop_slot32 = self.b.ins().load(
            types::I32,
            MemFlagsData::trusted(),
            self.fast_props_ptr,
            fp_off + 8,
        );
        let prop_slot64 = self.b.ins().uextend(types::I64, prop_slot32);
        let sh4 = self.b.ins().iconst(types::I64, 4);
        let prop_bytes = self.b.ins().ishl(prop_slot64, sh4);
        let props_data = self.b.ins().load(
            types::I64,
            MemFlagsData::trusted(),
            obj_ptr,
            self.layout.obj_props_vec_off + self.layout.vec_zval_ptr_off,
        );
        let prop_ptr = self.b.ins().iadd(props_data, prop_bytes);
        let ptag = self
            .b
            .ins()
            .load(types::I8, MemFlagsData::trusted(), prop_ptr, 0);

        let res = if !is_empty {
            let ge_null =
                self.b
                    .ins()
                    .icmp_imm_s(IntCC::UnsignedGreaterThanOrEqual, ptag, ztag::NULL as i64);
            let le_obj =
                self.b
                    .ins()
                    .icmp_imm_s(IntCC::UnsignedLessThanOrEqual, ptag, ztag::OBJ as i64);
            let ok = self.b.ins().band(ge_null, le_obj);
            let ok_blk = self.b.create_block();
            self.b.ins().brif(ok, ok_blk, &[], slow, &[]);
            self.b.switch_to_block(ok_blk);
            self.b
                .ins()
                .icmp_imm_s(IntCC::NotEqual, ptag, ztag::NULL as i64)
        } else {
            self.emit_is_empty_at_ptr(prop_ptr, ptag, slow)
        };
        self.store_slot_bool(dst, res);
        self.jump_next(ip);

        self.b.switch_to_block(slow);
        self.emit_callout(ip, self.helpers.isset_prop, None);
    }

    /// Native inline fast path for `IssetIsEmptyDimObj` on packed `ZArray` (`isset($a[$i])`,
    /// `empty($a[$i])`, `isset($this->items[$i])`) and `ZStr` (`isset($s[$i])`, `empty($s[$i])`).
    fn lower_isset_dim(&mut self, ip: usize, op: &Op) {
        let (Operand::Cv(ai) | Operand::Tmp(ai), Operand::Cv(dst) | Operand::Tmp(dst)) =
            (op.op1, op.result)
        else {
            self.emit_callout(ip, self.helpers.isset_dim, None);
            return;
        };
        let is_empty = (op.ext & 1) != 0;
        let slow = self.b.create_block();
        self.guard_dst_plain(op.result, slow);
        let Some(idx) = self.load_long_or_slow(op.op2, slow) else {
            self.b.ins().jump(slow, &[]);
            self.b.switch_to_block(slow);
            self.emit_callout(ip, self.helpers.isset_dim, None);
            return;
        };
        let atag = self.load_slot_tag(ai);
        let is_arr = self
            .b
            .ins()
            .icmp_imm_s(IntCC::Equal, atag, ztag::ARR as i64);
        let arr_blk = self.b.create_block();
        let str_chk = self.b.create_block();
        self.b.ins().brif(is_arr, arr_blk, &[], str_chk, &[]);

        // ---- Packed ZArray path ----
        self.b.switch_to_block(arr_blk);
        let arr_rc = self.load_slot_pay(ai);
        let arr_ptr = self
            .b
            .ins()
            .iadd_imm_s(arr_rc, self.layout.rc_val_off as i64);
        let packed = self.b.ins().load(
            types::I8,
            MemFlagsData::trusted(),
            arr_ptr,
            self.layout.arr_packed_off,
        );
        let is_packed = self.b.ins().icmp_imm_s(IntCC::NotEqual, packed, 0);
        let c2 = self.b.create_block();
        self.b.ins().brif(is_packed, c2, &[], slow, &[]);
        self.b.switch_to_block(c2);

        let arr_done = self.b.create_block();
        self.b.append_block_param(arr_done, types::I8);

        let data_len = self.b.ins().load(
            types::I64,
            MemFlagsData::trusted(),
            arr_ptr,
            self.layout.arr_data_off + self.layout.vec_bucket_len_off,
        );
        let in_bounds = self.b.ins().icmp(IntCC::UnsignedLessThan, idx, data_len);
        let ib_blk = self.b.create_block();
        let oob_blk = self.b.create_block();
        self.b.ins().brif(in_bounds, ib_blk, &[], oob_blk, &[]);

        // Out-of-bounds on a packed array => key definitely absent (`isset=false`, `empty=true`).
        self.b.switch_to_block(oob_blk);
        let oob_val = self.b.ins().iconst(types::I8, is_empty as i64);
        self.b.ins().jump(arr_done, &[oob_val.into()]);

        self.b.switch_to_block(ib_blk);
        let data_ptr = self.b.ins().load(
            types::I64,
            MemFlagsData::trusted(),
            arr_ptr,
            self.layout.arr_data_off + self.layout.vec_bucket_ptr_off,
        );
        let bsize = self
            .b
            .ins()
            .iconst(types::I64, self.layout.bucket_size as i64);
        let boff = self.b.ins().imul(idx, bsize);
        let bptr = self.b.ins().iadd(data_ptr, boff);
        let elem_ptr = self
            .b
            .ins()
            .iadd_imm_s(bptr, self.layout.bucket_val_off as i64);
        let etag = self
            .b
            .ins()
            .load(types::I8, MemFlagsData::trusted(), elem_ptr, 0);
        let is_nullish =
            self.b
                .ins()
                .icmp_imm_s(IntCC::UnsignedLessThanOrEqual, etag, ztag::NULL as i64);
        let nullish_blk = self.b.create_block();
        let present_blk = self.b.create_block();
        self.b
            .ins()
            .brif(is_nullish, nullish_blk, &[], present_blk, &[]);

        self.b.switch_to_block(nullish_blk);
        let nv = self.b.ins().iconst(types::I8, is_empty as i64);
        self.b.ins().jump(arr_done, &[nv.into()]);

        self.b.switch_to_block(present_blk);
        let pval = if !is_empty {
            let le_obj =
                self.b
                    .ins()
                    .icmp_imm_s(IntCC::UnsignedLessThanOrEqual, etag, ztag::OBJ as i64);
            let ok_blk = self.b.create_block();
            self.b.ins().brif(le_obj, ok_blk, &[], slow, &[]);
            self.b.switch_to_block(ok_blk);
            self.b.ins().iconst(types::I8, 1)
        } else {
            self.emit_is_empty_at_ptr(elem_ptr, etag, slow)
        };
        self.b.ins().jump(arr_done, &[pval.into()]);

        self.b.switch_to_block(arr_done);
        let ares = self.b.block_params(arr_done)[0];
        self.clear_tmp_if_tmp(op.op2);
        self.store_slot_bool(dst, ares);
        if let Operand::Tmp(tai) = op.op1 {
            let s_val = self.b.ins().iconst(types::I32, tai as i64);
            let next_ip = self.b.ins().iconst(types::I32, (ip + 1) as i64);
            let call = self.b.ins().call(
                self.helpers.free_slot,
                &[self.vm_ptr, self.fi_val, self.slots_ptr, s_val, next_ip],
            );
            let st = self.b.inst_results(call)[0];
            let ok = self
                .b
                .ins()
                .icmp_imm_s(IntCC::Equal, st, HYB_CONTINUE as i64);
            let cont = self.b.create_block();
            self.b.ins().brif(ok, cont, &[], self.exit_block, &[]);
            self.b.switch_to_block(cont);
        }
        self.jump_next(ip);

        // ---- ZStr non-negative offset path (`isset($s[$i])` / `empty($s[$i])`) ----
        self.b.switch_to_block(str_chk);
        let is_str = self
            .b
            .ins()
            .icmp_imm_s(IntCC::Equal, atag, ztag::STR as i64);
        let non_neg = self
            .b
            .ins()
            .icmp_imm_s(IntCC::SignedGreaterThanOrEqual, idx, 0);
        let str_ok = self.b.ins().band(is_str, non_neg);
        let str_blk = self.b.create_block();
        self.b.ins().brif(str_ok, str_blk, &[], slow, &[]);

        self.b.switch_to_block(str_blk);
        let raw_pay = self.load_slot_pay(ai);
        let mask_ptr = self.b.ins().iconst(types::I64, !3i64);
        let s_vec_ptr = self.b.ins().band(raw_pay, mask_ptr);
        let slen = self.b.ins().load(
            types::I64,
            MemFlagsData::trusted(),
            s_vec_ptr,
            self.layout.vec_u8_len_off,
        );
        let s_in = self.b.ins().icmp(IntCC::UnsignedLessThan, idx, slen);
        let sres = if !is_empty {
            s_in
        } else {
            let s_done = self.b.create_block();
            self.b.append_block_param(s_done, types::I8);
            let s_ib = self.b.create_block();
            let s_oob = self.b.create_block();
            self.b.ins().brif(s_in, s_ib, &[], s_oob, &[]);
            self.b.switch_to_block(s_oob);
            let t1 = self.b.ins().iconst(types::I8, 1);
            self.b.ins().jump(s_done, &[t1.into()]);
            self.b.switch_to_block(s_ib);
            let s_data_ptr = self.b.ins().load(
                types::I64,
                MemFlagsData::trusted(),
                s_vec_ptr,
                self.layout.vec_u8_ptr_off,
            );
            let bptr = self.b.ins().iadd(s_data_ptr, idx);
            let bv = self
                .b
                .ins()
                .load(types::I8, MemFlagsData::trusted(), bptr, 0);
            let is_zero = self.b.ins().icmp_imm_s(IntCC::Equal, bv, b'0' as i64);
            self.b.ins().jump(s_done, &[is_zero.into()]);
            self.b.switch_to_block(s_done);
            self.b.block_params(s_done)[0]
        };
        self.clear_tmp_if_tmp(op.op2);
        self.store_slot_bool(dst, sres);
        if let Operand::Tmp(tai) = op.op1 {
            let s_val = self.b.ins().iconst(types::I32, tai as i64);
            self.b
                .ins()
                .call(self.helpers.free_str_slot, &[self.slots_ptr, s_val]);
        }
        self.jump_next(ip);

        self.b.switch_to_block(slow);
        self.emit_callout(ip, self.helpers.isset_dim, None);
    }

    /// Load `*const Vec<u8>` for a `Zval::Str` operand (`Const`, `Cv`, or `Tmp`),
    /// branching to `slow` if the runtime tag is not `ztag::STR`.
    fn load_str_vec_ptr_or_slow(&mut self, o: Operand, slow: Block) -> Option<Value> {
        match o {
            Operand::Const(ci) => match self.oa.literals.get(ci as usize) {
                Some(Zval::Str(_)) => {
                    let raw_pay = self.b.ins().load(
                        types::I64,
                        MemFlagsData::trusted(),
                        self.lits_ptr,
                        (ci as i32) * 16 + 8,
                    );
                    let mask_ptr = self.b.ins().iconst(types::I64, !3i64);
                    Some(self.b.ins().band(raw_pay, mask_ptr))
                }
                _ => None,
            },
            Operand::Cv(si) | Operand::Tmp(si) => {
                let tag = self.load_slot_tag(si);
                let is_str = self.b.ins().icmp_imm_s(IntCC::Equal, tag, ztag::STR as i64);
                let ok = self.b.create_block();
                self.b.ins().brif(is_str, ok, &[], slow, &[]);
                self.b.switch_to_block(ok);
                let raw_pay = self.load_slot_pay(si);
                let mask_ptr = self.b.ins().iconst(types::I64, !3i64);
                Some(self.b.ins().band(raw_pay, mask_ptr))
            }
            _ => None,
        }
    }

    /// Fold global or cached-namespaced `Init[Ns]FcallByName("strlen" | "ord" | "strpos" |
    /// "strspn" | "strcspn" | "substr") + SendVal/SendVarEx* + DoFcall` into direct native
    /// IR (`strlen`/`ord`) or single zero-CallSlot leaf calls (`strpos`/`strspn`/`strcspn`/`substr`),
    /// jumping straight to `ip + n_args + 2`.
    fn lower_init_fcall_intrinsic(&mut self, ip: usize, _op: &Op) -> bool {
        let Some((kind, n_args, is_ns)) =
            match_hybrid_intrinsic(self.oa, ip, Some(self.jump_targets))
        else {
            return false;
        };
        let call_op = &self.oa.ops[ip + 1 + n_args];
        let (Operand::Cv(dst) | Operand::Tmp(dst)) = call_op.result else {
            return false;
        };
        let arg_ops: [Operand; 4] = [
            self.oa.ops[ip + 1].op1,
            if n_args >= 2 {
                self.oa.ops[ip + 2].op1
            } else {
                Operand::Unused
            },
            if n_args >= 3 {
                self.oa.ops[ip + 3].op1
            } else {
                Operand::Unused
            },
            if n_args >= 4 {
                self.oa.ops[ip + 4].op1
            } else {
                Operand::Unused
            },
        ];

        let slow = self.b.create_block();
        // For `InitNsFcallByName`, require `op_init_fcall` to have already resolved this
        // call site to the global builtin in the current request (`NS_GLOBAL_BUILTIN`).
        if is_ns {
            let fp_off = (ip as i32) * 16;
            let cached_ce = self.b.ins().load(
                types::I32,
                MemFlagsData::trusted(),
                self.fast_props_ptr,
                fp_off,
            );
            let is_global = self.b.ins().icmp_imm_s(
                IntCC::Equal,
                cached_ce,
                FastPropSlot::NS_GLOBAL_BUILTIN as i64,
            );
            let ns_ok = self.b.create_block();
            self.b.ins().brif(is_global, ns_ok, &[], slow, &[]);
            self.b.switch_to_block(ns_ok);
        }

        self.guard_dst_plain(call_op.result, slow);

        let next_ip = ip + n_args + 2;
        let bail_slow = |this: &mut Self| {
            this.b.ins().jump(slow, &[]);
            this.b.switch_to_block(slow);
            this.emit_callout(ip, this.helpers.init_fcall, None);
        };

        match kind {
            HybridIntrinsic::Strlen | HybridIntrinsic::Ord => {
                let Some(s_vec_ptr) = self.load_str_vec_ptr_or_slow(arg_ops[0], slow) else {
                    bail_slow(self);
                    return true;
                };
                let slen = self.b.ins().load(
                    types::I64,
                    MemFlagsData::trusted(),
                    s_vec_ptr,
                    self.layout.vec_u8_len_off,
                );
                let out_val = if kind == HybridIntrinsic::Strlen {
                    slen
                } else {
                    // PHP 8.5 deprecates `ord()` on len != 1; only fast-path single-byte strings.
                    let is_one = self.b.ins().icmp_imm_s(IntCC::Equal, slen, 1);
                    let ord_blk = self.b.create_block();
                    self.b.ins().brif(is_one, ord_blk, &[], slow, &[]);
                    self.b.switch_to_block(ord_blk);
                    let s_data_ptr = self.b.ins().load(
                        types::I64,
                        MemFlagsData::trusted(),
                        s_vec_ptr,
                        self.layout.vec_u8_ptr_off,
                    );
                    let b0 = self
                        .b
                        .ins()
                        .load(types::I8, MemFlagsData::trusted(), s_data_ptr, 0);
                    self.b.ins().uextend(types::I64, b0)
                };
                if let Operand::Tmp(ts) = arg_ops[0] {
                    let s_val = self.b.ins().iconst(types::I32, ts as i64);
                    self.b
                        .ins()
                        .call(self.helpers.free_str_slot, &[self.slots_ptr, s_val]);
                }
                self.store_slot_long(dst, out_val);
                self.jump_to(ip, next_ip);
            }
            HybridIntrinsic::Strpos => {
                let Some(h_ptr) = self.load_str_vec_ptr_or_slow(arg_ops[0], slow) else {
                    bail_slow(self);
                    return true;
                };
                let Some(n_ptr) = self.load_str_vec_ptr_or_slow(arg_ops[1], slow) else {
                    bail_slow(self);
                    return true;
                };
                let off_val = if n_args >= 3 {
                    let Some(v) = self.load_long_or_slow(arg_ops[2], slow) else {
                        bail_slow(self);
                        return true;
                    };
                    v
                } else {
                    self.b.ins().iconst(types::I64, 0)
                };
                let call = self
                    .b
                    .ins()
                    .call(self.helpers.strpos, &[h_ptr, n_ptr, off_val]);
                let res = self.b.inst_results(call)[0];
                // `-2` means offset was negative or out of bounds -> slow path before any mutation.
                let is_oob = self.b.ins().icmp_imm_s(IntCC::Equal, res, -2);
                let ok_blk = self.b.create_block();
                self.b.ins().brif(is_oob, slow, &[], ok_blk, &[]);
                self.b.switch_to_block(ok_blk);

                if n_args >= 3 {
                    self.clear_tmp_if_tmp(arg_ops[2]);
                }
                let found = self
                    .b
                    .ins()
                    .icmp_imm_s(IntCC::SignedGreaterThanOrEqual, res, 0);
                let f_blk = self.b.create_block();
                let nf_blk = self.b.create_block();
                let done_blk = self.b.create_block();
                self.b.ins().brif(found, f_blk, &[], nf_blk, &[]);
                self.b.switch_to_block(f_blk);
                self.store_slot_long(dst, res);
                self.b.ins().jump(done_blk, &[]);
                self.b.switch_to_block(nf_blk);
                let z0 = self.b.ins().iconst(types::I8, 0);
                self.store_slot_bool(dst, z0);
                self.b.ins().jump(done_blk, &[]);

                self.b.switch_to_block(done_blk);
                for a in [arg_ops[0], arg_ops[1]] {
                    if let Operand::Tmp(ts) = a {
                        let s_val = self.b.ins().iconst(types::I32, ts as i64);
                        self.b
                            .ins()
                            .call(self.helpers.free_str_slot, &[self.slots_ptr, s_val]);
                    }
                }
                self.jump_to(ip, next_ip);
            }
            HybridIntrinsic::Strspn | HybridIntrinsic::Strcspn => {
                let Some(s_ptr) = self.load_str_vec_ptr_or_slow(arg_ops[0], slow) else {
                    bail_slow(self);
                    return true;
                };
                let Some(m_ptr) = self.load_str_vec_ptr_or_slow(arg_ops[1], slow) else {
                    bail_slow(self);
                    return true;
                };
                let off_val = if n_args >= 3 {
                    let Some(v) = self.load_long_or_slow(arg_ops[2], slow) else {
                        bail_slow(self);
                        return true;
                    };
                    v
                } else {
                    self.b.ins().iconst(types::I64, 0)
                };
                let (has_len, len_val) = if n_args >= 4 {
                    let Some(v) = self.load_long_or_slow(arg_ops[3], slow) else {
                        bail_slow(self);
                        return true;
                    };
                    (self.b.ins().iconst(types::I8, 1), v)
                } else {
                    (
                        self.b.ins().iconst(types::I8, 0),
                        self.b.ins().iconst(types::I64, 0),
                    )
                };
                let acc = self
                    .b
                    .ins()
                    .iconst(types::I8, (kind == HybridIntrinsic::Strspn) as i64);
                let call = self.b.ins().call(
                    self.helpers.strspn,
                    &[s_ptr, m_ptr, off_val, has_len, len_val, acc],
                );
                let res = self.b.inst_results(call)[0];
                if n_args >= 3 {
                    self.clear_tmp_if_tmp(arg_ops[2]);
                }
                if n_args >= 4 {
                    self.clear_tmp_if_tmp(arg_ops[3]);
                }
                self.store_slot_long(dst, res);
                for a in [arg_ops[0], arg_ops[1]] {
                    if let Operand::Tmp(ts) = a {
                        let s_val = self.b.ins().iconst(types::I32, ts as i64);
                        self.b
                            .ins()
                            .call(self.helpers.free_str_slot, &[self.slots_ptr, s_val]);
                    }
                }
                self.jump_to(ip, next_ip);
            }
            HybridIntrinsic::Substr => {
                let Some(s_ptr) = self.load_str_vec_ptr_or_slow(arg_ops[0], slow) else {
                    bail_slow(self);
                    return true;
                };
                let Some(start_val) = self.load_long_or_slow(arg_ops[1], slow) else {
                    bail_slow(self);
                    return true;
                };
                let (has_len, len_val) = if n_args >= 3 {
                    let Some(v) = self.load_long_or_slow(arg_ops[2], slow) else {
                        bail_slow(self);
                        return true;
                    };
                    (self.b.ins().iconst(types::I8, 1), v)
                } else {
                    (
                        self.b.ins().iconst(types::I8, 0),
                        self.b.ins().iconst(types::I64, 0),
                    )
                };
                self.clear_tmp_if_tmp(arg_ops[1]);
                if n_args >= 3 {
                    self.clear_tmp_if_tmp(arg_ops[2]);
                }
                let dst_p = self.b.ins().iadd_imm_s(self.slots_ptr, (dst as i64) * 16);
                self.b.ins().call(
                    self.helpers.substr,
                    &[s_ptr, start_val, has_len, len_val, dst_p],
                );
                if let Operand::Tmp(ts) = arg_ops[0] {
                    let s_val = self.b.ins().iconst(types::I32, ts as i64);
                    self.b
                        .ins()
                        .call(self.helpers.free_str_slot, &[self.slots_ptr, s_val]);
                }
                self.jump_to(ip, next_ip);
            }
        }

        self.b.switch_to_block(slow);
        self.emit_callout(ip, self.helpers.init_fcall, None);
        true
    }

    fn lower_is_identical(&mut self, ip: usize, op: &Op) {
        let (Operand::Cv(dst) | Operand::Tmp(dst)) = op.result else {
            self.emit_callout(ip, self.helpers.exec_op, None);
            return;
        };
        let is_not = op.code == Opcode::IsNotIdentical;
        let slow = self.b.create_block();
        self.guard_dst_plain(op.result, slow);

        // Load `(tag, pay)` for an operand; branches to `slow` if Undef/Ref or non-plain Tmp.
        let load_operand =
            |this: &mut Self, o: Operand, slow_blk: Block| -> Option<(Value, Value)> {
                match o {
                    Operand::Const(c) => match this.oa.literals.get(c as usize)? {
                        Zval::Null => Some((
                            this.b.ins().iconst(types::I8, ztag::NULL as i64),
                            this.b.ins().iconst(types::I64, 0),
                        )),
                        Zval::Bool(bv) => Some((
                            this.b.ins().iconst(types::I8, ztag::BOOL as i64),
                            this.b.ins().iconst(types::I64, *bv as i64),
                        )),
                        Zval::Long(n) => Some((
                            this.b.ins().iconst(types::I8, ztag::LONG as i64),
                            this.b.ins().iconst(types::I64, *n),
                        )),
                        Zval::Double(d) => Some((
                            this.b.ins().iconst(types::I8, ztag::DOUBLE as i64),
                            this.b.ins().iconst(types::I64, d.to_bits() as i64),
                        )),
                        Zval::Str(_) => {
                            let off = (c as i32) * 16 + 8;
                            let tag = this.b.ins().iconst(types::I8, ztag::STR as i64);
                            let pay = this.b.ins().load(
                                types::I64,
                                MemFlagsData::trusted(),
                                this.lits_ptr,
                                off,
                            );
                            Some((tag, pay))
                        }
                        _ => None,
                    },
                    Operand::Cv(s) => {
                        let tag = this.load_slot_tag(s);
                        let not_undef =
                            this.b
                                .ins()
                                .icmp_imm_s(IntCC::NotEqual, tag, ztag::UNDEF as i64);
                        let not_ref =
                            this.b
                                .ins()
                                .icmp_imm_s(IntCC::NotEqual, tag, ztag::REF as i64);
                        let ok = this.b.ins().band(not_undef, not_ref);
                        let c = this.b.create_block();
                        this.b.ins().brif(ok, c, &[], slow_blk, &[]);
                        this.b.switch_to_block(c);
                        let pay = this.load_slot_pay(s);
                        Some((tag, pay))
                    }
                    Operand::Tmp(s) => {
                        let tag = this.load_slot_tag(s);
                        let ge_null = this.b.ins().icmp_imm_s(
                            IntCC::UnsignedGreaterThanOrEqual,
                            tag,
                            ztag::NULL as i64,
                        );
                        let le_dbl = this.b.ins().icmp_imm_s(
                            IntCC::UnsignedLessThanOrEqual,
                            tag,
                            ztag::DOUBLE as i64,
                        );
                        let ok = this.b.ins().band(ge_null, le_dbl);
                        let c = this.b.create_block();
                        this.b.ins().brif(ok, c, &[], slow_blk, &[]);
                        this.b.switch_to_block(c);
                        let pay = this.load_slot_pay(s);
                        Some((tag, pay))
                    }
                    _ => None,
                }
            };

        let Some((t1, p1)) = load_operand(self, op.op1, slow) else {
            self.b.ins().jump(slow, &[]);
            self.b.switch_to_block(slow);
            self.emit_callout(ip, self.helpers.exec_op, None);
            return;
        };
        let Some((t2, p2)) = load_operand(self, op.op2, slow) else {
            self.b.ins().jump(slow, &[]);
            self.b.switch_to_block(slow);
            self.emit_callout(ip, self.helpers.exec_op, None);
            return;
        };

        let done_blk = self.b.create_block();
        self.b.append_block_param(done_blk, types::I8);

        let same_tag = self.b.ins().icmp(IntCC::Equal, t1, t2);
        let same_blk = self.b.create_block();
        let diff_blk = self.b.create_block();
        self.b.ins().brif(same_tag, same_blk, &[], diff_blk, &[]);

        // Different tags: never identical for `===`/`!==`/`match`; for loose
        // `switch` `Case`, fall back to VM (e.g. `true == 'word'`, `Stringable`).
        self.b.switch_to_block(diff_blk);
        if op.code == Opcode::Case {
            self.b.ins().jump(slow, &[]);
        } else {
            let z0 = self.b.ins().iconst(types::I8, 0);
            self.b.ins().jump(done_blk, &[z0.into()]);
        }

        // Same tag: handle Null, Bool, Long, Obj, Double, Str; fallback for Arr/Resource.
        self.b.switch_to_block(same_blk);
        let is_null = self.b.ins().icmp_imm_s(IntCC::Equal, t1, ztag::NULL as i64);
        let null_blk = self.b.create_block();
        let chk_int_obj = self.b.create_block();
        self.b.ins().brif(is_null, null_blk, &[], chk_int_obj, &[]);

        self.b.switch_to_block(null_blk);
        let z1 = self.b.ins().iconst(types::I8, 1);
        self.b.ins().jump(done_blk, &[z1.into()]);

        self.b.switch_to_block(chk_int_obj);
        let is_bool = self.b.ins().icmp_imm_s(IntCC::Equal, t1, ztag::BOOL as i64);
        let bool_blk = self.b.create_block();
        let chk_lo = self.b.create_block();
        self.b.ins().brif(is_bool, bool_blk, &[], chk_lo, &[]);

        self.b.switch_to_block(bool_blk);
        let b1 = self.b.ins().band_imm_s(p1, 0xff);
        let b2 = self.b.ins().band_imm_s(p2, 0xff);
        let beq = self.b.ins().icmp(IntCC::Equal, b1, b2);
        self.b.ins().jump(done_blk, &[beq.into()]);

        self.b.switch_to_block(chk_lo);
        let is_long = self.b.ins().icmp_imm_s(IntCC::Equal, t1, ztag::LONG as i64);
        let is_obj = self.b.ins().icmp_imm_s(IntCC::Equal, t1, ztag::OBJ as i64);
        let fast_eq = self.b.ins().bor(is_long, is_obj);
        let eq_blk = self.b.create_block();
        let chk_str = self.b.create_block();
        self.b.ins().brif(fast_eq, eq_blk, &[], chk_str, &[]);

        self.b.switch_to_block(eq_blk);
        let eq = self.b.ins().icmp(IntCC::Equal, p1, p2);
        self.b.ins().jump(done_blk, &[eq.into()]);

        self.b.switch_to_block(chk_str);
        let is_str = self.b.ins().icmp_imm_s(IntCC::Equal, t1, ztag::STR as i64);
        let str_blk = self.b.create_block();
        let chk_dbl = self.b.create_block();
        self.b.ins().brif(is_str, str_blk, &[], chk_dbl, &[]);

        self.b.switch_to_block(str_blk);
        let mask_ptr = self.b.ins().iconst(types::I64, !3i64);
        let s1 = self.b.ins().band(p1, mask_ptr);
        let s2 = self.b.ins().band(p2, mask_ptr);
        let ptr_same = self.b.ins().icmp(IntCC::Equal, s1, s2);
        let str_eq_true = self.b.create_block();
        let str_eq_call = self.b.create_block();
        self.b
            .ins()
            .brif(ptr_same, str_eq_true, &[], str_eq_call, &[]);

        self.b.switch_to_block(str_eq_true);
        let o1 = self.b.ins().iconst(types::I8, 1);
        self.b.ins().jump(done_blk, &[o1.into()]);

        self.b.switch_to_block(str_eq_call);
        let call = self.b.ins().call(self.helpers.str_eq, &[s1, s2]);
        let seq = self.b.inst_results(call)[0];
        self.b.ins().jump(done_blk, &[seq.into()]);

        self.b.switch_to_block(chk_dbl);
        let is_dbl = self
            .b
            .ins()
            .icmp_imm_s(IntCC::Equal, t1, ztag::DOUBLE as i64);
        let dbl_blk = self.b.create_block();
        self.b.ins().brif(is_dbl, dbl_blk, &[], slow, &[]);

        self.b.switch_to_block(dbl_blk);
        let f1 = self.b.ins().bitcast(types::F64, MemFlagsData::new(), p1);
        let f2 = self.b.ins().bitcast(types::F64, MemFlagsData::new(), p2);
        let feq = self.b.ins().fcmp(FloatCC::Equal, f1, f2);
        self.b.ins().jump(done_blk, &[feq.into()]);

        self.b.switch_to_block(done_blk);
        let same = self.b.block_params(done_blk)[0];
        let res = if is_not {
            let one = self.b.ins().iconst(types::I8, 1);
            self.b.ins().bxor(same, one)
        } else {
            same
        };
        // `Case`/`CaseStrict` keep their switch/match scrutinee (`op.op1`) alive for subsequent arms.
        if !matches!(op.code, Opcode::Case | Opcode::CaseStrict) {
            self.clear_tmp_if_tmp(op.op1);
        }
        self.clear_tmp_if_tmp(op.op2);
        self.store_slot_bool(dst, res);
        self.jump_next(ip);

        self.b.switch_to_block(slow);
        self.emit_callout(ip, self.helpers.exec_op, None);
    }
}

#[cfg(test)]
mod tests {
    use crate::zval::{ZStr, Zval, ztag};

    #[test]
    fn zval_repr_c_layout_matches_hybrid_jit_assumptions() {
        assert_eq!(std::mem::size_of::<Zval>(), 16);
        assert_eq!(std::mem::align_of::<Zval>(), 8);

        let inspect = |v: &Zval| -> (u8, u64) {
            let p = v as *const Zval as *const u8;
            unsafe {
                let tag = *p;
                let pay = *(p.add(8) as *const u64);
                (tag, pay)
            }
        };

        assert_eq!(inspect(&Zval::Undef).0, ztag::UNDEF);
        assert_eq!(inspect(&Zval::Null).0, ztag::NULL);

        let b_true = Zval::Bool(true);
        let (bt, bp) = inspect(&b_true);
        assert_eq!(bt, ztag::BOOL);
        assert_eq!(bp & 0xff, 1);

        let b_false = Zval::Bool(false);
        let (ft, fp) = inspect(&b_false);
        assert_eq!(ft, ztag::BOOL);
        assert_eq!(fp & 0xff, 0);

        let l = Zval::Long(0x1122_3344_5566_7788_i64);
        assert_eq!(inspect(&l), (ztag::LONG, 0x1122_3344_5566_7788_u64));

        let d = Zval::Double(3.5);
        assert_eq!(inspect(&d), (ztag::DOUBLE, 3.5_f64.to_bits()));

        let s = ZStr::from_slice(b"hello");
        let expected_ptr = s.as_vec_ptr() as usize as u64;
        let zv_s = Zval::Str(s);
        let (st, sp) = inspect(&zv_s);
        assert_eq!(st, ztag::STR);
        assert_eq!(sp & !3u64, expected_ptr);
    }

    #[test]
    fn runtime_layout_offsets_match_live_structures() {
        let off = super::layout_offsets();
        // Verify ZStr Vec<u8> len & data ptr offsets
        let s = ZStr::from_slice(b"abcdef");
        let vp = s.as_vec_ptr() as *const u8;
        unsafe {
            let len = *(vp.add(off.vec_u8_len_off as usize) as *const usize);
            let dptr = *(vp.add(off.vec_u8_ptr_off as usize) as *const *const u8);
            assert_eq!(len, 6);
            assert_eq!(*dptr, b'a');
        }
        // Verify Zval::Arr Rc<ZArray> -> n_live, packed, Bucket[idx].val
        let mut arr = crate::array::ZArray::new();
        arr.push(Zval::Long(42));
        arr.push(Zval::Long(99));
        let zv_arr = Zval::arr(arr);
        let raw_pay = unsafe { *((&zv_arr as *const Zval as *const u8).add(8) as *const usize) };
        let arr_ptr = (raw_pay + off.rc_val_off as usize) as *const u8;
        unsafe {
            let n_live = *(arr_ptr.add(off.arr_n_live_off as usize) as *const u32);
            let packed = *arr_ptr.add(off.arr_packed_off as usize);
            let dlen = *(arr_ptr.add((off.arr_data_off + off.vec_bucket_len_off) as usize)
                as *const usize);
            let dptr = *(arr_ptr.add((off.arr_data_off + off.vec_bucket_ptr_off) as usize)
                as *const *const u8);
            assert_eq!(n_live, 2);
            assert_eq!(packed, 1);
            assert_eq!(dlen, 2);
            let elem1 = dptr.add(off.bucket_size as usize + off.bucket_val_off as usize);
            assert_eq!(*elem1, ztag::LONG);
            assert_eq!(*(elem1.add(8) as *const i64), 99);
        }
        // Verify FastPropSlot is exact 16-byte #[repr(C)]
        assert_eq!(std::mem::size_of::<crate::opcode::FastPropSlot>(), 16);
        assert_eq!(std::mem::offset_of!(crate::opcode::FastPropSlot, ce_id), 0);
        assert_eq!(
            std::mem::offset_of!(crate::opcode::FastPropSlot, scope_id),
            4
        );
        assert_eq!(std::mem::offset_of!(crate::opcode::FastPropSlot, slot), 8);
        assert_eq!(
            std::mem::offset_of!(crate::opcode::FastPropSlot, write_tag_mask),
            12
        );
    }
}
