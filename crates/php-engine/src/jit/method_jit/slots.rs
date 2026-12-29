//! Slot ownership, tag guards, and transfers between native registers and PHP values.

use super::{
    ARG0, ARG1, Assembler, Cond, InMask, Label, MJ_SCR0, MJ_SCR1, MJ_SCR3, MJ_SCR4, MJ_SCR5,
    MJ_SLOTS, MJ_THIS_PROPS, OFF_SCRATCH_ZVAL, Operand, OutsideMask, RET0, RET1, Reg, SP, Zval,
    ZvalAbi, load_lits,
};

/// Retain a value in RET0/RET1 after a guard has restricted its tag to
/// scalars, strings, arrays and objects. Only SCR4 is clobbered. A 32-bit
/// variable shift or bit test uses the low five bits of the tag word.
pub(super) fn emit_retain_plain(a: &mut Assembler, abi: &ZvalAbi, tags: u32) {
    emit_retain_pair(a, abi, tags, RET0, RET1);
}

pub(super) fn emit_retain_pair(a: &mut Assembler, abi: &ZvalAbi, tags: u32, word: Reg, owner: Reg) {
    debug_assert_eq!(tags & !plain_tag_mask(abi), 0);
    debug_assert!(![word, owner].contains(&MJ_SCR4));
    // String flag bit 2 denotes permanent storage. Every other owner in
    // this set has a verified strong count at offset zero of its payload.
    let counted = tags & (0x0f0f | (1 << abi.tag_arr) | (1 << abi.tag_obj));
    if counted == 0 {
        return;
    }
    #[cfg(feature = "jit-profile")]
    let start = a.byte_offset();
    let done = a.label();
    if tags & !0xffff == 0 {
        a.tbnz(word, 2, done);
    } else if counted != tags {
        a.mov_imm64(MJ_SCR4, u64::from(counted));
        a.test_bit_zero_near(MJ_SCR4, word, done);
    }
    a.ldr(MJ_SCR4, owner, 0);
    a.add_imm(MJ_SCR4, MJ_SCR4, 1);
    a.str(MJ_SCR4, owner, 0);
    a.bind(done);
    #[cfg(feature = "jit-profile")]
    a.span(start, "retain");
}

/// Prove that the old slot can retire without entering PHP or registering a
/// GC root. Only the commit variant decrements the count. Keep RET0/RET1
/// and the bucket pointer in SCR5 intact on both edges.
pub(super) fn emit_quiet_release<const COMMIT: bool>(
    a: &mut Assembler,
    abi: &ZvalAbi,
    base: Reg,
    slot: u32,
    miss: Label,
) {
    emit_release::<COMMIT, false>(a, abi, base, slot, miss);
}

pub(super) fn emit_receiver_release(a: &mut Assembler, abi: &ZvalAbi, slot: u32, miss: Label) {
    emit_release::<true, true>(a, abi, MJ_SLOTS, slot, miss);
}

pub(super) fn emit_release<const COMMIT: bool, const RECEIVER: bool>(
    a: &mut Assembler,
    abi: &ZvalAbi,
    base: Reg,
    slot: u32,
    miss: Label,
) {
    let done = a.label();
    let counted = a.label();
    a.ldrb_slot(MJ_SCR1, base, slot, MJ_SCR3);
    // A final owner or a new GC root needs the ordinary value write
    // with the key staged in its TMP.
    let buffered = a.label();
    if RECEIVER {
        let other = a.label();
        a.cmp_w_imm(MJ_SCR1, abi.tag_obj.into());
        a.b_cond(Cond::Ne, other);
        a.ldr_slot_payload(MJ_SCR3, base, slot, MJ_SCR4);
        a.ldr_w(MJ_SCR4, MJ_SCR3, abi.zobj_rc_delta + abi.zobj_gc_idx_off);
        a.cbz_w(MJ_SCR4, miss);
        a.b(buffered);
        a.bind(other);
    }
    a.branch_tag(MJ_SCR1, abi.scalar_tag_mask | 0xf0f0, MJ_SCR4, InMask(done));
    a.cmp_w_imm(MJ_SCR1, abi.str_tag_limit.into());
    a.b_cond(Cond::Lo, counted);
    a.cmp_w_imm(MJ_SCR1, abi.tag_arr.into());
    a.b_cond(Cond::Ne, miss);
    a.bind(counted);
    a.ldr_slot_payload(MJ_SCR3, base, slot, MJ_SCR4);
    a.bind(buffered);
    a.ldr(MJ_SCR4, MJ_SCR3, 0);
    a.cmp_imm(MJ_SCR4, 1);
    a.b_cond(Cond::Ls, miss);
    if COMMIT {
        a.sub_imm(MJ_SCR4, MJ_SCR4, 1);
        a.str(MJ_SCR4, MJ_SCR3, 0);
    }
    a.bind(done);
}

pub(super) fn is_readable_op(op: Operand) -> bool {
    matches!(op, Operand::Cv(_) | Operand::Tmp(_) | Operand::Const(_))
}

pub(super) fn is_inline_literal_copyable(val: &Zval) -> bool {
    matches!(
        val,
        Zval::Null | Zval::Bool(_) | Zval::Long(_) | Zval::Double(_) | Zval::Str(_)
    )
}

pub(super) fn raw_zval_words(val: &Zval) -> [u64; 2] {
    unsafe { std::ptr::read(val as *const Zval as *const [u64; 2]) }
}

impl Assembler {
    pub(super) fn load_scratch(&mut self, lo: Reg, hi: Reg) {
        self.ldp(lo, hi, SP, OFF_SCRATCH_ZVAL as i32);
    }

    pub(super) fn store_constant_pair(&mut self, base: Reg, offset: u32, words: [u64; 2]) {
        debug_assert!(base != MJ_SCR0 && base != MJ_SCR1);
        let lo = self.store_operand(MJ_SCR0, words[0]);
        let hi = self.store_operand(MJ_SCR1, words[1]);
        self.stp(lo, hi, base, offset as i32);
    }
}

pub(super) fn emit_store_undef(a: &mut Assembler, abi: &ZvalAbi, base: Reg, slot_idx: u32) {
    a.mov_imm64(MJ_SCR3, abi.raw_undef[0]);
    let hi = a.store_operand(MJ_SCR4, abi.raw_undef[1]);
    a.stp_slot(MJ_SCR3, hi, base, slot_idx, MJ_SCR5);
}

pub(super) fn emit_store_bool_const(
    a: &mut Assembler,
    abi: &ZvalAbi,
    base: Reg,
    slot_idx: u32,
    val: bool,
) {
    let raw = if val {
        abi.raw_bool_true
    } else {
        abi.raw_bool_false
    };
    a.mov_imm64(MJ_SCR3, raw[0]);
    let hi = a.store_operand(MJ_SCR4, raw[1]);
    a.stp_slot(MJ_SCR3, hi, base, slot_idx, MJ_SCR5);
}

pub(super) fn emit_operand_ptr(a: &mut Assembler, op: Operand, dst: Reg) {
    match op {
        Operand::Cv(i) | Operand::Tmp(i) => a.slot_addr(dst, MJ_SLOTS, i),
        Operand::Const(i) => {
            load_lits(a, dst);
            a.slot_addr(dst, dst, i);
        }
        _ => unreachable!(),
    }
}

pub(super) fn emit_load_operand_tag(
    a: &mut Assembler,
    literals: &[Zval],
    op: Operand,
    dst: Reg,
    tmp: Reg,
) {
    match op {
        Operand::Cv(i) | Operand::Tmp(i) => a.ldrb_slot(dst, MJ_SLOTS, i, tmp),
        Operand::Const(i) => {
            let tag = raw_zval_words(&literals[i as usize])[0] & 0xFF;
            a.mov_imm64(dst, tag);
        }
        _ => unreachable!(),
    }
}

pub(super) fn emit_load_const_cloned(
    a: &mut Assembler,
    abi: &ZvalAbi,
    val: &Zval,
    dst0: Reg,
    dst1: Reg,
    lbl_stub_clone: Label,
) {
    let [w0, w1] = raw_zval_words(val);
    a.mov_imm64(dst0, w0);
    a.mov_imm64(dst1, w1);
    if !matches!(
        val,
        Zval::Undef | Zval::Null | Zval::Bool(_) | Zval::Long(_) | Zval::Double(_)
    ) {
        let tag = (w0 & 0xFF) as u8;
        if tag < abi.str_tag_limit && (tag & 4) != 0 {
            // Immortal/static string: zero rc traffic!
        } else if tag < abi.str_tag_limit || tag == abi.tag_arr {
            a.ldr(MJ_SCR3, dst1, 0);
            a.add_imm(MJ_SCR3, MJ_SCR3, 1);
            a.str(MJ_SCR3, dst1, 0);
        } else {
            debug_assert!(dst0 == RET0 && dst1 == RET1);
            a.bl(lbl_stub_clone);
        }
    }
}

pub(super) fn emit_guard_scalar_slot(
    a: &mut Assembler,
    abi: &ZvalAbi,
    base: Reg,
    slot_idx: u32,
    slow: Label,
) {
    #[cfg(feature = "jit-profile")]
    let start = a.byte_offset();
    a.ldrb_slot(MJ_SCR0, base, slot_idx, MJ_SCR3);
    a.branch_tag(MJ_SCR0, abi.scalar_tag_mask, MJ_SCR1, OutsideMask(slow));
    #[cfg(feature = "jit-profile")]
    a.span(start, "guard");
}

pub(super) fn emit_guard_safe_overwrite_or_str(
    a: &mut Assembler,
    abi: &ZvalAbi,
    base: Reg,
    slot_idx: u32,
    slow: Label,
) {
    #[cfg(feature = "jit-profile")]
    let start = a.byte_offset();
    // Allow Undef/Null/Bool/Long/Double/Str/Arr/Obj (all < 32); reject Ref/Indirect/Res/Enum/Lazy.
    a.ldrb_slot(MJ_SCR0, base, slot_idx, MJ_SCR3);
    let safe_mask = abi.scalar_tag_mask | 0xFFFFu32 | (1u32 << abi.tag_arr) | (1u32 << abi.tag_obj);
    a.branch_tag(MJ_SCR0, safe_mask, MJ_SCR1, OutsideMask(slow));
    #[cfg(feature = "jit-profile")]
    a.span(start, "guard");
}

/// Overwrite `base[slot_idx]` with the owned new `Zval` in `(RET0, RET1)`, then
/// drop the previous value via `lbl_stub_drop`. If a destructor was queued/threw,
/// branches to `dtor_exit` (at `next_ip`, with the new value already installed).
pub(super) fn emit_overwrite_slot_and_drop(
    a: &mut Assembler,
    abi: &ZvalAbi,
    base: Reg,
    slot_idx: u32,
    lbl_stub_drop: Label,
    dtor_exit: Label,
) {
    // Keep the incoming pair in RET0/RET1 until the store. On AArch64
    // they alias ARG0/ARG1, so stage the old owner in separate registers
    // and prepare drop arguments only on the non-scalar path.
    debug_assert!(matches!(base, MJ_SLOTS | MJ_THIS_PROPS | MJ_SCR5));
    a.ldp_slot(MJ_SCR3, MJ_SCR4, base, slot_idx, MJ_SCR1);
    a.stp_slot(RET0, RET1, base, slot_idx, MJ_SCR1);
    let lbl_done = a.label();
    a.uxtb(MJ_SCR0, MJ_SCR3);
    a.branch_tag(MJ_SCR0, abi.scalar_tag_mask, MJ_SCR1, InMask(lbl_done));
    a.mov(ARG0, MJ_SCR3);
    a.mov(ARG1, MJ_SCR4);
    a.bl(lbl_stub_drop);
    a.cbnz(RET0, dtor_exit);
    a.bind(lbl_done);
}

pub(super) fn emit_drop_slot_already_guarded(
    a: &mut Assembler,
    abi: &ZvalAbi,
    base: Reg,
    slot_idx: u32,
    lbl_stub_drop: Label,
) {
    let lbl_done = a.label();
    a.ldrb_slot(MJ_SCR0, base, slot_idx, MJ_SCR3);
    a.branch_tag(MJ_SCR0, abi.scalar_tag_mask, MJ_SCR1, InMask(lbl_done));
    a.ldp_slot(ARG0, ARG1, base, slot_idx, MJ_SCR3);
    a.bl(lbl_stub_drop);
    a.bind(lbl_done);
}

pub(super) fn emit_check_and_drop_slot_safe(
    a: &mut Assembler,
    abi: &ZvalAbi,
    base: Reg,
    slot_idx: u32,
    slow: Label,
    lbl_stub_drop: Label,
) {
    emit_guard_safe_overwrite_or_str(a, abi, base, slot_idx, slow);
    emit_drop_slot_already_guarded(a, abi, base, slot_idx, lbl_stub_drop);
}

pub(super) fn emit_consume_two_tmps(
    a: &mut Assembler,
    abi: &ZvalAbi,
    op1: Operand,
    op2: Operand,
    lbl_stub_drop: Label,
) {
    if let Operand::Tmp(t) = op1 {
        emit_drop_slot_already_guarded(a, abi, MJ_SLOTS, t, lbl_stub_drop);
        emit_store_undef(a, abi, MJ_SLOTS, t);
    }
    if let Operand::Tmp(t) = op2
        && op2 != op1
    {
        emit_drop_slot_already_guarded(a, abi, MJ_SLOTS, t, lbl_stub_drop);
        emit_store_undef(a, abi, MJ_SLOTS, t);
    }
}

pub(super) fn plain_tag_mask(abi: &ZvalAbi) -> u32 {
    (abi.scalar_tag_mask & !(1u32 << abi.tag_undef))
        | 0xFFFFu32
        | (1u32 << abi.tag_arr)
        | (1u32 << abi.tag_obj)
}

pub(super) fn emit_guard_plain_value(
    a: &mut Assembler,
    abi: &ZvalAbi,
    literals: &[Zval],
    op: Operand,
    slow: Label,
) {
    match op {
        Operand::Const(ci) => {
            let v = &literals[ci as usize];
            if matches!(v, Zval::Undef | Zval::Ref(_) | Zval::Indirect(_)) {
                a.b(slow);
            }
        }
        Operand::Cv(i) | Operand::Tmp(i) => {
            a.ldrb_slot(MJ_SCR0, MJ_SLOTS, i, MJ_SCR3);
            a.branch_tag(MJ_SCR0, plain_tag_mask(abi), MJ_SCR1, OutsideMask(slow));
        }
        _ => a.b(slow),
    }
}

pub(super) fn emit_clone_slot(
    a: &mut Assembler,
    abi: &ZvalAbi,
    base: Reg,
    i: u32,
    lbl_stub_clone: Label,
) {
    a.ldp_slot(RET0, RET1, base, i, MJ_SCR3);
    let lbl_done = a.label();
    a.uxtb(MJ_SCR3, RET0);
    a.branch_tag(MJ_SCR3, abi.scalar_tag_mask, MJ_SCR4, InMask(lbl_done));
    a.bl(lbl_stub_clone);
    a.bind(lbl_done);
}

pub(super) fn emit_read_owned_value(
    a: &mut Assembler,
    abi: &ZvalAbi,
    literals: &[Zval],
    op: Operand,
    dst0: Reg,
    dst1: Reg,
    lbl_stub_clone: Label,
) {
    debug_assert!(dst0 == RET0 && dst1 == RET1);
    match op {
        Operand::Tmp(i) => {
            a.ldp_slot(RET0, RET1, MJ_SLOTS, i, MJ_SCR3);
            emit_store_undef(a, abi, MJ_SLOTS, i);
        }
        Operand::Cv(i) => emit_clone_slot(a, abi, MJ_SLOTS, i, lbl_stub_clone),
        Operand::Const(i) => {
            let lit = &literals[i as usize];
            if is_inline_literal_copyable(lit) {
                emit_load_const_cloned(a, abi, lit, RET0, RET1, lbl_stub_clone);
            } else {
                load_lits(a, MJ_SCR3);
                a.ldp_slot(RET0, RET1, MJ_SCR3, i, MJ_SCR4);
                a.bl(lbl_stub_clone);
            }
        }
        _ => unreachable!(),
    }
}
