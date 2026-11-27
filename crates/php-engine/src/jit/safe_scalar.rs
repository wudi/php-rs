//! Checked execution for straight-line compiled integer PHP functions.

#![forbid(unsafe_code)]

use super::{MAX_JIT_SLOTS, ScalarTy, ValTy, analyze::FuncPlan};
use crate::opcode::{OpArray, Opcode, Operand};
use crate::zval::Zval;

const INTEGER: ValTy = ValTy::Scalar(ScalarTy::Int);

#[derive(Clone, Copy)]
enum Word {
    Slot(usize),
    Literal(i64),
}

impl Word {
    fn from_operand(oa: &OpArray, plan: &FuncPlan, operand: Operand) -> Option<Self> {
        match operand {
            Operand::Const(index) => match oa.literals.get(index as usize)? {
                Zval::Long(value) => Some(Self::Literal(*value)),
                _ => None,
            },
            _ => Some(Self::Slot(slot(plan, operand)?)),
        }
    }

    fn read(self, slots: &[i64; MAX_JIT_SLOTS]) -> i64 {
        match self {
            Self::Slot(index) => slots[index],
            Self::Literal(value) => value,
        }
    }
}

fn slot(plan: &FuncPlan, operand: Operand) -> Option<usize> {
    let (Operand::Cv(php_slot) | Operand::Tmp(php_slot)) = operand else {
        return None;
    };
    let &index = plan.slot_index.get(&php_slot)?;
    (index < MAX_JIT_SLOTS && plan.slots.get(index) == Some(&(php_slot, INTEGER))).then_some(index)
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
}

pub(super) struct Function {
    steps: Vec<Step>,
    result: Word,
}

impl Function {
    pub(super) fn compile(oa: &OpArray, plan: &FuncPlan) -> Option<Self> {
        // This first backend has no references, other value types, calls or
        // branches. The analyzer still supplies argument guards and writeback.
        if plan.ret_ty != Some(INTEGER)
            || plan.ret_widen_float
            || plan.slots.iter().any(|&(_, ty)| ty != INTEGER)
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

        let (&return_ip, body) = plan.reachable.split_last()?;
        if !plan.reachable.iter().copied().eq(0..=return_ip) {
            return None;
        }
        let ret = oa.ops.get(return_ip)?;
        if ret.code != Opcode::Return {
            return None;
        }
        let read = |operand| Word::from_operand(oa, plan, operand);
        let result = read(ret.op1)?;
        let mut steps = Vec::with_capacity(body.len());
        for &ip in body {
            let op = oa.ops.get(ip)?;
            let step = match op.code {
                Opcode::Nop | Opcode::Free | Opcode::Recv | Opcode::RecvInit => continue,
                Opcode::Assign => Step::Assign {
                    target: slot(plan, op.op1)?,
                    result: if op.result.is_unused() {
                        None
                    } else {
                        Some(slot(plan, op.result)?)
                    },
                    source: read(op.op2)?,
                },
                code => {
                    let operator = match code {
                        Opcode::Add => Arithmetic::Add,
                        Opcode::Sub => Arithmetic::Subtract,
                        Opcode::Mul => Arithmetic::Multiply,
                        _ => return None,
                    };
                    Step::Calculate {
                        target: slot(plan, op.result)?,
                        operator,
                        left: read(op.op1)?,
                        right: read(op.op2)?,
                        resume_ip: u32::try_from(ip).ok()?,
                    }
                }
            };
            steps.push(step);
        }
        Some(Self { steps, result })
    }

    pub(super) fn deopt_masks(&self, plan: &FuncPlan) -> Vec<(u32, u64)> {
        self.steps
            .iter()
            .filter_map(|step| match *step {
                Step::Calculate { resume_ip, .. } => plan
                    .def_before
                    .get(resume_ip as usize)
                    .map(|&mask| (resume_ip, mask)),
                Step::Assign { .. } => None,
            })
            .collect()
    }

    pub(super) fn execute(&self, slots: &mut [i64; MAX_JIT_SLOTS]) -> Result<i64, u32> {
        for &step in &self.steps {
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
            }
        }
        Ok(self.result.read(slots))
    }
}
