//! Control flow, short-circuit tests and forwarding value branches.

use super::{
    Assembler, Cond, MJ_SCR0, MJ_SCR1, MJ_SCR3, MJ_SLOTS, MJ_TIMEOUT, Opcode, Operand, RET0, RET1,
    ScalarOps, SlowSite, ZvalAbi, emit_drop_slot_already_guarded, emit_guard_scalar_slot,
    emit_read_owned_value, emit_store_bool_const, emit_store_undef, emit_truth_branch,
    is_readable_op, make_slow, scalar::emit_loaded_truth_branch,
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

    /// A non-null receiver stays live for the following access. Only the
    /// short-circuit edge consumes a temporary and writes the chain result.
    pub(super) fn nullsafe(&self, a: &mut Assembler, slow_sites: &mut Vec<SlowSite>, ip: usize) {
        use crate::compile::expr::{SC_EMPTY, SC_EXPR, SC_ISSET};
        let op = &self.oa.ops[ip];
        // An implicit receiver always continues to the access itself.
        if op.op1.is_unused() {
            return;
        }
        let target = op.jmp as usize;
        let (Operand::Cv(src) | Operand::Tmp(src), Operand::Tmp(dst)) = (op.op1, op.result) else {
            self.slow(a, ip);
            return;
        };
        if target <= ip || target >= self.labels.len() {
            self.slow(a, ip);
            return;
        }
        let abi = ZvalAbi::get();
        let slow = make_slow(a, slow_sites, ip, ip + 1);
        let null = a.label();
        let live = a.label();
        a.ldrb_slot(MJ_SCR0, MJ_SLOTS, src, MJ_SCR3);
        a.cmp_w_imm(MJ_SCR0, abi.tag_null.into());
        a.b_cond(Cond::Eq, null);
        if op.ext != SC_EXPR || matches!(op.op1, Operand::Tmp(_)) {
            a.cmp_w_imm(MJ_SCR0, abi.tag_undef.into());
            a.b_cond(Cond::Eq, null);
        }
        // The VM's temporary receiver read can register a GC root. Leave
        // that first release, undefined-variable warnings and refs to it.
        a.cmp_w_imm(MJ_SCR0, abi.tag_obj.into());
        a.b_cond(Cond::Ne, slow);
        a.ldr_slot_payload(MJ_SCR1, MJ_SLOTS, src, MJ_SCR3);
        a.ldr_w(MJ_SCR0, MJ_SCR1, abi.zobj_rc_delta + abi.zobj_gc_idx_off);
        a.cbnz_w(MJ_SCR0, live);
        a.b(slow);
        a.bind(null);
        // Null and Undef have no owner. With a reused TMP the result
        // store below also consumes the old value.
        if src != dst {
            emit_guard_scalar_slot(a, abi, MJ_SLOTS, dst, slow);
            if matches!(op.op1, Operand::Tmp(_)) {
                emit_store_undef(a, abi, MJ_SLOTS, src);
            }
        }
        let words = match op.ext & 3 {
            SC_ISSET => abi.raw_bool_false,
            SC_EMPTY => abi.raw_bool_true,
            _ => abi.raw_null,
        };
        a.slot_addr(MJ_SCR3, MJ_SLOTS, dst);
        a.store_constant_pair(MJ_SCR3, 0, words);
        a.b(self.labels[target]);
        a.bind(live);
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
                a.ldrb_slot(MJ_SCR0, MJ_SLOTS, src, MJ_SCR3);
                emit_loaded_truth_branch(a, abi, src, None, taken, fallback, slow);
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

#[cfg(test)]
mod tests {
    use crate::jit::FramelessState;

    #[test]
    fn silent_local_tests_and_nullsafe_chains_stay_frameless() {
        let _request = crate::RequestGuard::begin();
        let mut vm = crate::Vm::new();
        vm.capture_output();
        assert_eq!(
            vm.run_direct(
                r#"
                class Field { function __construct(public $value) {} }
                function check($x) {
                    if (isset($missing)) return 9;
                    if (!isset($x)) return 0;
                    if (empty($x)) return 1;
                    return 2;
                }
                function missing() { return empty($missing); }
                function readField($x) { return $x?->value; }
                function skipped($x) { return $x?->value?->read(throw new Exception); }
                function present($x) { return isset($x?->value); }
                function blank($x) { return empty($x?->value); }
                $obj = new Field(4);
                $sum = 0;
                for ($i = 0; $i < 120; ++$i) {
                    $sum += check(null) + check('0') + check('x');
                    $sum += readField($obj) + (readField(null) ?? 0);
                    $a = missing();
                    $b = skipped(null);
                    $c = present(null);
                    $d = blank(null);
                }
                echo $sum, ':', (int)$a, (int)is_null($b), (int)$c, (int)$d;
                "#
            ),
            0
        );
        assert_eq!(vm.take_output(), b"840:1101");
        for name in [
            "check",
            "missing",
            "readfield",
            "skipped",
            "present",
            "blank",
        ] {
            let jit = vm.functions[name.as_bytes()].op_array().unwrap().jit();
            assert_ne!(jit.frameless_entry.get(), 0, "{name}");
            let state = jit.frameless_state.borrow();
            let FramelessState::Compiled(f) = &*state else {
                panic!("{name}")
            };
            assert_eq!(f.meta.exit_score.get(), 0, "{name}");
        }
    }
}
