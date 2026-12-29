//! Forward the value from an array membership test to the immediately
//! guarded read. The ordinary opcodes stay available for independent entry.

use super::{
    ARG0, ARG1, ARG2, Assembler, CALL_TMP, Cond, Label, MJ_SCR0, MJ_SCR3, MJ_SLOTS, MJ_TIMEOUT,
    RET0, ZvalAbi, emit_guard_scalar_slot, emit_operand_ptr, emit_store_undef,
};
use crate::jit::abi::query;

use crate::opcode::{Op, Opcode, Operand};
use crate::zval::Zval;

/// Locate the first operation on each edge of a membership test. A
/// negative guard can jump over an arbitrary miss handler to the read.
/// Only conversions of the test itself may precede the branch.
pub(super) struct Membership {
    pub(super) branch: usize,
    pub(super) hit: usize,
    pub(super) miss: usize,
}

impl Membership {
    pub(super) fn analyze(ops: &[Op], test: usize) -> Option<Self> {
        let mut condition = ops.get(test)?.result;
        if !matches!(condition, Operand::Tmp(_)) {
            return None;
        }
        let mut inverted = false;
        let mut at = test + 1;
        while let Some(op) = ops.get(at)
            && matches!(op.code, Opcode::Bool | Opcode::QmAssign | Opcode::BoolNot)
            && op.op1 == condition
            && matches!(op.result, Operand::Tmp(_))
        {
            inverted ^= op.code == Opcode::BoolNot;
            condition = op.result;
            at += 1;
        }
        let branch = ops.get(at)?;
        if !matches!(branch.code, Opcode::JmpZ | Opcode::JmpNz)
            || branch.op1 != condition
            || !branch.result.is_unused()
            || branch.jmp as usize <= at + 1
        {
            return None;
        }
        let (hit, miss) = if (branch.code == Opcode::JmpNz) ^ inverted {
            (branch.jmp as usize, at + 1)
        } else {
            (at + 1, branch.jmp as usize)
        };
        Some(Self {
            branch: at,
            hit,
            miss,
        })
    }
}

/// Equal literal keys can have different pool indices. Keep string and
/// integer keys distinct even when PHP would normalize them to one key.
pub(super) fn same_key(literals: &[Zval], key: Operand, other: Operand) -> bool {
    if key == other {
        return matches!(key, Operand::Cv(_) | Operand::Const(_));
    }
    let (Operand::Const(x), Operand::Const(y)) = (key, other) else {
        return false;
    };
    match (literals.get(x as usize), literals.get(y as usize)) {
        (Some(Zval::Long(x)), Some(Zval::Long(y))) => x == y,
        (Some(Zval::Str(x)), Some(Zval::Str(y))) => x.as_bytes() == y.as_bytes(),
        _ => false,
    }
}

/// A ternary's true arm moves the fetched value once and jumps over the
/// default. The caller guards both temporaries before redirecting the write.
/// The false arm and every independent entry keep their original opcodes.
pub(super) fn ternary_result(ops: &[Op], fetch: usize) -> Option<(u32, usize)> {
    let [read, copy, jump, _, ..] = ops.get(fetch..)? else {
        return None;
    };
    let Operand::Tmp(dst) = copy.result else {
        return None;
    };
    let target = jump.jmp as usize;
    (copy.code == Opcode::QmAssign
        && copy.op1 == read.result
        && copy.result != read.result
        && jump.code == Opcode::Jmp
        && (fetch + 4..ops.len()).contains(&target))
    .then_some((dst, target))
}

pub(super) struct GuardedRead {
    array: Operand,
    key: Operand,
    test: u32,
    copies: Vec<u32>,
    value: u32,
    skipped: Option<u32>,
    hit: Label,
    miss: Label,
    isset: bool,
    charge_call: bool,
}

impl GuardedRead {
    pub(super) fn analyze(
        ops: &[Op],
        literals: &[Zval],
        labels: &[Label],
        ip: usize,
        array: Operand,
        key: Operand,
    ) -> Option<Self> {
        // Only repeatable inputs can be read once. In particular, two uses
        // of the same TMP number need not denote the same PHP value.
        if !matches!(array, Operand::Cv(_)) || !matches!(key, Operand::Cv(_) | Operand::Const(_)) {
            return None;
        }
        let test = &ops[ip];
        let Operand::Tmp(test_slot) = test.result else {
            return None;
        };
        let edges = Membership::analyze(ops, ip)?;
        let fetch = ops.get(edges.hit)?;
        if fetch.code != Opcode::FetchDimR
            || fetch.op1 != array
            || !same_key(literals, key, fetch.op2)
        {
            return None;
        }
        let mut copies = Vec::new();
        for op in &ops[ip + 1..edges.branch] {
            let Operand::Tmp(tmp) = op.result else {
                return None;
            };
            if tmp != test_slot && !copies.contains(&tmp) {
                copies.push(tmp);
            }
        }
        let Operand::Tmp(fetched) = fetch.result else {
            return None;
        };
        let (value, hit) = ternary_result(ops, edges.hit).unwrap_or((fetched, edges.hit + 1));
        let skipped = (value != fetched && fetched != test_slot && !copies.contains(&fetched))
            .then_some(fetched);
        Some(Self {
            array,
            key,
            test: test_slot,
            copies,
            value,
            skipped,
            hit: *labels.get(hit)?,
            miss: *labels.get(edges.miss)?,
            isset: test.code == Opcode::IssetIsEmptyDimObj,
            charge_call: test.code == Opcode::DoFcall,
        })
    }

    pub(super) fn emit(self, a: &mut Assembler, abi: &ZvalAbi, fallback: Label) {
        // The caller already guarded the test result. No owner may be
        // displaced by a skipped conversion or by the read itself.
        if let Some(slot) = self.skipped {
            a.ldrb_slot(MJ_SCR0, MJ_SLOTS, slot, MJ_SCR3);
            a.cmp_w_imm(MJ_SCR0, abi.tag_undef.into());
            a.b_cond(Cond::Ne, fallback);
        }
        for &tmp in &self.copies {
            emit_guard_scalar_slot(a, abi, MJ_SLOTS, tmp, fallback);
        }
        if self.value != self.test && !self.copies.contains(&self.value) {
            emit_guard_scalar_slot(a, abi, MJ_SLOTS, self.value, fallback);
        }
        emit_operand_ptr(a, self.array, ARG0);
        emit_operand_ptr(a, self.key, ARG1);
        a.slot_addr(ARG2, MJ_SLOTS, self.value);
        let helper = if self.isset {
            query::dimension::<{ query::NON_NULL }> as *const ()
        } else {
            query::dimension::<{ query::GUARDED }> as *const ()
        };
        a.call_abs(CALL_TMP, helper as usize);
        a.cbz(RET0, fallback);
        if self.charge_call {
            a.sub_imm(MJ_TIMEOUT, MJ_TIMEOUT, 1);
        }
        // The boolean temporaries are consumed. A hit may have already
        // reused one of their slots for the fetched value.
        if self.test != self.value {
            emit_store_undef(a, abi, MJ_SLOTS, self.test);
        }
        for &tmp in &self.copies {
            if tmp != self.value {
                emit_store_undef(a, abi, MJ_SLOTS, tmp);
            }
        }
        a.cmp_imm(RET0, 1);
        a.b_cond(Cond::Eq, self.hit);
        if self.test == self.value || self.copies.contains(&self.value) {
            emit_store_undef(a, abi, MJ_SLOTS, self.value);
        }
        a.b(self.miss);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::array::ZArray;
    use crate::jit::arch::{MJ_SAVE_BYTES, align_frame_size};
    use crate::jit::memory::emit_code;
    use crate::opcode::Operand::{Const, Cv, Tmp, Unused};
    use crate::zval::ZRef;

    #[test]
    fn early_return_edges_keep_literals_distinct_and_reject_intervening_work() {
        let _request = crate::RequestGuard::begin();
        let _vm = crate::Vm::new();
        let mut ops = [
            Op::new(Opcode::IssetIsEmptyDimObj, Cv(0), Const(0), Tmp(1), 1),
            Op::new(Opcode::JmpNz, Tmp(1), Unused, Unused, 1),
            Op::new(Opcode::Return, Const(0), Unused, Unused, 1),
            Op::new(Opcode::FetchDimR, Cv(0), Const(1), Tmp(1), 1),
            Op::new(Opcode::Return, Tmp(1), Unused, Unused, 1),
        ];
        ops[1].jmp = 3;
        let mut a = Assembler::new();
        let labels = ops.each_ref().map(|_| a.label());
        let analyze = |ops: &[Op], second: Zval| {
            GuardedRead::analyze(ops, &[Zval::str("7"), second], &labels, 0, Cv(0), Const(0))
        };
        assert!(analyze(&ops, Zval::str("7")).is_some());
        assert!(analyze(&ops, Zval::Long(7)).is_none());
        assert!(analyze(&ops, Zval::str("07")).is_none());
        ops[1].jmp = 1;
        assert!(analyze(&ops, Zval::str("7")).is_none());
        ops[1].jmp = 2;
        assert!(analyze(&ops, Zval::str("7")).is_none());
    }

    #[test]
    fn ternary_hit_writes_the_join_slot_and_miss_keeps_the_default_lazy() {
        let _request = crate::RequestGuard::begin();
        let _vm = crate::Vm::new();
        let mut ops = [
            Op::new(Opcode::ArrayKeyExists, Cv(1), Cv(0), Tmp(2), 1),
            Op::new(Opcode::JmpZ, Tmp(2), Unused, Unused, 1),
            Op::new(Opcode::FetchDimR, Cv(0), Cv(1), Tmp(3), 1),
            Op::new(Opcode::QmAssign, Tmp(3), Unused, Tmp(4), 1),
            Op::new(Opcode::Jmp, Unused, Unused, Unused, 1),
            Op::new(Opcode::QmAssign, Const(0), Unused, Tmp(4), 1),
            Op::new(Opcode::Return, Tmp(4), Unused, Unused, 1),
        ];
        ops[1].jmp = 5;
        ops[4].jmp = 6;
        let mut a = Assembler::new();
        let frame = align_frame_size(MJ_SAVE_BYTES);
        let labels = ops.each_ref().map(|_| a.label());
        let fallback = a.label();
        let read = GuardedRead::analyze(&ops, &[], &labels, 0, Cv(0), Cv(1)).unwrap();
        assert_eq!(read.skipped, Some(3));
        a.emit_func_prologue(frame);
        a.mov(MJ_SLOTS, ARG0);
        read.emit(&mut a, ZvalAbi::get(), fallback);
        for (edge, result) in [(fallback, 0), (labels[6], 1), (labels[5], 2)] {
            a.bind(edge);
            a.mov_imm64(RET0, result);
            a.emit_func_epilogue(frame);
        }
        let (entry, _) = emit_code(a.finish().unwrap()).unwrap();
        // SAFETY: five disjoint live slots, with a scalar test result.
        let run: extern "C" fn(&mut [Zval; 5]) -> usize = unsafe { std::mem::transmute(entry) };
        let array = ZArray::from_exact_values([Zval::Null, Zval::str("value")].into_iter());
        let mut slots = [
            Zval::arr(array),
            Zval::Long(0),
            Zval::Undef,
            Zval::Undef,
            Zval::Undef,
        ];
        assert_eq!(run(&mut slots), 1);
        assert!(slots[4].is_null());
        slots[1] = Zval::Long(2);
        slots[4] = Zval::Undef;
        assert_eq!(run(&mut slots), 2);
        assert!(slots[2..].iter().all(Zval::is_undef));
        slots[1] = Zval::Long(1);
        slots[3] = Zval::str("live");
        assert_eq!(run(&mut slots), 0);
        assert!(slots[4].is_undef());
        slots[3] = Zval::Undef;
        assert_eq!(run(&mut slots), 1);
        assert!(matches!(&slots[4], Zval::Str(s) if s.as_bytes() == b"value"));
    }

    #[test]
    fn inverted_guard_commits_only_the_selected_edge_and_preserves_live_owners() {
        let _request = crate::RequestGuard::begin();
        let _vm = crate::Vm::new();
        let mut ops = [
            Op::new(Opcode::IssetIsEmptyDimObj, Cv(0), Cv(1), Tmp(2), 1),
            Op::new(Opcode::BoolNot, Tmp(2), Unused, Tmp(3), 1),
            Op::new(Opcode::QmAssign, Tmp(3), Unused, Tmp(4), 1),
            Op::new(Opcode::JmpZ, Tmp(4), Unused, Unused, 1),
            Op::new(Opcode::Return, Cv(1), Unused, Unused, 1),
            Op::new(Opcode::FetchDimR, Cv(0), Cv(1), Tmp(3), 1),
            Op::new(Opcode::Return, Tmp(3), Unused, Unused, 1),
        ];
        ops[3].jmp = 5;
        let mut a = Assembler::new();
        let frame = align_frame_size(MJ_SAVE_BYTES);
        let labels = ops.each_ref().map(|_| a.label());
        let fallback = a.label();
        let read = GuardedRead::analyze(&ops, &[], &labels, 0, Cv(0), Cv(1)).unwrap();
        a.emit_func_prologue(frame);
        a.mov(MJ_SLOTS, ARG0);
        read.emit(&mut a, ZvalAbi::get(), fallback);
        for (edge, result) in [(fallback, 0), (labels[6], 1), (labels[4], 2)] {
            a.bind(edge);
            a.mov_imm64(RET0, result);
            a.emit_func_epilogue(frame);
        }
        let (entry, _) = emit_code(a.finish().unwrap()).unwrap();
        // SAFETY: the C entry takes five disjoint live slots and returns
        // the chosen continuation. The caller supplies a scalar test slot.
        let run: extern "C" fn(&mut [Zval; 5]) -> usize = unsafe { std::mem::transmute(entry) };
        let array = ZArray::from_exact_values(
            [Zval::Ref(ZRef::new(Zval::str("kept"))), Zval::Null].into_iter(),
        );
        let mut slots = [
            Zval::arr(array),
            Zval::Long(0),
            Zval::Null,
            Zval::Null,
            Zval::Long(9),
        ];
        assert_eq!(run(&mut slots), 1);
        assert!(matches!(&slots[3], Zval::Str(s) if s.as_bytes() == b"kept"));
        assert!(slots[2].is_undef() && slots[4].is_undef());
        assert_eq!(run(&mut slots), 0);
        assert!(matches!(&slots[3], Zval::Str(s) if s.as_bytes() == b"kept"));
        for key in [1, 99] {
            slots[1] = Zval::Long(key);
            slots[3] = Zval::Null;
            assert_eq!(run(&mut slots), 2);
            assert!(slots[2..].iter().all(Zval::is_undef));
        }
        slots[1] = Zval::Null;
        slots[4] = Zval::Long(9);
        assert_eq!(run(&mut slots), 0);
        assert!(matches!(slots[4], Zval::Long(9)));
    }
}
