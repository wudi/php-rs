//! Checked leaf functions for read-only string intrinsics.

#![forbid(unsafe_code)]

use super::{
    MAX_JIT_SLOTS, ScalarTy, ValTy,
    analyze::{BuiltinArg, BuiltinIntrinsicKind, FuncPlan},
    helpers, string_owner, string_summary,
};
use crate::opcode::{OpArray, Opcode, Operand};
use crate::zval::Zval;

enum ConcatPart {
    Owned(crate::zval::ZStr),
    Integer(i64),
    Float(String),
    Boolean(bool),
}

impl ConcatPart {
    fn prepare(word: i64, ty: ValTy) -> Option<Self> {
        match ty {
            ValTy::Str => Some(Self::Owned(string_owner::value(word)?)),
            ValTy::Scalar(ScalarTy::Int) => Some(Self::Integer(word)),
            ValTy::Scalar(ScalarTy::Float) => {
                let value = f64::from_bits(word as u64);
                if value.is_nan() {
                    return None;
                }
                let precision = string_owner::precision()?;
                Some(Self::Float(crate::vm::fmt::format_double_prec(
                    value, precision,
                )))
            }
            ValTy::Scalar(ScalarTy::Bool) => Some(Self::Boolean(word != 0)),
            _ => None,
        }
    }

    fn bytes<R>(&self, read: impl FnOnce(&[u8]) -> R) -> R {
        match self {
            Self::Owned(value) => read(value.as_bytes()),
            Self::Integer(value) => read(itoa::Buffer::new().format(*value).as_bytes()),
            Self::Float(value) => read(value.as_bytes()),
            Self::Boolean(value) => read(if *value { b"1" } else { b"" }),
        }
    }
}

pub(super) fn concat(dst: i64, left: (i64, ValTy), right: (i64, ValTy)) -> Option<()> {
    if crate::mem::overflow_pending() {
        return None;
    }
    // Resolve both owners and any fallible conversions before replacing the
    // destination. In particular a NaN warning must replay the intact opcode.
    let left = ConcatPart::prepare(left.0, left.1)?;
    let right = ConcatPart::prepare(right.0, right.1)?;
    if crate::mem::overflow_pending() {
        return None;
    }
    left.bytes(|left| right.bytes(|right| string_owner::write_parts(dst, &[left, right], true)))
}

enum Argument {
    Parameter(usize),
    Literal(u32),
    Summary(i64),
}

impl Argument {
    fn compile(
        oa: &OpArray,
        parameters: &[ValTy],
        arg: BuiltinArg,
        uses_owners: bool,
    ) -> Option<Self> {
        match arg {
            BuiltinArg::Direct(Operand::Cv(slot))
                if parameters.get(slot as usize) == Some(&ValTy::Str) =>
            {
                Some(Self::Parameter(slot as usize))
            }
            BuiltinArg::Direct(Operand::Const(index)) => {
                let Zval::Str(value) = oa.literals.get(index as usize)? else {
                    return None;
                };
                if uses_owners {
                    Some(Self::Literal(index))
                } else {
                    Some(Self::Summary(string_summary::encode(value.as_bytes(), 1)?))
                }
            }
            _ => None,
        }
    }

    fn read(&self, slots: &[i64; MAX_JIT_SLOTS]) -> i64 {
        match *self {
            Self::Parameter(slot) => slots[slot],
            Self::Literal(index) => helpers::phprs_jit_lit_str_word(index),
            Self::Summary(word) => word,
        }
    }
}

pub(super) struct Function {
    kind: BuiltinIntrinsicKind,
    first: Argument,
    second: Option<Argument>,
    pub(super) resume_ip: u32,
}

impl Function {
    pub(super) fn compile(oa: &OpArray, plan: &FuncPlan) -> Option<Self> {
        let [call] = plan.builtin_intrinsics.as_slice() else {
            return None;
        };
        use BuiltinIntrinsicKind::*;
        let arity = match call.kind {
            Strlen | Ord => 1,
            StrStartsWith | StrEndsWith | StrContains | Strcmp => 2,
            _ => return None,
        };
        if plan.ret_ty != Some(ValTy::Scalar(call.ret_ty))
            || plan.ret_widen_float
            || !plan.self_calls.is_empty()
            || !plan.inlined_funcs.is_empty()
            || !plan.inlined_oas.is_empty()
            || !plan.fe_iters.is_empty()
            || plan.this_class_id.is_some()
            || plan.uses_objects
            || plan.total_str_bufs != 0
            || plan.param_tys.len() > MAX_JIT_SLOTS
            || !plan.param_tys.iter().enumerate().all(|(index, &ty)| {
                ty == ValTy::Str && plan.slots.get(index) == Some(&(index as u32, ty))
            })
            || call.arg_ops.len() != arity
        {
            return None;
        }

        // The analyzer has resolved the call target and arguments. The leaf
        // admits only setup for that call and a direct return of its result.
        let &return_ip = plan.reachable.last()?;
        if !plan.reachable.iter().copied().eq(0..=return_ip)
            || !oa
                .ops
                .get(..call.init_ip)?
                .iter()
                .all(|op| matches!(op.code, Opcode::Nop | Opcode::Recv | Opcode::RecvInit))
            || !oa
                .ops
                .get(call.init_ip + 1..call.do_fcall_ip)?
                .iter()
                .all(|op| {
                    matches!(
                        op.code,
                        Opcode::Nop | Opcode::SendVal | Opcode::SendVar | Opcode::SendVarEx
                    )
                })
        {
            return None;
        }
        let mut value = oa.ops.get(call.do_fcall_ip)?.result;
        if value.is_unused() {
            return None;
        }
        for op in oa.ops.get(call.do_fcall_ip + 1..return_ip)? {
            match op.code {
                Opcode::Nop | Opcode::Free => {}
                Opcode::VerifyReturnType if op.op1 == value && !op.result.is_unused() => {
                    value = op.result;
                }
                _ => return None,
            }
        }
        let ret = oa.ops.get(return_ip)?;
        if ret.code != Opcode::Return || ret.op1 != value {
            return None;
        }
        let read = |(_, argument, ty)| {
            if ty != ValTy::Str {
                return None;
            }
            Argument::compile(oa, &plan.param_tys, argument, arity == 2)
        };
        Some(Self {
            kind: call.kind,
            first: read(call.arg_ops[0])?,
            second: if arity == 2 {
                Some(read(call.arg_ops[1])?)
            } else {
                None
            },
            resume_ip: u32::try_from(call.init_ip).ok()?,
        })
    }

    pub(super) fn uses_string_owners(&self) -> bool {
        self.second.is_some()
    }

    pub(super) fn execute(&self, slots: &[i64; MAX_JIT_SLOTS]) -> Result<i64, u32> {
        use BuiltinIntrinsicKind::*;
        let first = self.first.read(slots);
        if let Some(second) = &self.second {
            let second = second.read(slots);
            if self.kind == Strcmp {
                let result = helpers::phprs_jit_str_cmp(first, second);
                return if result == i64::MIN {
                    Err(self.resume_ip)
                } else {
                    Ok(result)
                };
            }
            let result = match self.kind {
                StrContains => helpers::phprs_jit_str_contains(first, second),
                StrStartsWith => helpers::phprs_jit_str_starts_with(first, second),
                StrEndsWith => helpers::phprs_jit_str_ends_with(first, second),
                _ => unreachable!("binary string query"),
            };
            return if result <= 1 {
                Ok(i64::from(result))
            } else {
                Err(self.resume_ip)
            };
        }

        let length = string_summary::length(first);
        match self.kind {
            Strlen => Ok(length as i64),
            Ord if length == 1 => Ok(i64::from(string_summary::first_byte(first))),
            Ord => Err(self.resume_ip),
            _ => unreachable!("unary string query"),
        }
    }
}
