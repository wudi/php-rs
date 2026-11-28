//! Checked execution for compiled integer PHP leaf functions.

#![forbid(unsafe_code)]

use std::collections::HashMap;

use super::{
    JIT_POLL_INTERVAL, MAX_JIT_SLOTS, ScalarTy, ValTy,
    analyze::{FuncPlan, LoopPlan},
};
use crate::opcode::{OpArray, Opcode, Operand};
use crate::zval::Zval;

const INTEGER: ValTy = ValTy::Scalar(ScalarTy::Int);
const BOOLEAN: ValTy = ValTy::Scalar(ScalarTy::Bool);

#[derive(Clone, Copy)]
enum Word {
    Slot(usize),
    Literal(i64),
}

impl Word {
    fn from_operand(oa: &OpArray, slots: Slots<'_>, operand: Operand, ty: ValTy) -> Option<Self> {
        match operand {
            Operand::Const(index) => match (oa.literals.get(index as usize)?, ty) {
                (Zval::Long(value), INTEGER) => Some(Self::Literal(*value)),
                (Zval::Bool(value), BOOLEAN) => Some(Self::Literal(i64::from(*value))),
                _ => None,
            },
            _ => Some(Self::Slot(slots.find(operand, ty)?)),
        }
    }

    fn read(self, slots: &[i64; MAX_JIT_SLOTS]) -> i64 {
        match self {
            Self::Slot(index) => slots[index],
            Self::Literal(value) => value,
        }
    }
}

#[derive(Clone, Copy)]
struct Slots<'a> {
    types: &'a [(u32, ValTy)],
    index: &'a HashMap<u32, usize>,
}

impl Slots<'_> {
    fn find(self, operand: Operand, ty: ValTy) -> Option<usize> {
        let (Operand::Cv(php_slot) | Operand::Tmp(php_slot)) = operand else {
            return None;
        };
        let &index = self.index.get(&php_slot)?;
        (index < MAX_JIT_SLOTS && self.types.get(index) == Some(&(php_slot, ty))).then_some(index)
    }
}

#[derive(Clone, Copy)]
enum Arithmetic {
    Add,
    Subtract,
    Multiply,
}

impl Arithmetic {
    fn apply(self, left: i64, right: i64) -> Option<i64> {
        match self {
            Self::Add => left.checked_add(right),
            Self::Subtract => left.checked_sub(right),
            Self::Multiply => left.checked_mul(right),
        }
    }
}

#[derive(Clone, Copy)]
enum Comparison {
    Equal,
    NotEqual,
    Less,
    LessOrEqual,
}

impl Comparison {
    fn apply(self, left: i64, right: i64) -> bool {
        match self {
            Self::Equal => left == right,
            Self::NotEqual => left != right,
            Self::Less => left < right,
            Self::LessOrEqual => left <= right,
        }
    }
}

#[derive(Clone, Copy)]
enum Step {
    Assign {
        target: usize,
        result: Option<usize>,
        source: Word,
    },
    Calculate {
        target: usize,
        operator: Arithmetic,
        left: Word,
        right: Word,
        resume_ip: u32,
    },
    Compare {
        target: usize,
        condition: Comparison,
        left: Word,
        right: Word,
    },
}

fn steps(oa: &OpArray, slots: Slots<'_>, ips: &[usize]) -> Option<Vec<Step>> {
    let read = |operand| Word::from_operand(oa, slots, operand, INTEGER);
    let mut steps = Vec::with_capacity(ips.len());
    for &ip in ips {
        let op = oa.ops.get(ip)?;
        let step = match op.code {
            Opcode::Nop | Opcode::Free | Opcode::Recv | Opcode::RecvInit => continue,
            Opcode::Assign => Step::Assign {
                target: slots.find(op.op1, INTEGER)?,
                result: if op.result.is_unused() {
                    None
                } else {
                    Some(slots.find(op.result, INTEGER)?)
                },
                source: read(op.op2)?,
            },
            Opcode::IsEqual | Opcode::IsNotEqual | Opcode::IsSmaller | Opcode::IsSmallerOrEqual => {
                let condition = match op.code {
                    Opcode::IsEqual => Comparison::Equal,
                    Opcode::IsNotEqual => Comparison::NotEqual,
                    Opcode::IsSmaller => Comparison::Less,
                    Opcode::IsSmallerOrEqual => Comparison::LessOrEqual,
                    _ => return None,
                };
                Step::Compare {
                    target: slots.find(op.result, BOOLEAN)?,
                    condition,
                    left: read(op.op1)?,
                    right: read(op.op2)?,
                }
            }
            code => {
                let operator = match code {
                    Opcode::Add => Arithmetic::Add,
                    Opcode::Sub => Arithmetic::Subtract,
                    Opcode::Mul => Arithmetic::Multiply,
                    _ => return None,
                };
                Step::Calculate {
                    target: slots.find(op.result, INTEGER)?,
                    operator,
                    left: read(op.op1)?,
                    right: read(op.op2)?,
                    resume_ip: u32::try_from(ip).ok()?,
                }
            }
        };
        steps.push(step);
    }
    Some(steps)
}

struct ReturnPath {
    steps: Vec<Step>,
    result: Word,
}

impl ReturnPath {
    fn compile(oa: &OpArray, slots: Slots<'_>, ips: &[usize]) -> Option<Self> {
        let (&return_ip, body) = ips.split_last()?;
        let &first = ips.first()?;
        if !ips.iter().copied().eq(first..=return_ip) {
            return None;
        }
        let ret = oa.ops.get(return_ip)?;
        if ret.code != Opcode::Return {
            return None;
        }
        Some(Self {
            steps: steps(oa, slots, body)?,
            result: Word::from_operand(oa, slots, ret.op1, INTEGER)?,
        })
    }

    fn execute(&self, slots: &mut [i64; MAX_JIT_SLOTS]) -> Result<i64, u32> {
        run_steps(&self.steps, slots)?;
        Ok(self.result.read(slots))
    }
}

enum Body {
    Straight(ReturnPath),
    Split {
        prefix: Vec<Step>,
        condition: Word,
        when_zero: ReturnPath,
        otherwise: ReturnPath,
    },
}

pub(super) struct Function {
    body: Body,
}

impl Function {
    pub(super) fn compile(oa: &OpArray, plan: &FuncPlan) -> Option<Self> {
        // Boolean temporaries can hold comparison results. Input and output
        // are still integers and this backend does not enter another call.
        if plan.ret_ty != Some(INTEGER)
            || plan.ret_widen_float
            || plan
                .slots
                .iter()
                .any(|&(_, ty)| !matches!(ty, INTEGER | BOOLEAN))
            || !plan.param_tys.iter().enumerate().all(|(index, &ty)| {
                ty == INTEGER && plan.slots.get(index) == Some(&(index as u32, INTEGER))
            })
            || !plan.self_calls.is_empty()
            || !plan.inlined_funcs.is_empty()
            || !plan.inlined_oas.is_empty()
            || !plan.builtin_intrinsics.is_empty()
            || !plan.fe_iters.is_empty()
            || plan.this_class_id.is_some()
            || plan.uses_objects
            || plan.total_str_bufs != 0
        {
            return None;
        }
        let slots = Slots {
            types: &plan.slots,
            index: &plan.slot_index,
        };
        let reachable = &plan.reachable;
        if reachable.first() != Some(&0) {
            return None;
        }
        let branch = reachable.iter().enumerate().find_map(|(index, &ip)| {
            let op = oa.ops.get(ip)?;
            matches!(op.code, Opcode::JmpZ | Opcode::JmpNz).then_some((index, ip, op))
        });
        let Some((branch_index, branch_ip, branch)) = branch else {
            return Some(Self {
                body: Body::Straight(ReturnPath::compile(oa, slots, reachable)?),
            });
        };
        // Admit one forward branch whose two linear paths both return. The
        // unreachable instructions between them do not enter either path.
        if !reachable[..branch_index].iter().copied().eq(0..branch_ip)
            || reachable.get(branch_index + 1) != Some(&(branch_ip + 1))
        {
            return None;
        }
        let target_index = reachable.binary_search(&(branch.jmp as usize)).ok()?;
        if target_index <= branch_index + 1 {
            return None;
        }
        let prefix = steps(oa, slots, &reachable[..branch_index])?;
        let fallthrough =
            ReturnPath::compile(oa, slots, &reachable[branch_index + 1..target_index])?;
        let target = ReturnPath::compile(oa, slots, &reachable[target_index..])?;
        let (when_zero, otherwise) = if branch.code == Opcode::JmpZ {
            (target, fallthrough)
        } else {
            (fallthrough, target)
        };
        let condition = Word::from_operand(oa, slots, branch.op1, BOOLEAN)?;
        Some(Self {
            body: Body::Split {
                prefix,
                condition,
                when_zero,
                otherwise,
            },
        })
    }

    pub(super) fn deopt_masks(&self, plan: &FuncPlan) -> Vec<(u32, u64)> {
        let mut masks = Vec::new();
        let mut collect = |steps: &[Step]| {
            masks.extend(steps.iter().filter_map(|step| {
                match *step {
                    Step::Calculate { resume_ip, .. } => plan
                        .def_before
                        .get(resume_ip as usize)
                        .map(|&mask| (resume_ip, mask)),
                    _ => None,
                }
            }));
        };
        match &self.body {
            Body::Straight(path) => collect(&path.steps),
            Body::Split {
                prefix,
                when_zero,
                otherwise,
                ..
            } => {
                collect(prefix);
                collect(&when_zero.steps);
                collect(&otherwise.steps);
            }
        }
        masks
    }

    pub(super) fn execute(&self, slots: &mut [i64; MAX_JIT_SLOTS]) -> Result<i64, u32> {
        match &self.body {
            Body::Straight(path) => path.execute(slots),
            Body::Split {
                prefix,
                condition,
                when_zero,
                otherwise,
            } => {
                run_steps(prefix, slots)?;
                if condition.read(slots) == 0 {
                    when_zero.execute(slots)
                } else {
                    otherwise.execute(slots)
                }
            }
        }
    }
}

fn run_steps(steps: &[Step], slots: &mut [i64; MAX_JIT_SLOTS]) -> Result<(), u32> {
    for &step in steps {
        match step {
            Step::Assign {
                target,
                result,
                source,
            } => {
                let value = source.read(slots);
                slots[target] = value;
                if let Some(result) = result {
                    slots[result] = value;
                }
            }
            Step::Calculate {
                target,
                operator,
                left,
                right,
                resume_ip,
            } => {
                // A failed guard leaves the destination undisturbed.
                let value = operator
                    .apply(left.read(slots), right.read(slots))
                    .ok_or(resume_ip)?;
                slots[target] = value;
            }
            Step::Compare {
                target,
                condition,
                left,
                right,
            } => {
                slots[target] = i64::from(condition.apply(left.read(slots), right.read(slots)));
            }
        }
    }
    Ok(())
}

/// Checked OSR for one linear integer while body and its backward condition.
pub(super) struct Loop {
    steps: Vec<Step>,
    condition: Word,
    accumulation: Option<AccumulatorLoop>,
    header_ip: u32,
    exit_ip: u32,
}

struct UpdateSlots {
    value: usize,
    temporary: usize,
}

impl UpdateSlots {
    fn store(&self, slots: &mut [i64; MAX_JIT_SLOTS], value: i64) {
        slots[self.temporary] = value;
        slots[self.value] = value;
    }
}

/// An induction variable advancing by a positive constant and an accumulator
/// adding its previous value each iteration. Independent slots allow both
/// values to stay local until a normal exit, overflow or interrupt.
struct AccumulatorLoop {
    sum: UpdateSlots,
    index: UpdateSlots,
    sum_ip: u32,
    index_ip: u32,
    increment: i64,
    limit: Word,
    comparison: usize,
}

impl AccumulatorLoop {
    fn compile(steps: &[Step], condition: Word) -> Option<Self> {
        let [
            Step::Calculate {
                target: sum_tmp,
                operator: Arithmetic::Add,
                left: Word::Slot(sum_left),
                right: Word::Slot(sum_right),
                resume_ip: sum_ip,
            },
            Step::Assign {
                target: sum,
                result: None,
                source: Word::Slot(sum_source),
            },
            Step::Calculate {
                target: index_tmp,
                operator: Arithmetic::Add,
                left: Word::Slot(index_left),
                right: Word::Literal(increment),
                resume_ip: index_ip,
            },
            Step::Assign {
                target: index,
                result: None,
                source: Word::Slot(index_source),
            },
            Step::Compare {
                target: comparison,
                condition: Comparison::Less,
                left: Word::Slot(checked_index),
                right: limit,
            },
        ] = steps
        else {
            return None;
        };
        if !matches!(condition, Word::Slot(slot) if slot == *comparison)
            || sum_source != sum_tmp
            || index_source != index_tmp
            || index_left != index
            || checked_index != index
            || *increment <= 0
            || !((sum_left == sum && sum_right == index) || (sum_left == index && sum_right == sum))
        {
            return None;
        }
        let written = [*sum, *index, *sum_tmp, *index_tmp, *comparison];
        if written
            .iter()
            .enumerate()
            .any(|(offset, slot)| written[..offset].contains(slot))
            || matches!(limit, Word::Slot(slot) if written.contains(slot))
        {
            return None;
        }
        Some(Self {
            sum: UpdateSlots {
                value: *sum,
                temporary: *sum_tmp,
            },
            index: UpdateSlots {
                value: *index,
                temporary: *index_tmp,
            },
            sum_ip: *sum_ip,
            index_ip: *index_ip,
            increment: *increment,
            limit: *limit,
            comparison: *comparison,
        })
    }

    fn write_back(&self, slots: &mut [i64; MAX_JIT_SLOTS], sum: i64, index: i64, taken: bool) {
        self.sum.store(slots, sum);
        self.index.store(slots, index);
        slots[self.comparison] = i64::from(taken);
    }

    fn execute(
        &self,
        slots: &mut [i64; MAX_JIT_SLOTS],
        header: u32,
        mut interrupted: impl FnMut() -> bool,
    ) -> Result<(), u32> {
        let mut sum = slots[self.sum.value];
        let mut index = slots[self.index.value];
        let limit = self.limit.read(slots);
        let mut completed = false;
        let mut countdown = JIT_POLL_INTERVAL;
        loop {
            let Some(next_sum) = sum.checked_add(index) else {
                if completed {
                    self.write_back(slots, sum, index, true);
                }
                return Err(self.sum_ip);
            };
            let Some(next_index) = index.checked_add(self.increment) else {
                if completed {
                    self.write_back(slots, sum, index, true);
                }
                self.sum.store(slots, next_sum);
                return Err(self.index_ip);
            };
            sum = next_sum;
            index = next_index;
            if index >= limit {
                self.write_back(slots, sum, index, false);
                return Ok(());
            }
            completed = true;
            countdown -= 1;
            if countdown == 0 {
                if interrupted() {
                    self.write_back(slots, sum, index, true);
                    return Err(header);
                }
                countdown = JIT_POLL_INTERVAL;
            }
        }
    }
}

impl Loop {
    pub(super) fn compile(oa: &OpArray, plan: &LoopPlan) -> Option<Self> {
        let header_ip = u32::try_from(plan.header_ip).ok()?;
        let exit_ip = u32::try_from(plan.backedge_ip.checked_add(1)?).ok()?;
        let branch = oa.ops.get(plan.backedge_ip)?;
        if branch.code != Opcode::JmpNz
            || branch.jmp != header_ip
            || !matches!(plan.exits.as_slice(), [(ip, _)] if *ip == exit_ip)
            || !plan
                .reachable
                .iter()
                .copied()
                .eq(plan.header_ip..=plan.backedge_ip)
            || plan
                .slots
                .iter()
                .any(|&(_, ty)| !matches!(ty, INTEGER | BOOLEAN))
            || !plan.fe_iters.is_empty()
            || !plan.inlined_funcs.is_empty()
            || !plan.inlined_methods.is_empty()
            || !plan.inlined_oas.is_empty()
            || !plan.builtin_intrinsics.is_empty()
            || plan.this_class_id.is_some()
            || plan.uses_objects
            || plan.total_str_bufs != 0
        {
            return None;
        }
        let slots = Slots {
            types: &plan.slots,
            index: &plan.slot_index,
        };
        let (_, body) = plan.reachable.split_last()?;
        let steps = steps(oa, slots, body)?;
        let condition = Word::from_operand(oa, slots, branch.op1, BOOLEAN)?;
        Some(Self {
            accumulation: AccumulatorLoop::compile(&steps, condition),
            steps,
            condition,
            header_ip,
            exit_ip,
        })
    }

    #[cfg(test)]
    pub(super) fn uses_accumulation(&self) -> bool {
        self.accumulation.is_some()
    }

    pub(super) fn exit_masks(&self, plan: &LoopPlan) -> Option<Vec<(u32, u64)>> {
        let mut masks = plan.exits.clone();
        masks.push((self.header_ip, *plan.def_before.first()?));
        for step in &self.steps {
            if let Step::Calculate { resume_ip, .. } = *step
                && resume_ip != self.header_ip
            {
                let mask = *plan.def_before.get((resume_ip - self.header_ip) as usize)?;
                masks.push((resume_ip, mask));
            }
        }
        Some(masks)
    }

    pub(super) fn execute(
        &self,
        slots: &mut [i64; MAX_JIT_SLOTS],
        mut interrupted: impl FnMut() -> bool,
    ) -> Result<u32, u32> {
        if let Some(accumulation) = &self.accumulation {
            return accumulation
                .execute(slots, self.header_ip, interrupted)
                .map(|()| self.exit_ip);
        }
        let mut countdown = JIT_POLL_INTERVAL;
        loop {
            run_steps(&self.steps, slots)?;
            if self.condition.read(slots) == 0 {
                return Ok(self.exit_ip);
            }
            countdown -= 1;
            if countdown == 0 {
                if interrupted() {
                    return Err(self.header_ip);
                }
                countdown = JIT_POLL_INTERVAL;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integer_loop_local_updates_match_stepwise_slots_on_every_exit() {
        let steps = vec![
            Step::Calculate {
                target: 2,
                operator: Arithmetic::Add,
                left: Word::Slot(0),
                right: Word::Slot(1),
                resume_ip: 7,
            },
            Step::Assign {
                target: 0,
                result: None,
                source: Word::Slot(2),
            },
            Step::Calculate {
                target: 3,
                operator: Arithmetic::Add,
                left: Word::Slot(1),
                right: Word::Literal(2),
                resume_ip: 9,
            },
            Step::Assign {
                target: 1,
                result: None,
                source: Word::Slot(3),
            },
            Step::Compare {
                target: 4,
                condition: Comparison::Less,
                left: Word::Slot(1),
                right: Word::Slot(5),
            },
        ];
        let condition = Word::Slot(4);
        let mut code = Loop {
            steps,
            condition,
            accumulation: None,
            header_ip: 7,
            exit_ip: 13,
        };
        for (sum, index, limit, expected) in [
            (10, 0, 5, Ok(13)),
            (i64::MAX, 1, 10, Err(7)),
            (i64::MAX - 3, 1, 10, Err(7)),
            (i64::MIN, i64::MAX, i64::MAX, Err(9)),
            (i64::MIN, i64::MAX - 3, i64::MAX, Err(9)),
            (0, 0, 1_000_000, Err(7)),
        ] {
            let mut stepwise = [17; MAX_JIT_SLOTS];
            stepwise[0] = sum;
            stepwise[1] = index;
            stepwise[5] = limit;
            let mut fast = stepwise;
            code.accumulation = None;
            assert_eq!(code.execute(&mut stepwise, || true), expected);
            code.accumulation = Some(AccumulatorLoop::compile(&code.steps, condition).unwrap());
            assert_eq!(code.execute(&mut fast, || true), expected);
            assert_eq!(fast, stepwise);
        }
    }

    #[test]
    fn integer_loop_polls_only_taken_edges_and_resumes_at_the_header() {
        let code = Loop {
            steps: vec![Step::Calculate {
                target: 0,
                operator: Arithmetic::Add,
                left: Word::Slot(0),
                right: Word::Literal(1),
                resume_ip: 7,
            }],
            condition: Word::Slot(1),
            accumulation: None,
            header_ip: 7,
            exit_ip: 9,
        };
        let mut slots = [0; MAX_JIT_SLOTS];
        assert_eq!(code.execute(&mut slots, || panic!("untaken edge")), Ok(9));
        assert_eq!(slots[0], 1);
        slots[1] = 1;
        let mut polls = 0;
        assert_eq!(
            code.execute(&mut slots, || {
                polls += 1;
                polls == 2
            }),
            Err(7)
        );
        assert_eq!(slots[0], 1 + 2 * JIT_POLL_INTERVAL);
    }
}
