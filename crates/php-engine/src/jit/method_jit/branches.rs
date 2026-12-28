//! Control flow, short-circuit tests and forwarding value branches.

use super::{
    Assembler, Cond, MJ_SCR0, MJ_SCR3, MJ_SLOTS, MJ_TIMEOUT, Opcode, Operand, RET0, RET1,
    ScalarOps, SlowSite, ZvalAbi, emit_drop_slot_already_guarded, emit_guard_scalar_slot,
    emit_read_owned_value, emit_store_bool_const, emit_store_undef, emit_truth_branch,
    is_readable_op, make_slow, scalar::emit_slot_truth_branch,
};

impl ScalarOps<'_> {
    pub(super) fn jump(&self, a: &mut Assembler, slow_sites: &mut Vec<SlowSite>, ip: usize) {
        let target = self.oa.ops[ip].jmp as usize;
        if target >= self.labels.len() {
            self.slow(a, ip);
            return;
        }
        if target <= ip {
            a.subs_imm(MJ_TIMEOUT, MJ_TIMEOUT, 1);
            if self.mode.is_frameless() {
                let slow = make_slow(a, slow_sites, target, target + 1);
                a.b_cond(Cond::Eq, slow);
            } else {
                a.b_cond(Cond::Ne, self.labels[target]);
                a.mov_imm64(RET0, target as u64);
                a.b(self.exit_interp);
                return;
            }
        }
        a.b(self.labels[target]);
    }

    pub(super) fn conditional(&self, a: &mut Assembler, slow_sites: &mut Vec<SlowSite>, ip: usize) {
        let abi = ZvalAbi::get();
        let op = &self.oa.ops[ip];
        let literals = &self.oa.literals;
        let target = op.jmp as usize;
        if target < self.oa.ops.len() && is_readable_op(op.op1) {
            let slow = make_slow(a, slow_sites, ip, ip + 1);
            let lbl_taken = a.label();
            let lbl_not_taken = a.label();
            let jump_if_true = op.code == Opcode::JmpNz;
            emit_truth_branch(
                a,
                abi,
                literals,
                op.op1,
                if jump_if_true {
                    lbl_taken
                } else {
                    lbl_not_taken
                },
                if jump_if_true {
                    lbl_not_taken
                } else {
                    lbl_taken
                },
                slow,
                self.drop_slot,
            );
            a.bind(lbl_taken);
            self.jump(a, slow_sites, ip);
            a.bind(lbl_not_taken);
        } else {
            self.slow(a, ip);
        }
    }

    pub(super) fn short_circuit(
        &self,
        a: &mut Assembler,
        slow_sites: &mut Vec<SlowSite>,
        ip: usize,
    ) {
        let abi = ZvalAbi::get();
        let op = &self.oa.ops[ip];
        let literals = &self.oa.literals;
        let target = op.jmp as usize;
        if target < self.oa.ops.len()
            && target > ip
            && let Operand::Tmp(dst) = op.result
            && is_readable_op(op.op1)
        {
            let slow = make_slow(a, slow_sites, ip, ip + 1);
            if op.op1 != op.result {
                emit_guard_scalar_slot(a, abi, MJ_SLOTS, dst, slow);
            }
            let lbl_true = a.label();
            let lbl_false = a.label();
            emit_truth_branch(
                a,
                abi,
                literals,
                op.op1,
                lbl_true,
                lbl_false,
                slow,
                self.drop_slot,
            );
            let jump_if_true = op.code == Opcode::JmpNzEx;
            let lbl_fall = a.label();
            a.bind(lbl_true);
            emit_store_bool_const(a, abi, MJ_SLOTS, dst, true);
            if jump_if_true {
                a.b(self.labels[target]);
            } else {
                a.b(lbl_fall);
            }
            a.bind(lbl_false);
            emit_store_bool_const(a, abi, MJ_SLOTS, dst, false);
            if !jump_if_true {
                a.b(self.labels[target]);
            }
            a.bind(lbl_fall);
        } else {
            self.slow(a, ip);
        }
    }

    pub(super) fn boolean(&self, a: &mut Assembler, slow_sites: &mut Vec<SlowSite>, ip: usize) {
        let abi = ZvalAbi::get();
        let op = &self.oa.ops[ip];
        let literals = &self.oa.literals;
        if let Operand::Tmp(dst) = op.result
            && is_readable_op(op.op1)
        {
            let slow = make_slow(a, slow_sites, ip, ip + 1);
            if op.op1 != op.result {
                emit_guard_scalar_slot(a, abi, MJ_SLOTS, dst, slow);
            }
            let lbl_true = a.label();
            let lbl_false = a.label();
            let lbl_done = a.label();
            emit_truth_branch(
                a,
                abi,
                literals,
                op.op1,
                lbl_true,
                lbl_false,
                slow,
                self.drop_slot,
            );
            let invert = op.code == Opcode::BoolNot;
            a.bind(lbl_true);
            emit_store_bool_const(a, abi, MJ_SLOTS, dst, !invert);
            a.b(lbl_done);
            a.bind(lbl_false);
            emit_store_bool_const(a, abi, MJ_SLOTS, dst, invert);
            a.bind(lbl_done);
        } else {
            self.slow(a, ip);
        }
    }

    pub(super) fn forward(&self, a: &mut Assembler, slow_sites: &mut Vec<SlowSite>, ip: usize) {
        let abi = ZvalAbi::get();
        let op = &self.oa.ops[ip];
        let literals = &self.oa.literals;
        if let Operand::Tmp(dst) = op.result
            && let Operand::Cv(src) | Operand::Tmp(src) = op.op1
        {
            let slow = make_slow(a, slow_sites, ip, ip + 1);
            if op.op1 != op.result {
                emit_guard_scalar_slot(a, abi, MJ_SLOTS, dst, slow);
            }
            let fallback = a.label();
            if op.code == Opcode::JmpSet {
                // Unlike ??, ?: must warn on an undefined local.
                let taken = a.label();
                emit_slot_truth_branch(a, abi, src, None, taken, fallback, slow);
                a.bind(taken);
            } else {
                a.ldrb_slot(MJ_SCR0, MJ_SLOTS, src, MJ_SCR3);
                a.cmp_w_imm(MJ_SCR0, abi.tag_ref as u16);
                a.b_cond(Cond::Eq, slow);
                a.cmp_w_imm(MJ_SCR0, abi.tag_undef as u16);
                a.b_cond(Cond::Eq, fallback);
                a.cmp_w_imm(MJ_SCR0, abi.tag_null as u16);
                a.b_cond(Cond::Eq, fallback);
            }
            // Forward the original value, including a reused TMP slot.
            if op.op1 != op.result {
                emit_read_owned_value(a, abi, literals, op.op1, RET0, RET1, self.clone_slot);
                a.stp_slot(RET0, RET1, MJ_SLOTS, dst, MJ_SCR3);
            }
            a.b(self.labels[op.jmp as usize]);
            a.bind(fallback);
            if let Operand::Tmp(t) = op.op1 {
                if op.code == Opcode::JmpSet {
                    // Both "" and "0" are false and can own storage.
                    emit_drop_slot_already_guarded(a, abi, MJ_SLOTS, t, self.drop_slot);
                }
                emit_store_undef(a, abi, MJ_SLOTS, t);
            }
        } else {
            self.slow(a, ip);
        }
    }
}
