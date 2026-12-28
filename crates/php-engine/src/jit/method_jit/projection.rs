//! Guarded array offsets passed to unary scalar builtins.

use super::{
    BuiltinDispatch, FastBuiltin, FuncRef, Op, OpArray, Opcode, Operand, VirtualArg,
    VirtualBuiltinCall, VirtualInterOp, Vm, acc, nested_builtin, path_base,
};
use crate::vm::calls_fast::split::SplitFirst;

/// A unary scalar builtin applied to one offset of a temporary array.
/// Only producers of plain scalars are replayable here. Retiring their
/// result cannot release an object or introduce a GC root on a miss.
pub(super) struct Projection {
    pub(super) producer: FastBuiltin,
    pub(super) args: Vec<VirtualArg>,
    pub(super) array: u32,
    pub(super) key: Operand,
    pub(super) consumer: FastBuiltin,
    pub(super) result: u32,
    pub(super) next: usize,
}

impl Projection {
    fn resolve(
        vm: &Vm<'_>,
        oa: &OpArray,
        targets: &[bool],
        init: usize,
        end: usize,
    ) -> Option<Self> {
        let ops = &oa.ops;
        if init + 1 >= end
            || !matches!(
                ops[init + 1].code,
                Opcode::InitFcallByName | Opcode::InitNsFcallByName
            )
            || targets[init + 1]
        {
            return None;
        }
        let func = oa.cached_function(init)?;
        let consumer = func.fast_builtin()?;
        crate::vm::calls_fast::unary_scalar_bound(consumer, 0)?;
        if func.flags & (acc::DEPRECATED | acc::NODISCARD | acc::ABSTRACT) != 0
            || !func.accepts_positional_values(1)
            || !vm.bundled_function_semantics(&func)
        {
            return None;
        }
        let (inner, producer, args) = nested_builtin(vm, oa, None, None, targets, init + 1, end)?;
        let (base, key) = unary_path(&ops[..end], targets, inner + 1)?;
        let outer = &ops[inner + 4];
        let (Operand::Tmp(array), Operand::Tmp(result)) = (ops[inner].result, outer.result) else {
            return None;
        };
        if !matches!(producer, FastBuiltin::Explode | FastBuiltin::ArrayKeys)
            || !args
                .iter()
                .all(|arg| matches!(arg, VirtualArg::Op(Operand::Const(_) | Operand::Cv(_))))
            || array == result
            || (ops[inner].ext | outer.ext) & crate::compile::stmt::RESULT_UNUSED != 0
            || base != ops[inner].result
        {
            return None;
        }
        Some(Self {
            producer,
            args,
            array,
            key,
            consumer,
            result,
            next: inner + 5,
        })
    }

    /// Top-level calls write to scratch before retiring their arguments.
    /// The prefix pass already tries the short split without an allocation.
    pub(super) fn standalone(
        vm: &Vm<'_>,
        oa: &OpArray,
        func: &FuncRef,
        builtin: FastBuiltin,
        targets: &[bool],
        init: usize,
    ) -> Option<VirtualBuiltinCall> {
        let ops = &oa.ops;
        let mut produced_tmps = Vec::new();
        let mut inter_ops = Vec::new();
        let (base, key, do_ip) =
            if let Some((base @ Operand::Cv(_), key)) = unary_path(ops, targets, init + 1) {
                if !func.accepts_positional_values(1)
                    || !(crate::vm::calls_fast::unary_scalar_bound(builtin, 0).is_some()
                        || (builtin == FastBuiltin::Ord
                            && super::integer_offset_candidate(&oa.literals, key)))
                {
                    return None;
                }
                (base, key, init + 4)
            } else {
                let plan = Self::resolve(vm, oa, targets, init, (init + 40).min(ops.len()))?;
                produced_tmps.push(plan.array);
                inter_ops.push(VirtualInterOp::NestedBuiltin {
                    builtin: plan.producer,
                    args: plan.args,
                    dst_tmp: plan.array,
                });
                (Operand::Tmp(plan.array), plan.key, plan.next - 1)
            };
        Some(VirtualBuiltinCall {
            init_ip: init,
            do_ip,
            dispatch: BuiltinDispatch::Dimension(builtin, base, key),
            args: Vec::new(),
            preg_matches_cv: None,
            byte_table: None,
            produced_tmps,
            inter_ops,
            nested_user_call: None,
        })
    }

    /// The enclosing call can replay from INIT. Register all speculative
    /// destinations only after proving the matching positional SEND.
    pub(super) fn argument(
        vm: &Vm<'_>,
        oa: &OpArray,
        targets: &[bool],
        init: usize,
        end: usize,
        produced: &mut Vec<u32>,
    ) -> Option<(VirtualInterOp, usize)> {
        let first = SplitFirst::resolve(vm, oa, init);
        let (op, array, result, next) =
            if let Some(plan) = Self::resolve(vm, oa, targets, init, end) {
                let (array, result, next) = (plan.array, plan.result, plan.next);
                (VirtualInterOp::Projected(plan, first), array, result, next)
            } else {
                let plan = first?;
                let (array, result, next) = (plan.array, plan.result, plan.next);
                (VirtualInterOp::SplitFirst(plan), array, result, next)
            };
        let send = oa.ops[..end].get(next)?;
        if targets[init + 1..=next].contains(&true)
            || !matches!(
                send.code,
                Opcode::SendVal | Opcode::SendVarEx | Opcode::SendVar
            )
            || send.op1 != Operand::Tmp(result)
            || !send.op2.is_unused()
        {
            return None;
        }
        produced.push(result);
        if array != result {
            produced.push(array);
        }
        Some((op, next))
    }
}

/// A literal or local key with a single by-value send. The base is
/// either a CV or the exact temporary of a validated producer.
fn unary_path(ops: &[Op], targets: &[bool], start: usize) -> Option<(Operand, Operand)> {
    let [begin, dim, send, call, ..] = ops.get(start..)? else {
        return None;
    };
    (begin.code == Opcode::PathBegin
        && begin.ext == path_base::VAR
        && dim.code == Opcode::PathDim
        && dim.op1 == Operand::Path
        && matches!(dim.op2, Operand::Const(_) | Operand::Cv(_))
        && send.code == Opcode::SendVarEx
        && send.op1 == Operand::Path
        && send.op2.is_unused()
        && send.ext == 1
        && call.code == Opcode::DoFcall
        && matches!(call.result, Operand::Tmp(_) | Operand::Unused)
        && !targets[start..start + 4].contains(&true))
    .then_some((begin.op1, dim.op2))
}
