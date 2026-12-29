//! Select VM handlers and resume generated code at the first uncommitted opcode.

use super::{
    ARG0, ARG1, ARG2, ARG3, ARG4, ARG5, Assembler, CALL_TMP, Cond, EmitMode, Label,
    METHOD_NAME_LOWERCASE, MJ_SCR3, MJ_VM, Op, Opcode, Operand, RET0, RET1, ScalarOps, SlowSite,
    bind_fused_interior, emit_operand_ptr, is_readable_op, jit_do_fcall_framed, load_fi_or_depth,
    path_base,
};

use super::{
    FramedReturn, METHOD_EXIT_RETURN, MJ_SCR0, MJ_SCR1, MJ_SCR2, MJ_SCR4, MJ_SLOTS, MJ_TIMEOUT,
    OFF_ARGV, OFF_FE_ITERS, OFF_FI_OR_DEPTH, OFF_FL_LINK, OutsideMask, SP, ZvalAbi,
};
use super::{METHOD_EXIT_FRAME_DONE, Vm, Zval};
use crate::jit::abi::{
    self, FRAMED_CALL_IMPLICIT_THIS, FRAMED_CALL_IS_CTOR, FRAMED_CALL_MOVE_THIS,
    FRAMED_CALL_MUST_COMPLETE,
};
use crate::jit::{
    OpArrayJit,
    abi::{FrameLayout, FramedCallTarget, NativeFrame, jit_enter_frame, jit_leave_frame},
};
use crate::kernel::stack::{VM_STACK_HAS_HOLES_OFFSET, VM_STACK_SLOTS_OFFSET};
use crate::object::ZObj;
use crate::vm::{Frame, VmState, fflags};
use std::mem::offset_of;

const BASE: u32 = 32;
const FRAME: u32 = BASE + OFF_ARGV;
const TARGET: u32 = BASE + OFF_FE_ITERS;
const PACKED: u32 = TARGET + offset_of!(FramedCallTarget, argc_and_resume) as u32;
const ARGV: u32 = TARGET + offset_of!(FramedCallTarget, argv) as u32;
const THIS: u32 = TARGET + offset_of!(FramedCallTarget, this_obj) as u32;
const RESULT: u32 = FRAME + offset_of!(NativeFrame, result) as u32;
const INDEX: u32 = FRAME + offset_of!(NativeFrame, index_ip) as u32;
const SLOTS: u32 = FRAME + offset_of!(NativeFrame, slots) as u32;

/// Immutable per-arm facts. The pinned declaration or class table owns
/// both handles. Always reload the code and scope from the live JIT.
#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct Plan {
    pub(super) target: [usize; 2],
    jit: usize,
    rc_slot_mask: u64,
    expected: u32,
    scope: u32,
    start: u32,
    slots: u32,
    argc: u32,
}
impl Plan {
    pub(super) const EMPTY: Self = Self {
        target: [0; 2],
        jit: 0,
        rc_slot_mask: 0,
        expected: 0,
        scope: 0,
        start: 0,
        slots: 0,
        argc: 0,
    };
    pub(super) fn for_arm(arm: &super::UserCallArm, argc: usize) -> Self {
        // SAFETY: the planner pins the declaration and its op array
        // before publishing a direct arm to either emitter.
        unsafe { Self::from_link([arm.func_ptr, arm.oa_ptr], argc) }
    }

    /// # Safety
    /// Each nonempty pair must point to the same request-owned FuncRef
    /// and OpArrayRef for the entire lifetime of the generated site.
    pub(super) unsafe fn from_link(target: [usize; 2], argc: usize) -> Self {
        if target.contains(&0) {
            return Self {
                target,
                ..Self::EMPTY
            };
        }
        let f = unsafe { &*(target[0] as *const crate::func::FuncRef) };
        let oa = unsafe { &*(target[1] as *const crate::opcode::OpArrayRef) };
        let slots = oa.num_slots;
        if argc > f.num_params() || !(1..=512).contains(&slots) || argc > slots as usize {
            return Self {
                target,
                ..Self::EMPTY
            };
        }
        Self {
            target,
            jit: std::ptr::from_ref(oa.jit()) as usize,
            // Arithmetic shifts repeat bit 63 for wider frames. Treat
            // every slot beyond the compact proof as a potential owner.
            rc_slot_mask: oa.rc_slot_mask as u64 | (u64::from(slots > 64) << 63),
            expected: OpArrayJit::encode_scope(f.scope),
            scope: f.scope.unwrap_or(Frame::SCOPE_NONE),
            start: f.positional_entry(argc as u32),
            slots,
            argc: argc as u32,
        }
    }
}

fn expand_plan(a: &mut Assembler) {
    a.ldp(MJ_SCR2, MJ_SCR3, MJ_SLOTS, offset_of!(Plan, target) as i32);
    a.stp(MJ_SCR2, MJ_SCR3, SP, TARGET as i32);
}

/// Compute &frames[child] in ARG4. Recompute it after reentry since the
/// vector may have moved. ARG5 holds VmState, ARG1 the child index.
fn frame_address(a: &mut Assembler, l: &FrameLayout) {
    a.ldr(ARG4, ARG5, l.frames_ptr);
    for bit in 0..usize::BITS {
        if size_of::<Frame>() & (1 << bit) != 0 {
            a.lsl_imm(MJ_SCR3, ARG1, bit as u8);
            a.add(ARG4, ARG4, MJ_SCR3);
        }
    }
}

fn guard_events(a: &mut Assembler, vm: &super::Vm<'_>, l: &FrameLayout, slow: Label) {
    super::request::emit_request_guards(a, vm, l.timer as usize, slow);
    a.mov(ARG5, MJ_SCR0);
    if let Some(signals) = abi::frame_signals() {
        a.mov_imm64(MJ_SCR3, signals.as_ptr() as u64);
        a.ldar(MJ_SCR1, MJ_SCR3);
        a.cmp_imm(MJ_SCR1, 1);
        a.b_cond(Cond::Ne, slow);
    }
    a.mov_imm64(MJ_SCR3, vm.safepoint.as_ptr() as u64);
    a.ldrb(MJ_SCR1, MJ_SCR3, 0);
    a.cbnz_w(MJ_SCR1, slow);
    for off in [
        l.error_handlers_len,
        offset_of!(VmState, jit_materialization_depth) as u32,
    ] {
        a.ldr(MJ_SCR1, ARG5, off);
        a.cbnz(MJ_SCR1, slow);
    }
}

fn header(a: &mut Assembler, dst: super::Reg) {
    if let Some(reg) = super::MJ_STACK_HDR {
        a.mov(dst, reg);
    } else {
        a.ldr(dst, SP, BASE + super::OFF_STACK_HDR);
    }
}

fn emit_push(a: &mut Assembler, vm: &super::Vm<'_>, abi: &ZvalAbi, l: &FrameLayout, slow: Label) {
    let _ = crate::jit::arch::timer_guard(vm);
    guard_events(a, vm, l, slow);
    a.ldr(MJ_SCR1, ARG5, offset_of!(VmState, stack_limit) as u32);
    a.sub_imm(MJ_SCR2, SP, 2048);
    a.cmp(MJ_SCR2, MJ_SCR1);
    a.b_cond(Cond::Ls, slow);
    if let Some(fi) = super::MJ_FI {
        a.add_imm(ARG1, fi, 1);
    } else {
        a.ldr(ARG1, SP, BASE + OFF_FI_OR_DEPTH);
        a.add_imm(ARG1, ARG1, 1);
    }
    a.ldr(MJ_SCR1, ARG5, l.frames_len);
    a.cmp(MJ_SCR1, ARG1);
    a.b_cond(Cond::Ne, slow);
    a.cmp_imm(ARG1, 64);
    a.b_cond(Cond::Hs, slow);
    a.ldr(MJ_SCR1, ARG5, l.frames_cap);
    a.cmp(ARG1, MJ_SCR1);
    a.b_cond(Cond::Hs, slow);
    a.ldr(MJ_SCR3, MJ_SLOTS, offset_of!(Plan, jit) as u32);
    a.cbz(MJ_SCR3, slow);
    a.ldr(
        MJ_SCR1,
        MJ_SCR3,
        offset_of!(OpArrayJit, method_entry) as u32,
    );
    a.cbz(MJ_SCR1, slow);
    a.ldr_w(
        MJ_SCR1,
        MJ_SCR3,
        offset_of!(OpArrayJit, compiled_scope) as u32,
    );
    a.ldr_w(MJ_SCR2, MJ_SLOTS, offset_of!(Plan, expected) as u32);
    a.cmp_w(MJ_SCR1, MJ_SCR2);
    a.b_cond(Cond::Ne, slow);
    a.ldr(MJ_SCR0, SP, PACKED);
    let checked = a.label();
    a.tbz(
        MJ_SCR0,
        FRAMED_CALL_MOVE_THIS.trailing_zeros() as u8,
        checked,
    );
    a.ldr(MJ_SCR1, SP, THIS);
    a.ldrb(MJ_SCR1, MJ_SCR1, 0);
    a.cmp_w_imm(MJ_SCR1, abi.tag_obj.into());
    a.b_cond(Cond::Ne, slow);
    a.bind(checked);
    // NEW can allocate after the caller's guards. Validate the whole
    // prefix before transferring even the first temporary.
    a.ldrb(ARG4, SP, PACKED + 4);
    a.ldr_w(MJ_SCR1, MJ_SLOTS, offset_of!(Plan, argc) as u32);
    a.cmp_w(MJ_SCR1, ARG4);
    a.b_cond(Cond::Ne, slow);
    let guarded = a.label();
    let guard = a.label();
    a.cbz(ARG4, guarded);
    a.add_imm(MJ_SCR3, SP, ARGV as u16);
    a.bind(guard);
    a.ldr(MJ_SCR1, MJ_SCR3, 0);
    a.ldrb(MJ_SCR1, MJ_SCR1, 0);
    a.branch_tag(
        MJ_SCR1,
        super::plain_tag_mask(abi),
        MJ_SCR2,
        OutsideMask(slow),
    );
    a.add_imm(MJ_SCR3, MJ_SCR3, 8);
    a.subs_imm(ARG4, ARG4, 1);
    a.b_cond(Cond::Ne, guard);
    a.bind(guarded);
    a.mov_imm64(MJ_SCR3, std::ptr::from_ref(&vm.nested_ret) as u64);
    a.ldrb(MJ_SCR1, MJ_SCR3, 0);
    a.branch_tag(
        MJ_SCR1,
        (1 << abi.tag_null) | (1 << abi.tag_undef),
        MJ_SCR2,
        OutsideMask(slow),
    );
    a.strb(MJ_SCR1, SP, 16);
    // The header publishes its verified sp/cap pair in slot units.
    header(a, ARG4);
    a.cbz(ARG4, slow);
    a.ldp(MJ_SCR0, MJ_SCR1, ARG4, 0);
    a.ldr_w(MJ_SCR2, MJ_SLOTS, offset_of!(Plan, slots) as u32);
    a.add(MJ_SCR2, MJ_SCR2, MJ_SCR0);
    a.cmp(MJ_SCR2, MJ_SCR1);
    a.b_cond(Cond::Hi, slow);
    // Respect the VM's 64-hit polling cadence, including the unconsumed
    // sample on a miss. Only the low six bits affect this decision.
    a.ldr(MJ_SCR3, MJ_SLOTS, offset_of!(Plan, jit) as u32);
    a.ldrb(
        MJ_SCR1,
        MJ_SCR3,
        offset_of!(OpArrayJit, method_needs_cold_check) as u32,
    );
    let hot = a.label();
    a.cbz_w(MJ_SCR1, hot);
    a.ldrb(MJ_SCR1, MJ_SCR3, offset_of!(OpArrayJit, method_hits) as u32);
    a.add_imm(MJ_SCR1, MJ_SCR1, 1);
    a.and_mask(MJ_SCR4, MJ_SCR1, 63, MJ_SCR4);
    a.cbz_w(MJ_SCR4, slow);
    a.strb(MJ_SCR1, MJ_SCR3, offset_of!(OpArrayJit, method_hits) as u32);
    a.bind(hot);
    a.str(MJ_SCR2, ARG4, 0);
    a.add_imm(ARG4, ARG4, VM_STACK_SLOTS_OFFSET as u16);
    a.add_lsl(ARG4, ARG4, MJ_SCR0, 4);
    a.str(ARG4, SP, SLOTS);
    // No more replay edges. The stub owns the reservation until the
    // initialized frame is published by the length store.
    a.ldr(ARG3, SP, PACKED);
    a.ldrb(MJ_SCR3, SP, PACKED + 4);
    let sent = a.label();
    a.mov_imm64(ARG5, abi.tag_undef as u64);
    for i in 0..8 {
        a.cmp_imm(MJ_SCR3, i);
        a.b_cond(Cond::Eq, sent);
        a.ldr(MJ_SCR4, SP, ARGV + u32::from(i) * 8);
        a.ldp(RET0, RET1, MJ_SCR4, 0);
        let copy = a.label();
        let store = a.label();
        a.tbz(ARG3, 40 + i as u8, copy);
        a.strb(ARG5, MJ_SCR4, 0);
        a.b(store);
        a.bind(copy);
        super::emit_retain_plain(a, abi, super::plain_tag_mask(abi));
        a.bind(store);
        a.stp(RET0, RET1, ARG4, i as i32 * 16);
    }
    a.bind(sent);
    a.mov_imm64(ARG5, std::ptr::from_ref::<VmState>(vm) as u64);
    // RET1 aliases ARG1 on some backends.
    a.ldr(ARG1, ARG5, l.frames_len);
    frame_address(a, l);
    a.sub_imm(MJ_SCR3, ARG4, size_of::<Frame>() as u16);
    a.str_w(ARG3, MJ_SCR3, offset_of!(Frame, ip) as u32);
    let zero = a.store_operand(MJ_SCR0, 0);
    a.ldr_w(MJ_SCR4, MJ_SLOTS, offset_of!(Plan, slots) as u32);
    // Pair adjacent words even when the probed buffer layout puts its
    // pointer, length and capacity in different pairs.
    let field = |a: &mut Assembler, i: usize, tmp| {
        let off = i as u32 * 8;
        if off == l.slots_cap || off == l.slots_len {
            MJ_SCR4
        } else if off == l.slots_ptr {
            a.ldr(tmp, SP, SLOTS);
            tmp
        } else if off == offset_of!(Frame, func) as u32 {
            a.ldr(tmp, MJ_SLOTS, offset_of!(Plan, target) as u32);
            a.ldr(tmp, tmp, 0);
            tmp
        } else if l.empty_frame_words[i] == 0 {
            zero
        } else {
            a.store_operand(tmp, l.empty_frame_words[i])
        }
    };
    for i in (0..l.empty_frame_words.len()).step_by(2) {
        let lo = field(a, i, MJ_SCR2);
        if i + 1 < l.empty_frame_words.len() {
            let hi = field(a, i + 1, MJ_SCR3);
            a.stp(lo, hi, ARG4, i as i32 * 8);
        } else {
            a.str(lo, ARG4, i as u32 * 8);
        }
    }
    a.ldr_w(MJ_SCR2, MJ_SLOTS, offset_of!(Plan, argc) as u32);
    a.str_w(MJ_SCR2, ARG4, offset_of!(Frame, num_args) as u32);
    a.ldr_w(
        MJ_SCR2,
        SP,
        TARGET + offset_of!(FramedCallTarget, call_line) as u32,
    );
    a.str_w(MJ_SCR2, ARG4, offset_of!(Frame, call_line) as u32);
    a.ldr_w(MJ_SCR2, MJ_SLOTS, offset_of!(Plan, scope) as u32);
    a.str_w(MJ_SCR2, ARG4, Frame::SCOPE_OFFSET);
    a.str_w(MJ_SCR2, ARG4, Frame::CALLED_SCOPE_OFFSET);
    let ready = a.label();
    let moved = a.label();
    let install = a.label();
    a.mov_imm64(MJ_SCR3, (l.borrowed | fflags::NESTED) as u64);
    a.ldr(MJ_SCR2, SP, THIS);
    a.cbz(MJ_SCR2, ready);
    a.tbnz(ARG3, FRAMED_CALL_MOVE_THIS.trailing_zeros() as u8, moved);
    a.sub_imm(MJ_SCR2, MJ_SCR2, abi.zobj_rc_delta as u16);
    a.ldr(MJ_SCR0, MJ_SCR2, 0);
    a.add_imm(MJ_SCR0, MJ_SCR0, 1);
    a.str(MJ_SCR0, MJ_SCR2, 0);
    for (bit, flag) in [
        (FRAMED_CALL_IMPLICIT_THIS, fflags::BORROWED_THIS),
        (FRAMED_CALL_IS_CTOR, fflags::CTOR),
    ] {
        let skip = a.label();
        a.tbz(ARG3, bit.trailing_zeros() as u8, skip);
        a.mov_imm64(MJ_SCR0, flag as u64);
        a.orr(MJ_SCR3, MJ_SCR3, MJ_SCR0);
        a.bind(skip);
    }
    a.b(install);
    a.bind(moved);
    a.mov_imm64(MJ_SCR0, abi.tag_undef as u64);
    a.strb(MJ_SCR0, MJ_SCR2, 0);
    a.ldr(MJ_SCR2, MJ_SCR2, 8);
    a.bind(install);
    a.str(MJ_SCR2, ARG4, offset_of!(Frame, this) as u32);
    a.add_imm(MJ_SCR2, MJ_SCR2, abi.zobj_rc_delta as u16);
    a.ldr(MJ_SCR0, MJ_SCR2, abi.zobj_ce_off);
    a.ldr_w(MJ_SCR0, MJ_SCR0, abi.ce_rc_id_off);
    a.str_w(MJ_SCR0, ARG4, Frame::CALLED_SCOPE_OFFSET);
    a.bind(ready);
    a.mov(ARG3, MJ_SCR2);
    a.str_w(MJ_SCR3, ARG4, offset_of!(Frame, flags) as u32);
    a.ldr_w(MJ_SCR3, MJ_SLOTS, offset_of!(Plan, start) as u32);
    a.str_w(MJ_SCR3, ARG4, offset_of!(Frame, ip) as u32);
    a.add_imm(MJ_SCR0, ARG1, 1);
    a.str(MJ_SCR0, ARG5, l.frames_len);
    a.lsl_imm(MJ_SCR3, MJ_SCR3, 32);
    a.orr(ARG1, ARG1, MJ_SCR3);
    a.str(ARG1, SP, INDEX);
    a.mov_imm64(MJ_SCR3, std::ptr::from_ref(&vm.nested_ret) as u64);
    a.mov_imm64(MJ_SCR0, abi.tag_undef as u64);
    a.strb(MJ_SCR0, MJ_SCR3, 0);
    a.str(MJ_SCR0, SP, RESULT);
    let zero = a.store_operand(MJ_SCR0, 0);
    a.str_w(
        zero,
        SP,
        RESULT + offset_of!(FramedReturn, untouched) as u32,
    );
    a.mov_imm64(MJ_SCR0, 1);
    a.strb(
        MJ_SCR0,
        SP,
        RESULT + offset_of!(FramedReturn, stack_backed) as u32,
    );
    a.ldr(CALL_TMP, MJ_SLOTS, offset_of!(Plan, jit) as u32);
    a.ldr(
        CALL_TMP,
        CALL_TMP,
        offset_of!(OpArrayJit, method_entry) as u32,
    );
    a.mov(ARG0, MJ_VM);
    a.ldr(ARG2, SP, SLOTS);
    a.mov(ARG4, MJ_TIMEOUT);
    a.add_imm(ARG5, SP, RESULT as u16);
    a.blr(CALL_TMP);
    a.mov(MJ_TIMEOUT, RET1);
}

#[cfg(test)]
fn count_path(a: &mut Assembler, addr: *mut usize) {
    a.mov_imm64(MJ_SCR3, addr as u64);
    a.ldr(MJ_SCR1, MJ_SCR3, 0);
    a.add_imm(MJ_SCR1, MJ_SCR1, 1);
    a.str(MJ_SCR1, MJ_SCR3, 0);
}

/// Leave the frame published until all releases are known to be quiet.
/// An early miss sees an Undef prefix, followed by the untouched suffix
/// and the still-owned receiver. The VM can retire that frame normally.
fn emit_pop(
    a: &mut Assembler,
    vm: &super::Vm<'_>,
    abi: &ZvalAbi,
    l: &FrameLayout,
    leave: Label,
    done: Label,
) {
    let slow = a.label();
    let resume = a.label();
    a.adds_imm(MJ_SCR3, RET0, 1);
    a.b_cond(Cond::Ne, resume);
    guard_events(a, vm, l, slow);
    a.mov_imm64(MJ_SCR3, std::ptr::from_ref(&vm.nested_ret) as u64);
    a.ldrb(MJ_SCR0, MJ_SCR3, 0);
    a.cmp_w_imm(MJ_SCR0, abi.tag_undef.into());
    a.b_cond(Cond::Ne, slow);
    a.ldr(MJ_SCR3, MJ_SLOTS, offset_of!(Plan, jit) as u32);
    a.ldrh(
        MJ_SCR0,
        MJ_SCR3,
        offset_of!(OpArrayJit, frameless_pause) as u32,
    );
    a.cbnz_w(MJ_SCR0, slow);
    a.ldr_w(ARG1, SP, INDEX);
    a.ldr(MJ_SCR0, ARG5, l.frames_len);
    a.add_imm(MJ_SCR3, ARG1, 1);
    a.cmp(MJ_SCR0, MJ_SCR3);
    a.b_cond(Cond::Ne, slow);
    frame_address(a, l);
    for off in [
        offset_of!(Frame, cold) as u32,
        offset_of!(Frame, closure) as u32,
        l.calls_owner,
    ] {
        a.ldr(MJ_SCR0, ARG4, off);
        a.cbnz(MJ_SCR0, slow);
    }
    a.ldr_w(MJ_SCR0, ARG4, offset_of!(Frame, flags) as u32);
    a.tbz(MJ_SCR0, l.borrowed.trailing_zeros() as u8, slow);
    a.ldr(MJ_SCR0, ARG4, l.slots_descriptor);
    let word = l.empty_frame_words[l.slots_descriptor as usize / 8];
    if word == 0 {
        a.cbnz(MJ_SCR0, slow);
    } else {
        a.mov_imm64(MJ_SCR3, word);
        a.cmp(MJ_SCR0, MJ_SCR3);
        a.b_cond(Cond::Ne, slow);
    }
    a.ldr(MJ_SCR2, SP, SLOTS);
    a.ldr(MJ_SCR0, ARG4, l.slots_ptr);
    a.cmp(MJ_SCR0, MJ_SCR2);
    a.b_cond(Cond::Ne, slow);
    a.ldr_w(MJ_SCR0, MJ_SLOTS, offset_of!(Plan, slots) as u32);
    for off in [l.slots_cap, l.slots_len] {
        a.ldr(MJ_SCR3, ARG4, off);
        a.cmp(MJ_SCR0, MJ_SCR3);
        a.b_cond(Cond::Ne, slow);
    }
    header(a, MJ_SCR3);
    a.ldrb(MJ_SCR1, MJ_SCR3, VM_STACK_HAS_HOLES_OFFSET);
    a.cbnz_w(MJ_SCR1, slow);
    a.ldr(MJ_SCR1, MJ_SCR3, 0);
    a.sub(MJ_SCR1, MJ_SCR1, MJ_SCR0);
    a.add_imm(MJ_SCR3, MJ_SCR3, VM_STACK_SLOTS_OFFSET as u16);
    a.add_lsl(MJ_SCR3, MJ_SCR3, MJ_SCR1, 4);
    a.cmp(MJ_SCR3, MJ_SCR2);
    a.b_cond(Cond::Ne, slow);
    // MJ_SLOTS is callee-saved. Keep the previous stack position there
    // across leaf calls, and recover the plan from the packet on a miss.
    a.ldr(ARG0, MJ_SLOTS, offset_of!(Plan, rc_slot_mask) as u32);
    a.mov(MJ_SLOTS, MJ_SCR1);
    let scalar = a.label();
    let suffix = a.label();
    let clear = a.label();
    let next = a.label();
    let drop_value = a.label();
    let root = a.label();
    let finish = a.label();
    let retire = a.label();
    a.ldr_w(
        MJ_SCR3,
        SP,
        RESULT + offset_of!(FramedReturn, untouched) as u32,
    );
    a.subs(MJ_SCR0, MJ_SCR0, MJ_SCR3);
    a.b_cond(Cond::Lo, slow);
    a.b_cond(Cond::Eq, finish);
    a.cbnz(ARG0, suffix);
    #[cfg(test)]
    count_path(a, SCALAR_RETURNS.with(|c| c.as_ptr()));
    a.mov_imm64(MJ_SCR1, abi.tag_undef as u64);
    a.bind(scalar);
    a.strb(MJ_SCR1, MJ_SCR2, 0);
    a.add_imm(MJ_SCR2, MJ_SCR2, 16);
    a.subs_imm(MJ_SCR0, MJ_SCR0, 1);
    a.b_cond(Cond::Ne, scalar);
    a.b(finish);

    a.bind(suffix);
    a.tbz(ARG0, 0, clear);
    super::slots::emit_release::<true, true>(a, abi, MJ_SCR2, 0, drop_value);
    a.bind(clear);
    a.mov_imm64(MJ_SCR1, abi.tag_undef as u64);
    a.strb(MJ_SCR1, MJ_SCR2, 0);
    a.bind(next);
    a.asr_imm(ARG0, ARG0, 1);
    a.add_imm(MJ_SCR2, MJ_SCR2, 16);
    a.subs_imm(MJ_SCR0, MJ_SCR0, 1);
    a.b_cond(Cond::Ne, suffix);
    a.bind(finish);
    a.ldr(MJ_SCR2, ARG4, offset_of!(Frame, this) as u32);
    a.cbz(MJ_SCR2, retire);
    let decrement = a.label();
    a.ldr_w(MJ_SCR1, ARG4, offset_of!(Frame, flags) as u32);
    a.tbnz(
        MJ_SCR1,
        fflags::BORROWED_THIS.trailing_zeros() as u8,
        decrement,
    );
    a.ldr_w(MJ_SCR1, MJ_SCR2, abi.zobj_rc_delta + abi.zobj_gc_idx_off);
    a.cbz_w(MJ_SCR1, root);
    a.bind(decrement);
    a.ldr(MJ_SCR1, MJ_SCR2, 0);
    a.subs_imm(MJ_SCR1, MJ_SCR1, 1);
    a.b_cond(Cond::Eq, slow);
    a.str(MJ_SCR1, MJ_SCR2, 0);
    a.bind(retire);
    a.str(ARG1, ARG5, l.frames_len);
    header(a, MJ_SCR3);
    a.str(MJ_SLOTS, MJ_SCR3, 0);
    a.mov_imm64(MJ_SCR3, std::ptr::from_ref(&vm.nested_ret) as u64);
    a.ldrb(MJ_SCR1, SP, 16);
    a.strb(MJ_SCR1, MJ_SCR3, 0);
    a.ldr(
        MJ_SCR3,
        SP,
        TARGET + offset_of!(FramedCallTarget, out_ret) as u32,
    );
    a.ldp(MJ_SCR0, MJ_SCR1, SP, RESULT as i32);
    a.stp(MJ_SCR0, MJ_SCR1, MJ_SCR3, 0);
    #[cfg(test)]
    for addr in [
        crate::jit::abi::NATIVE_ZERO_CABI_FRAMES.with(|c| c.as_ptr()),
        crate::jit::abi::NATIVE_FRAMES.with(|c| c.as_ptr().cast()),
        crate::jit::TEST_SHORT_CALLS.with(|c| c.as_ptr()),
    ] {
        count_path(a, addr);
    }
    #[cfg(test)]
    {
        let ordinary = a.label();
        a.ldr(MJ_SCR1, SP, PACKED);
        a.tbz(
            MJ_SCR1,
            FRAMED_CALL_MUST_COMPLETE.trailing_zeros() as u8,
            ordinary,
        );
        count_path(a, COMMITTED_RETURNS.with(|c| c.as_ptr()));
        a.bind(ordinary);
    }
    a.mov_imm64(RET0, METHOD_EXIT_RETURN as u64);
    a.b(done);

    // Sends have been consumed. Their pointer array is now free scratch,
    // even on a partial retirement (leave only reads the target and result).
    // Neither helper may reenter PHP while we hold the frame address.
    a.bind(drop_value);
    #[cfg(test)]
    count_path(a, VALUE_DROPS.with(|c| c.as_ptr()));
    a.stp(ARG1, ARG5, SP, ARGV as i32);
    a.stp(ARG4, MJ_SCR2, SP, ARGV as i32 + 16);
    a.stp(ARG0, MJ_SCR0, SP, ARGV as i32 + 32);
    a.ldp(ARG0, ARG1, MJ_SCR2, 0);
    a.mov_imm64(MJ_SCR1, abi.tag_undef as u64);
    a.strb(MJ_SCR1, MJ_SCR2, 0);
    a.mov(ARG2, MJ_VM);
    // The deferred variant reports queued destructors without running
    // them. Retire remaining locals and the receiver before draining them.
    a.call_abs(CALL_TMP, abi::jit_drop_value::<true> as *const () as usize);
    a.cbnz(RET0, slow);
    a.mov_imm64(MJ_SCR3, vm.safepoint.as_ptr() as u64);
    a.ldrb(MJ_SCR1, MJ_SCR3, 0);
    a.cbnz_w(MJ_SCR1, slow);
    // Dropping a suspended activation can free a lower reservation.
    header(a, MJ_SCR3);
    a.ldrb(MJ_SCR1, MJ_SCR3, VM_STACK_HAS_HOLES_OFFSET);
    a.cbnz_w(MJ_SCR1, slow);
    a.ldp(ARG1, ARG5, SP, ARGV as i32);
    a.ldp(ARG4, MJ_SCR2, SP, ARGV as i32 + 16);
    a.ldp(ARG0, MJ_SCR0, SP, ARGV as i32 + 32);
    a.b(next);

    a.bind(root);
    #[cfg(test)]
    count_path(a, ROOT_ATTEMPTS.with(|c| c.as_ptr()));
    a.ldr(MJ_SCR1, MJ_SCR2, 0);
    a.cmp_imm(MJ_SCR1, 1);
    a.b_cond(Cond::Ls, slow);
    a.stp(ARG1, ARG5, SP, ARGV as i32);
    a.str(MJ_SCR2, SP, ARGV + 16);
    a.add_imm(ARG0, MJ_SCR2, abi.zobj_rc_delta as u16);
    // Only the checked variant declines before acquiring an overflow
    // owner. On a miss the VM still owns the whole receiver release.
    a.call_abs(
        CALL_TMP,
        abi::jit_root_receiver::<true> as *const () as usize,
    );
    a.cbz(RET0, slow);
    a.ldp(ARG1, ARG5, SP, ARGV as i32);
    a.ldr(MJ_SCR2, SP, ARGV + 16);
    a.b(decrement);

    a.bind(slow);
    a.mov_imm64(RET0, METHOD_EXIT_RETURN as u64);
    a.bind(resume);
    a.mov(ARG1, RET0);
    a.ldr(MJ_SLOTS, SP, BASE + super::OFF_FRAME_PLAN);
    expand_plan(a);
    // Complete the cold packet only when the VM must resume or retire it.
    let zero = a.store_operand(MJ_SCR3, 0);
    a.str(zero, SP, FRAME + offset_of!(NativeFrame, receiver) as u32);
    a.strb(
        zero,
        SP,
        FRAME + offset_of!(NativeFrame, owned_receiver) as u32,
    );
    a.ldrb(MJ_SCR3, SP, 16);
    a.cmp_w_imm(MJ_SCR3, abi.tag_null.into());
    a.cset(MJ_SCR3, Cond::Eq);
    a.strb(
        MJ_SCR3,
        SP,
        FRAME + offset_of!(NativeFrame, restore_null) as u32,
    );
    a.b(leave);
}

impl FramedCallTarget {
    #[inline]
    fn argc(&self) -> usize {
        (self.argc_and_resume >> 32) & 0xff
    }

    #[inline]
    unsafe fn arguments(&self) -> &[*const Zval] {
        // SAFETY: the emitter writes exactly argc pointers into this packet.
        debug_assert!(self.argc() <= self.argv.len());
        unsafe { std::slice::from_raw_parts(self.argv.as_ptr().cast(), self.argc()) }
    }

    /// The emitter guards the receiver before entering this bridge. A
    /// temporary transfers its handle, while a borrowed object needs a retain.
    #[inline]
    unsafe fn receiver(&self) -> Result<Option<ZObj>, ()> {
        if self.this_obj.is_null() {
            return Ok(None);
        }
        if self.argc_and_resume & FRAMED_CALL_MOVE_THIS != 0 {
            let slot = unsafe { &mut *(self.this_obj as *mut Zval) };
            if !matches!(slot, Zval::Obj(_)) {
                return Err(());
            }
            let Zval::Obj(obj) = std::mem::take(slot) else {
                unreachable!()
            };
            return Ok(Some(obj));
        }
        let rc = self.this_obj as usize - ZvalAbi::get().zobj_rc_delta as usize;
        let borrowed =
            std::mem::ManuallyDrop::new(unsafe { std::mem::transmute::<usize, ZObj>(rc) });
        Ok(Some((*borrowed).clone()))
    }

    /// Called once per positional send after the last replay guard.
    /// SAFETY: The emitter supplies a distinct writable caller slot for
    /// each marked temporary. Other operands may alias and are read only.
    #[inline]
    unsafe fn take_argument(&self, index: usize, ptr: *const Zval) -> Zval {
        if self.argc_and_resume & (1 << (40 + index)) != 0 {
            std::mem::take(unsafe { &mut *ptr.cast_mut() })
        } else {
            crate::kernel::vec::clone_slot(unsafe { &*ptr })
        }
    }
}

#[cold]
#[inline(never)]
unsafe fn jit_call_user_framed_must_complete(
    vm: &mut Vm<'_>,
    fi: usize,
    target: &FramedCallTarget,
    func: &crate::func::FuncRef,
) -> usize {
    let is_ctor = target.argc_and_resume & FRAMED_CALL_IS_CTOR != 0;
    let caller_resume_ip = target.argc_and_resume as u32;
    if vm.safepoint.get() & crate::safepoint::DTORS != 0 {
        vm.run_dtors_safe();
    }
    if abi::return_interrupted(vm) {
        return METHOD_EXIT_FRAME_DONE;
    }
    let Ok(this) = (unsafe { target.receiver() }) else {
        return METHOD_EXIT_FRAME_DONE;
    };
    let mut call = crate::vm::Call::new(func.clone());
    call.called_scope = this.as_ref().map(|o| o.ce().id).or(func.scope);
    call.this = this;
    call.implicit_this = target.argc_and_resume & FRAMED_CALL_IMPLICIT_THIS != 0;
    call.is_ctor = is_ctor;
    let argv = unsafe { target.arguments() };
    let args: Vec<Zval> = argv
        .iter()
        .enumerate()
        .map(|(i, &p)| {
            let v = unsafe { target.take_argument(i, p) };
            if v.is_undef() { Zval::Null } else { v }
        })
        .collect();
    if fi < vm.frames.len() {
        vm.frames[fi].ip = caller_resume_ip;
    }
    match vm.invoke_call(call, args) {
        Some(value) => unsafe { finish_direct_call(vm, fi, target.out_ret, value) },
        None => METHOD_EXIT_FRAME_DONE,
    }
}

#[inline(always)]
fn can_push_direct_frame(vm: &Vm<'_>) -> bool {
    !vm.jit_has_pending_events()
        && vm.jit_frame_context_available()
        && !(vm.timer.armed() && vm.timer.expired())
}

/// A stack reservation is already entirely Undef. Expose its full length
/// before joining the heap path so the stack case needs no tail checks.
#[inline(always)]
fn direct_slots(vm: &mut Vm<'_>, count: usize) -> crate::value_buffer::ValueBuffer {
    if let Some(mut values) = crate::args::ArgumentValues::try_stack_capacity(count) {
        values.resize_undef(count);
        crate::value_buffer::ValueBuffer::from_values(values)
    } else if count == 0 {
        crate::value_buffer::ValueBuffer::new()
    } else {
        direct_heap_slots(vm, count)
    }
}

#[cold]
#[inline(never)]
fn direct_heap_slots(vm: &mut Vm<'_>, count: usize) -> crate::value_buffer::ValueBuffer {
    let mut slots = vm.slot_pool.acquire(count);
    slots.resize_undef(count);
    slots
}

/// Copy or transfer each send directly into fresh slots. The emitter
/// supplies a distinct writable TMP for each set bit in the move mask.
#[inline(always)]
unsafe fn install_sends(slots: &mut [Zval], args: &[*const Zval], mut moves: u8) {
    for (dst, &arg) in slots[..args.len()].iter_mut().zip(args) {
        if moves & 1 != 0 {
            let moved = std::mem::take(unsafe { &mut *arg.cast_mut() });
            crate::jit::OpArrayJit::install_argument(dst, moved);
        } else {
            let copy = crate::kernel::vec::clone_slot(unsafe { &*arg });
            crate::jit::OpArrayJit::install_argument(dst, copy);
        }
        moves >>= 1;
    }
}

#[inline(never)]
pub(in crate::jit) unsafe fn enter_frame_general(
    vm: &mut Vm<'_>,
    fi: usize,
    target: &FramedCallTarget,
    native: *mut NativeFrame,
    parent: Option<&abi::FramelessLink>,
) -> usize {
    let func = unsafe { &*target.func };
    let oa = unsafe { &*target.oa };
    let implicit_this = target.argc_and_resume & FRAMED_CALL_IMPLICIT_THIS != 0;
    let must_complete = target.argc_and_resume & FRAMED_CALL_MUST_COMPLETE != 0;
    let is_ctor = target.argc_and_resume & FRAMED_CALL_IS_CTOR != 0;
    let argc = target.argc();
    let caller_resume_ip = target.argc_and_resume as u32;
    let num_params = func.num_params();
    let argv = unsafe { target.arguments() };
    // Ordinary sends have already passed emit_guard_user_arg. Recheck
    // committed expressions and NEW, which can allocate after that guard.
    let invalid = || {
        argv.iter().any(|&p| {
            matches!(
                unsafe { &*p },
                Zval::Undef | Zval::Ref(_) | Zval::Indirect(_)
            )
        })
    };
    // Bound native recursion before transferring any owners. Only a
    // call with a committed argument expression cannot replay INIT.
    if vm.frames.len() != fi + usize::from(parent.is_none())
        || vm.frames.len() >= 64
        || !can_push_direct_frame(vm)
        || (argc > num_params && (func.is_variadic() || argc > num_params + 1))
        || ((must_complete || is_ctor) && invalid())
    {
        return if must_complete {
            unsafe { jit_call_user_framed_must_complete(vm, fi, target, func) }
        } else {
            0
        };
    }
    debug_assert!(!invalid());
    let entry = if !native.is_null()
        && vm.nested_ret.is_null()
        && vm.jit_materialization_depth < crate::jit::MAX_MATERIALIZATION_DEPTH
        && !vm.timer.armed()
    {
        oa.jit().fast_method_entry(func.scope)
    } else {
        None
    };
    // A cold frameless miss still owns every operand. Let the VM warm
    // the target with the complete caller chain in place.
    if parent.is_some() && entry.is_none() {
        return 0;
    }
    let Ok(mut this) = (unsafe { target.receiver() }) else {
        return 0;
    };
    let scope = func.scope;
    if entry.is_none() {
        oa.jit()
            .maybe_compile_frameless(vm, func, oa, scope, this.as_ref());
    }
    #[cfg(test)]
    if !must_complete && argc <= num_params {
        crate::jit::TEST_SHORT_CALLS.set(crate::jit::TEST_SHORT_CALLS.get() + 1);
    }
    let extra = argc > num_params;
    let count = oa.num_slots as usize;
    let capacity = count + usize::from(extra);
    let mut slots = direct_slots(vm, capacity);
    let moves = (target.argc_and_resume >> 40) as u8;
    unsafe { install_sends(&mut slots, argv, moves) };
    if extra {
        slots.swap(num_params, count);
    }
    let mut owned_receiver = false;
    if let Some(link) = parent {
        let pkt = unsafe { &*link.pkt };
        owned_receiver = vm
            .jit_pending_receiver
            .as_ref()
            .is_some_and(|(p, _)| *p == pkt.slots as usize);
        unsafe {
            abi::push_materialized_frameless_frame(
                vm,
                &*link.meta,
                caller_resume_ip as usize,
                pkt,
                0,
            )
        };
    }
    vm.frames[fi].ip = caller_resume_ip;
    // Compilation can publish a frameless entry between lookup and
    // installation. A decline leaves this and slots ready for the frame.
    if entry.is_none()
        && !extra
        && oa.jit().frameless_entry.get() != 0
        && vm.frames.len() < vm.frames.capacity()
        && !func.is_closure()
        && (this.is_some() || scope.is_none() || func.is_static())
        && (!is_ctor || this.as_ref().is_some_and(|o| o.ce().magic.dtor.is_none()))
    {
        use crate::jit::FramelessCallOutcome;
        match oa.jit().try_call_reserved(
            vm,
            func,
            oa,
            scope,
            &mut this,
            implicit_this,
            is_ctor,
            &mut slots,
            argc,
        ) {
            FramelessCallOutcome::Skipped(()) => {}
            FramelessCallOutcome::Unwound => return METHOD_EXIT_FRAME_DONE,
            FramelessCallOutcome::Returned(value) => {
                #[cfg(test)]
                {
                    DIRECT_ENTRIES.set(DIRECT_ENTRIES.get() + 1);
                    if must_complete {
                        crate::jit::TEST_COMMITTED_ENTRIES
                            .set(crate::jit::TEST_COMMITTED_ENTRIES.get() + 1);
                    }
                }
                drop(slots);
                if vm.safepoint.get() & crate::safepoint::DTORS != 0 {
                    vm.run_dtors_safe();
                }
                return unsafe { finish_direct_call(vm, fi, target.out_ret, value) };
            }
        }
    }
    let start = func.positional_entry(argc as u32);
    vm.frames.push_with(
        #[inline(always)]
        move || {
            let mut frame = crate::vm::Frame::new_borrowed(func, slots, scope);
            frame.set_called_scope(this.as_ref().map(|o| o.ce().id).or(scope));
            frame.ip = start;
            frame.num_args = argc as u32;
            frame.this = this;
            use crate::vm::fflags;
            frame.flags |= fflags::NESTED
                | (u32::from(implicit_this) * fflags::BORROWED_THIS)
                | (u32::from(is_ctor) * fflags::CTOR);
            frame.call_line = target.call_line;
            frame
        },
    );
    let child = fi + 1;
    if extra {
        install_extra_argument(vm, child, count);
    }
    let Some(entry) = entry else {
        let value = run_direct_fallback(vm, child, oa, start);
        return unsafe { finish_direct_call(vm, fi, target.out_ret, value) };
    };
    let frame = &mut vm.frames[child];
    let result = FramedReturn {
        stack_backed: frame.slots.is_on_stack(),
        ..Default::default()
    };
    let packet = NativeFrame {
        index_ip: (start as usize) << 32 | child,
        slots: frame.slots.as_mut_ptr(),
        receiver: frame.this.as_ref().map_or(std::ptr::null(), ZObj::as_ptr),
        result,
        restore_null: matches!(vm.nested_ret, Zval::Null),
        owned_receiver,
    };
    if packet.restore_null {
        vm.nested_ret = Zval::Undef;
    }
    unsafe { native.write(packet) };
    entry as usize
}

#[inline(never)]
pub(in crate::jit) unsafe fn leave_frame_general(
    vm: &mut Vm<'_>,
    status: usize,
    target: &FramedCallTarget,
    native: &mut NativeFrame,
    parent: Option<&mut abi::FramelessLink>,
) -> usize {
    use crate::jit::MethodRunOutcome;
    let child = native.index_ip as u32 as usize;
    let fi = child - 1;
    let oa = unsafe { &*target.oa };
    let outcome = match status {
        METHOD_EXIT_RETURN => {
            oa.jit()
                .observe_framed_return(vm, child, native.index_ip >> 32);
            MethodRunOutcome::Returned(std::mem::take(&mut native.result))
        }
        METHOD_EXIT_FRAME_DONE => MethodRunOutcome::FrameDone,
        ip => MethodRunOutcome::ResumeAt(ip),
    };
    let saved = if native.restore_null {
        Zval::Null
    } else {
        Zval::Undef
    };
    let value = direct_frame_result(vm, child, oa, saved, Some(outcome));
    if let Some(link) = parent
        && vm.frames.len() == child
    {
        // A handler, interrupt, or newly armed timer needs the complete
        // caller at the original call site. Resume without replaying sends.
        let meta = unsafe { &*link.meta };
        if vm.jit_has_pending_events()
            || !vm.can_omit_prefix_frame()
            || vm.frames[fi].slots.len() != meta.num_slots as usize
        {
            link.materialized = 1;
            return unsafe { finish_direct_call(vm, fi, target.out_ret, value) };
        }
        // Restore the private locals before publishing a possibly aliased
        // result. The top-level reservation still owns the receiver.
        let pkt = unsafe { &*link.pkt };
        let frame = &mut vm.frames[fi];
        let locals = unsafe { std::slice::from_raw_parts_mut(pkt.slots, frame.slots.len()) };
        frame.slots.swap_with_slice(locals);
        if let Some(receiver) = frame.this.take() {
            if native.owned_receiver {
                vm.jit_pending_receiver = Some((pkt.slots as usize, receiver));
            } else {
                receiver.drop_borrow();
            }
        }
        vm.pop_or_recycle_frame_used(fi, 0);
        if abi::return_interrupted(vm) {
            return discard_direct_result(value);
        }
        unsafe { target.out_ret.write(value) };
        return METHOD_EXIT_RETURN;
    }
    unsafe { finish_direct_call(vm, fi, target.out_ret, value) }
}

/// Keep the allocation for an owning extra argument off the ordinary
/// positional path. A scalar can stay in the reservation's last slot.
#[inline(never)]
fn install_extra_argument(vm: &mut Vm<'_>, child: usize, count: usize) {
    let frame = &mut vm.frames[child];
    if crate::vm::Call::extra_scalar(&frame.slots, count) {
        frame.flags |= crate::vm::fflags::EXTRA_SCALAR;
    } else {
        let value = frame.slots.pop().unwrap();
        vm.frame_cold_mut(child).args.push(value);
    }
}

#[cfg(test)]
thread_local! {
    static SCALAR_RETURNS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static COMMITTED_RETURNS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static VALUE_DROPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static ROOT_ATTEMPTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(in crate::jit) static DIRECT_ENTRIES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Keep the compilation and refresh path's return packet off the native
/// return path. Only the final PHP value crosses this boundary.
#[inline(never)]
fn run_direct_fallback(
    vm: &mut Vm<'_>,
    child_fi: usize,
    oa: &crate::opcode::OpArrayRef,
    entry: u32,
) -> Zval {
    let saved_nested = std::mem::take(&mut vm.nested_ret);
    let mut countdown = crate::timer::POLL_INTERVAL;
    let outcome = oa
        .jit()
        .try_method_jit(vm, child_fi, oa, entry as usize, true, &mut countdown);
    direct_frame_result(vm, child_fi, oa, saved_nested, outcome)
}

#[inline(always)]
fn direct_frame_result(
    vm: &mut Vm<'_>,
    child_fi: usize,
    oa: &crate::opcode::OpArrayRef,
    saved_nested: Zval,
    outcome: Option<crate::jit::MethodRunOutcome>,
) -> Zval {
    match outcome {
        Some(crate::jit::MethodRunOutcome::Returned(FramedReturn {
            value, untouched, ..
        })) => {
            let used = (oa.num_slots - untouched) as usize;
            vm.retire_compiled_frame(child_fi, used);
            if vm.safepoint.get() & crate::safepoint::DTORS != 0 {
                vm.run_dtors_safe();
            }
            // Only reentrant execution can leave an interpreter result
            // here. Restore the caller first, then retire any live owner.
            if vm.nested_ret.is_undef() {
                std::mem::forget(std::mem::replace(&mut vm.nested_ret, saved_nested));
            } else {
                restore_nested_result(vm, saved_nested);
            }
            return value;
        }
        Some(crate::jit::MethodRunOutcome::FrameDone) => {}
        // Match the exits separately so the native path never has to
        // repack a FramedReturn into another optional outcome for resumption.
        Some(crate::jit::MethodRunOutcome::ResumeAt(ip)) => {
            resume_direct_frame(vm, child_fi, Some(ip))
        }
        None => resume_direct_frame(vm, child_fi, None),
    }
    // A return through the VM delivers its value in nested_ret instead.
    std::mem::replace(&mut vm.nested_ret, saved_nested)
}

#[cold]
fn restore_nested_result(vm: &mut Vm<'_>, saved: Zval) {
    drop(std::mem::replace(&mut vm.nested_ret, saved));
}

#[inline(never)]
fn resume_direct_frame(vm: &mut Vm<'_>, child_fi: usize, ip: Option<usize>) {
    if let Some(ip) = ip
        && let Some(child) = vm.frames.get_mut(child_fi)
    {
        child.ip = ip as u32;
    }
    vm.execute(child_fi);
}

/// Both entry paths must finish at the original caller. The caller owns
/// output storage for the entire synchronous call. It need not be
/// initialized on paths that only read it after METHOD_EXIT_RETURN.
#[inline(always)]
unsafe fn finish_direct_call(vm: &Vm<'_>, fi: usize, out: *mut Zval, value: Zval) -> usize {
    // These are all local fields. Combine the stop flags before branching
    // so every successful return has a single publication point.
    let stopped = abi::return_interrupted(vm) | (vm.frames.len() != fi + 1);
    if stopped {
        return discard_direct_result(value);
    }
    unsafe { out.write(value) };
    METHOD_EXIT_RETURN
}

/// An unwound caller has no destination. Release the unpublished value
/// with its normal destructor, outside each fixed-arity return path.
#[cold]
fn discard_direct_result(value: Zval) -> usize {
    drop(value);
    METHOD_EXIT_FRAME_DONE
}

/// The stub borrows the outgoing argument area and saves its own return
/// address. Both backends align the stack and reserve 32 bytes on entry.
/// No Rust activation spans the indirect branch to the child.
pub(super) fn emit_native_stub(a: &mut Assembler, vm: &super::Vm<'_>, frameless: bool) {
    const {
        assert!(OFF_ARGV + size_of::<NativeFrame>() as u32 <= super::OFF_CV_OBJ);
    }
    let packet = |a: &mut Assembler| {
        a.add_imm(ARG2, SP, TARGET as u16);
        a.add_imm(ARG3, SP, FRAME as u16);
        if frameless {
            a.add_imm(ARG4, SP, (BASE + OFF_FL_LINK) as u16);
        } else {
            a.mov_imm64(ARG4, 0);
        }
    };
    let done = a.label();
    let enter_slow = a.label();
    let leave_slow = a.label();
    a.enter_stub(MJ_SLOTS);
    a.ldr(MJ_SLOTS, SP, BASE + super::OFF_FRAME_PLAN);
    a.cbz(MJ_SLOTS, enter_slow);
    let abi = ZvalAbi::get();
    if !frameless
        && !crate::builtins::pcntl::asynchronous_interrupts_enabled()
        && abi.fast_rc_at_zero
        && abi.zobj_fast_layout
        && let Some(layout) = &abi.frame
    {
        let replay = a.label();
        emit_push(a, vm, abi, layout, replay);
        emit_pop(a, vm, abi, layout, leave_slow, done);
        a.bind(replay);
    }
    expand_plan(a);
    a.bind(enter_slow);
    a.mov(ARG0, MJ_VM);
    if frameless {
        a.mov_imm64(ARG1, 0);
    } else if let Some(fi) = super::MJ_FI {
        a.mov(ARG1, fi);
    } else {
        a.ldr(ARG1, SP, BASE + OFF_FI_OR_DEPTH);
    }
    packet(a);
    let enter = if frameless {
        jit_enter_frame::<true> as *const () as usize
    } else {
        jit_enter_frame::<false> as *const () as usize
    };
    a.call_abs(CALL_TMP, enter);
    // Zero and the two negative exit sentinels are already complete.
    a.add_imm(MJ_SCR3, RET0, 2);
    a.cmp_imm(MJ_SCR3, 2);
    a.b_cond(Cond::Ls, done);
    a.mov(CALL_TMP, RET0);
    a.mov(ARG0, MJ_VM);
    a.ldr(ARG1, SP, FRAME + offset_of!(NativeFrame, index_ip) as u32);
    a.ldr(ARG2, SP, FRAME + offset_of!(NativeFrame, slots) as u32);
    a.ldr(ARG3, SP, FRAME + offset_of!(NativeFrame, receiver) as u32);
    a.mov(ARG4, MJ_TIMEOUT);
    a.add_imm(
        ARG5,
        SP,
        (FRAME + offset_of!(NativeFrame, result) as u32) as u16,
    );
    a.blr(CALL_TMP);
    a.mov(MJ_TIMEOUT, RET1);
    a.mov(ARG1, RET0);
    a.bind(leave_slow);
    a.mov(ARG0, MJ_VM);
    packet(a);
    let leave = if frameless {
        jit_leave_frame::<true> as *const () as usize
    } else {
        jit_leave_frame::<false> as *const () as usize
    };
    a.call_abs(CALL_TMP, leave);
    a.bind(done);
    a.leave_stub(MJ_SLOTS);
}

fn pending_init(op: &Op) -> bool {
    match op.code {
        Opcode::InitMethodCall => op.jmp == 0 && op.ext & !METHOD_NAME_LOWERCASE != 0,
        Opcode::InitFcallByName | Opcode::InitNsFcallByName => op.jmp == 0 && op.ext == 0,
        Opcode::InitStaticMethodCall => {
            op.jmp != 0
                && matches!(op.op1, Operand::Const(_))
                && op.class_call_span() == 0
                && op.ext & crate::opcode::PARENT_HOOK == 0
        }
        _ => false,
    }
}

/// A call with an argument expression cannot be virtualized as a whole.
/// Keep its pending target in the VM, but lower each contiguous group
/// of positional sends as one operation with a single by-value guard.
pub(super) fn positional_run(ops: &[Op], ip: usize, targets: &[bool]) -> Option<(usize, usize)> {
    use crate::compile::expr::{SEND_ARGS, SEND_FROM_CALL, SEND_VAL_EX};
    let init = pending_init(&ops[ip]);
    if !init
        && !matches!(
            ops[ip].code,
            Opcode::SendVal | Opcode::SendVar | Opcode::SendVarEx
        )
    {
        return None;
    }
    let start = ip + usize::from(init);
    let first = ops.get(start)?.ext & SEND_ARGS;
    if first == 0 || (init && first != 1) {
        return None;
    }
    let mut end = start;
    while let Some(send) = ops.get(end)
        && end - start < crate::opcode::MAX_ADJACENT_ARGS as usize
        && (end == ip || !targets[end])
        && matches!(
            send.code,
            Opcode::SendVal | Opcode::SendVar | Opcode::SendVarEx
        )
        && send.op2.is_unused()
        && send.ext & !(SEND_ARGS | SEND_FROM_CALL | SEND_VAL_EX) == 0
        && send.ext & SEND_ARGS == first + (end - start) as u32
        && is_readable_op(send.op1)
    {
        end += 1;
    }
    if end - ip < 2 {
        return None;
    }
    let invoke = ops
        .get(end)
        .is_some_and(|op| op.code == Opcode::DoFcall && !targets[end]);
    Some((start, end + usize::from(invoke)))
}

/// A final by-value offset argument can finish a pending call without
/// dispatching PATH_BEGIN. A failed probe keeps the path and key intact.
extern "C" fn send_offset<const SPAN: usize>(
    vm: &mut super::Vm<'_>,
    fi: usize,
    ip: usize,
) -> crate::jit::abi::SlowOpResult {
    use crate::jit::abi::SlowOpResult;
    let send = ip + SPAN;
    if !vm.timer.armed()
        && !vm.main_finished
        && vm.const_expr_loc.is_none()
        && vm.frames.len() == fi + 1
        && !vm.jit_has_pending_events()
        && !crate::builtins::pcntl::asynchronous_interrupts_enabled()
        && let Some(oa) = vm.frames[fi].oa().cloned()
        && vm.try_send_dimension(fi, &oa.ops, ip, send)
    {
        #[cfg(test)]
        OFFSET_SENDS.set(OFFSET_SENDS.get() + 1);
        // Growing the argument buffer can request an event at SEND.
        if vm.jit_has_pending_events() {
            let (next_ip, status) = vm.exec_single_op_for_jit(fi, send, |_, _, _| true);
            return SlowOpResult { next_ip, status };
        }
        return SlowOpResult {
            next_ip: send + 2,
            status: jit_do_fcall_framed(vm, fi, send + 1, &oa.ops[send + 1]),
        };
    }
    // SAFETY: the original path is still at its first opcode.
    unsafe { crate::jit::abi::jit_frame_op::<{ crate::jit::abi::SLOW_OP }>(vm, fi, ip) }
}

#[cfg(test)]
thread_local! {
    static OFFSET_SENDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

pub(super) fn framed_handler(ops: &[Op], ip: usize) -> Option<(usize, usize)> {
    use crate::jit::abi;
    let op = ops.get(ip)?;
    // Preserve the VM's fused sends and adjacent call spans. A named
    // static cache entry needs no late-bound or lexical scope lookup.
    if pending_init(op)
        && ops.get(ip + 1).is_some_and(|next| {
            !matches!(
                next.code,
                Opcode::SendVal
                    | Opcode::SendVar
                    | Opcode::SendVarEx
                    | Opcode::PathBegin
                    | Opcode::DoFcall
            )
        })
    {
        return Some((
            abi::jit_frame_op::<{ abi::PENDING_INIT }> as *const () as usize,
            ip + 1,
        ));
    }
    let handler = match op.code {
        Opcode::PathBegin
            if let Some(send) = super::Vm::dimension_send_end(ops, ip)
                && ops
                    .get(send + 1)
                    .is_some_and(|op| op.code == Opcode::DoFcall) =>
        {
            let helper = if send == ip + 2 {
                send_offset::<2> as *const ()
            } else {
                send_offset::<3> as *const ()
            };
            return Some((helper as usize, send + 2));
        }
        Opcode::PathBegin
            if matches!(
                (op.ext, op.op1),
                (path_base::THIS, Operand::Unused) | (path_base::VAR, Operand::Cv(_))
            ) && let Some(prop) = ops.get(ip + 1)
                && prop.code == Opcode::PathObj
                && matches!(prop.op2, Operand::Const(_))
                && let Some(dim) = ops.get(ip + 2)
                && dim.op1 == Operand::Path
                && matches!(
                    dim.code,
                    Opcode::AssignDim | Opcode::AssignDimOp | Opcode::UnsetDim
                ) =>
        {
            let helper = if dim.code != Opcode::AssignDimOp
                && matches!(dim.op2, Operand::Cv(_) | Operand::Tmp(_))
            {
                super::dim_write::property_dimension as *const ()
            } else {
                abi::jit_frame_op::<{ Opcode::PathBegin as u16 }> as *const ()
            };
            return Some((helper as usize, ip + 3));
        }
        Opcode::FeResetR => {
            // A nonempty native cursor can commit its first fetch in the
            // reset bridge. Empty and callback-backed cursors return their
            // actual IP through the checked dispatch below.
            let first = ops.get(ip + 1).is_some_and(|fetch| {
                fetch.code == Opcode::FeFetchR
                    && fetch.op1 == op.result
                    && abi::FirstFetch::new(fetch).is_some()
            });
            return Some((
                abi::jit_frame_op::<{ Opcode::FeResetR as u16 }> as *const () as usize,
                ip + 1 + usize::from(first),
            ));
        }
        // Keep the VM's fused fetch/echo path when available.
        Opcode::FeFetchR
            if !ops
                .get(ip + 1)
                .is_some_and(|next| next.code == Opcode::Echo) =>
        {
            abi::jit_frame_op::<{ Opcode::FeFetchR as u16 }> as *const ()
        }
        Opcode::RecvInit | Opcode::RecvVariadic => {
            abi::jit_frame_op::<{ Opcode::RecvInit as u16 }> as *const ()
        }
        Opcode::SendUnpack => abi::jit_frame_op::<{ Opcode::SendUnpack as u16 }> as *const (),
        Opcode::AssignOp if op.ext == Opcode::Concat as u32 => {
            abi::jit_frame_op::<{ Opcode::AssignOp as u16 }> as *const ()
        }
        Opcode::InitMethodCall if op.jmp == 0 => {
            abi::jit_frame_op::<{ Opcode::InitMethodCall as u16 }> as *const ()
        }
        Opcode::InitStaticMethodCall if op.class_call_span() == 0 => {
            abi::jit_frame_op::<{ Opcode::InitStaticMethodCall as u16 }> as *const ()
        }
        Opcode::InitStaticMethodCall => {
            return Some((
                abi::jit_frame_op::<{ Opcode::InitStaticMethodCall as u16 }> as *const () as usize,
                ip + op.class_call_span() as usize + 1,
            ));
        }
        Opcode::AssignObj | Opcode::AssignObjOp => {
            abi::jit_frame_op::<{ Opcode::AssignObj as u16 }> as *const ()
        }
        Opcode::New => {
            // A direct constructor consumes its SENDs and DO_FCALL.
            return Some((
                abi::jit_frame_op::<{ Opcode::New as u16 }> as *const () as usize,
                ip + op.class_call_span() as usize + 1,
            ));
        }
        Opcode::InitMethodCall if op.ext != 0 => {
            return Some((
                abi::jit_frame_op::<{ Opcode::InitMethodCall as u16 }> as *const () as usize,
                ip + op.jmp as usize + 1,
            ));
        }
        Opcode::InitFcallByName | Opcode::InitNsFcallByName if op.jmp != 0 => {
            return Some((
                abi::jit_frame_op::<{ Opcode::InitFcallByName as u16 }> as *const () as usize,
                ip + op.jmp as usize + 1,
            ));
        }
        // Other flags can select a fused path argument in try_jit_dispatch.
        Opcode::InitFcallByName | Opcode::InitNsFcallByName if op.ext == 0 => {
            abi::jit_frame_op::<{ Opcode::InitFcallByName as u16 }> as *const ()
        }
        _ => return None,
    };
    Some((handler as usize, ip + 1))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn emit_framed_handler(
    a: &mut Assembler,
    handler: usize,
    ip: usize,
    expected_next: usize,
    op_labels: &[Label],
    lbl_dispatch_ip: Label,
    lbl_exit_interp: Label,
    lbl_exit_frame_done: Label,
) {
    a.mov(ARG0, MJ_VM);
    load_fi_or_depth(a, ARG1);
    a.mov_imm64(ARG2, ip as u64);
    a.call_abs(CALL_TMP, handler);
    emit_framed_result(
        a,
        expected_next,
        op_labels,
        lbl_dispatch_ip,
        lbl_exit_interp,
        lbl_exit_frame_done,
    );
}

pub(super) fn emit_framed_result(
    a: &mut Assembler,
    expected_next: usize,
    op_labels: &[Label],
    lbl_dispatch_ip: Label,
    lbl_exit_interp: Label,
    lbl_exit_frame_done: Label,
) {
    let lbl_ok = a.label();
    a.cbz(RET1, lbl_ok);
    a.cmp_imm(RET1, 2);
    a.b_cond(Cond::Eq, lbl_exit_frame_done);
    a.b(lbl_exit_interp);
    a.bind(lbl_ok);
    if expected_next < op_labels.len() {
        if expected_next < 4096 {
            a.cmp_imm(RET0, expected_next as u16);
        } else {
            a.mov_imm64(MJ_SCR3, expected_next as u64);
            a.cmp(RET0, MJ_SCR3);
        }
        a.b_cond(Cond::Eq, op_labels[expected_next]);
    }
    a.b(lbl_dispatch_ip);
}

#[allow(clippy::too_many_arguments)]
pub(super) fn emit_op_slow(
    a: &mut Assembler,
    mode: EmitMode,
    ip: usize,
    expected_next: usize,
    op_labels: &[Label],
    lbl_dispatch_ip: Label,
    lbl_exit_interp: Label,
    lbl_exit_frame_done: Label,
) {
    #[cfg(feature = "jit-profile")]
    a.region("slow", Some(ip));
    match mode {
        EmitMode::Framed => emit_framed_handler(
            a,
            crate::jit::abi::jit_frame_op::<{ crate::jit::abi::SLOW_OP }> as *const () as usize,
            ip,
            expected_next,
            op_labels,
            lbl_dispatch_ip,
            lbl_exit_interp,
            lbl_exit_frame_done,
        ),
        EmitMode::Frameless { .. } => {
            a.mov_imm64(ARG2, ip as u64);
            a.b(lbl_dispatch_ip);
        }
    }
}

impl ScalarOps<'_> {
    pub(super) fn send_or_call(
        &self,
        a: &mut Assembler,
        slow_sites: &mut Vec<SlowSite>,
        ip: usize,
    ) -> Option<usize> {
        let ops = &self.oa.ops;
        let op = &ops[ip];
        let mode = self.mode;
        let lbl_dispatch_ip = self.dispatch;
        let lbl_exit_interp = self.exit_interp;
        let lbl_exit_frame_done = self.exit_frame_done;
        match op.code {
            // Keep consecutive sends and DO_FCALL together in the call-tail
            // bridge. The first send still needs to reserve argument storage.
            Opcode::SendVal
                if !mode.is_frameless()
                    && op.op2.is_unused()
                    && op.ext & crate::compile::expr::SEND_ARGS > 1
                    && matches!(op.op1, Operand::Tmp(_))
                    && ops.get(ip + 1).is_some_and(|next| {
                        !matches!(
                            next.code,
                            Opcode::SendVal
                                | Opcode::SendVar
                                | Opcode::SendVarEx
                                | Opcode::PathBegin
                                | Opcode::DoFcall
                        )
                    }) =>
            {
                emit_framed_handler(
                    a,
                    crate::jit::abi::jit_frame_op::<{ Opcode::SendVal as u16 }> as *const ()
                        as usize,
                    ip,
                    ip + 1,
                    self.labels,
                    lbl_dispatch_ip,
                    lbl_exit_interp,
                    lbl_exit_frame_done,
                );
            }

            Opcode::DoFcall if !mode.is_frameless() => {
                a.mov(ARG0, MJ_VM);
                load_fi_or_depth(a, ARG1);
                a.mov_imm64(ARG2, 0);
                a.mov_imm64(ARG3, 0);
                a.mov_imm64(ARG4, ip as u64);
                a.mov_imm64(ARG5, std::ptr::from_ref(op) as u64);
                a.call_abs(
                    CALL_TMP,
                    crate::jit::abi::jit_send_or_call::<false, true> as *const () as usize,
                );
                emit_framed_result(
                    a,
                    ip + 1,
                    self.labels,
                    lbl_dispatch_ip,
                    lbl_exit_interp,
                    lbl_exit_frame_done,
                );
            }

            Opcode::SendVal | Opcode::SendVar | Opcode::SendVarEx
                if !mode.is_frameless()
                    && op.op2.is_unused()
                    && is_readable_op(op.op1)
                    && (op.ext & crate::compile::expr::SEND_ARGS) != 0 =>
            {
                let argno = (op.ext & crate::compile::expr::SEND_ARGS) as usize;
                let is_tmp = matches!(op.op1, Operand::Tmp(_));
                let is_send_var_ex_cv = op.code == Opcode::SendVarEx
                    && op.ext == argno as u32
                    && matches!(op.op1, Operand::Cv(_));
                let packed =
                    argno | (usize::from(is_tmp) << 24) | (usize::from(is_send_var_ex_cv) << 25);
                a.mov(ARG0, MJ_VM);
                load_fi_or_depth(a, ARG1);
                emit_operand_ptr(a, op.op1, ARG2);
                a.mov_imm64(ARG3, packed as u64);
                if let Some(call) = ops.get(ip + 1)
                    && call.code == Opcode::DoFcall
                    && !self.targets[ip + 1]
                {
                    a.mov_imm64(ARG4, ip as u64);
                    a.mov_imm64(ARG5, std::ptr::from_ref(call) as u64);
                    a.call_abs(
                        CALL_TMP,
                        crate::jit::abi::jit_send_or_call::<true, true> as *const () as usize,
                    );
                    emit_framed_result(
                        a,
                        ip + 2,
                        self.labels,
                        lbl_dispatch_ip,
                        lbl_exit_interp,
                        lbl_exit_frame_done,
                    );
                    bind_fused_interior(a, mode, slow_sites, self.labels, ip + 1..ip + 2);
                    return Some(ip + 2);
                } else {
                    a.mov_imm64(ARG4, ip as u64);
                    a.mov_imm64(ARG5, 0);
                    a.call_abs(
                        CALL_TMP,
                        crate::jit::abi::jit_send_or_call::<true, false> as *const () as usize,
                    );
                    emit_framed_result(
                        a,
                        ip + 1,
                        self.labels,
                        lbl_dispatch_ip,
                        lbl_exit_interp,
                        lbl_exit_frame_done,
                    );
                }
            }

            _ => return None,
        }
        Some(ip + 1)
    }
}

#[test]
fn pending_offset_sends_preserve_temporary_keys_and_reference_arguments() {
    let _request = crate::RequestGuard::begin();
    let mut vm = crate::Vm::new();
    vm.capture_output();
    let before = OFFSET_SENDS.get();
    assert_eq!(
        vm.run_direct(
            r#"
        class Packet {
            public $values = [4, 5];
            function run($fn, $i) {
                static $calls = 0; ++$calls;
                $a = [1, 2];
                return $fn($a[$i + 1]) . $fn($this->values[$i + 0]);
            }
        }
        function byValue($a) { return $a; }
        function byRef(&$a) { return ++$a; }
        $p = new Packet;
        for ($i=0; $i<160; ++$i) $v = $p->run('byValue', 0);
        echo $v, $p->run('byRef', 0), $p->values[0];
        set_error_handler(function () { echo 'missing'; });
        echo $p->run('byValue', 1);
    "#
        ),
        0
    );
    assert_eq!(vm.take_output(), b"24355missing5");
    assert!(
        OFFSET_SENDS.get() - before > 160,
        "{}",
        OFFSET_SENDS.get() - before
    );
}

#[cfg(test)]
mod native_tests {
    use super::{COMMITTED_RETURNS, ROOT_ATTEMPTS, SCALAR_RETURNS, VALUE_DROPS, ZObj, Zval};
    use crate::jit::abi::{FRAME_BRIDGES, NATIVE_FRAMES, NATIVE_ZERO_CABI_FRAMES};
    use crate::vm::{Call, Vm};

    // Isolate the framed ABI even for bodies also eligible for omission.
    fn publish_framed(vm: &Vm<'_>, func: &crate::func::FuncRef) {
        let oa = func.op_array().unwrap();
        let jit = oa.jit();
        assert!(jit.check_or_bind_scope(func.scope));
        jit.replace_frameless_state(crate::jit::FramelessState::Unsupported);
        let method = super::super::compile_method(vm, func, oa, func.scope, None, true).unwrap();
        jit.replace_method_state(crate::jit::MethodState::Compiled(method));
    }

    fn reset_counts() {
        FRAME_BRIDGES.set([0; 2]);
        NATIVE_ZERO_CABI_FRAMES.set(0);
        COMMITTED_RETURNS.set(0);
        SCALAR_RETURNS.set(0);
        VALUE_DROPS.set(0);
        ROOT_ATTEMPTS.set(0);
    }

    #[test]
    fn native_pop_drops_last_owners_and_clears_scalar_slots() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        assert_eq!(
            vm.run_direct(
                r#"
            function locals($n) {
                $text = "long dynamic string with suffix " . $n;
                $array = [$n, $n + 1];
                $object = new stdClass;
                return $n + 1;
            }
            function scalars() {
                $a = 10; $b = 20; $c = 30; $d = 40;
                return $a + $b + $c + $d;
            }
            function batch($n) { return locals($n) + scalars(); }
            batch(1);
        "#
            ),
            0
        );
        let locals = vm.find_function(b"locals").unwrap();
        let scalars = vm.find_function(b"scalars").unwrap();
        assert_eq!(scalars.op_array().unwrap().rc_slot_mask, 0);
        let batch = vm.find_function(b"batch").unwrap();
        for f in [&locals, &scalars, &batch] {
            publish_framed(&vm, f);
        }
        reset_counts();
        for n in 1..=8 {
            let result = vm.invoke_call(Call::new(batch.clone()), vec![Zval::Long(n)]);
            assert!(matches!(result, Some(Zval::Long(v)) if v == n + 101));
        }
        assert_eq!(FRAME_BRIDGES.get(), [0; 2]);
        assert_eq!(NATIVE_ZERO_CABI_FRAMES.get(), 16);
        assert_eq!(SCALAR_RETURNS.get(), 8);
        assert_eq!(VALUE_DROPS.get(), 24);
    }

    #[test]
    fn wide_frame_releases_owners_past_the_compact_mask() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        let mut code = String::from("function wide($n) {");
        for i in 0..130 {
            code.push_str(&format!("$v{i} = {i};"));
        }
        code.push_str(
            "$last = [$n]; return $v129 + $n; }
             function runWide($n) { return wide($n); }
             runWide(1);",
        );
        assert_eq!(vm.run_direct(&code), 0);
        let wide = vm.find_function(b"wide").unwrap();
        assert!(wide.op_array().unwrap().var_index(b"last").unwrap() > 128);
        let caller = vm.find_function(b"runwide").unwrap();
        publish_framed(&vm, &wide);
        publish_framed(&vm, &caller);
        reset_counts();
        let result = vm.invoke_call(Call::new(caller), vec![Zval::Long(2)]);
        assert!(matches!(result, Some(Zval::Long(131))));
        assert_eq!(FRAME_BRIDGES.get(), [0; 2]);
        assert_eq!(NATIVE_ZERO_CABI_FRAMES.get(), 1);
        assert_eq!(VALUE_DROPS.get(), 1);
    }

    #[test]
    fn unbuffered_receiver_retires_natively_until_the_root_buffer_is_full() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        assert_eq!(
            vm.run_direct(
                r#"
            class Reader { function read($n) { return $n + 1; } }
            function via($obj) { return $obj->read(41); }
            via(new Reader);
        "#
            ),
            0
        );
        let ce = vm.find_class(b"Reader").unwrap();
        let via = vm.find_function(b"via").unwrap();
        publish_framed(&vm, &ce.methods[b"read".as_slice()]);
        publish_framed(&vm, &via);
        let run = |vm: &mut Vm<'_>| {
            reset_counts();
            let obj = ZObj::from_defaults(&ce);
            assert_eq!(obj.gc_idx.get(), 0);
            let result = vm.invoke_call(Call::new(via.clone()), vec![Zval::Obj(obj)]);
            assert!(matches!(result, Some(Zval::Long(42))));
            assert_eq!(ROOT_ATTEMPTS.get(), 1);
        };
        run(&mut vm);
        assert_eq!(FRAME_BRIDGES.get(), [0; 2]);
        assert_eq!(NATIVE_ZERO_CABI_FRAMES.get(), 1);

        let (runs, _, threshold, roots) = crate::vm::gc::status();
        let mut held = Vec::new();
        for _ in roots..threshold - 1 {
            let obj = ZObj::from_defaults(&ce);
            obj.note_possible_root();
            held.push(obj);
        }
        assert_eq!(crate::vm::gc::status().3, threshold - 1);
        run(&mut vm);
        assert_eq!(FRAME_BRIDGES.get(), [0, 1]);
        assert_eq!(NATIVE_ZERO_CABI_FRAMES.get(), 0);
        vm.gc_safepoint();
        assert!(crate::vm::gc::status().0 > runs);
    }

    #[test]
    fn committed_method_and_constructor_keep_their_outer_plans() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        vm.capture_output();
        assert!(vm.repl_start());
        vm.repl_eval(
            br#"
            class Source {
                function read($n) { return $n + 1; }
                function combine($n) { return $n * 2; }
                function run($b, $n) {
                    $x = $this->combine($b->read(10));
                    try { $y = new Packet($b->read($n)); }
                    catch (Exception $e) { echo $e->getMessage(); return -1; }
                    return $x + $y->value;
                }
            }
            class Packet {
                public $value;
                function __construct($n) {
                    $this->value = $n;
                    if ($n === 0) throw new Exception('failed');
                    if ($n > 21) return 99;
                }
                function __destruct() { echo $this->value, ':'; }
            }
            $s = new Source;
            $s->run($s, 20);
        "#,
        );
        let source = vm.find_class(b"Source").unwrap();
        let packet = vm.find_class(b"Packet").unwrap();
        publish_framed(&vm, packet.magic.ctor.as_ref().unwrap());
        for name in [b"read".as_slice(), b"combine", b"run"] {
            publish_framed(&vm, &source.methods[name]);
        }
        let run = |vm: &mut Vm<'_>, n| {
            let mut call = Call::new(source.methods[b"run".as_slice()].clone());
            call.this = Some(ZObj::from_defaults(&source));
            call.called_scope = Some(source.id);
            reset_counts();
            let arg = Zval::Obj(ZObj::from_defaults(&source));
            vm.invoke_call(call, vec![arg, Zval::Long(n)])
        };
        assert!(matches!(run(&mut vm, 20), Some(Zval::Long(43))));
        assert_eq!(FRAME_BRIDGES.get(), [0; 2]);
        assert_eq!(COMMITTED_RETURNS.get(), 2);
        assert_eq!(NATIVE_ZERO_CABI_FRAMES.get(), 4);
        // An explicit non-null constructor return goes through the VM.
        // It must never replace the object already published by NEW.
        assert!(matches!(run(&mut vm, 21), Some(Zval::Long(44))));
        assert_eq!(FRAME_BRIDGES.get(), [0, 1]);
        assert_eq!(COMMITTED_RETURNS.get(), 1);

        // The native push guard declines a registered error handler.
        // Every bridge must still return a method entry for the stub to
        // call and leave, including both already-committed outer calls.
        vm.error_handlers.push((Zval::Null, 0));
        assert!(matches!(run(&mut vm, 20), Some(Zval::Long(43))));
        vm.error_handlers.pop();
        assert_eq!(FRAME_BRIDGES.get(), [4, 4]);
        assert_eq!(NATIVE_ZERO_CABI_FRAMES.get(), 0);

        // The failed NEW must suppress its destructor. Each of the four
        // completed objects, including the warmup, is destroyed once.
        assert!(matches!(run(&mut vm, -1), Some(Zval::Long(-1))));
        assert_eq!(vm.take_output(), b"21:21:22:21:failed");
    }

    #[test]
    fn queued_destructor_hands_off_the_remaining_slots_in_order() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        vm.capture_output();
        assert!(vm.repl_start());
        vm.repl_eval(
            br#"
            class First {
                function __destruct() {
                    echo 'a:', debug_backtrace(DEBUG_BACKTRACE_IGNORE_ARGS)[1]['function'], ':';
                }
            }
            class Second {
                function __destruct() { echo 'b'; throw new Exception('!'); }
            }
            function owners($n) {
                $s = "long dynamic string with suffix " . $n;
                $a = new First;
                $b = [new Second];
                return $n;
            }
            function outer($n) {
                try { return owners($n); }
                catch (Exception $e) { echo $e->getMessage(); return 42; }
            }
            outer(1);
        "#,
        );
        assert_eq!(vm.take_output(), b"a:outer:b!");
        vm.capture_output();
        let owners = vm.find_function(b"owners").unwrap();
        let outer = vm.find_function(b"outer").unwrap();
        publish_framed(&vm, &owners);
        publish_framed(&vm, &outer);
        reset_counts();
        let result = vm.invoke_call(Call::new(outer), vec![Zval::Long(17)]);
        assert_eq!(vm.take_output(), b"a:outer:b!");
        assert!(matches!(result, Some(Zval::Long(42))));
        assert_eq!(FRAME_BRIDGES.get(), [0, 1]);
        assert_eq!(VALUE_DROPS.get(), 2);
        assert_eq!(NATIVE_ZERO_CABI_FRAMES.get(), 0);
    }

    #[test]
    fn frame_guards_follow_live_request_state() {
        use super::{Assembler, RET0, Zval, ZvalAbi, guard_events};
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        let layout = ZvalAbi::get().frame.as_ref().unwrap();
        let _ = crate::jit::arch::timer_guard(&vm);
        let mut a = Assembler::new();
        let miss = a.label();
        guard_events(&mut a, &vm, layout, miss);
        a.mov_imm64(RET0, 1);
        a.ret();
        a.bind(miss);
        a.mov_imm64(RET0, 0);
        a.ret();
        let (entry, _) = super::super::emit_code(a.finish().unwrap()).unwrap();
        // SAFETY: the probe reads only the live request using caller-saved
        // registers. Its code and the VM outlive all invocations.
        let run: extern "C" fn() -> usize = unsafe { std::mem::transmute(entry) };
        assert_eq!(run(), 1);
        vm.timer.set_timeout(60);
        assert!(vm.timer.armed());
        assert_eq!(run(), 0);
        vm.timer.set_timeout(0);
        let _ = crate::jit::arch::timer_guard(&vm);
        assert_eq!(run(), 1);
        vm.error_handlers.push((Zval::Null, 0));
        assert_eq!(run(), 0);
        vm.error_handlers.clear();
        vm.jit_materialization_depth = 1;
        assert_eq!(run(), 0);
        vm.jit_materialization_depth = 0;
        vm.sandbox = Some(Default::default());
        assert_eq!(run(), 0);
        vm.sandbox = None;
        vm.safepoint.set(crate::safepoint::DTORS);
        assert_eq!(run(), 0);
        vm.safepoint.set(0);
        assert_eq!(run(), 1);
    }

    #[test]
    fn short_calls_preserve_defaults_moves_and_extra_arguments() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        vm.capture_output();
        assert_eq!(
            vm.run_direct(
                r#"
            function add($x=1,$y=2) {
                if ($x<0) return debug_backtrace();
                if (func_num_args()>2) return func_get_arg(2);
                return $x+$y;
            }
            function shortBatch($extra) {
                if ($extra) return add(1,2,37);
                $sum=0;
                for ($i=0;$i<128;++$i) {
                    $sum+=add();
                    $sum+=add($i+1,3);
                }
                return $sum;
            }
            add(-1);
            for ($i=0;$i<120;++$i) add(1,2);
            for ($i=0;$i<6;++$i) { shortBatch(false); shortBatch(true); }
        "#
            ),
            0
        );
        let func = vm.find_function(b"shortbatch").unwrap();
        let mut run =
            |extra| vm.invoke_call(crate::vm::Call::new(func.clone()), vec![Zval::Bool(extra)]);
        run(false);
        NATIVE_ZERO_CABI_FRAMES.set(0);
        FRAME_BRIDGES.set([0; 2]);
        assert!(matches!(run(false), Some(Zval::Long(9024))));
        assert_eq!(NATIVE_ZERO_CABI_FRAMES.get(), 256);
        assert_eq!(FRAME_BRIDGES.get(), [0; 2]);
        assert!(matches!(run(true), Some(Zval::Long(37))));
        assert_eq!(NATIVE_ZERO_CABI_FRAMES.get(), 256);
    }

    #[test]
    fn inherited_scope_trace_and_throwing_child_keep_parent_locals() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        vm.capture_output();
        NATIVE_FRAMES.set([0; 2]);
        let status = vm.run_direct(
            r#"
            class Token { function __destruct() { echo "drop:"; } }
            class Base {
                function inspect($n) {
                    static $v = 9;
                    if ($n > 0) return $v;
                    $local = new Token;
                    $trace = debug_backtrace();
                    echo static::class, ":", $trace[1]["function"], ":", $trace[1]["args"][1], ":";
                    throw new Exception("caught");
                }
            }
            class Derived extends Base {}
            function viaFast($o, $n) {
                try { return $o->inspect($n); }
                catch (Exception $e) { return $e->getMessage(); }
            }
            function viaFrame($o, $n, &$calls) {
                ++$calls;
                try { return $o->inspect($n); }
                catch (Exception $e) { return $e->getMessage(); }
            }
            $o = new Derived;
            $calls = 0;
            for ($i=0; $i<120; ++$i) $o->inspect(1);
            for ($i=0; $i<180; ++$i) {
                viaFast($o, 1);
                viaFrame($o, 1, $calls);
            }
            echo viaFast($o, -2), ":", viaFrame($o, -3, $calls), ":", $calls;
        "#,
        );
        assert_eq!(
            String::from_utf8_lossy(&vm.take_output()),
            "Derived:viaFast:-2:drop:caught:Derived:viaFrame:-3:drop:caught:181"
        );
        assert_eq!(status, 0);
        let counts = NATIVE_FRAMES.get();
        assert!(counts.iter().all(|&n| n > 100), "{counts:?}");
    }

    #[test]
    fn recursive_direct_function_keeps_depth_across_vm_reentry() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        vm.capture_output();
        NATIVE_FRAMES.set([0; 2]);
        let status = vm.run_direct(
            r#"
            function descend($n) {
                static $v = 0;
                if ($n == 0) return count(debug_backtrace(DEBUG_BACKTRACE_IGNORE_ARGS));
                return descend($n - 1);
            }
            for ($i=0; $i<120; ++$i) descend(1);
            echo descend(70), ":", descend(3);
        "#,
        );
        assert_eq!(status, 0);
        assert_eq!(vm.take_output(), b"71:4");
        assert!(NATIVE_FRAMES.get()[0] > 50);
    }

    #[test]
    fn expired_timer_replays_before_moving_a_temporary() {
        use crate::jit::abi::{FramedCallTarget, jit_enter_frame};
        use crate::zval::Zval;
        use std::mem::MaybeUninit;
        use std::time::{Duration, Instant};

        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        assert_eq!(
            vm.run_direct(
                "function target($v) { static $n = 0; return $v; }
            for ($i=0; $i<120; ++$i) target($i);"
            ),
            0
        );
        let func = vm.find_function(b"target").unwrap();
        let oa = func.op_array().unwrap();
        assert_ne!(oa.jit().method_entry.get(), 0);
        let fi = vm.frames.len();
        vm.frames
            .push(crate::vm::Frame::new(func.clone(), Some(oa.clone())));
        let mut tmp = Zval::str("still live");
        let mut out = Zval::Long(-1);
        let mut packet = FramedCallTarget {
            func: &func,
            oa,
            this_obj: std::ptr::null(),
            call_line: 1,
            out_ret: &mut out,
            argc_and_resume: (1 << 40) | (1 << 32) | 5,
            argv: [MaybeUninit::uninit(); 8],
        };
        packet.argv[0].write(&raw mut tmp);
        let mut scratch = MaybeUninit::uninit();
        vm.timer.set_hard(0);
        vm.timer.set_timeout(1);
        let deadline = Instant::now() + Duration::from_secs(5);
        while !vm.timer.expired() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(vm.timer.expired());
        let status =
            unsafe { jit_enter_frame::<false>(&mut vm, fi, &packet, scratch.as_mut_ptr(), None) };
        vm.timer.set_timeout(0);
        assert_eq!(status, 0);
        assert_eq!(vm.frames.len(), fi + 1);
        assert_eq!(vm.frames[fi].ip, 0);
        assert!(matches!(tmp, Zval::Str(s) if s.as_bytes() == b"still live"));
        assert!(matches!(out, Zval::Long(-1)));
    }

    #[test]
    fn timer_armed_by_child_resumes_once_and_preserves_result() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        vm.capture_output();
        NATIVE_FRAMES.set([0; 2]);
        let status = vm.run_direct(
            r#"
            function arm($enable) {
                static $seq = 0;
                if ($enable) set_time_limit(60);
                return ++$seq;
            }
            function outer($enable) { return arm($enable) + 1; }
            for ($i=0; $i<120; ++$i) arm(false);
            for ($i=0; $i<180; ++$i) outer(false);
            echo outer(true), ":", outer(false), ":";
            set_time_limit(0);
            echo outer(false);
        "#,
        );
        assert_eq!(status, 0);
        assert_eq!(vm.take_output(), b"302:303:304");
        assert!(NATIVE_FRAMES.get()[1] > 100, "{:?}", NATIVE_FRAMES.get());
    }
}
