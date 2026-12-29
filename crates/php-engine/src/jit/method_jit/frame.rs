//! Native activation layout and access to saved frame state.

use super::{
    Assembler, ClassId, Cond, EmitMode, Label, MJ_FI, MJ_LITS, MJ_OUT_RET, MJ_SAVE_BYTES, MJ_SCR0,
    MJ_SCR3, MJ_SLOTS, MJ_STACK_HDR, MJ_THIS, Reg, SP, ZvalAbi,
};

// Stack layout above saved callee-saved registers.
pub(super) const OFF_FI_OR_DEPTH: u32 = MJ_SAVE_BYTES; // Framed: fi; Frameless: packed call info
pub(super) const OFF_OUT_RET: u32 = MJ_SAVE_BYTES + 8;
pub(super) const OFF_LITS: u32 = MJ_SAVE_BYTES + 16;
pub(super) const OFF_SCRATCH_ZVAL: u32 = MJ_SAVE_BYTES + 24; // 16 bytes
pub(super) const OFF_ARGV: u32 = MJ_SAVE_BYTES + 40; // 5 * 8 = 40 bytes
// Before reserving child slots, a builtin or property initializer can
// use these eight words for argument pointers. The resolved target has
// already been copied out, and no property lookup spans a call.
pub(super) const OFF_ARG_PTRS: u32 = MJ_SAVE_BYTES + 80;
pub(super) const OFF_CALL_TARGET: u32 = OFF_ARG_PTRS; // Method or closure lookup result
pub(super) const OFF_CV_OBJ: u32 = MJ_SAVE_BYTES + 112;
pub(super) const OFF_CV_PROPS: u32 = MJ_SAVE_BYTES + 120;
pub(super) const OFF_SAVED_SP: u32 = MJ_SAVE_BYTES + 128;
pub(super) const OFF_CALLEE_SLOTS: u32 = MJ_SAVE_BYTES + 136;
pub(super) const OFF_CALLEE_THIS: u32 = MJ_SAVE_BYTES + 144;
pub(super) const OFF_CALLEE_ENTRY: u32 = MJ_SAVE_BYTES + 152;
// Builtins borrow at most five pointers. The child's stack reservation
// starts only after argument evaluation, so its two words are free here.
pub(super) const OFF_INT_ARG: u32 = OFF_SAVED_SP;
const _: () = assert!(OFF_ARG_PTRS + 5 * 8 <= OFF_INT_ARG && OFF_INT_ARG + 16 <= OFF_CALLEE_THIS);
pub(super) const OFF_STACK_HDR: u32 = MJ_SAVE_BYTES + 160;
pub(super) const OFF_PREV_CLOSURE: u32 = MJ_SAVE_BYTES + 168;
const _: () = assert!(OFF_ARG_PTRS + 8 * 8 <= OFF_CALLEE_THIS);
pub(super) const MAX_INLINE_FE_ITERS: usize = 4;
pub(super) const FE_ITER_STRIDE: u32 = 32;
pub(super) const OFF_FE_ITERS: u32 = MJ_SAVE_BYTES + 176; // 4 * 32 = 128 bytes
pub(super) const OFF_FRAME_PLAN: u32 =
    OFF_FE_ITERS + size_of::<crate::jit::abi::FramedCallTarget>() as u32;
pub(super) const OFF_CALLED_SCOPE: u32 = MJ_SAVE_BYTES + 304;
pub(super) const OFF_PARENT_MAT_PKT: u32 = MJ_SAVE_BYTES + 312; // 40 bytes (MaterializePacket for shadow link)
pub(super) const OFF_FL_LINK: u32 = MJ_SAVE_BYTES + 352; // 48 bytes (FramelessLink: 6 words)
pub(super) const FRAME_RAW_END: u32 = MJ_SAVE_BYTES + 400;
const _: () = {
    assert!(OFF_CALL_TARGET + size_of::<crate::jit::abi::ClosureCallTarget>() as u32 <= OFF_CV_OBJ);
    assert!(
        OFF_PARENT_MAT_PKT + size_of::<crate::jit::abi::MaterializePacket>() as u32 <= OFF_FL_LINK
    );
    assert!(OFF_FL_LINK + size_of::<crate::jit::abi::FramelessLink>() as u32 <= FRAME_RAW_END);
};

/// Load the late-bound class ID into MJ_SCR3 using the same precedence
/// as frame materialization. The declaring scope remains lexical.
pub(super) fn emit_called_class(
    a: &mut Assembler,
    abi: &ZvalAbi,
    mode: EmitMode,
    scope: Option<ClassId>,
    slow: Label,
) {
    if !mode.is_frameless() {
        a.ldr(MJ_SCR3, SP, OFF_CALLED_SCOPE);
        a.cbz(MJ_SCR3, slow);
        a.sub_imm(MJ_SCR3, MJ_SCR3, 1);
        return;
    }
    let no_receiver = a.label();
    let done = a.label();
    a.cbz(MJ_THIS, no_receiver);
    a.ldr(MJ_SCR3, MJ_THIS, abi.zobj_ce_off);
    a.ldr_w(MJ_SCR3, MJ_SCR3, abi.ce_rc_id_off);
    a.b(done);
    a.bind(no_receiver);
    load_fi_or_depth(a, MJ_SCR3);
    a.lsr_imm(MJ_SCR3, MJ_SCR3, 48);
    a.mov_imm64(MJ_SCR0, (crate::jit::abi::INHERITED_STATIC >> 48) as u64);
    a.tst_w(MJ_SCR3, MJ_SCR0);
    let inherited = a.label();
    a.b_cond(Cond::Ne, inherited);
    if let Some(id) = scope {
        a.mov_imm64(MJ_SCR3, id as u64);
        a.b(done);
    } else {
        a.b(slow);
    }
    a.bind(inherited);
    a.and_mask(
        MJ_SCR3,
        MJ_SCR3,
        crate::jit::abi::CALL_CONTEXT_MASK as u64,
        MJ_SCR0,
    );
    a.bind(done);
}

pub(super) fn emit_materialize_packet(a: &mut Assembler, num_fe_iters: usize) {
    a.stp(MJ_SLOTS, MJ_THIS, SP, OFF_PARENT_MAT_PKT as i32);
    let iters = if num_fe_iters > 0 {
        a.add_imm(MJ_SCR0, SP, OFF_FE_ITERS as u16);
        MJ_SCR0
    } else {
        a.store_operand(MJ_SCR0, 0)
    };
    a.str(iters, SP, OFF_PARENT_MAT_PKT + 16);
    if let (Some(out), Some(info)) = (MJ_OUT_RET, MJ_FI) {
        a.stp(out, info, SP, (OFF_PARENT_MAT_PKT + 24) as i32);
    } else {
        load_out_ret(a, MJ_SCR0);
        a.str(MJ_SCR0, SP, OFF_PARENT_MAT_PKT + 24);
        load_fi_or_depth(a, MJ_SCR0);
        a.str(MJ_SCR0, SP, OFF_PARENT_MAT_PKT + 32);
    }
}

// The backend selects either a saved register or its corresponding
// spill slot for each piece of activation state.
pub(super) fn store_stack_header(a: &mut Assembler, src: Reg) {
    if let Some(reg) = MJ_STACK_HDR {
        a.mov(reg, src);
    } else {
        a.str(src, SP, OFF_STACK_HDR);
    }
}

pub(super) fn stack_header(a: &mut Assembler, scratch: Reg) -> Reg {
    MJ_STACK_HDR.unwrap_or_else(|| {
        a.ldr(scratch, SP, OFF_STACK_HDR);
        scratch
    })
}

pub(super) fn store_fi_or_depth(a: &mut Assembler, src: Reg) {
    if let Some(r) = MJ_FI {
        a.mov(r, src);
    } else {
        a.str(src, SP, OFF_FI_OR_DEPTH);
    }
}

pub(super) fn load_fi_or_depth(a: &mut Assembler, dst: Reg) {
    if let Some(r) = MJ_FI {
        a.mov(dst, r);
    } else {
        a.ldr(dst, SP, OFF_FI_OR_DEPTH);
    }
}

pub(super) fn store_out_ret(a: &mut Assembler, src: Reg) {
    if let Some(r) = MJ_OUT_RET {
        a.mov(r, src);
    } else {
        a.str(src, SP, OFF_OUT_RET);
    }
}

pub(super) fn load_out_ret(a: &mut Assembler, dst: Reg) {
    if let Some(r) = MJ_OUT_RET {
        a.mov(dst, r);
    } else {
        a.ldr(dst, SP, OFF_OUT_RET);
    }
}

pub(super) fn store_lits(a: &mut Assembler, address: u64) {
    let dst = MJ_LITS.unwrap_or(MJ_SCR0);
    a.mov_imm64(dst, address);
    if MJ_LITS.is_none() {
        a.str(dst, SP, OFF_LITS);
    }
}

pub(super) fn load_lits(a: &mut Assembler, dst: Reg) {
    if let Some(r) = MJ_LITS {
        a.mov(dst, r);
    } else {
        a.ldr(dst, SP, OFF_LITS);
    }
}
