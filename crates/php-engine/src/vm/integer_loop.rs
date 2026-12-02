//! Batch interpreter for counted integer loops and affine integer sums.

use super::{Vm, fflags};
use crate::opcode::{Op, Opcode, Operand};
use crate::zval::Zval;

/// JmpNz.ext is otherwise unused. The original bytecode remains resumable.
pub(crate) const BATCH_BACK_EDGE: u32 = 1;

pub(crate) fn mark_back_edges(ops: &mut [Op], literals: &[Zval]) -> bool {
    let mut found = false;
    for ip in 0..ops.len() {
        if ops[ip].code == Opcode::JmpNz {
            ops[ip].ext = if IntegerLoop::decode(ops, literals, ip).is_some() {
                found = true;
                BATCH_BACK_EDGE
            } else {
                0
            };
        }
    }
    found
}

struct IntegerLoop {
    counter: usize,
    step: i64,
    limit: Operand,
    inclusive: bool,
    comparison: usize,
    sum: Option<Sum>,
    width: u32,
}

struct Sum {
    slot: usize,
    temporary: Option<usize>,
}

impl Sum {
    fn decode(ops: &[Op], counter: Operand) -> Option<Self> {
        match ops {
            [update]
                if update.code == Opcode::AssignOp
                    && update.ext == Opcode::Add as u32
                    && update.op2 == counter
                    && update.result.is_unused() =>
            {
                let Operand::Cv(slot) = update.op1 else {
                    return None;
                };
                Some(Self {
                    slot: slot as usize,
                    temporary: None,
                })
            }
            [add, assign]
                if add.code == Opcode::Add
                    && assign.code == Opcode::Assign
                    && assign.op2 == add.result
                    && assign.result.is_unused()
                    && ((add.op1 == counter && add.op2 == assign.op1)
                        || (add.op2 == counter && add.op1 == assign.op1)) =>
            {
                let (Operand::Cv(slot), Operand::Tmp(temporary)) = (assign.op1, add.result) else {
                    return None;
                };
                Some(Self {
                    slot: slot as usize,
                    temporary: Some(temporary as usize),
                })
            }
            _ => None,
        }
    }
}

impl IntegerLoop {
    fn decode(ops: &[Op], literals: &[Zval], ip: usize) -> Option<Self> {
        let branch = &ops[ip];
        let body = ops.get(branch.jmp as usize..=ip)?;
        let [sum_ops @ .., update, compare, _] = body else {
            return None;
        };
        let Operand::Cv(counter) = update.op1 else {
            return None;
        };
        if !update.result.is_unused() {
            return None;
        }
        let step = match update.code {
            Opcode::PreInc | Opcode::PostInc => 1,
            Opcode::PreDec | Opcode::PostDec => -1,
            Opcode::AssignOp => {
                let Operand::Const(index) = update.op2 else {
                    return None;
                };
                let Zval::Long(by) = literals[index as usize] else {
                    return None;
                };
                match update.ext {
                    ext if ext == Opcode::Add as u32 => by,
                    ext if ext == Opcode::Sub as u32 => by.checked_neg()?,
                    _ => return None,
                }
            }
            _ => return None,
        };
        if step == 0 {
            return None;
        }
        let inclusive = match compare.code {
            Opcode::IsSmaller => false,
            Opcode::IsSmallerOrEqual => true,
            _ => return None,
        };
        let Operand::Tmp(comparison) = compare.result else {
            return None;
        };
        if branch.op1 != compare.result {
            return None;
        }
        let (moving, limit) = if step > 0 {
            (compare.op1, compare.op2)
        } else {
            (compare.op2, compare.op1)
        };
        if moving != update.op1 || limit == moving {
            return None;
        }
        match limit {
            Operand::Cv(_) => {}
            Operand::Const(i) if matches!(literals[i as usize], Zval::Long(_)) => {}
            _ => return None,
        }
        let sum = if sum_ops.is_empty() {
            None
        } else {
            let sum = Sum::decode(sum_ops, moving)?;
            if sum.slot == counter as usize || limit == Operand::Cv(sum.slot as u32) {
                return None;
            }
            Some(sum)
        };
        Some(Self {
            counter: counter as usize,
            step,
            limit,
            inclusive,
            comparison: comparison as usize,
            sum,
            width: body.len() as u32,
        })
    }

    /// Commit whole iterations only. On guard failure, every slot can still
    /// be read by the normal handler at the original loop header.
    fn execute(&self, slots: &mut [Zval], literals: &[Zval], budget: u32) -> Option<(u32, bool)> {
        let Zval::Long(initial) = slots[self.counter] else {
            return None;
        };
        let limit = match self.limit {
            Operand::Cv(i) => &slots[i as usize],
            Operand::Const(i) => &literals[i as usize],
            _ => unreachable!(),
        };
        let Zval::Long(limit) = *limit else {
            return None;
        };
        if !plain_temporary(&slots[self.comparison]) {
            return None;
        }
        let initial = i128::from(initial);
        let step = i128::from(self.step);
        let distance = (i128::from(limit) - initial) * step.signum();
        let distance = distance + i128::from(self.inclusive);
        if distance <= 0 {
            return None;
        }
        let stride = step.abs();
        let remaining = (distance + stride - 1) / stride;
        let iterations = remaining.min(i128::from(budget / self.width));
        if iterations == 0 {
            return None;
        }
        let index = i64::try_from(initial + step * iterations).ok()?;
        if let Some(sum) = &self.sum {
            let Zval::Long(start) = slots[sum.slot] else {
                return None;
            };
            if let Some(tmp) = sum.temporary
                && !plain_temporary(&slots[tmp])
            {
                return None;
            }
            let start = i128::from(start);
            let partial = |n: i128| start + n * initial + step * n * (n - 1) / 2;
            // Consecutive terms can change sign once. Check the intermediate
            // extremum as well as the final value, since PHP promotes at the
            // first overflowing addition even if a later sum would fit.
            if initial.signum() == -step.signum() {
                let turn = (initial.abs() + stride - 1) / stride;
                if turn < iterations {
                    i64::try_from(partial(turn)).ok()?;
                }
            }
            let total = i64::try_from(partial(iterations)).ok()?;
            slots[sum.slot] = Zval::Long(total);
            if let Some(tmp) = sum.temporary {
                // Assign consumes the result of Add.
                slots[tmp] = Zval::Undef;
            }
        }
        let taken = iterations < remaining;
        slots[self.counter] = Zval::Long(index);
        slots[self.comparison] = Zval::Bool(taken);
        Some((iterations as u32 * self.width, taken))
    }
}

fn plain_temporary(value: &Zval) -> bool {
    matches!(
        value,
        Zval::Undef | Zval::Null | Zval::Bool(_) | Zval::Long(_) | Zval::Double(_)
    )
}

impl Vm<'_> {
    pub(super) fn run_integer_loop(&mut self, fi: usize, ip: usize, budget: u32) -> Option<u32> {
        if self.safepoint.get() != 0 || crate::builtins::pcntl::asynchronous_interrupts_enabled() {
            return None;
        }
        let frame = &mut self.frames[fi];
        if frame.flags & fflags::ATTACHED != 0 {
            return None;
        }
        let oa = frame.oa.as_ref().unwrap();
        let loop_body = IntegerLoop::decode(&oa.ops, &oa.literals, ip)?;
        let (skipped, taken) = loop_body.execute(&mut frame.slots, &oa.literals, budget)?;
        if !taken {
            frame.ip = ip as u32 + 1;
        }
        Some(skipped)
    }
}
