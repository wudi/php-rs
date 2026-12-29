//! Return ownership, interpreter re-entry and materialization of suspended calls.

use super::{
    ARG0, ARG1, ARG2, ARG3, ARG4, ARG5, Assembler, CALL_TMP, Cond, EmitMode, FRAME_RAW_END,
    FramedReturn, Label, METHOD_EXIT_FRAME_DONE, METHOD_EXIT_RETURN, MJ_SCR0, MJ_SCR1, MJ_SCR3,
    MJ_SCR4, MJ_SLOTS, MJ_TIMEOUT, MJ_VM, MethodStubs, OFF_ARGV, OFF_CALLEE_SLOTS, OFF_FL_LINK,
    OFF_PARENT_MAT_PKT, OFF_SCRATCH_ZVAL, Op, Operand, OutsideMask, RET0, RET1, SP, Zval, ZvalAbi,
    align_frame_size, emit_framed_handler, emit_guard_return_tag, emit_materialize_packet,
    emit_read_owned_value, emit_store_undef, framed_handler, is_inline_literal_copyable,
    load_fi_or_depth, load_out_ret, returns::ReturnExits, stubs,
};
use crate::jit::abi::{
    jit_frameless_materialize, jit_reset_frameless_slots, jit_resume_materialized_parent,
};

pub(super) struct SlowSite {
    pub(super) label: Label,
    pub(super) ip: usize,
    action: SlowAction,
}

enum SlowAction {
    Execute { expected_next: usize },
    Resume,
    Exit,
}

impl SlowSite {
    pub(super) fn resume(label: Label, ip: usize) -> Self {
        Self {
            label,
            ip,
            action: SlowAction::Resume,
        }
    }
}

/// Fused instructions fall through to the next body. Framed execution can
/// resume at an interior opcode, so give it an out-of-line interpreter entry.
/// Frameless code has no dispatch table and only needs the labels bound.
pub(super) fn bind_fused_interior(
    a: &mut Assembler,
    mode: EmitMode,
    sites: &mut Vec<SlowSite>,
    labels: &[Label],
    interior: std::ops::Range<usize>,
) {
    for ip in interior {
        if mode.is_frameless() {
            a.bind(labels[ip]);
        } else {
            sites.push(SlowSite::resume(labels[ip], ip));
        }
    }
}

pub(super) fn make_slow(
    a: &mut Assembler,
    slow_sites: &mut Vec<SlowSite>,
    ip: usize,
    expected_next: usize,
) -> Label {
    let label = a.label();
    slow_sites.push(SlowSite {
        label,
        ip,
        action: SlowAction::Execute { expected_next },
    });
    label
}

pub(super) fn make_dtor_exit(
    a: &mut Assembler,
    slow_sites: &mut Vec<SlowSite>,
    next_ip: usize,
) -> Label {
    let label = a.label();
    slow_sites.push(SlowSite {
        label,
        ip: next_ip,
        action: SlowAction::Exit,
    });
    label
}

pub(super) enum ReturnOperand {
    Plain(Operand, Option<u32>),
    Verified(Operand, Option<u32>),
}

pub(super) fn emit_inline_return_operand(
    a: &mut Assembler,
    abi: &ZvalAbi,
    literals: &[Zval],
    source: ReturnOperand,
    slow: Label,
    lbl_stub_clone: Label,
    lbl_exit_return: Label,
) {
    let (op, verified, untouched) = match source {
        ReturnOperand::Plain(op, untouched) => (op, false, untouched),
        ReturnOperand::Verified(op, untouched) => (op, true, untouched),
    };
    match op {
        Operand::Const(ci)
            if is_inline_literal_copyable(&literals[ci as usize])
                || matches!(literals[ci as usize], Zval::Arr(_)) =>
        {
            emit_read_owned_value(a, abi, literals, op, RET0, RET1, lbl_stub_clone);
        }
        Operand::Tmp(i) | Operand::Cv(i) => {
            a.ldp_slot(RET0, RET1, MJ_SLOTS, i, MJ_SCR3);
            let cv = matches!(op, Operand::Cv(_));
            if cv || !verified {
                a.uxtb(MJ_SCR3, RET0);
                if !verified {
                    emit_guard_return_tag(a, abi, None, slow);
                }
            }
            // A fused VerifyReturnType has already rejected Undef and Ref.
            // CV ownership still depends on the runtime tag.
            if cv {
                let clone = a.label();
                let store = a.label();
                let move_mask = abi.scalar_tag_mask | 0xFFFFu32;
                a.branch_tag(MJ_SCR3, move_mask, MJ_SCR4, OutsideMask(clone));
                emit_store_undef(a, abi, MJ_SLOTS, i);
                a.b(store);
                a.bind(clone);
                a.bl(lbl_stub_clone);
                a.bind(store);
            } else {
                emit_store_undef(a, abi, MJ_SLOTS, i);
            }
        }
        _ => {
            a.b(slow);
            return;
        }
    }
    load_out_ret(a, MJ_SCR3);
    a.stp(RET0, RET1, MJ_SCR3, 0);
    if let Some(untouched) = untouched {
        a.mov_imm64(MJ_SCR0, untouched as u64);
        a.str_w(
            MJ_SCR0,
            MJ_SCR3,
            std::mem::offset_of!(FramedReturn, untouched) as u32,
        );
    }
    a.b(lbl_exit_return);
}

pub(super) struct Epilogue {
    pub(super) cache_cursor: bool,
    pub(super) mode: EmitMode,
    pub(super) has_native_calls: bool,
    pub(super) framed_meta_ptr: usize,
    pub(super) lbl_dispatch_ip: Label,
    pub(super) lbl_exit_interp: Label,
    pub(super) lbl_exit_frame_done: Label,
    pub(super) lbl_resume_parent: Label,
}

impl Epilogue {
    pub(super) fn emit(
        self,
        a: &mut Assembler,
        ops: &[Op],
        op_labels: &[Label],
        slow_sites: &[SlowSite],
        returns: ReturnExits,
        stubs: &MethodStubs,
    ) -> Option<()> {
        let Self {
            mode,
            cache_cursor,
            has_native_calls,
            framed_meta_ptr,
            lbl_dispatch_ip,
            lbl_exit_interp,
            lbl_exit_frame_done,
            lbl_resume_parent,
        } = self;
        let abi = ZvalAbi::get();
        let lbl_exit_return_no_cleanup = a.label();
        let lbl_exit_frame_done_no_cleanup = a.label();

        // Fallthrough past end of ops
        #[cfg(feature = "jit-profile")]
        a.region("return", None);
        if mode.is_frameless() {
            load_out_ret(a, MJ_SCR3);
            a.store_constant_pair(MJ_SCR3, 0, abi.raw_null);
            a.b(returns.full());
        } else {
            a.mov_imm64(RET0, ops.len() as u64);
            a.b(lbl_exit_interp);
        }

        // ---- Out-of-line Slow-Path Stubs ---------------------------------------
        let mut resume = None;
        for site in slow_sites {
            a.bind(site.label);
            #[cfg(feature = "jit-profile")]
            a.region("slow", Some(site.ip));
            if mode.is_frameless() {
                a.mov_imm64(ARG2, site.ip as u64);
                a.b(lbl_dispatch_ip);
                continue;
            }
            if matches!(site.action, SlowAction::Exit) {
                a.mov_imm64(RET0, site.ip as u64);
                a.b(lbl_exit_interp);
                continue;
            }
            let (handler, next) = if let Some(handler) = framed_handler(ops, site.ip) {
                handler
            } else if let SlowAction::Execute { expected_next } = site.action {
                (
                    crate::jit::abi::jit_frame_op::<{ crate::jit::abi::SLOW_OP }> as *const ()
                        as usize,
                    expected_next,
                )
            } else {
                // Only interpreter re-entry reaches a fused interior. Share a
                // generic bridge and dispatch its actual next IP through the table.
                a.mov_imm64(ARG2, site.ip as u64);
                let label = *resume.get_or_insert_with(|| a.label());
                a.b(label);
                continue;
            };
            emit_framed_handler(
                a,
                handler,
                site.ip,
                next,
                op_labels,
                lbl_dispatch_ip,
                lbl_exit_interp,
                lbl_exit_frame_done,
            );
        }
        if let Some(label) = resume {
            a.bind(label);
            #[cfg(feature = "jit-profile")]
            a.region("slow", None);
            a.mov(ARG0, MJ_VM);
            load_fi_or_depth(a, ARG1);
            a.call_abs(
                CALL_TMP,
                crate::jit::abi::jit_frame_op::<{ crate::jit::abi::SLOW_OP }> as *const () as usize,
            );
            a.cbz(RET1, lbl_dispatch_ip);
            a.cmp_imm(RET1, 2);
            a.b_cond(Cond::Eq, lbl_exit_frame_done);
            a.b(lbl_exit_interp);
        }

        // Every materialized parent has the same shadow-link layout. Keep
        // child release and recovery out of the individual call sequences.
        a.bind(lbl_resume_parent);
        if mode.is_frameless() && has_native_calls {
            #[cfg(feature = "jit-profile")]
            a.region("slow", None);
            // The child status is still live on a direct edge. Deferred
            // recovery reloads it after the intervening cleanup.
            a.mov(ARG1, RET0);
            a.mov(ARG0, MJ_VM);
            a.add_imm(ARG2, SP, OFF_SCRATCH_ZVAL as u16);
            a.add_imm(ARG3, SP, OFF_FL_LINK as u16);
            a.ldr(ARG4, SP, OFF_CALLEE_SLOTS);
            a.ldr(ARG5, SP, OFF_ARGV);
            a.call_abs(
                CALL_TMP,
                jit_resume_materialized_parent as *const () as usize,
            );
            a.mov_imm64(MJ_SCR1, METHOD_EXIT_RETURN as u64);
            a.cmp(RET0, MJ_SCR1);
            a.b_cond(Cond::Eq, lbl_exit_return_no_cleanup);
            a.b(lbl_exit_frame_done_no_cleanup);
        }

        // A framed dispatch receives the next IP in RET0. Frameless exits
        // supply the exact resume IP in ARG2 and share one materialization
        // packet builder. Keep ARG2 live until the bridge call on both ABIs.
        a.bind(lbl_dispatch_ip);
        if let EmitMode::Frameless {
            meta_ptr,
            num_fe_iters,
            ..
        } = mode
        {
            #[cfg(feature = "jit-profile")]
            a.region("slow", None);
            if !has_native_calls {
                emit_materialize_packet(a, num_fe_iters);
            }
            a.mov(ARG0, MJ_VM);
            a.mov_imm64(ARG1, meta_ptr as u64);
            a.add_imm(ARG3, SP, OFF_PARENT_MAT_PKT as u16);
            a.call_abs(CALL_TMP, jit_frameless_materialize as *const () as usize);
            a.mov_imm64(MJ_SCR3, METHOD_EXIT_RETURN as u64);
            a.cmp(RET0, MJ_SCR3);
            a.b_cond(Cond::Eq, lbl_exit_return_no_cleanup);
            a.b(lbl_exit_frame_done_no_cleanup);
        } else {
            #[cfg(feature = "jit-profile")]
            a.region("dispatch", None);
            if cache_cursor {
                super::foreach::invalidate_cursor(a);
            }
            a.mov_imm64(MJ_SCR3, framed_meta_ptr as u64);
            a.ldr(MJ_SCR1, MJ_SCR3, 16);
            a.cmp(RET0, MJ_SCR1);
            a.b_cond(Cond::Hs, lbl_exit_interp);
            a.ldr(MJ_SCR4, MJ_SCR3, 8);
            a.ldr_w_indexed(MJ_SCR4, MJ_SCR4, RET0);
            a.ldr(MJ_SCR1, MJ_SCR3, 0);
            a.add(MJ_SCR1, MJ_SCR1, MJ_SCR4);
            a.br(MJ_SCR1);
        }

        // ---- Exit Epilogues ----------------------------------------------------
        #[cfg(feature = "jit-profile")]
        a.region("return", None);
        returns.emit(a, mode, stubs)?;
        a.bind(lbl_exit_return_no_cleanup);
        #[cfg(feature = "jit-profile")]
        a.region("return", None);
        a.mov_imm64(RET0, METHOD_EXIT_RETURN as u64);
        // Interpreter exits already carry the resume IP in RET0.
        a.bind(lbl_exit_interp);
        a.mov(RET1, MJ_TIMEOUT);
        a.emit_func_epilogue(align_frame_size(FRAME_RAW_END));

        a.bind(lbl_exit_frame_done);
        #[cfg(feature = "jit-profile")]
        a.region("unwind", None);
        if let EmitMode::Frameless {
            num_slots,
            num_fe_iters,
            ..
        } = mode
        {
            stubs::release_iterators(a, num_fe_iters);
            a.mov(ARG0, MJ_VM);
            a.mov(ARG1, MJ_SLOTS);
            a.mov_imm64(ARG2, num_slots as u64);
            a.call_abs(CALL_TMP, jit_reset_frameless_slots as *const () as usize);
        }
        a.bind(lbl_exit_frame_done_no_cleanup);
        a.mov_imm64(RET0, METHOD_EXIT_FRAME_DONE as u64);
        a.b(lbl_exit_interp);

        Some(())
    }
}
