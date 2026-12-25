//! Forward the value from an array membership test to the immediately
//! guarded read. The ordinary opcodes stay available for independent entry.

use super::{
    ARG0, ARG1, ARG2, Assembler, CALL_TMP, Cond, Label, MJ_SLOTS, MJ_TIMEOUT, RET0, ZvalAbi,
    emit_guard_scalar_slot, emit_operand_ptr, emit_store_undef,
};
use crate::jit::abi::jit_guarded_dim;
use crate::opcode::{Op, Opcode, Operand};
use crate::zval::Zval;

pub(super) struct GuardedRead {
    array: Operand,
    key: Operand,
    test: u32,
    condition: u32,
    value: u32,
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
        let mut branch_ip = ip + 1;
        let mut condition = test.result;
        let next = ops.get(branch_ip)?;
        if matches!(next.code, Opcode::Bool | Opcode::QmAssign) && next.op1 == condition {
            condition = next.result;
            branch_ip += 1;
        }
        let Operand::Tmp(condition) = condition else {
            return None;
        };
        let branch = ops.get(branch_ip)?;
        let fetch = ops.get(branch_ip + 1)?;
        if branch.code != Opcode::JmpZ
            || branch.op1 != Operand::Tmp(condition)
            || branch.jmp as usize <= branch_ip + 1
            || fetch.code != Opcode::FetchDimR
            || fetch.op1 != array
        {
            return None;
        }
        if key != fetch.op2 {
            // Literal operands can occupy distinct entries in the pool.
            let (Operand::Const(x), Operand::Const(y)) = (key, fetch.op2) else {
                return None;
            };
            match (literals.get(x as usize)?, literals.get(y as usize)?) {
                (Zval::Long(x), Zval::Long(y)) if x == y => {}
                (Zval::Str(x), Zval::Str(y)) if x.as_bytes() == y.as_bytes() => {}
                _ => return None,
            }
        }
        let Operand::Tmp(value) = fetch.result else {
            return None;
        };
        Some(Self {
            array,
            key,
            test: test_slot,
            condition,
            value,
            hit: *labels.get(branch_ip + 2)?,
            miss: *labels.get(branch.jmp as usize)?,
            isset: test.code == Opcode::IssetIsEmptyDimObj,
            charge_call: test.code == Opcode::DoFcall,
        })
    }

    pub(super) fn emit(self, a: &mut Assembler, abi: &ZvalAbi, fallback: Label) {
        // The caller already guarded the test result. No owner may be
        // displaced by a skipped conversion or by the read itself.
        if self.condition != self.test {
            emit_guard_scalar_slot(a, abi, MJ_SLOTS, self.condition, fallback);
        }
        if self.value != self.test && self.value != self.condition {
            emit_guard_scalar_slot(a, abi, MJ_SLOTS, self.value, fallback);
        }
        emit_operand_ptr(a, self.array, ARG0);
        emit_operand_ptr(a, self.key, ARG1);
        a.slot_addr(ARG2, MJ_SLOTS, self.value);
        let helper = if self.isset {
            jit_guarded_dim::<true> as *const ()
        } else {
            jit_guarded_dim::<false> as *const ()
        };
        a.call_abs(CALL_TMP, helper as usize);
        a.cbz(RET0, fallback);
        if self.charge_call {
            a.sub_imm(MJ_TIMEOUT, MJ_TIMEOUT, 1);
        }
        // Both boolean temporaries are consumed. A hit may have already
        // reused one of their slots for the fetched value.
        if self.test != self.value {
            emit_store_undef(a, abi, MJ_SLOTS, self.test);
        }
        if self.condition != self.test && self.condition != self.value {
            emit_store_undef(a, abi, MJ_SLOTS, self.condition);
        }
        a.cmp_imm(RET0, 1);
        a.b_cond(Cond::Eq, self.hit);
        if self.test == self.value || self.condition == self.value {
            emit_store_undef(a, abi, MJ_SLOTS, self.value);
        }
        a.b(self.miss);
    }
}
