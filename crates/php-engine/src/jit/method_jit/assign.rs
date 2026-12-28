//! Local assignment, value transfers and casts.

use super::{
    ARG0, ARG1, ARG2, ARG3, ARG4, Assembler, CALL_TMP, Cond, InMask, MJ_SCR0, MJ_SCR1, MJ_SCR3,
    MJ_SCR4, MJ_SLOTS, MJ_THIS, MJ_VM, Opcode, Operand, OutsideMask, RET0, RET1, SP, SlowSite,
    ZvalAbi, emit_drop_slot_already_guarded, emit_fetch_this_to_slot, emit_guard_plain_value,
    emit_guard_safe_overwrite_or_str, emit_guard_scalar_slot, emit_identity_cast, emit_operand_ptr,
    emit_overwrite_slot_and_drop, emit_read_owned_value, emit_retain_plain, emit_store_undef,
    is_readable_op, jit_cast_plain, jit_fetch_class_name, make_dtor_exit, make_slow,
    plain_tag_mask,
};
use super::{OFF_SCRATCH_ZVAL, ScalarOps};

impl ScalarOps<'_> {
    pub(super) fn assignment(
        &self,
        a: &mut Assembler,
        slow_sites: &mut Vec<SlowSite>,
        ip: usize,
        ref_store: usize,
    ) -> bool {
        let abi = ZvalAbi::get();
        let op = &self.oa.ops[ip];
        let literals = &self.oa.literals;
        let mode = self.mode;
        let lbl_stub_clone = self.clone_slot;
        let lbl_stub_drop = self.drop_slot;
        match op.code {
            Opcode::Assign => {
                if matches!(op.result, Operand::Unused | Operand::Tmp(_))
                    && let Operand::Cv(dst) = op.op1
                    && is_readable_op(op.op2)
                    && (op.result.is_unused() || op.op2 != op.op1)
                {
                    let slow = make_slow(a, slow_sites, ip, ip + 1);
                    let dtor_exit = make_dtor_exit(a, slow_sites, ip + 1);
                    if let Operand::Tmp(res) = op.result
                        && op.op2 != Operand::Tmp(res)
                    {
                        emit_guard_scalar_slot(a, abi, MJ_SLOTS, res, slow);
                    }
                    // Keep the checked pair live until both guards succeed.
                    // A reference destination still needs the original source.
                    if let Operand::Cv(src) | Operand::Tmp(src) = op.op2 {
                        a.ldp_slot(RET0, RET1, MJ_SLOTS, src, MJ_SCR3);
                        a.uxtb(MJ_SCR3, RET0);
                        a.branch_tag(MJ_SCR3, plain_tag_mask(abi), MJ_SCR4, OutsideMask(slow));
                    } else {
                        emit_guard_plain_value(a, abi, literals, op.op2, slow);
                    }
                    if op.op2 != op.op1 {
                        let lbl_not_safe = if op.result.is_unused() {
                            a.label()
                        } else {
                            slow
                        };
                        let lbl_assign_done = a.label();
                        // SCR2 can alias RET1, which still holds the source payload.
                        a.ldrb_slot(MJ_SCR3, MJ_SLOTS, dst, MJ_SCR4);
                        a.cmp_w_imm(MJ_SCR3, abi.tag_ref as u16);
                        a.b_cond(Cond::Eq, lbl_not_safe);
                        match op.op2 {
                            Operand::Cv(_) => emit_retain_plain(a, abi, plain_tag_mask(abi)),
                            Operand::Tmp(src) => emit_store_undef(a, abi, MJ_SLOTS, src),
                            _ => emit_read_owned_value(
                                a,
                                abi,
                                literals,
                                op.op2,
                                RET0,
                                RET1,
                                lbl_stub_clone,
                            ),
                        }
                        if let Operand::Tmp(res) = op.result {
                            a.stp_slot(RET0, RET1, MJ_SLOTS, res, MJ_SCR3);
                            // Literal guards permit values beyond the plain
                            // mask. Keep their general clone path.
                            if matches!(op.op2, Operand::Const(_)) {
                                let skip = a.label();
                                a.uxtb(MJ_SCR3, RET0);
                                a.branch_tag(MJ_SCR3, abi.scalar_tag_mask, MJ_SCR1, InMask(skip));
                                a.bl(lbl_stub_clone);
                                a.bind(skip);
                            } else {
                                emit_retain_plain(a, abi, plain_tag_mask(abi));
                            }
                        }
                        emit_overwrite_slot_and_drop(
                            a,
                            abi,
                            MJ_SLOTS,
                            dst,
                            lbl_stub_drop,
                            dtor_exit,
                        );
                        if op.result.is_unused() {
                            a.b(lbl_assign_done);

                            // Only the destination reference guard branches here.
                            a.bind(lbl_not_safe);
                            a.mov(ARG0, MJ_VM);
                            a.slot_addr(ARG1, MJ_SLOTS, dst);
                            emit_operand_ptr(a, op.op2, ARG2);
                            a.mov_imm64(ARG3, u64::from(matches!(op.op2, Operand::Tmp(_))));
                            a.mov_imm64(ARG4, u64::from(mode.is_frameless()));
                            a.call_abs(CALL_TMP, ref_store);
                            a.cbz(RET0, slow);
                            a.cmp_imm(RET0, 2);
                            a.b_cond(Cond::Eq, dtor_exit);
                            a.bind(lbl_assign_done);
                        }
                    }
                } else {
                    self.slow(a, ip);
                }
            }

            Opcode::Cast => {
                if let Operand::Tmp(dst) | Operand::Cv(dst) = op.result
                    && is_readable_op(op.op1)
                {
                    let slow = make_slow(a, slow_sites, ip, ip + 1);
                    let src_is_tmp = matches!(op.op1, Operand::Tmp(_));
                    let same_tmp = matches!(op.op1, Operand::Tmp(t) if t == dst);
                    if !same_tmp {
                        emit_guard_scalar_slot(a, abi, MJ_SLOTS, dst, slow);
                    }
                    if let Operand::Tmp(t) = op.op1 {
                        emit_guard_safe_overwrite_or_str(a, abi, MJ_SLOTS, t, slow);
                    }
                    let done = a.label();
                    emit_identity_cast(a, op.op1, op.ext, dst, None, done, lbl_stub_clone);
                    emit_operand_ptr(a, op.op1, ARG0);
                    a.mov_imm64(ARG1, op.ext as u64);
                    a.add_imm(ARG2, SP, OFF_SCRATCH_ZVAL as u16);
                    a.call_abs(CALL_TMP, jit_cast_plain::<false> as *const () as usize);
                    a.cbz(RET0, slow);
                    if src_is_tmp && let Operand::Tmp(t) = op.op1 {
                        emit_drop_slot_already_guarded(a, abi, MJ_SLOTS, t, lbl_stub_drop);
                        if !same_tmp {
                            emit_store_undef(a, abi, MJ_SLOTS, t);
                        }
                    }
                    a.load_scratch(MJ_SCR0, MJ_SCR1);
                    a.stp_slot(MJ_SCR0, MJ_SCR1, MJ_SLOTS, dst, MJ_SCR3);
                    a.bind(done);
                } else {
                    self.slow(a, ip);
                }
            }

            Opcode::FetchClassName
                if let (Operand::Cv(src), Operand::Tmp(dst)) = (op.op1, op.result)
                    && src != dst =>
            {
                let slow = make_slow(a, slow_sites, ip, ip + 1);
                emit_guard_scalar_slot(a, abi, MJ_SLOTS, dst, slow);
                a.slot_addr(ARG0, MJ_SLOTS, src);
                a.slot_addr(ARG1, MJ_SLOTS, dst);
                a.call_abs(CALL_TMP, jit_fetch_class_name as *const () as usize);
                a.cbz(RET0, slow);
            }

            // A discarded ??= result still consumes the temporary. Restrict
            // this to defined scalars and strings so dropping cannot run PHP.
            Opcode::QmAssign
                if op.result.is_unused()
                    && let Operand::Tmp(t) = op.op1 =>
            {
                let slow = make_slow(a, slow_sites, ip, ip + 1);
                let plain = (abi.scalar_tag_mask | 0xffff) & !(1 << abi.tag_undef);
                a.ldrb_slot(MJ_SCR0, MJ_SLOTS, t, MJ_SCR3);
                a.branch_tag(MJ_SCR0, plain, MJ_SCR1, OutsideMask(slow));
                emit_drop_slot_already_guarded(a, abi, MJ_SLOTS, t, lbl_stub_drop);
                emit_store_undef(a, abi, MJ_SLOTS, t);
            }

            Opcode::QmAssign => {
                if let Operand::Tmp(dst) = op.result
                    && is_readable_op(op.op1)
                {
                    let slow = make_slow(a, slow_sites, ip, ip + 1);
                    let dtor_exit = make_dtor_exit(a, slow_sites, ip + 1);
                    emit_guard_plain_value(a, abi, literals, op.op1, slow);
                    if op.op1 != op.result {
                        emit_guard_safe_overwrite_or_str(a, abi, MJ_SLOTS, dst, slow);
                        emit_read_owned_value(a, abi, literals, op.op1, RET0, RET1, lbl_stub_clone);
                        emit_overwrite_slot_and_drop(
                            a,
                            abi,
                            MJ_SLOTS,
                            dst,
                            lbl_stub_drop,
                            dtor_exit,
                        );
                    }
                } else {
                    self.slow(a, ip);
                }
            }

            Opcode::FetchThis => {
                if let Operand::Tmp(dst) = op.result {
                    let slow = make_slow(a, slow_sites, ip, ip + 1);
                    a.cbz(MJ_THIS, slow);
                    emit_guard_scalar_slot(a, abi, MJ_SLOTS, dst, slow);
                    emit_fetch_this_to_slot(a, abi, dst);
                } else {
                    self.slow(a, ip);
                }
            }

            _ => return false,
        }
        true
    }
}
