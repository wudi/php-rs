//! Integer offsets on local arrays and strings. Keep both operands intact
//! until the fast read has succeeded, including when the key reuses the result.

use super::{
    ARG0, Assembler, CALL_TMP, Cond, Label, MJ_SCR0, MJ_SCR1, MJ_SCR2, MJ_SCR3, MJ_SCR4, MJ_SCR5,
    MJ_SLOTS, Op, Opcode, Operand, OutsideMask, RET0, RET1, Zval, ZvalAbi, emit_load_long_or_slow,
    emit_retain_plain, emit_store_bool_const, emit_store_undef, plain_tag_mask,
};
use crate::jit::abi::jit_packed_read_view;

pub(super) fn integer_offset_candidate(literals: &[Zval], key: Operand) -> bool {
    match key {
        Operand::Const(i) => matches!(literals[i as usize], Zval::Long(_)),
        Operand::Cv(_) | Operand::Tmp(_) => true,
        _ => false,
    }
}

/// Read an inline byte from the live header in SCR2. Normalize negative
/// offsets before the unsigned comparison, so even i64::MIN misses safely.
/// A transferred buffer uses the ordinary read with its separate byte pointer.
fn emit_byte(a: &mut Assembler, abi: &ZvalAbi, literals: &[Zval], key: Operand, fallback: Label) {
    use crate::kernel::string::{BUFFER_BIN, PhpStringHeader};
    emit_load_long_or_slow(a, abi, literals, key, MJ_SCR1, MJ_SCR0, fallback);
    a.ldr_w(
        MJ_SCR0,
        MJ_SCR2,
        std::mem::offset_of!(PhpStringHeader, len) as u32,
    );
    match key {
        Operand::Const(i) => {
            if matches!(literals[i as usize], Zval::Long(n) if n < 0) {
                a.add(MJ_SCR1, MJ_SCR1, MJ_SCR0);
            }
        }
        _ => {
            let positive = a.label();
            a.tbz(MJ_SCR1, 63, positive);
            a.add(MJ_SCR1, MJ_SCR1, MJ_SCR0);
            a.bind(positive);
        }
    }
    a.cmp(MJ_SCR1, MJ_SCR0);
    a.b_cond(Cond::Hs, fallback);
    a.ldrb(
        MJ_SCR0,
        MJ_SCR2,
        std::mem::offset_of!(PhpStringHeader, bin) as u32,
    );
    a.cmp_w_imm(MJ_SCR0, BUFFER_BIN as u16);
    a.b_cond(Cond::Eq, fallback);
    a.add(MJ_SCR2, MJ_SCR2, MJ_SCR1);
    a.ldrb(MJ_SCR1, MJ_SCR2, size_of::<PhpStringHeader>() as u32);
}

/// A successful offset already supplies exactly one byte. Keep the path
/// intact on a miss so PHP handles conversions, objects and diagnostics.
pub(super) fn emit_ordinal(
    a: &mut Assembler,
    abi: &ZvalAbi,
    literals: &[Zval],
    src: u32,
    key: Operand,
    fallback: Label,
) {
    a.ldrb_slot(MJ_SCR0, MJ_SLOTS, src, MJ_SCR3);
    a.cmp_w_imm(MJ_SCR0, abi.str_tag_limit.into());
    a.b_cond(Cond::Hs, fallback);
    a.ldr_slot_payload(MJ_SCR2, MJ_SLOTS, src, MJ_SCR3);
    emit_byte(a, abi, literals, key, fallback);
    a.mov_imm64(MJ_SCR0, abi.raw_long_tag_word);
    a.stp(MJ_SCR0, MJ_SCR1, super::SP, super::OFF_SCRATCH_ZVAL as i32);
}

pub(super) fn emit_string_offset(
    a: &mut Assembler,
    abi: &ZvalAbi,
    literals: &[Zval],
    key: Operand,
    dst: u32,
    fallback: Label,
) {
    emit_byte(a, abi, literals, key, fallback);
    a.mov_imm64(MJ_SCR3, crate::jit::abi::BYTE_STRINGS.as_ptr() as u64);
    a.add_lsl(MJ_SCR3, MJ_SCR3, MJ_SCR1, 4);
    a.ldp_slot(RET0, RET1, MJ_SCR3, 0, MJ_SCR4);
    a.stp_slot(RET0, RET1, MJ_SLOTS, dst, MJ_SCR3);
    if let Operand::Tmp(t) = key
        && t != dst
    {
        emit_store_undef(a, abi, MJ_SLOTS, t);
    }
}

/// Reuse the first successful read on the non-null edge of a strict test.
/// Only the native string and packed paths prove a callback-free offset.
/// Keep the comparison and both reads available for independent entry.
pub(super) struct RepeatRead {
    test: u32,
    after: Label,
}

impl RepeatRead {
    pub(super) fn analyze(
        ops: &[Op],
        literals: &[Zval],
        ip: usize,
        labels: &[Label],
    ) -> Option<Self> {
        let first = ops.get(ip)?;
        if first.code != Opcode::FetchDimR
            || !matches!(first.op2, Operand::Const(_) | Operand::Cv(_))
        {
            return None;
        }
        let at = super::call_result::defined_target(ops, literals, ip)?;
        let second = ops.get(at)?;
        let Operand::Tmp(test) = ops.get(ip + 1)?.result else {
            return None;
        };
        (second.code == first.code
            && second.op1 == first.op1
            && super::guarded_read::same_key(literals, first.op2, second.op2)
            && second.result == first.result)
            .then_some(Self {
                test,
                after: *labels.get(at + 1)?,
            })
    }

    fn emit(self, a: &mut Assembler, abi: &ZvalAbi, dst: u32, ordinary: Label) {
        // A discarded object may notify the collector. Forward only scalar
        // values and strings, keeping the first read's owner in its TMP.
        if self.test != dst {
            a.ldrb_slot(MJ_SCR0, MJ_SLOTS, self.test, MJ_SCR3);
            a.cmp_w_imm(MJ_SCR0, abi.tag_undef.into());
            a.b_cond(Cond::Ne, ordinary);
        }
        a.ldrb_slot(MJ_SCR0, MJ_SLOTS, dst, MJ_SCR3);
        let tags = (abi.scalar_tag_mask | 0xffff) & !(1 << abi.tag_null | 1 << abi.tag_undef);
        a.branch_tag(MJ_SCR0, tags, MJ_SCR1, OutsideMask(ordinary));
        a.b(self.after);
    }
}

pub(super) struct IntegerOffset {
    src: u32,
    key: Operand,
    dst: u32,
    isset: bool,
}

impl IntegerOffset {
    pub(super) fn analyze(op: &Op, literals: &[Zval]) -> Option<Self> {
        let (Operand::Cv(src), key, Operand::Tmp(dst)) = (op.op1, op.op2, op.result) else {
            return None;
        };
        let isset = match op.code {
            Opcode::FetchDimR | Opcode::FetchDimIs => false,
            Opcode::IssetIsEmptyDimObj if op.ext & 1 == 0 => true,
            _ => return None,
        };
        (src != dst && integer_offset_candidate(literals, key)).then_some(Self {
            src,
            key,
            dst,
            isset,
        })
    }

    pub(super) fn emit(
        &self,
        a: &mut Assembler,
        abi: &ZvalAbi,
        literals: &[Zval],
        done: Label,
        repeat: Option<RepeatRead>,
    ) {
        let miss = a.label();
        let hit = repeat.as_ref().map_or(done, |_| a.label());
        a.ldrb_slot(MJ_SCR0, MJ_SLOTS, self.src, MJ_SCR3);
        if !self.isset {
            let array = a.label();
            a.cmp_w_imm(MJ_SCR0, abi.str_tag_limit.into());
            a.b_cond(Cond::Hs, array);
            a.ldr_slot_payload(MJ_SCR2, MJ_SLOTS, self.src, MJ_SCR3);
            emit_string_offset(a, abi, literals, self.key, self.dst, miss);
            a.b(hit);
            a.bind(array);
        }
        // Larger literals still use the string path above, but cannot be
        // encoded as a portable immediate in the packed bounds check.
        let encodable = match self.key {
            Operand::Const(i) => matches!(literals[i as usize], Zval::Long(0..=4095)),
            _ => true,
        };
        if abi.slot_inline_matches_zval && encodable {
            a.cmp_w_imm(MJ_SCR0, abi.tag_arr.into());
            a.b_cond(Cond::Ne, miss);
            self.emit_packed(a, abi, literals, miss);
            if let Operand::Tmp(t) = self.key
                && t != self.dst
            {
                emit_store_undef(a, abi, MJ_SLOTS, t);
            }
            if repeat.is_none() {
                a.b(done);
            }
        } else if repeat.is_some() {
            a.b(miss);
        }
        if let Some(repeat) = repeat {
            a.bind(hit);
            repeat.emit(a, abi, self.dst, done);
        }
        a.bind(miss);
    }

    /// The view bridge only borrows the array. It returns length zero on a
    /// miss, so the unsigned bounds check also rejects hash storage, negative
    /// indices and unavailable views. No calls occur while the pointer is live.
    fn emit_packed(&self, a: &mut Assembler, abi: &ZvalAbi, literals: &[Zval], miss: Label) {
        if let Operand::Cv(k) | Operand::Tmp(k) = self.key {
            a.ldrb_slot(MJ_SCR3, MJ_SLOTS, k, MJ_SCR4);
            a.cmp_w_imm(MJ_SCR3, abi.tag_long.into());
            a.b_cond(Cond::Ne, miss);
        }
        a.slot_addr(ARG0, MJ_SLOTS, self.src);
        a.call_abs(CALL_TMP, jit_packed_read_view as *const () as usize);
        let (base, index) = match self.key {
            Operand::Const(i) => {
                let Zval::Long(n) = literals[i as usize] else {
                    unreachable!()
                };
                a.cmp_imm(RET1, n as u16);
                a.b_cond(Cond::Ls, miss);
                (RET0, n as u32)
            }
            Operand::Cv(k) | Operand::Tmp(k) => {
                a.ldr_slot_payload(MJ_SCR1, MJ_SLOTS, k, MJ_SCR3);
                a.cmp(MJ_SCR1, RET1);
                a.b_cond(Cond::Hs, miss);
                a.add_lsl(MJ_SCR5, RET0, MJ_SCR1, 4);
                (MJ_SCR5, 0)
            }
            _ => unreachable!(),
        };
        // A hole or promoted read handle need not have an initialized
        // payload. Check the tag before loading the full inline value.
        a.ldrb_slot(MJ_SCR3, base, index, MJ_SCR4);
        a.cmp_w_imm(MJ_SCR3, 32);
        a.b_cond(Cond::Hs, miss);
        a.branch_tag(MJ_SCR3, plain_tag_mask(abi), MJ_SCR4, OutsideMask(miss));
        if self.isset {
            let null = a.label();
            let ready = a.label();
            a.cmp_w_imm(MJ_SCR3, abi.tag_null.into());
            a.b_cond(Cond::Eq, null);
            emit_store_bool_const(a, abi, MJ_SLOTS, self.dst, true);
            a.b(ready);
            a.bind(null);
            emit_store_bool_const(a, abi, MJ_SLOTS, self.dst, false);
            a.bind(ready);
        } else {
            a.ldp_slot(RET0, RET1, base, index, MJ_SCR3);
            emit_retain_plain(a, abi, plain_tag_mask(abi));
            a.stp_slot(RET0, RET1, MJ_SLOTS, self.dst, MJ_SCR3);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::array::{Key, ZArray};
    use crate::jit::arch::{MJ_SAVE_BYTES, align_frame_size};
    use crate::jit::memory::emit_code;
    use crate::zval::ZRef;

    /// Return zero on the exact edge that would call the generic helper.
    fn compile(key: Operand, dst: u32, isset: bool) -> extern "C" fn(&mut [Zval; 3]) -> usize {
        let mut a = Assembler::new();
        let done = a.label();
        let frame = align_frame_size(MJ_SAVE_BYTES);
        a.emit_func_prologue(frame);
        a.mov(MJ_SLOTS, ARG0);
        IntegerOffset {
            src: 0,
            key,
            dst,
            isset,
        }
        .emit(&mut a, ZvalAbi::get(), &[Zval::Long(2)], done, None);
        a.mov_imm64(RET0, 0);
        a.emit_func_epilogue(frame);
        a.bind(done);
        a.mov_imm64(RET0, 1);
        a.emit_func_epilogue(frame);
        let (entry, _) = emit_code(a.finish().unwrap()).unwrap();
        // SAFETY: the wrapper takes the three live slots as its sole C
        // argument and returns one word. The request owns the emitted code.
        unsafe { std::mem::transmute(entry) }
    }

    #[test]
    fn ordinal_reads_unsigned_bytes_from_either_end_without_consuming_the_key() {
        use super::super::OFF_SCRATCH_ZVAL;
        use crate::zval::ZStr;
        let _request = crate::RequestGuard::begin();
        let _vm = crate::Vm::new();
        let mut a = Assembler::new();
        let miss = a.label();
        let frame = align_frame_size(OFF_SCRATCH_ZVAL + 16);
        a.emit_func_prologue(frame);
        a.mov(MJ_SLOTS, ARG0);
        emit_ordinal(&mut a, ZvalAbi::get(), &[], 0, Operand::Cv(1), miss);
        a.load_scratch(RET0, RET1);
        a.stp_slot(RET0, RET1, MJ_SLOTS, 2, MJ_SCR3);
        a.mov_imm64(RET0, 1);
        a.emit_func_epilogue(frame);
        a.bind(miss);
        a.mov_imm64(RET0, 0);
        a.emit_func_epilogue(frame);
        let (entry, _) = emit_code(a.finish().unwrap()).unwrap();
        // SAFETY: the generated C entry takes three live slots. The third
        // is an unowned scalar and receives a Long only on a successful read.
        let run: extern "C" fn(&mut [Zval; 3]) -> usize = unsafe { std::mem::transmute(entry) };
        let mut slots = [
            Zval::Str(ZStr::from_slice(&[0, 128, 255])),
            Zval::Undef,
            Zval::Null,
        ];
        for (key, byte) in [(0, 0), (1, 128), (2, 255), (-1, 255), (-2, 128), (-3, 0)] {
            slots[1] = Zval::Long(key);
            assert_eq!(run(&mut slots), 1);
            assert!(matches!(slots[1], Zval::Long(n) if n == key));
            assert!(matches!(slots[2], Zval::Long(n) if n == byte));
        }
        for key in [
            Zval::Long(i64::MIN),
            Zval::Long(-4),
            Zval::Long(3),
            Zval::Long(i64::MAX),
            Zval::str("0"),
        ] {
            slots[1] = key;
            slots[2] = Zval::Null;
            assert_eq!(run(&mut slots), 0);
            assert!(matches!(slots[2], Zval::Null));
        }
        slots[0] = Zval::new_arr();
        slots[1] = Zval::Long(0);
        assert_eq!(run(&mut slots), 0);
    }

    #[test]
    fn repeated_offset_forwards_only_the_same_non_null_scalar() {
        use crate::opcode::Operand::{Const, Cv, Tmp, Unused};
        let _request = crate::RequestGuard::begin();
        let _vm = crate::Vm::new();
        let mut ops = [
            Op::new(Opcode::FetchDimR, Cv(0), Const(0), Tmp(1), 1),
            Op::new(Opcode::IsIdentical, Const(1), Tmp(1), Tmp(2), 1),
            Op::new(Opcode::JmpZ, Tmp(2), Unused, Unused, 1),
            Op::new(Opcode::Return, Const(1), Unused, Unused, 1),
            Op::new(Opcode::FetchDimR, Cv(0), Const(2), Tmp(1), 1),
            Op::new(Opcode::Return, Tmp(1), Unused, Unused, 1),
        ];
        ops[1].ext = super::super::FUSE_NEXT_BRANCH;
        ops[2].jmp = 4;
        let mut a = Assembler::new();
        let labels = ops.each_ref().map(|_| a.label());
        let literals = [Zval::Long(0), Zval::Null, Zval::Long(0)];
        let repeat = RepeatRead::analyze(&ops, &literals, 0, &labels).unwrap();
        ops[4].op2 = Const(1);
        assert!(RepeatRead::analyze(&ops, &literals, 0, &labels).is_none());
        let frame = align_frame_size(MJ_SAVE_BYTES);
        a.emit_func_prologue(frame);
        a.mov(MJ_SLOTS, ARG0);
        IntegerOffset::analyze(&ops[0], &literals).unwrap().emit(
            &mut a,
            ZvalAbi::get(),
            &literals,
            labels[1],
            Some(repeat),
        );
        for (i, label) in labels.iter().enumerate() {
            a.bind(*label);
            a.mov_imm64(RET0, i as u64);
            a.emit_func_epilogue(frame);
        }
        let (entry, _) = emit_code(a.finish().unwrap()).unwrap();
        // SAFETY: one pointer to three live slots, returning the continuation IP.
        let run: extern "C" fn(&mut [Zval; 3]) -> usize = unsafe { std::mem::transmute(entry) };
        let array = |v| Zval::arr(ZArray::from_exact_values(std::iter::once(v)));
        let mut slots = [array(Zval::str("value")), Zval::Undef, Zval::Undef];
        assert_eq!(run(&mut slots), 5);
        slots[0] = Zval::Undef;
        assert!(matches!(&slots[1], Zval::Str(s) if s.as_bytes() == b"value"));
        for (value, target) in [
            (Zval::Null, 1),
            (Zval::new_arr(), 1),
            (Zval::Long(0), 5),
            (Zval::Ref(ZRef::new(Zval::Long(1))), 0),
        ] {
            slots = [array(value), Zval::Undef, Zval::Undef];
            assert_eq!(run(&mut slots), target);
        }
        slots = [array(Zval::Long(2)), Zval::Undef, Zval::str("live")];
        assert_eq!(run(&mut slots), 1);
    }

    #[test]
    fn packed_reads_commit_only_plain_in_bounds_values() {
        let _request = crate::RequestGuard::begin();
        let _vm = crate::Vm::new();
        let get = compile(Operand::Tmp(1), 2, false);
        let same = compile(Operand::Tmp(1), 1, false);
        let isset = compile(Operand::Cv(1), 2, true);
        let literal = compile(Operand::Const(0), 2, false);
        let mut array = ZArray::from_exact_values(
            [
                Zval::Null,
                Zval::Long(1),
                Zval::str("owned"),
                Zval::Ref(ZRef::new(Zval::Long(4))),
            ]
            .into_iter(),
        );
        array.remove(&Key::Int(1));
        let mut slots = [Zval::arr(array), Zval::Long(0), Zval::Undef];
        assert_eq!(isset(&mut slots), 1);
        assert!(matches!(slots[2], Zval::Bool(false)));
        for key in [-1, 1, 3, 4, i64::MAX] {
            slots[1] = Zval::Long(key);
            assert_eq!(get(&mut slots), 0);
            assert!(matches!(slots[1], Zval::Long(n) if n == key));
            assert!(matches!(slots[2], Zval::Bool(false)));
        }
        slots[1] = Zval::Long(2);
        assert_eq!(isset(&mut slots), 1);
        assert!(matches!(slots[2], Zval::Bool(true)));
        assert_eq!(get(&mut slots), 1);
        assert!(slots[1].is_undef());
        slots[2] = Zval::Undef;
        assert_eq!(literal(&mut slots), 1);
        slots[1] = Zval::Long(2);
        assert_eq!(same(&mut slots), 1);
        slots[0] = Zval::Undef;
        for val in &slots[1..] {
            assert!(matches!(val, Zval::Str(s) if s.as_bytes() == b"owned"));
        }
    }
}
