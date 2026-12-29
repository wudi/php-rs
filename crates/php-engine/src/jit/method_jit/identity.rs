//! Strict identity, string dispatch and bounded byte comparisons.
//! All fallbacks borrow their operands until the caller commits the result.

use super::{
    ARG0, ARG1, ARG2, ARG3, ARG4, Assembler, CALL_TMP, Cond, Label, MJ_SCR0, MJ_SCR1, MJ_SCR2,
    MJ_SCR3, MJ_SCR4, MJ_SCR5, MJ_SLOTS, OFF_SCRATCH_ZVAL, RET0, SP, SlowSite, ZvalAbi,
    emit_guard_return_tag, emit_operand_ptr, make_slow, raw_zval_words,
};
use crate::jit::abi::{jit_array_identity, jit_str_eq_raw};
use crate::opcode::{OpArray, Opcode, Operand};
use crate::zval::Zval;

/// Both headers (SCR1, SCR3) have at least SCR4 bytes. Leave the original
/// operands intact on fallthrough for transferred buffers and long inputs.
fn emit_inline_bytes(a: &mut Assembler, suffix: bool, equal: Label, different: Label) {
    use crate::kernel::string::{BUFFER_BIN, HEADER_SIZE, PhpStringHeader};
    let fallback = a.label();
    a.cmp_w_imm(MJ_SCR4, 64);
    a.b_cond(Cond::Hi, fallback);
    for header in [MJ_SCR1, MJ_SCR3] {
        a.ldrb(
            MJ_SCR5,
            header,
            std::mem::offset_of!(PhpStringHeader, bin) as u32,
        );
        a.cmp_w_imm(MJ_SCR5, BUFFER_BIN as u16);
        a.b_cond(Cond::Eq, fallback);
    }
    if suffix {
        // SCR2 holds the zero-extended haystack length. Adjust the base
        // only after checking both real headers for transferred buffers.
        a.sub(MJ_SCR2, MJ_SCR2, MJ_SCR4);
        a.add(MJ_SCR1, MJ_SCR1, MJ_SCR2);
    }
    a.add_imm(ARG2, MJ_SCR1, HEADER_SIZE as u16);
    a.add_imm(ARG3, MJ_SCR3, HEADER_SIZE as u16);
    a.mov(ARG4, MJ_SCR4);
    a.cmp_bytes();
    a.b_cond(Cond::Eq, equal);
    a.b(different);
    a.bind(fallback);
}

/// Compare one length-checked word. SCR1 is the header, SCR2 the full
/// length for a suffix. A transferred buffer still needs the original pair.
fn emit_literal_word(a: &mut Assembler, text: &[u8], suffix: bool, fallback: Label) {
    use crate::kernel::string::{BUFFER_BIN, HEADER_SIZE, PhpStringHeader};
    a.ldrb(
        MJ_SCR4,
        MJ_SCR1,
        std::mem::offset_of!(PhpStringHeader, bin) as u32,
    );
    a.cmp_w_imm(MJ_SCR4, BUFFER_BIN as u16);
    a.b_cond(Cond::Eq, fallback);
    if suffix {
        a.add(MJ_SCR1, MJ_SCR1, MJ_SCR2);
        a.sub_imm(MJ_SCR1, MJ_SCR1, text.len() as u16);
    }
    let mut bytes = [0; 8];
    bytes[..text.len()].copy_from_slice(text);
    let value = u64::from_le_bytes(bytes);
    match text.len() {
        1 => a.ldrb(MJ_SCR4, MJ_SCR1, HEADER_SIZE as u32),
        2 => a.ldrh(MJ_SCR4, MJ_SCR1, HEADER_SIZE as u32),
        4 => a.ldr_w(MJ_SCR4, MJ_SCR1, HEADER_SIZE as u32),
        8 => a.ldr(MJ_SCR4, MJ_SCR1, HEADER_SIZE as u32),
        _ => unreachable!(),
    }
    if text.len() == 8 {
        a.mov_imm64(MJ_SCR5, value);
        a.cmp(MJ_SCR4, MJ_SCR5);
    } else {
        a.cmp_u32(MJ_SCR4, value as u32, MJ_SCR5);
    }
}

/// Borrow ARG0 and ARG1 until the surrounding span consumes its inputs.
/// All misses preserve both pointers, even when the target aliases scratch
/// registers with the argument registers used by the byte comparator.
pub(super) fn emit_string_edge(
    a: &mut Assembler,
    abi: &ZvalAbi,
    suffix: bool,
    needle: Option<&[u8]>,
    abort: Label,
) -> Label {
    use crate::kernel::string::PhpStringHeader;
    const LEN: u32 = std::mem::offset_of!(PhpStringHeader, len) as u32;
    let yes = a.label();
    let no = a.label();
    let done = a.label();
    let fallback = a.label();
    a.ldrb(MJ_SCR0, ARG0, 0);
    a.cmp_w_imm(MJ_SCR0, abi.str_tag_limit.into());
    a.b_cond(Cond::Hs, abort);
    a.ldr(MJ_SCR1, ARG0, 8);
    a.ldr_w(MJ_SCR2, MJ_SCR1, LEN);
    if let Some(bytes) = needle.filter(|s| matches!(s.len(), 1 | 2 | 4 | 8)) {
        a.cmp_w_imm(MJ_SCR2, bytes.len() as u16);
        a.b_cond(Cond::Lo, no);
        emit_literal_word(a, bytes, suffix, fallback);
        a.b_cond(Cond::Ne, no);
    } else {
        a.ldrb(MJ_SCR0, ARG1, 0);
        a.cmp_w_imm(MJ_SCR0, abi.str_tag_limit.into());
        a.b_cond(Cond::Hs, abort);
        a.ldr(MJ_SCR3, ARG1, 8);
        a.ldr_w(MJ_SCR4, MJ_SCR3, LEN);
        a.cmp_w(MJ_SCR4, MJ_SCR2);
        a.b_cond(Cond::Hi, no);
        emit_inline_bytes(a, suffix, yes, no);
        a.b(fallback);
    }
    a.bind(yes);
    a.store_constant_pair(SP, OFF_SCRATCH_ZVAL, abi.raw_bool_true);
    a.b(done);
    a.bind(no);
    a.store_constant_pair(SP, OFF_SCRATCH_ZVAL, abi.raw_bool_false);
    a.b(done);
    a.bind(fallback);
    done
}

/// Compare an already length-checked string in SCR0/SCR1 with a literal.
/// The op array owns the string for the lifetime of the compiled code.
fn emit_string_literal_eq(a: &mut Assembler, literal: &Zval, equal: Label) {
    let [tag, ptr] = raw_zval_words(literal);
    a.mov_imm64(MJ_SCR3, ptr);
    a.cmp(MJ_SCR1, MJ_SCR3);
    a.b_cond(Cond::Eq, equal);
    let different = a.label();
    let Zval::Str(text) = literal else {
        unreachable!()
    };
    // The length guard makes a load of exactly this width safe. Compare
    // binary literals without a second header probe or a byte-loop call.
    if matches!(text.len(), 1 | 2 | 4 | 8) {
        let fallback = a.label();
        emit_literal_word(a, text.as_bytes(), false, fallback);
        a.b_cond(Cond::Eq, equal);
        a.b(different);
        a.bind(fallback);
    } else if text.len() <= 64 {
        a.mov_imm64(MJ_SCR4, text.len() as u64);
        emit_inline_bytes(a, false, equal, different);
    }
    a.mov(ARG0, MJ_SCR0);
    a.mov(ARG1, MJ_SCR1);
    a.mov_imm64(ARG2, tag);
    a.mov(ARG3, MJ_SCR3);
    a.call_abs(CALL_TMP, jit_str_eq_raw as *const () as usize);
    a.cbnz(RET0, equal);
    a.bind(different);
}

/// A literal fixes the only tag that can match. Keep the dynamic operand
/// borrowed; its caller still owns any temporary cleanup on both edges.
fn emit_literal_identity(
    a: &mut Assembler,
    abi: &ZvalAbi,
    slot: u32,
    literal: &Zval,
    equal: Label,
    different: Label,
    slow: Label,
) -> bool {
    if !matches!(
        literal,
        Zval::Null | Zval::Bool(_) | Zval::Long(_) | Zval::Str(_)
    ) {
        return false;
    }
    a.ldp_slot(MJ_SCR0, MJ_SCR1, MJ_SLOTS, slot, MJ_SCR4);
    a.uxtb(MJ_SCR3, MJ_SCR0);
    emit_guard_return_tag(a, abi, None, slow);
    match literal {
        Zval::Null => a.cmp_w_imm(MJ_SCR3, abi.tag_null as u16),
        Zval::Bool(value) => {
            a.cmp_w_imm(MJ_SCR3, abi.tag_bool as u16);
            a.b_cond(Cond::Ne, different);
            a.slot_addr(MJ_SCR4, MJ_SLOTS, slot);
            a.ldrb(MJ_SCR3, MJ_SCR4, abi.bool_byte_offset);
            a.cmp_w_imm(MJ_SCR3, u16::from(*value));
        }
        Zval::Long(value) => {
            a.cmp_w_imm(MJ_SCR3, abi.tag_long as u16);
            a.b_cond(Cond::Ne, different);
            a.mov_imm64(MJ_SCR4, *value as u64);
            a.cmp(MJ_SCR1, MJ_SCR4);
        }
        Zval::Str(text) => {
            a.cmp_w_imm(MJ_SCR3, abi.str_tag_limit as u16);
            a.b_cond(Cond::Hs, different);
            a.ldr_w(MJ_SCR4, MJ_SCR1, 16);
            a.cmp_u32(MJ_SCR4, text.len() as u32, MJ_SCR5);
            if !text.is_empty() {
                a.b_cond(Cond::Ne, different);
                emit_string_literal_eq(a, literal, equal);
                a.b(different);
                return true;
            }
        }
        _ => unreachable!(),
    }
    a.b_cond(Cond::Eq, equal);
    a.b(different);
    true
}

/// For a small, validated strict string dispatch site, test the subject
/// once and share length checks. Equal-length arms stay in source order.
/// Frameless methods can jump directly to each arm without an IP table.
pub(super) fn emit_string_match(
    a: &mut Assembler,
    abi: &ZvalAbi,
    oa: &OpArray,
    ip: usize,
    targets: &[bool],
    labels: &[Label],
    slow_sites: &mut Vec<SlowSite>,
) -> Option<usize> {
    let subject = oa.ops[ip].op1;
    let (Operand::Cv(slot) | Operand::Tmp(slot)) = subject else {
        return None;
    };
    let mut end = ip;
    let mut arms = Vec::new();
    while let Some(case) = oa.ops.get(end)
        && case.code == Opcode::CaseStrict
    {
        // CaseDispatch already proved the common subject, JmpNz pairs and
        // forward targets. Bound the size of the emitted comparison chain.
        if arms.len() == 16 || case.result == subject {
            return None;
        }
        let Operand::Const(index) = case.op2 else {
            return None;
        };
        let literal @ Zval::Str(text) = oa.literals.get(index as usize)? else {
            return None;
        };
        arms.push((text.len(), literal, labels[oa.ops[end + 1].jmp as usize]));
        end += 2;
    }
    let &miss = labels.get(end)?;
    if targets[ip + 1..end].contains(&true) {
        return None;
    }
    arms.sort_by_key(|&(len, _, _)| len);
    let slow = make_slow(a, slow_sites, ip, ip + 1);
    a.ldp_slot(MJ_SCR0, MJ_SCR1, MJ_SLOTS, slot, MJ_SCR4);
    a.uxtb(MJ_SCR3, MJ_SCR0);
    emit_guard_return_tag(a, abi, None, slow);
    a.cmp_w_imm(MJ_SCR3, abi.str_tag_limit as u16);
    a.b_cond(Cond::Hs, miss);
    a.ldr_w(MJ_SCR4, MJ_SCR1, 16);
    for group in arms.chunk_by(|x, y| x.0 == y.0) {
        let next = a.label();
        a.cmp_u32(MJ_SCR4, group[0].0 as u32, MJ_SCR5);
        a.b_cond(Cond::Ne, next);
        for (i, &(_, literal, hit)) in group.iter().enumerate() {
            if i != 0 {
                // The previous byte comparison may have clobbered the pair.
                a.ldp_slot(MJ_SCR0, MJ_SCR1, MJ_SLOTS, slot, MJ_SCR4);
            }
            emit_string_literal_eq(a, literal, hit);
        }
        a.b(miss);
        a.bind(next);
    }
    Some(end)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn emit_strict_identity(
    a: &mut Assembler,
    abi: &ZvalAbi,
    literals: &[Zval],
    op1: Operand,
    op2: Operand,
    lbl_eq: Label,
    lbl_ne: Label,
    slow: Label,
) {
    if let (Operand::Cv(slot) | Operand::Tmp(slot), Operand::Const(index))
    | (Operand::Const(index), Operand::Cv(slot) | Operand::Tmp(slot)) = (op1, op2)
        && emit_literal_identity(
            a,
            abi,
            slot,
            &literals[index as usize],
            lbl_eq,
            lbl_ne,
            slow,
        )
    {
        return;
    }
    match op1 {
        Operand::Cv(i) | Operand::Tmp(i) => a.ldp_slot(MJ_SCR0, MJ_SCR1, MJ_SLOTS, i, MJ_SCR4),
        Operand::Const(i) => {
            let [w0, w1] = raw_zval_words(&literals[i as usize]);
            a.mov_imm64(MJ_SCR0, w0);
            a.mov_imm64(MJ_SCR1, w1);
        }
        _ => {
            a.b(slow);
            return;
        }
    }
    match op2 {
        Operand::Cv(i) | Operand::Tmp(i) => a.ldp_slot(MJ_SCR2, MJ_SCR3, MJ_SLOTS, i, MJ_SCR4),
        Operand::Const(i) => {
            let [w0, w1] = raw_zval_words(&literals[i as usize]);
            a.mov_imm64(MJ_SCR2, w0);
            a.mov_imm64(MJ_SCR3, w1);
        }
        _ => {
            a.b(slow);
            return;
        }
    }

    a.uxtb(MJ_SCR5, MJ_SCR2);
    a.uxtb(MJ_SCR4, MJ_SCR0);

    let ref_pair = matches!((op1, op2), (Operand::Cv(_), Operand::Cv(_))).then(|| a.label());
    for tag in [MJ_SCR4, MJ_SCR5] {
        a.cmp_w_imm(tag, abi.tag_undef as u16);
        a.b_cond(Cond::Eq, slow);
        a.cmp_w_imm(tag, abi.tag_ref as u16);
        a.b_cond(Cond::Eq, ref_pair.unwrap_or(slow));
    }

    let lbl_op1_not_str = a.label();
    a.cmp_w_imm(MJ_SCR4, abi.str_tag_limit as u16);
    a.b_cond(Cond::Hs, lbl_op1_not_str);
    a.cmp_w_imm(MJ_SCR5, abi.str_tag_limit as u16);
    a.b_cond(Cond::Hs, lbl_ne);
    a.cmp(MJ_SCR1, MJ_SCR3);
    a.b_cond(Cond::Eq, lbl_eq);
    a.ldr_w(MJ_SCR4, MJ_SCR1, 16);
    a.ldr_w(MJ_SCR5, MJ_SCR3, 16);
    a.cmp_w(MJ_SCR4, MJ_SCR5);
    a.b_cond(Cond::Ne, lbl_ne);
    emit_inline_bytes(a, false, lbl_eq, lbl_ne);
    a.mov(ARG0, MJ_SCR0);
    a.mov(ARG1, MJ_SCR1);
    a.mov(ARG2, MJ_SCR2);
    a.mov(ARG3, MJ_SCR3);
    a.call_abs(CALL_TMP, jit_str_eq_raw as *const () as usize);
    a.cbnz(RET0, lbl_eq);
    a.b(lbl_ne);

    a.bind(lbl_op1_not_str);
    a.cmp_w_imm(MJ_SCR5, abi.str_tag_limit as u16);
    a.b_cond(Cond::Lo, lbl_ne);
    a.cmp_w(MJ_SCR4, MJ_SCR5);
    a.b_cond(Cond::Ne, lbl_ne);

    a.cmp_w_imm(MJ_SCR4, abi.tag_null as u16);
    a.b_cond(Cond::Eq, lbl_eq);
    let lbl_not_long = a.label();
    a.cmp_w_imm(MJ_SCR4, abi.tag_long as u16);
    a.b_cond(Cond::Ne, lbl_not_long);
    a.cmp(MJ_SCR1, MJ_SCR3);
    a.b_cond(Cond::Eq, lbl_eq);
    a.b(lbl_ne);

    a.bind(lbl_not_long);
    let lbl_not_bool = a.label();
    a.cmp_w_imm(MJ_SCR4, abi.tag_bool as u16);
    a.b_cond(Cond::Ne, lbl_not_bool);
    let shift = ((abi.bool_byte_offset % 8) * 8) as u8;
    let (r_a, r_b) = if abi.bool_byte_offset < 8 {
        (MJ_SCR0, MJ_SCR2)
    } else {
        (MJ_SCR1, MJ_SCR3)
    };
    if shift > 0 {
        a.lsr_imm(MJ_SCR4, r_a, shift);
        a.lsr_imm(MJ_SCR5, r_b, shift);
    } else {
        a.mov(MJ_SCR4, r_a);
        a.mov(MJ_SCR5, r_b);
    }
    a.mov_imm64(MJ_SCR0, 1);
    a.and(MJ_SCR4, MJ_SCR4, MJ_SCR0);
    a.and(MJ_SCR5, MJ_SCR5, MJ_SCR0);
    a.cmp_w(MJ_SCR4, MJ_SCR5);
    a.b_cond(Cond::Eq, lbl_eq);
    a.b(lbl_ne);

    a.bind(lbl_not_bool);
    a.cmp_w_imm(MJ_SCR4, abi.tag_obj as u16);
    let not_object = a.label();
    a.b_cond(Cond::Ne, not_object);
    a.cmp(MJ_SCR1, MJ_SCR3);
    a.b_cond(Cond::Eq, lbl_eq);
    a.b(lbl_ne);

    a.bind(not_object);
    a.cmp_w_imm(MJ_SCR4, abi.tag_arr as u16);
    a.b_cond(Cond::Ne, slow);
    emit_operand_ptr(a, op1, ARG0);
    emit_operand_ptr(a, op2, ARG1);
    a.call_abs(
        CALL_TMP,
        jit_array_identity::<false, false> as *const () as usize,
    );
    a.cmp_imm(RET0, 2);
    a.b_cond(Cond::Eq, slow);
    a.cbnz(RET0, lbl_eq);
    a.b(lbl_ne);

    if let Some(label) = ref_pair {
        a.bind(label);
        if !abi.zref_fast_layout {
            a.b(slow);
            return;
        }
        // Each payload is a Long or a reference to one. A busy cell or
        // any other tag falls back before either operand is consumed.
        for (tag, payload) in [(MJ_SCR4, MJ_SCR1), (MJ_SCR5, MJ_SCR3)] {
            let ready = a.label();
            a.cmp_w_imm(tag, abi.tag_long.into());
            a.b_cond(Cond::Eq, ready);
            a.cmp_w_imm(tag, abi.tag_ref.into());
            a.b_cond(Cond::Ne, slow);
            a.ldr(MJ_SCR0, payload, abi.zref_rc_delta + abi.zref_borrow_off);
            a.cbnz(MJ_SCR0, slow);
            a.ldrb(tag, payload, abi.zref_rc_delta + abi.zref_val_off);
            a.cmp_w_imm(tag, abi.tag_long.into());
            a.b_cond(Cond::Ne, slow);
            a.ldr(payload, payload, abi.zref_rc_delta + abi.zref_val_off + 8);
            a.bind(ready);
        }
        a.cmp(MJ_SCR1, MJ_SCR3);
        a.b_cond(Cond::Eq, lbl_eq);
        a.b(lbl_ne);
    }
}
