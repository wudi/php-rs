//! Scalar casts, arithmetic, comparisons and truth branches shared by both calling conventions.

use super::{
    ARG0, ARG1, ARG2, Assembler, CALL_TMP, Cond, Label, MJ_SCR0, MJ_SCR1, MJ_SCR2, MJ_SCR3,
    MJ_SCR4, MJ_SCR5, MJ_SLOTS, Op, Opcode, Operand, RET0, RET1, Reg, Vm, Zval, ZvalAbi,
    emit_load_operand_tag, emit_operand_ptr, emit_store_undef, emit_strict_identity,
};
use crate::jit::abi::jit_scalar_cmp;

/// An identity cast owns a copy of a local, but can consume a temporary
/// in place. The ordinary cast handles conversions, references and NaNs.
/// A speculative string copy must still observe earlier allocation failures.
pub(super) fn emit_identity_cast(
    a: &mut Assembler,
    source: Operand,
    kind: u32,
    dst: u32,
    speculative: Option<&Vm<'_>>,
    done: Label,
    clone: Label,
) {
    use crate::compile::expr::{CAST_ARRAY, CAST_BOOL, CAST_LONG, CAST_STRING};
    let (Operand::Cv(slot) | Operand::Tmp(slot)) = source else {
        return;
    };
    let abi = ZvalAbi::get();
    let (tag, miss) = match kind {
        CAST_STRING => (abi.str_tag_limit, Cond::Hs),
        CAST_ARRAY => (abi.tag_arr, Cond::Ne),
        CAST_LONG => (abi.tag_long, Cond::Ne),
        CAST_BOOL => (abi.tag_bool, Cond::Ne),
        _ => return,
    };
    let convert = a.label();
    a.ldrb_slot(MJ_SCR0, MJ_SLOTS, slot, MJ_SCR3);
    a.cmp_w_imm(MJ_SCR0, tag as u16);
    a.b_cond(miss, convert);
    let owned = matches!(kind, CAST_STRING | CAST_ARRAY);
    if owned && let Some(vm) = speculative {
        a.mov_imm64(MJ_SCR0, vm.safepoint.as_ptr() as u64);
        a.ldrb(MJ_SCR0, MJ_SCR0, 0);
        a.cbnz_w(MJ_SCR0, convert);
    }
    if slot != dst {
        a.ldp_slot(RET0, RET1, MJ_SLOTS, slot, MJ_SCR3);
        if matches!(source, Operand::Tmp(_)) {
            emit_store_undef(a, abi, MJ_SLOTS, slot);
        } else if owned {
            a.bl(clone);
        }
        a.stp_slot(RET0, RET1, MJ_SLOTS, dst, MJ_SCR3);
    }
    a.b(done);
    a.bind(convert);
}

/// Ordinary comparisons consume both temporaries, while CASE retains the
/// subject. Route to the caller's cleanup only after both inputs are known
/// to be numbers or both are strings.
pub(super) fn emit_loose_comparison(
    a: &mut Assembler,
    abi: &ZvalAbi,
    literals: &[Zval],
    op: &Op,
    yes: Label,
    no: Label,
    slow: Label,
) {
    let (cond, kind) = match op.code {
        Opcode::IsSmaller => (Cond::Lt, 0),
        Opcode::IsSmallerOrEqual => (Cond::Le, 1),
        Opcode::IsEqual | Opcode::Case => (Cond::Eq, 2),
        Opcode::IsNotEqual => (Cond::Ne, 3),
        _ => unreachable!(),
    };
    // A literal without digits cannot be numeric. Once the other
    // operand is known to be a string, equality is byte equality.
    if matches!(op.code, Opcode::IsEqual | Opcode::IsNotEqual | Opcode::Case)
        && let (Operand::Const(i), other) | (other, Operand::Const(i)) = (op.op1, op.op2)
        && let Zval::Str(s) = &literals[i as usize]
        && !s.as_bytes().iter().any(u8::is_ascii_digit)
    {
        emit_load_operand_tag(a, literals, other, MJ_SCR0, MJ_SCR3);
        a.cmp_w_imm(MJ_SCR0, abi.str_tag_limit as u16);
        a.b_cond(Cond::Hs, slow);
        let (eq, ne) = if op.code == Opcode::IsNotEqual {
            (no, yes)
        } else {
            (yes, no)
        };
        emit_strict_identity(a, abi, literals, op.op1, op.op2, eq, ne, slow);
        return;
    }
    let can_be_long = |v| match v {
        Operand::Const(i) => matches!(literals[i as usize], Zval::Long(_)),
        _ => true,
    };
    if can_be_long(op.op1) && can_be_long(op.op2) {
        let fallback = a.label();
        emit_load_long_or_slow(a, abi, literals, op.op1, MJ_SCR0, MJ_SCR3, fallback);
        emit_load_long_or_slow(a, abi, literals, op.op2, MJ_SCR1, MJ_SCR3, fallback);
        a.cmp(MJ_SCR0, MJ_SCR1);
        a.b_cond(cond, yes);
        a.b(no);
        a.bind(fallback);
    }
    emit_operand_ptr(a, op.op1, ARG0);
    emit_operand_ptr(a, op.op2, ARG1);
    a.mov_imm64(ARG2, kind);
    a.call_abs(CALL_TMP, jit_scalar_cmp as *const () as usize);
    a.cmp_imm(RET0, 2);
    a.b_cond(Cond::Eq, slow);
    a.cbnz(RET0, yes);
    a.b(no);
}

/// PHP arithmetic converts booleans to 0 or 1. Keep strict comparisons,
/// indexing, other conversions and overflowing results on their own paths.
pub(super) fn emit_integer_argument(
    a: &mut Assembler,
    abi: &ZvalAbi,
    literals: &[Zval],
    code: Opcode,
    lhs: Operand,
    rhs: Operand,
    slow: Label,
) {
    for (op, dst) in [(lhs, MJ_SCR0), (rhs, MJ_SCR1)] {
        match op {
            Operand::Const(i) if let Zval::Bool(b) = literals[i as usize] => {
                a.mov_imm64(dst, u64::from(b));
            }
            Operand::Cv(i) | Operand::Tmp(i) => {
                let integer = a.label();
                let done = a.label();
                a.ldrb_slot(MJ_SCR3, MJ_SLOTS, i, MJ_SCR4);
                a.cmp_w_imm(MJ_SCR3, abi.tag_long as u16);
                a.b_cond(Cond::Eq, integer);
                a.cmp_w_imm(MJ_SCR3, abi.tag_bool as u16);
                a.b_cond(Cond::Ne, slow);
                a.slot_addr(MJ_SCR3, MJ_SLOTS, i);
                a.ldrb(dst, MJ_SCR3, abi.bool_byte_offset);
                a.b(done);
                a.bind(integer);
                a.ldr_slot_payload(dst, MJ_SLOTS, i, MJ_SCR4);
                a.bind(done);
            }
            _ => emit_load_long_or_slow(a, abi, literals, op, dst, MJ_SCR3, slow),
        }
    }
    match code {
        Opcode::Add | Opcode::Sub => {
            if code == Opcode::Add {
                a.adds(MJ_SCR2, MJ_SCR0, MJ_SCR1);
            } else {
                a.subs(MJ_SCR2, MJ_SCR0, MJ_SCR1);
            }
            a.b_cond(Cond::Vs, slow);
        }
        Opcode::Mul => a.mul_checked(MJ_SCR2, MJ_SCR0, MJ_SCR1, MJ_SCR3, MJ_SCR4, MJ_SCR5, slow),
        Opcode::Mod => {
            a.smod_checked(MJ_SCR0, MJ_SCR0, MJ_SCR1, MJ_SCR2, slow);
            a.mov(MJ_SCR2, MJ_SCR0);
        }
        _ => unreachable!(),
    }
}

pub(super) fn emit_load_long_or_slow(
    a: &mut Assembler,
    abi: &ZvalAbi,
    literals: &[Zval],
    op: Operand,
    dst: Reg,
    tmp: Reg,
    slow: Label,
) {
    match op {
        Operand::Const(i) => {
            if let Zval::Long(n) = literals[i as usize] {
                a.mov_imm64(dst, n as u64);
            } else {
                a.b(slow);
            }
        }
        Operand::Cv(i) | Operand::Tmp(i) => {
            a.ldrb_slot(tmp, MJ_SLOTS, i, MJ_SCR4);
            a.cmp_w_imm(tmp, abi.tag_long as u16);
            a.b_cond(Cond::Ne, slow);
            a.ldr_slot_payload(dst, MJ_SLOTS, i, MJ_SCR4);
        }
        _ => a.b(slow),
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn emit_truth_branch(
    a: &mut Assembler,
    abi: &ZvalAbi,
    literals: &[Zval],
    op: Operand,
    lbl_true: Label,
    lbl_false: Label,
    slow: Label,
    lbl_stub_drop: Label,
) {
    if let Operand::Const(ci) = op {
        let truth = match &literals[ci as usize] {
            Zval::Null => Some(false),
            Zval::Bool(b) => Some(*b),
            Zval::Long(n) => Some(*n != 0),
            Zval::Double(f) if f.is_finite() => Some(*f != 0.0),
            Zval::Str(s) => Some(!s.is_empty() && s.as_bytes() != b"0"),
            _ => None,
        };
        match truth {
            Some(true) => a.b(lbl_true),
            Some(false) => a.b(lbl_false),
            None => a.b(slow),
        }
        return;
    }

    let (slot, drop_tmp) = match op {
        Operand::Cv(i) => (i, None),
        Operand::Tmp(i) => (i, Some(lbl_stub_drop)),
        _ => {
            a.b(slow);
            return;
        }
    };
    a.ldrb_slot(MJ_SCR0, MJ_SLOTS, slot, MJ_SCR3);
    emit_loaded_truth_branch(a, abi, slot, drop_tmp, lbl_true, lbl_false, slow);
}

/// MJ_SCR0 holds the slot tag. A borrowed test leaves the slot intact. A consuming test
/// releases the temporary once its truth value is known.
pub(super) fn emit_loaded_truth_branch(
    a: &mut Assembler,
    abi: &ZvalAbi,
    slot_idx: u32,
    drop_tmp: Option<Label>,
    lbl_true: Label,
    lbl_false: Label,
    slow: Label,
) {
    let lbl_not_bool = a.label();
    a.cmp_w_imm(MJ_SCR0, abi.tag_bool as u16);
    a.b_cond(Cond::Ne, lbl_not_bool);
    a.slot_addr(MJ_SCR1, MJ_SLOTS, slot_idx);
    a.ldrb(MJ_SCR2, MJ_SCR1, abi.bool_byte_offset);
    if drop_tmp.is_some() {
        emit_store_undef(a, abi, MJ_SLOTS, slot_idx);
    }
    a.cbnz_w(MJ_SCR2, lbl_true);
    a.b(lbl_false);

    a.bind(lbl_not_bool);
    let stubs = a.truth_stubs.expect("method truth stubs");
    a.slot_addr(ARG0, MJ_SLOTS, slot_idx);
    a.call_abs(CALL_TMP, stubs[usize::from(drop_tmp.is_some())]);
    a.cmp_imm(RET0, 1);
    a.b_cond(Cond::Hi, slow);
    a.b_cond(Cond::Eq, lbl_true);
    a.b(lbl_false);
}
