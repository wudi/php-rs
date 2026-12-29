//! Numeric operators, local increments and compound assignments.

use super::{
    ARG0, ARG1, ARG2, ARG3, ARG4, ARG5, Assembler, CALL_TMP, Cond, Label, MJ_SCR0, MJ_SCR1,
    MJ_SCR2, MJ_SCR3, MJ_SCR4, MJ_SCR5, MJ_SLOTS, MJ_VM, Opcode, Operand, RET0, RET1, ScalarOps,
    SlowSite, Zval, ZvalAbi, array_literal::fresh_array_lhs, emit_guard_scalar_slot,
    emit_load_long_or_slow, emit_operand_ptr, emit_retain_plain, emit_store_undef, is_readable_op,
    jit_append_string, jit_append_string_tmp, jit_binary_arith, make_dtor_exit, make_slow,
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
            emit_integer_op(a, op.code, lbl_num_fallback);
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
                a.mov(ARG0, MJ_VM);
                a.slot_addr(ARG1, MJ_SLOTS, cv);
                a.mov_imm64(ARG2, 0);
                a.mov_imm64(ARG3, if is_inc { 1 } else { u64::MAX });
                a.mov_imm64(ARG4, 0);
                a.call_abs(
                    CALL_TMP,
                    crate::jit::abi::jit_update_ref::<true> as *const () as usize,
                );
                a.cbz(RET0, slow);
                a.bind(done);
            }
        } else {
            self.slow(a, ip);
        }
    }

    /// A miss must preserve both inputs, including a temporary reused
    /// for the expression result. Unsupported updates keep their VM entry.
    pub(super) fn update(
        &self,
        a: &mut Assembler,
        slow_sites: &mut Vec<SlowSite>,
        ip: usize,
        cv: u32,
    ) -> bool {
        let abi = ZvalAbi::get();
        let op = &self.oa.ops[ip];
        let code = crate::vm::paths::opcode_from_ext(op.ext);
        if code as u32 != op.ext
            || matches!(code, Opcode::Div | Opcode::Pow)
            || op.op2 == Operand::Tmp(cv)
            || op.result == Operand::Tmp(cv)
        {
            return false;
        }
        let slow = make_slow(a, slow_sites, ip, ip + 1);
        if let Operand::Tmp(dst) = op.result
            && op.result != op.op2
        {
            emit_guard_scalar_slot(a, abi, MJ_SLOTS, dst, slow);
        }
        if code == Opcode::Concat {
            a.slot_addr(ARG0, MJ_SLOTS, cv);
            let helper = if op.op1 == op.op2 {
                append_self as *const ()
            } else {
                emit_operand_ptr(a, op.op2, ARG1);
                match op.op2 {
                    Operand::Tmp(_) => append_temporary as *const (),
                    Operand::Const(i) if matches!(self.oa.literals[i as usize], Zval::Str(_)) => {
                        a.mov_imm64(super::ARG2, 0);
                        crate::jit::abi::jit_concat_zvals::<true, false, false> as *const ()
                    }
                    _ => append_scalar as *const (),
                }
            };
            a.call_abs(CALL_TMP, helper as usize);
            a.cbz(RET0, slow);
            if let Operand::Tmp(dst) = op.result {
                a.ldp_slot(RET0, RET1, MJ_SLOTS, cv, MJ_SCR3);
                emit_retain_plain(a, abi, 0xffff);
                a.stp_slot(RET0, RET1, MJ_SLOTS, dst, MJ_SCR3);
            }
            return true;
        }

        let literals = &self.oa.literals;
        emit_load_long_or_slow(a, abi, literals, op.op1, MJ_SCR0, MJ_SCR3, slow);
        emit_load_long_or_slow(a, abi, literals, op.op2, MJ_SCR1, MJ_SCR3, slow);
        emit_integer_op(a, code, slow);
        if let Operand::Tmp(t) = op.op2
            && op.result != op.op2
        {
            emit_store_undef(a, abi, MJ_SLOTS, t);
        }
        a.mov_imm64(MJ_SCR0, abi.raw_long_tag_word);
        a.stp_slot(MJ_SCR0, MJ_SCR2, MJ_SLOTS, cv, MJ_SCR3);
        if let Operand::Tmp(dst) = op.result {
            a.stp_slot(MJ_SCR0, MJ_SCR2, MJ_SLOTS, dst, MJ_SCR3);
        }
        true
    }
}

/// Binary operators and local updates use the same register and trap guards.
fn emit_integer_op(a: &mut Assembler, code: Opcode, slow: Label) {
    match code {
        Opcode::Add => {
            a.adds(MJ_SCR2, MJ_SCR0, MJ_SCR1);
            a.b_cond(Cond::Vs, slow);
        }
        Opcode::Sub => {
            a.subs(MJ_SCR2, MJ_SCR0, MJ_SCR1);
            a.b_cond(Cond::Vs, slow);
        }
        Opcode::Mul => {
            a.mul_checked(MJ_SCR2, MJ_SCR0, MJ_SCR1, MJ_SCR3, MJ_SCR4, MJ_SCR5, slow);
        }
        Opcode::Mod => {
            a.smod_checked(MJ_SCR0, MJ_SCR0, MJ_SCR1, MJ_SCR2, slow);
            a.mov(MJ_SCR2, MJ_SCR0);
        }
        Opcode::Sl | Opcode::Sr => {
            // Native shifts mask the count. Leave negative and
            // oversized counts to PHP's shift handler.
            a.cmp_imm(MJ_SCR1, 64);
            a.b_cond(Cond::Hs, slow);
            if code == Opcode::Sl {
                a.lslv(MJ_SCR2, MJ_SCR0, MJ_SCR1);
            } else {
                a.asrv(MJ_SCR2, MJ_SCR0, MJ_SCR1);
            }
        }
        Opcode::BwAnd => a.and(MJ_SCR2, MJ_SCR0, MJ_SCR1),
        Opcode::BwOr => a.orr(MJ_SCR2, MJ_SCR0, MJ_SCR1),
        Opcode::BwXor => a.eor(MJ_SCR2, MJ_SCR0, MJ_SCR1),
        _ => unreachable!(),
    }
}

extern "C" fn append_self(dst: &mut Zval) -> usize {
    let Zval::Str(text) = dst else { return 0 };
    let suffix = Zval::Str(text.clone());
    jit_append_string(dst, &suffix)
}

extern "C" fn append_temporary(dst: &mut Zval, rhs: &mut Zval) -> usize {
    if matches!(rhs, Zval::Str(_)) {
        return jit_append_string_tmp(dst, rhs);
    }
    if append_scalar(dst, rhs) == 0 {
        return 0;
    }
    *rhs = Zval::Undef;
    1
}

/// Only convert values that cannot warn or invoke user code. Check room
/// before allocating the suffix, then let the append guard check growth.
extern "C" fn append_scalar(dst: &mut Zval, rhs: &Zval) -> usize {
    use crate::zval::ZStr;
    if !matches!(dst, Zval::Str(_)) {
        return 0;
    }
    let suffix = match rhs {
        Zval::Str(_) => return jit_append_string(dst, rhs),
        Zval::Long(n) if crate::mem::has_string_result_headroom(20) => ZStr::from_integer(*n),
        Zval::Bool(true) if crate::mem::has_string_result_headroom(1) => ZStr::from("1"),
        Zval::Null | Zval::Bool(false) => ZStr::empty(),
        _ => return 0,
    };
    jit_append_string(dst, &Zval::Str(suffix))
}

#[cfg(test)]
mod tests {
    use crate::jit::{FramelessState, MethodState};

    #[test]
    fn local_updates_keep_their_native_entries() {
        let _request = crate::RequestGuard::begin();
        let mut vm = crate::Vm::new();
        vm.capture_output();
        assert_eq!(
            vm.run_direct(
                r#"
                function bits($n, $shift) {
                    $prior = ($n *= $shift + 1);
                    $n <<= $shift;
                    $n |= 3;
                    $n ^= 1;
                    $n &= 255;
                    $n >>= 1;
                    $n %= 11;
                    return ($n += $prior) - ($prior -= 1);
                }
                function appendParts($s, $n, $flag, $empty) {
                    $copy = ($s .= $n + 1);
                    $s .= $flag;
                    $s .= $empty;
                    $s .= $s;
                    return $copy . '/' . ($s .= '!');
                }
                function framedParts(&$calls, $s, $n) {
                    ++$calls;
                    $n <<= 2;
                    return $s .= ($n |= 1);
                }
                $calls = 0;
                for ($i = 0; $i < 140; ++$i) {
                    $a = bits(5, 2);
                    $b = appendParts('x', 41, true, null);
                    $c = framedParts($calls, 'v', 5);
                }
                echo $a, ':', $b, ':', $c, ':', $calls;
                "#
            ),
            0
        );
        assert_eq!(vm.take_output(), b"10:x42/x421x421!:v21:140");
        for name in ["bits", "appendparts"] {
            let jit = vm.functions[name.as_bytes()].op_array().unwrap().jit();
            assert_ne!(jit.frameless_entry.get(), 0, "{name}");
            let state = jit.frameless_state.borrow();
            let FramelessState::Compiled(f) = &*state else {
                panic!("{name}")
            };
            assert_eq!(f.meta.exit_score.get(), 0, "{name}");
        }
        let jit = vm.functions[b"framedparts".as_slice()]
            .op_array()
            .unwrap()
            .jit();
        assert!(matches!(
            *jit.method_state.borrow(),
            MethodState::Compiled(_)
        ));
    }
}
