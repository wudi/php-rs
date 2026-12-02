//! Checked string intrinsics and concatenation.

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

pub(super) fn query_arity(kind: BuiltinIntrinsicKind) -> Option<usize> {
    use BuiltinIntrinsicKind::*;
    match kind {
        Strlen | Ord => Some(1),
        StrStartsWith | StrEndsWith | StrContains | Strcmp => Some(2),
        _ => None,
    }
}

pub(super) fn query_summary(kind: BuiltinIntrinsicKind, word: i64) -> Option<i64> {
    let length = string_summary::length(word);
    match kind {
        BuiltinIntrinsicKind::Strlen => Some(length as i64),
        BuiltinIntrinsicKind::Ord if length == 1 => {
            Some(i64::from(string_summary::first_byte(word)))
        }
        _ => None,
    }
}

pub(super) fn query_owned(
    kind: BuiltinIntrinsicKind,
    first: i64,
    second: Option<i64>,
) -> Option<i64> {
    use BuiltinIntrinsicKind::*;
    match (kind, second) {
        (Strlen, None) => {
            let length = helpers::phprs_jit_str_length(first);
            (length >= 0).then_some(length)
        }
        (Ord, None) if helpers::phprs_jit_str_length(first) == 1 => {
            let byte = helpers::phprs_jit_str_first(first);
            (byte >= 0).then_some(byte)
        }
        (Strcmp, Some(second)) => {
            let result = helpers::phprs_jit_str_cmp(first, second);
            (result != i64::MIN).then_some(result)
        }
        (StrContains | StrStartsWith | StrEndsWith, Some(second)) => {
            let result = match kind {
                StrContains => helpers::phprs_jit_str_contains(first, second),
                StrStartsWith => helpers::phprs_jit_str_starts_with(first, second),
                StrEndsWith => helpers::phprs_jit_str_ends_with(first, second),
                _ => unreachable!("string predicate"),
            };
            (result <= 1).then_some(i64::from(result))
        }
        _ => None,
    }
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
        if plan.ret_widen_float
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
        {
            return None;
        }

        let (kind, scalar, start_ip, query_ip, first, second) = match plan
            .builtin_intrinsics
            .as_slice()
        {
            [call] => {
                let arity = query_arity(call.kind)?;
                if call.arg_ops.len() != arity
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
                let read = |(_, argument, ty)| {
                    if ty != ValTy::Str {
                        return None;
                    }
                    Argument::compile(oa, &plan.param_tys, argument, arity == 2)
                };
                (
                    call.kind,
                    call.ret_ty,
                    call.init_ip,
                    call.do_fcall_ip,
                    read(call.arg_ops[0])?,
                    if arity == 2 {
                        Some(read(call.arg_ops[1])?)
                    } else {
                        None
                    },
                )
            }
            [] => {
                let &ip = plan
                    .reachable
                    .iter()
                    .find(|&&ip| oa.ops[ip].code == Opcode::Strlen)?;
                let first = Argument::compile(
                    oa,
                    &plan.param_tys,
                    BuiltinArg::Direct(oa.ops[ip].op1),
                    false,
                )?;
                (
                    BuiltinIntrinsicKind::Strlen,
                    ScalarTy::Int,
                    ip,
                    ip,
                    first,
                    None,
                )
            }
            _ => return None,
        };

        // Admit only parameter setup, one query and a direct return of its result.
        let &return_ip = plan.reachable.last()?;
        if plan.ret_ty != Some(ValTy::Scalar(scalar))
            || !plan.reachable.iter().copied().eq(0..=return_ip)
            || !oa
                .ops
                .get(..start_ip)?
                .iter()
                .all(|op| matches!(op.code, Opcode::Nop | Opcode::Recv | Opcode::RecvInit))
        {
            return None;
        }
        let mut value = oa.ops.get(query_ip)?.result;
        if value.is_unused() {
            return None;
        }
        for op in oa.ops.get(query_ip + 1..return_ip)? {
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
        Some(Self {
            kind,
            first,
            second,
            resume_ip: u32::try_from(start_ip).ok()?,
        })
    }

    pub(super) fn uses_string_owners(&self) -> bool {
        self.second.is_some()
    }

    pub(super) fn execute(&self, slots: &[i64; MAX_JIT_SLOTS]) -> Result<i64, u32> {
        let first = self.first.read(slots);
        if let Some(second) = &self.second {
            return query_owned(self.kind, first, Some(second.read(slots))).ok_or(self.resume_ip);
        }

        query_summary(self.kind, first).ok_or(self.resume_ip)
    }
}
