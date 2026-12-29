//! Comparison results, fused branches and switch subjects.

use super::{
    ARG0, ARG1, ARG2, Assembler, CALL_TMP, Cond, FUSE_NEXT_BRANCH, MJ_SCR0, MJ_SCR3, MJ_SLOTS,
    OpArray, Opcode, Operand, RET0, ScalarOps, SlowSite, Zval, ZvalAbi, bind_fused_interior,
    emit_consume_two_tmps, emit_drop_slot_already_guarded, emit_guard_safe_overwrite_or_str,
    emit_guard_scalar_slot, emit_load_operand_tag, emit_operand_ptr, emit_store_bool_const,
    emit_store_undef, emit_strict_identity, identity::emit_string_match, is_readable_op,
    jit_case_dispatch, make_slow, scalar::emit_loose_comparison,
};

pub(super) fn fuses_comparison(ops: &[super::Op], ip: usize) -> bool {
    let op = &ops[ip];
    op.ext == FUSE_NEXT_BRANCH
        && ops.get(ip + 1).is_some_and(|b| {
            matches!(b.code, Opcode::JmpZ | Opcode::JmpNz)
                && b.op1 == op.result
                && (b.jmp as usize) < ops.len()
                && (b.jmp as usize) > ip + 1
        })
}

impl ScalarOps<'_> {
    pub(super) fn identity(
        &self,
        a: &mut Assembler,
        slow_sites: &mut Vec<SlowSite>,
        ip: usize,
    ) -> usize {
        let abi = ZvalAbi::get();
        let op = &self.oa.ops[ip];
        let literals = &self.oa.literals;
        if let Operand::Tmp(dst) = op.result
            && is_readable_op(op.op1)
            && is_readable_op(op.op2)
        {
            let fuse_branch = fuses_comparison(&self.oa.ops, ip);
            let slow = make_slow(a, slow_sites, ip, ip + 1);
            if !fuse_branch && op.op1 != op.result && op.op2 != op.result {
                emit_guard_scalar_slot(a, abi, MJ_SLOTS, dst, slow);
            }
            if let Operand::Tmp(s1) = op.op1 {
                emit_guard_safe_overwrite_or_str(a, abi, MJ_SLOTS, s1, slow);
            }
            if let Operand::Tmp(s2) = op.op2 {
                emit_guard_safe_overwrite_or_str(a, abi, MJ_SLOTS, s2, slow);
            }

            let lbl_eq = a.label();
            let lbl_ne = a.label();
            // Against [] identity depends only on the live element count.
            // A CV may hold a reference. Consuming a temporary must
            // leave another array owner to retain its elements.
            if let (value, Operand::Const(k)) | (Operand::Const(k), value) = (op.op1, op.op2)
                && matches!(&literals[k as usize], Zval::Arr(arr) if arr.is_empty())
                && matches!(value, Operand::Cv(_) | Operand::Tmp(_))
            {
                emit_operand_ptr(a, value, ARG0);
                a.mov(ARG1, ARG0);
                let check = if matches!(value, Operand::Tmp(_)) {
                    crate::jit::abi::jit_array_identity::<true, true> as *const ()
                } else {
                    crate::jit::abi::jit_array_identity::<true, false> as *const ()
                };
                a.call_abs(CALL_TMP, check as usize);
                a.cmp_imm(RET0, 2);
                a.b_cond(Cond::Eq, slow);
                a.cbnz(RET0, lbl_eq);
                a.b(lbl_ne);
            } else {
                emit_strict_identity(a, abi, literals, op.op1, op.op2, lbl_eq, lbl_ne, slow);
            }

            let invert = op.code == Opcode::IsNotIdentical;
            if fuse_branch {
                let branch = &self.oa.ops[ip + 1];
                let target = branch.jmp as usize;
                let jump_on_eq = (branch.code == Opcode::JmpNz) ^ invert;
                let lbl_done = a.label();
                a.bind(lbl_eq);
                emit_consume_two_tmps(a, abi, op.op1, op.op2, self.drop_slot);
                if jump_on_eq {
                    a.b(self.labels[target]);
                } else {
                    a.b(lbl_done);
                }
                a.bind(lbl_ne);
                emit_consume_two_tmps(a, abi, op.op1, op.op2, self.drop_slot);
                if !jump_on_eq {
                    a.b(self.labels[target]);
                }
                a.bind(lbl_done);
                bind_fused_interior(a, self.mode, slow_sites, self.labels, ip + 1..ip + 2);
                return ip + 2;
            } else {
                let lbl_done = a.label();
                a.bind(lbl_eq);
                emit_consume_two_tmps(a, abi, op.op1, op.op2, self.drop_slot);
                emit_store_bool_const(a, abi, MJ_SLOTS, dst, !invert);
                a.b(lbl_done);
                a.bind(lbl_ne);
                emit_consume_two_tmps(a, abi, op.op1, op.op2, self.drop_slot);
                emit_store_bool_const(a, abi, MJ_SLOTS, dst, invert);
                a.bind(lbl_done);
            }
        } else {
            self.slow(a, ip);
        }
        ip + 1
    }

    pub(super) fn compare(
        &self,
        a: &mut Assembler,
        slow_sites: &mut Vec<SlowSite>,
        ip: usize,
    ) -> usize {
        let abi = ZvalAbi::get();
        let op = &self.oa.ops[ip];
        let literals = &self.oa.literals;
        if let Operand::Tmp(dst) = op.result
            && is_readable_op(op.op1)
            && is_readable_op(op.op2)
        {
            let fuse_branch = fuses_comparison(&self.oa.ops, ip);
            let slow = make_slow(a, slow_sites, ip, ip + 1);
            if !fuse_branch && op.op1 != op.result && op.op2 != op.result {
                emit_guard_scalar_slot(a, abi, MJ_SLOTS, dst, slow);
            }
            let yes = a.label();
            let no = a.label();
            emit_loose_comparison(a, abi, literals, op, yes, no, slow);
            // A numeric literal rules out string pairs. On either
            // success edge the other operand needs no drop.
            let numeric_tmp = match (op.op1, op.op2) {
                (Operand::Tmp(t), Operand::Const(i)) | (Operand::Const(i), Operand::Tmp(t))
                    if matches!(literals[i as usize], Zval::Long(_) | Zval::Double(_)) =>
                {
                    Some(t)
                }
                _ => None,
            };
            let done = a.label();
            for (label, value) in [(no, false), (yes, true)] {
                a.bind(label);
                if let Some(t) = numeric_tmp {
                    emit_store_undef(a, abi, MJ_SLOTS, t);
                } else {
                    emit_consume_two_tmps(a, abi, op.op1, op.op2, self.drop_slot);
                }
                if fuse_branch {
                    let branch = &self.oa.ops[ip + 1];
                    if value == (branch.code == Opcode::JmpNz) {
                        a.b(self.labels[branch.jmp as usize]);
                        continue;
                    }
                } else {
                    emit_store_bool_const(a, abi, MJ_SLOTS, dst, value);
                }
                if !value {
                    a.b(done);
                }
            }
            a.bind(done);
            if fuse_branch {
                bind_fused_interior(a, self.mode, slow_sites, self.labels, ip + 1..ip + 2);
                return ip + 2;
            }
        } else {
            self.slow(a, ip);
        }
        ip + 1
    }

    pub(super) fn case(
        &self,
        a: &mut Assembler,
        slow_sites: &mut Vec<SlowSite>,
        ip: usize,
    ) -> usize {
        let abi = ZvalAbi::get();
        let op = &self.oa.ops[ip];
        let literals = &self.oa.literals;
        if self.mode.is_frameless()
            && op.code == Opcode::CaseStrict
            && self.oa.case_dispatch.has_site(ip)
            && let Some(end) =
                emit_string_match(a, abi, self.oa, ip, self.targets, self.labels, slow_sites)
        {
            bind_fused_interior(a, self.mode, slow_sites, self.labels, ip + 1..end);
            return end;
        }
        // A framed match can dispatch directly to the selected arm.
        if op.code == Opcode::CaseStrict
            && !self.mode.is_frameless()
            && self.oa.case_dispatch.has_site(ip)
            && ip + 1 < self.oa.ops.len()
            && matches!(op.op1, Operand::Cv(_) | Operand::Tmp(_))
        {
            let slow = make_slow(a, slow_sites, ip, ip + 1);
            emit_load_operand_tag(a, literals, op.op1, MJ_SCR0, MJ_SCR3);
            a.cmp_w_imm(MJ_SCR0, abi.tag_undef as u16);
            a.b_cond(Cond::Eq, slow);
            a.cmp_w_imm(MJ_SCR0, abi.tag_ref as u16);
            a.b_cond(Cond::Eq, slow);
            a.mov_imm64(ARG0, (self.oa as *const OpArray) as u64);
            a.mov_imm64(ARG1, ip as u64);
            emit_operand_ptr(a, op.op1, ARG2);
            a.call_abs(CALL_TMP, jit_case_dispatch as *const () as usize);
            a.mov_imm64(MJ_SCR3, usize::MAX as u64);
            a.cmp(RET0, MJ_SCR3);
            a.b_cond(Cond::Eq, slow);
            a.b(self.dispatch);
        } else if let Operand::Tmp(dst) = op.result
            && is_readable_op(op.op1)
            && is_readable_op(op.op2)
        {
            // Retain the subject for later arms. Only the test operand is consumed.
            let fuse_branch = self.oa.ops.get(ip + 1).is_some_and(|b| {
                b.code == Opcode::JmpNz
                    && b.op1 == op.result
                    && (b.jmp as usize) < self.oa.ops.len()
                    && (b.jmp as usize) > ip + 1
            });
            let slow = make_slow(a, slow_sites, ip, ip + 1);
            if !fuse_branch && op.op1 != op.result && op.op2 != op.result {
                emit_guard_scalar_slot(a, abi, MJ_SLOTS, dst, slow);
            }
            if let Operand::Tmp(s2) = op.op2 {
                emit_guard_safe_overwrite_or_str(a, abi, MJ_SLOTS, s2, slow);
            }
            let lbl_eq = a.label();
            let lbl_ne = a.label();
            if op.code == Opcode::CaseStrict {
                emit_strict_identity(a, abi, literals, op.op1, op.op2, lbl_eq, lbl_ne, slow);
            } else {
                emit_loose_comparison(a, abi, literals, op, lbl_eq, lbl_ne, slow);
            }
            if fuse_branch {
                let target = self.oa.ops[ip + 1].jmp as usize;
                let lbl_done = a.label();
                a.bind(lbl_eq);
                if let Operand::Tmp(t) = op.op2 {
                    emit_drop_slot_already_guarded(a, abi, MJ_SLOTS, t, self.drop_slot);
                    emit_store_undef(a, abi, MJ_SLOTS, t);
                }
                a.b(self.labels[target]);
                a.bind(lbl_ne);
                if let Operand::Tmp(t) = op.op2 {
                    emit_drop_slot_already_guarded(a, abi, MJ_SLOTS, t, self.drop_slot);
                    emit_store_undef(a, abi, MJ_SLOTS, t);
                }
                a.bind(lbl_done);
                bind_fused_interior(a, self.mode, slow_sites, self.labels, ip + 1..ip + 2);
                return ip + 2;
            } else {
                let lbl_done = a.label();
                a.bind(lbl_eq);
                if let Operand::Tmp(t) = op.op2 {
                    emit_drop_slot_already_guarded(a, abi, MJ_SLOTS, t, self.drop_slot);
                    emit_store_undef(a, abi, MJ_SLOTS, t);
                }
                emit_store_bool_const(a, abi, MJ_SLOTS, dst, true);
                a.b(lbl_done);
                a.bind(lbl_ne);
                if let Operand::Tmp(t) = op.op2 {
                    emit_drop_slot_already_guarded(a, abi, MJ_SLOTS, t, self.drop_slot);
                    emit_store_undef(a, abi, MJ_SLOTS, t);
                }
                emit_store_bool_const(a, abi, MJ_SLOTS, dst, false);
                a.bind(lbl_done);
            }
        } else {
            self.slow(a, ip);
        }
        ip + 1
    }
}
