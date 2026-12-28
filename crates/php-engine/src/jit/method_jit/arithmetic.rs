//! Numeric operators, local increments and compound assignments.

use super::{
    ARG0, ARG1, ARG2, ARG3, ARG4, ARG5, Assembler, CALL_TMP, Cond, MJ_SCR0, MJ_SCR1, MJ_SCR2,
    MJ_SCR3, MJ_SCR4, MJ_SCR5, MJ_SLOTS, MJ_VM, Opcode, Operand, RET0, ScalarOps, SlowSite,
    ZvalAbi, array_literal::fresh_array_lhs, emit_guard_scalar_slot, emit_load_long_or_slow,
    emit_operand_ptr, emit_store_undef, is_readable_op, jit_append_string, jit_append_string_tmp,
    jit_binary_arith, jit_step_ref_long, make_dtor_exit, make_slow,
};

impl ScalarOps<'_> {
    pub(super) fn binary(&self, a: &mut Assembler, slow_sites: &mut Vec<SlowSite>, ip: usize) {
        let abi = ZvalAbi::get();
        let op = &self.oa.ops[ip];
        let literals = &self.oa.literals;
        if let Operand::Tmp(dst) = op.result
            && is_readable_op(op.op1)
            && is_readable_op(op.op2)
        {
            let slow = make_slow(a, slow_sites, ip, ip + 1);
            if op.op1 != op.result && op.op2 != op.result {
                emit_guard_scalar_slot(a, abi, MJ_SLOTS, dst, slow);
            }
            let float_kind = match op.code {
                Opcode::Add => Some(0u64),
                Opcode::Sub => Some(1u64),
                Opcode::Mul => Some(2u64),
                _ => None,
            };
            let lbl_num_fallback = if float_kind.is_some() {
                a.label()
            } else {
                slow
            };
            let lbl_arith_done = a.label();
            emit_load_long_or_slow(a, abi, literals, op.op1, MJ_SCR0, MJ_SCR3, lbl_num_fallback);
            emit_load_long_or_slow(a, abi, literals, op.op2, MJ_SCR1, MJ_SCR3, lbl_num_fallback);
            match op.code {
                Opcode::Add => {
                    a.adds(MJ_SCR2, MJ_SCR0, MJ_SCR1);
                    a.b_cond(Cond::Vs, lbl_num_fallback);
                }
                Opcode::Sub => {
                    a.subs(MJ_SCR2, MJ_SCR0, MJ_SCR1);
                    a.b_cond(Cond::Vs, lbl_num_fallback);
                }
                Opcode::Mul => {
                    a.mul_checked(
                        MJ_SCR2,
                        MJ_SCR0,
                        MJ_SCR1,
                        MJ_SCR3,
                        MJ_SCR4,
                        MJ_SCR5,
                        lbl_num_fallback,
                    );
                }
                Opcode::Mod => {
                    a.smod_checked(MJ_SCR0, MJ_SCR0, MJ_SCR1, MJ_SCR2, lbl_num_fallback);
                    a.mov(MJ_SCR2, MJ_SCR0);
                }
                Opcode::Sl | Opcode::Sr => {
                    // Native shifts mask the count. Leave negative and
                    // oversized counts to PHP's shift handler.
                    a.cmp_imm(MJ_SCR1, 64);
                    a.b_cond(Cond::Hs, slow);
                    if op.code == Opcode::Sl {
                        a.lslv(MJ_SCR2, MJ_SCR0, MJ_SCR1);
                    } else {
                        a.asrv(MJ_SCR2, MJ_SCR0, MJ_SCR1);
                    }
                }
                Opcode::BwAnd => a.and(MJ_SCR2, MJ_SCR0, MJ_SCR1),
                Opcode::BwOr => a.orr(MJ_SCR2, MJ_SCR0, MJ_SCR1),
                _ => a.eor(MJ_SCR2, MJ_SCR0, MJ_SCR1),
            }
            if let Operand::Tmp(t) = op.op1
                && t != dst
            {
                emit_store_undef(a, abi, MJ_SLOTS, t);
            }
            if let Operand::Tmp(t) = op.op2
                && t != dst
            {
                emit_store_undef(a, abi, MJ_SLOTS, t);
            }
            a.mov_imm64(MJ_SCR0, abi.raw_long_tag_word);
            a.stp_slot(MJ_SCR0, MJ_SCR2, MJ_SLOTS, dst, MJ_SCR3);
            if let Some(fk) = float_kind {
                a.b(lbl_arith_done);
                a.bind(lbl_num_fallback);
                emit_operand_ptr(a, op.op1, ARG0);
                emit_operand_ptr(a, op.op2, ARG1);
                a.mov_imm64(ARG2, fk);
                // The destination is scalar or reuses a consumed
                // temporary. The helper can publish directly into it.
                a.slot_addr(ARG3, MJ_SLOTS, dst);
                let operands = u64::from(matches!(op.op1, Operand::Cv(_)))
                    | (u64::from(matches!(op.op2, Operand::Cv(_))) << 1)
                    | (u64::from(matches!(op.op1, Operand::Tmp(_))) << 2)
                    | (u64::from(matches!(op.op2, Operand::Tmp(_))) << 3)
                    | (u64::from(
                        op.code == Opcode::Add && fresh_array_lhs(&self.oa.ops, ip, self.targets),
                    ) << 4);
                a.mov_imm64(ARG4, operands);
                a.mov(ARG5, MJ_VM);
                a.call_abs(CALL_TMP, jit_binary_arith as *const () as usize);
                a.cbz(RET0, slow);
                if op.code == Opcode::Add {
                    let exit = make_dtor_exit(a, slow_sites, ip + 1);
                    a.cmp_imm(RET0, 2);
                    a.b_cond(Cond::Eq, exit);
                }
                if let Operand::Tmp(t) = op.op1
                    && t != dst
                {
                    emit_store_undef(a, abi, MJ_SLOTS, t);
                }
                if let Operand::Tmp(t) = op.op2
                    && t != dst
                {
                    emit_store_undef(a, abi, MJ_SLOTS, t);
                }
                a.bind(lbl_arith_done);
            }
        } else {
            self.slow(a, ip);
        }
    }

    pub(super) fn step(&self, a: &mut Assembler, slow_sites: &mut Vec<SlowSite>, ip: usize) {
        let abi = ZvalAbi::get();
        let op = &self.oa.ops[ip];
        if let Operand::Cv(cv) = op.op1 {
            let slow = make_slow(a, slow_sites, ip, ip + 1);
            if let Operand::Tmp(dst) = op.result {
                emit_guard_scalar_slot(a, abi, MJ_SLOTS, dst, slow);
            }
            let check_ref = op.result.is_unused().then(|| a.label());
            a.ldrb_slot(MJ_SCR0, MJ_SLOTS, cv, MJ_SCR3);
            a.cmp_w_imm(MJ_SCR0, abi.tag_long as u16);
            a.b_cond(Cond::Ne, check_ref.unwrap_or(slow));
            a.ldr_slot_payload(MJ_SCR0, MJ_SLOTS, cv, MJ_SCR3);
            let is_inc = matches!(op.code, Opcode::PreInc | Opcode::PostInc);
            if is_inc {
                a.adds_imm(MJ_SCR1, MJ_SCR0, 1);
            } else {
                a.subs_imm(MJ_SCR1, MJ_SCR0, 1);
            }
            a.b_cond(Cond::Vs, slow);
            a.mov_imm64(MJ_SCR2, abi.raw_long_tag_word);
            a.stp_slot(MJ_SCR2, MJ_SCR1, MJ_SLOTS, cv, MJ_SCR3);
            if let Operand::Tmp(dst) = op.result {
                let res = if matches!(op.code, Opcode::PostInc | Opcode::PostDec) {
                    MJ_SCR0
                } else {
                    MJ_SCR1
                };
                a.stp_slot(MJ_SCR2, res, MJ_SLOTS, dst, MJ_SCR3);
            }
            if let Some(check_ref) = check_ref {
                let done = a.label();
                a.b(done);
                a.bind(check_ref);
                a.slot_addr(ARG0, MJ_SLOTS, cv);
                a.mov_imm64(ARG1, if is_inc { 1 } else { u64::MAX });
                a.call_abs(CALL_TMP, jit_step_ref_long as *const () as usize);
                a.cbz(RET0, slow);
                a.bind(done);
            }
        } else {
            self.slow(a, ip);
        }
    }

    pub(super) fn append(
        &self,
        a: &mut Assembler,
        slow_sites: &mut Vec<SlowSite>,
        ip: usize,
        cv: u32,
    ) {
        let abi = ZvalAbi::get();
        let op = &self.oa.ops[ip];
        // CVs and temporaries share the slot array. Keep self-append
        // on the normal path so the helper can borrow distinct slots.
        let slow = make_slow(a, slow_sites, ip, ip + 1);
        // References and conversions should go straight to the VM.
        for operand in [op.op1, op.op2] {
            if let Operand::Cv(i) | Operand::Tmp(i) = operand {
                a.ldrb_slot(MJ_SCR0, MJ_SLOTS, i, MJ_SCR3);
                a.cmp_w_imm(MJ_SCR0, abi.str_tag_limit as u16);
                a.b_cond(Cond::Hs, slow);
            }
        }
        a.slot_addr(ARG0, MJ_SLOTS, cv);
        emit_operand_ptr(a, op.op2, ARG1);
        let helper = if matches!(op.op2, Operand::Tmp(_)) {
            jit_append_string_tmp as *const ()
        } else {
            jit_append_string as *const ()
        };
        a.call_abs(CALL_TMP, helper as usize);
        a.cbz(RET0, slow);
    }

    pub(super) fn update(
        &self,
        a: &mut Assembler,
        slow_sites: &mut Vec<SlowSite>,
        ip: usize,
        cv: u32,
    ) {
        let abi = ZvalAbi::get();
        let op = &self.oa.ops[ip];
        let literals = &self.oa.literals;
        let slow = make_slow(a, slow_sites, ip, ip + 1);
        a.ldrb_slot(MJ_SCR0, MJ_SLOTS, cv, MJ_SCR3);
        a.cmp_w_imm(MJ_SCR0, abi.tag_long as u16);
        a.b_cond(Cond::Ne, slow);
        emit_load_long_or_slow(a, abi, literals, op.op2, MJ_SCR1, MJ_SCR3, slow);
        a.ldr_slot_payload(MJ_SCR0, MJ_SLOTS, cv, MJ_SCR3);
        if op.ext == Opcode::Add as u32 {
            a.adds(MJ_SCR2, MJ_SCR0, MJ_SCR1);
        } else {
            a.subs(MJ_SCR2, MJ_SCR0, MJ_SCR1);
        }
        a.b_cond(Cond::Vs, slow);
        if let Operand::Tmp(t) = op.op2 {
            emit_store_undef(a, abi, MJ_SLOTS, t);
        }
        a.mov_imm64(MJ_SCR0, abi.raw_long_tag_word);
        a.stp_slot(MJ_SCR0, MJ_SCR2, MJ_SLOTS, cv, MJ_SCR3);
    }
}
