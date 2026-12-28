//! Resolve builtin call spans and track the temporaries needed for replay.

use super::{
    BuiltinDispatch, ClassId, FastBuiltin, HashMap, InlinedLeafCall, OpArray, Opcode, Operand,
    PinnedTables, VirtualArg, VirtualBuiltinCall, VirtualInterOp, Vm, Zval, acc, builtins,
    byte_table::constant_byte_table, fetch_class, is_direct_jit_safe_builtin,
    is_inline_literal_copyable, is_readable_op, packed_argument, path_base, positional_cast,
    resolve_folded_class_const, resolve_folded_global_const, resolve_this_prop_slot,
};

/// Recognize a by-value property path without constructing a writable
/// location. A missing offset, reference or non-array must replay INIT.
fn builtin_property_send(
    oa: &OpArray,
    scope: Option<ClassId>,
    expected: Option<ClassId>,
    targets: &[bool],
    start: usize,
    end: usize,
) -> Option<(VirtualArg, usize)> {
    let [base, prop, rest @ ..] = &oa.ops[start..end] else {
        return None;
    };
    if base.code != Opcode::PathBegin
        || base.ext != path_base::THIS
        || !base.op1.is_unused()
        || prop.code != Opcode::PathObj
        || prop.op1 != Operand::Path
        || prop.jmp == 0
    {
        return None;
    }
    let slot = resolve_this_prop_slot(oa, scope, expected, prop.jmp, prop.op2, &oa.literals)?;
    let (arg, send_ip) = match rest {
        [dim, ..]
            if dim.code == Opcode::PathDim
                && dim.op1 == Operand::Path
                && matches!(dim.op2, Operand::Cv(_) | Operand::Const(_)) =>
        {
            (VirtualArg::ThisDim { slot, key: dim.op2 }, start + 3)
        }
        _ => (VirtualArg::ThisProp(slot), start + 2),
    };
    let send = oa.ops.get(send_ip)?;
    (send_ip < end
        && !targets[start + 1..=send_ip].contains(&true)
        && send.code == Opcode::SendVarEx
        && send.op1 == Operand::Path
        && send.op2.is_unused())
    .then_some((arg, send_ip + 1))
}

/// A nested builtin must be replayable if the enclosing call misses.
pub(super) fn nested_builtin(
    vm: &Vm<'_>,
    oa: &OpArray,
    scope: Option<ClassId>,
    expected: Option<ClassId>,
    targets: &[bool],
    init: usize,
    end: usize,
) -> Option<(usize, FastBuiltin, Vec<VirtualArg>)> {
    let func = oa.cached_function(init)?;
    let builtin = func.fast_builtin()?;
    if builtin == FastBuiltin::PregMatch
        || func.flags & (acc::DEPRECATED | acc::NODISCARD | acc::ABSTRACT) != 0
        || !vm.bundled_function_semantics(&func)
    {
        return None;
    }
    let mut args = Vec::new();
    let mut ip = init + 1;
    while ip < end && !targets[ip] {
        let op = &oa.ops[ip];
        match op.code {
            Opcode::DoFcall => {
                return ((1..=5).contains(&args.len())
                    && func.accepts_positional_values(args.len())
                    && args
                        .iter()
                        .filter(|a| matches!(a, VirtualArg::ThisDim { .. }))
                        .count()
                        <= 1)
                    .then_some((ip, builtin, args));
            }
            Opcode::PathBegin => {
                let (arg, next) = builtin_property_send(oa, scope, expected, targets, ip, end)?;
                args.push(arg);
                ip = next;
            }
            Opcode::SendVal | Opcode::SendVar | Opcode::SendVarEx
                if op.op2.is_unused() && matches!(op.op1, Operand::Cv(_) | Operand::Const(_)) =>
            {
                args.push(VirtualArg::Op(op.op1));
                ip += 1;
            }
            _ => return None,
        }
    }
    None
}

#[allow(
    clippy::too_many_arguments,
    reason = "All call analyses share the same jump targets, cached leaves and request-local tables."
)]
pub(super) fn analyze_virtual_builtin_calls(
    vm: &Vm<'_>,
    oa: &OpArray,
    scope_id: Option<ClassId>,
    expected_this_ce: Option<ClassId>,
    inlined_leaf_calls: &HashMap<usize, InlinedLeafCall>,
    jump_targets: &[bool],
    pinned_tables: &mut PinnedTables,
    cold_sites: &mut Vec<u32>,
) -> HashMap<usize, VirtualBuiltinCall> {
    let ops = &oa.ops;
    let literals = &oa.literals;
    let mut out = HashMap::new();
    let mut i = 0usize;

    while i < ops.len() {
        let op = &ops[i];
        if !matches!(op.code, Opcode::InitFcallByName | Opcode::InitNsFcallByName) {
            i += 1;
            continue;
        }
        let Some(func) = oa.cached_function(i) else {
            cold_sites.push(i as u32);
            i += 1;
            continue;
        };
        if func.flags & (acc::DEPRECATED | acc::NODISCARD | acc::ABSTRACT) != 0
            || !vm.bundled_function_semantics(&func)
        {
            i += 1;
            continue;
        }
        let dispatch = if let Some(builtin) = func.fast_builtin() {
            BuiltinDispatch::Fast(builtin)
        } else if func.builtin_handler().is_some()
            && is_direct_jit_safe_builtin(func.name.as_bytes())
        {
            BuiltinDispatch::Direct(func.clone())
        } else {
            i += 1;
            continue;
        };

        // A local offset passed by value needs no pending call or
        // writable path. Keep temporary operands and named sends unfused.
        if let BuiltinDispatch::Fast(builtin) = dispatch
            && let [begin, dim, send, call, ..] = &ops[i + 1..]
            && begin.code == Opcode::PathBegin
            && begin.ext == path_base::VAR
            && matches!(begin.op1, Operand::Cv(_))
            && dim.code == Opcode::PathDim
            && dim.op1 == Operand::Path
            && matches!(dim.op2, Operand::Const(_) | Operand::Cv(_))
            && send.code == Opcode::SendVarEx
            && send.op1 == Operand::Path
            && send.op2.is_unused()
            && send.ext == 1
            && call.code == Opcode::DoFcall
            && matches!(call.result, Operand::Tmp(_) | Operand::Unused)
            && !jump_targets[i + 1..=i + 4].contains(&true)
            && func.accepts_positional_values(1)
            && (crate::vm::calls_fast::unary_scalar_bound(builtin, 0).is_some()
                || (builtin == FastBuiltin::Ord
                    && super::integer_offset_candidate(literals, dim.op2)))
        {
            out.insert(
                i,
                VirtualBuiltinCall {
                    init_ip: i,
                    do_ip: i + 4,
                    dispatch: BuiltinDispatch::Dimension(builtin, begin.op1, dim.op2),
                    args: Vec::new(),
                    preg_matches_cv: None,
                    byte_table: None,
                    produced_tmps: Vec::new(),
                    inter_ops: Vec::new(),
                    nested_user_call: None,
                },
            );
            i += 5;
            continue;
        }

        if let BuiltinDispatch::Fast(builtin) = dispatch
            && matches!(
                builtin,
                FastBuiltin::Strtr | FastBuiltin::Strpbrk | FastBuiltin::StrReplace
            )
            && let Some((end, input, table)) =
                constant_byte_table(oa, scope_id, &func, builtin, i, jump_targets, pinned_tables)
        {
            out.insert(
                i,
                VirtualBuiltinCall {
                    init_ip: i,
                    do_ip: end,
                    dispatch: BuiltinDispatch::Fast(builtin),
                    args: vec![VirtualArg::Op(input)],
                    preg_matches_cv: None,
                    byte_table: Some(table),
                    produced_tmps: Vec::new(),
                    inter_ops: Vec::new(),
                    nested_user_call: None,
                },
            );
            i = end + 1;
            continue;
        }

        let mut sends: Vec<(Opcode, VirtualArg)> = Vec::new();
        let mut produced_tmps: Vec<u32> = Vec::new();
        let mut inter_ops: Vec<VirtualInterOp> = Vec::new();
        let mut do_ip = None;
        let mut ok = true;
        let max_end = (i + 40).min(ops.len());
        let mut p = i + 1;

        while p < max_end {
            if jump_targets[p] {
                ok = false;
                break;
            }
            let cur = &ops[p];
            match cur.code {
                Opcode::DoFcall => {
                    do_ip = Some(p);
                    break;
                }
                // The coalesce joins at its own SEND. Select the original
                // CV or the literal directly, including for undefined locals.
                Opcode::Coalesce
                    if let (Operand::Cv(cv), Operand::Tmp(tmp)) = (cur.op1, cur.result)
                        && p + 2 < max_end
                        && cur.jmp as usize == p + 2
                        && !jump_targets[p + 1]
                        && ops[p + 1].code == Opcode::QmAssign
                        && ops[p + 1].result == cur.result
                        && let Operand::Const(literal) = ops[p + 1].op1
                        && ops[p + 2].code == Opcode::SendVal
                        && ops[p + 2].op1 == cur.result
                        && ops[p + 2].op2.is_unused() =>
                {
                    sends.push((Opcode::SendVal, VirtualArg::Defaulted { cv, tmp, literal }));
                    p += 3;
                    continue;
                }
                Opcode::Cast
                    if let Some((cv, dst_tmp)) =
                        positional_cast(ops, p, jump_targets, &produced_tmps) =>
                {
                    produced_tmps.push(dst_tmp);
                    inter_ops.push(VirtualInterOp::ScalarCast {
                        cv,
                        kind: cur.ext,
                        preserve_null: false,
                        dst_tmp,
                    });
                    sends.push((Opcode::SendVal, VirtualArg::Op(cur.result)));
                    p += 2;
                    continue;
                }
                Opcode::PathBegin
                    if let Some((arg, next)) = builtin_property_send(
                        oa,
                        scope_id,
                        expected_this_ce,
                        jump_targets,
                        p,
                        max_end,
                    ) =>
                {
                    sends.push((Opcode::SendVarEx, arg));
                    p = next;
                    continue;
                }
                Opcode::InitMethodCall
                    if let Some(leaf) = inlined_leaf_calls.get(&p)
                        && !leaf.needs_call_fallback()
                        && leaf.do_ip < max_end
                        && let Operand::Tmp(dst) = ops[leaf.do_ip].result
                        && ops[leaf.do_ip].ext & crate::compile::stmt::RESULT_UNUSED == 0
                        && !produced_tmps.contains(&dst) =>
                {
                    produced_tmps.push(dst);
                    inter_ops.push(VirtualInterOp::Leaf(leaf.clone(), dst));
                    p = leaf.do_ip + 1;
                    continue;
                }
                // The split projection already guards both resolved calls.
                // Its sole output may feed a further by-value fast builtin.
                Opcode::InitFcallByName | Opcode::InitNsFcallByName
                    if matches!(dispatch, BuiltinDispatch::Fast(_))
                        && inter_ops.is_empty()
                        && let Some(plan) =
                            crate::vm::calls_fast::split::SplitFirst::resolve(vm, oa, p)
                        && plan.next < max_end
                        && !jump_targets[p + 1..plan.next].contains(&true)
                        && matches!(
                            ops[plan.next].code,
                            Opcode::SendVal | Opcode::SendVarEx | Opcode::SendVar
                        )
                        && ops[plan.next].op1 == Operand::Tmp(plan.result)
                        && ops[plan.next].op2.is_unused() =>
                {
                    produced_tmps.push(plan.result);
                    if plan.array != plan.result {
                        produced_tmps.push(plan.array);
                    }
                    p = plan.next;
                    inter_ops.push(VirtualInterOp::SplitFirst(plan));
                    continue;
                }
                // 1-level nested `FastBuiltin` call (e.g. `str_replace("\0", "\u{FFFD}", substr($this->html, ...))`)!
                Opcode::InitFcallByName | Opcode::InitNsFcallByName => {
                    if let Some((end, builtin, args)) =
                        nested_builtin(vm, oa, scope_id, expected_this_ce, jump_targets, p, max_end)
                        && let Operand::Tmp(dst) = ops[end].result
                        && !produced_tmps.contains(&dst)
                    {
                        produced_tmps.push(dst);
                        inter_ops.push(VirtualInterOp::NestedBuiltin {
                            builtin,
                            args,
                            dst_tmp: dst,
                        });
                        p = end + 1;
                        continue;
                    }
                    ok = false;
                    break;
                }
                Opcode::SendVal | Opcode::SendVar | Opcode::SendVarEx => {
                    if !cur.op2.is_unused() || !is_readable_op(cur.op1) {
                        ok = false;
                        break;
                    }
                    sends.push((cur.code, VirtualArg::Op(cur.op1)));
                }
                Opcode::FetchObjR | Opcode::FetchObjIs if cur.op1.is_unused() => {
                    if let Operand::Tmp(dst) = cur.result
                        && let Some(prop_slot) = resolve_this_prop_slot(
                            oa,
                            scope_id,
                            expected_this_ce,
                            cur.ext,
                            cur.op2,
                            literals,
                        )
                        && !produced_tmps.contains(&dst)
                    {
                        produced_tmps.push(dst);
                        inter_ops.push(VirtualInterOp::FetchThisProp {
                            dst_tmp: dst,
                            prop_slot,
                        });
                    } else {
                        ok = false;
                        break;
                    }
                }
                Opcode::FetchConstant => {
                    if let Operand::Tmp(dst) = cur.result
                        && let Some(val) = resolve_folded_global_const(vm, cur, literals)
                        && !produced_tmps.contains(&dst)
                    {
                        produced_tmps.push(dst);
                        inter_ops.push(VirtualInterOp::FoldedConst { dst_tmp: dst, val });
                    } else {
                        ok = false;
                        break;
                    }
                }
                Opcode::FetchClassConstant
                    if cur.jmp != 0 || (cur.ext & 0xff) == fetch_class::SELF =>
                {
                    if let Operand::Tmp(dst) = cur.result
                        && let Some(val) = resolve_folded_class_const(vm, oa, scope_id, cur)
                        && (is_inline_literal_copyable(&val) || matches!(val, Zval::Arr(_)))
                        && !produced_tmps.contains(&dst)
                    {
                        produced_tmps.push(dst);
                        inter_ops.push(VirtualInterOp::FoldedConst { dst_tmp: dst, val });
                    } else {
                        ok = false;
                        break;
                    }
                }
                Opcode::Concat => {
                    // Fold concatenations of literals and resolved string constants.
                    let resolve_const_str =
                        |op: Operand, inter_ops: &[VirtualInterOp]| -> Option<Vec<u8>> {
                            match op {
                                Operand::Const(ci) => match literals.get(ci as usize)? {
                                    Zval::Str(s) => Some(s.as_bytes().to_vec()),
                                    _ => None,
                                },
                                Operand::Tmp(t) => inter_ops.iter().rev().find_map(|io| match io {
                                    VirtualInterOp::FoldedConst {
                                        dst_tmp,
                                        val: Zval::Str(s),
                                    } if *dst_tmp == t => Some(s.as_bytes().to_vec()),
                                    _ => None,
                                }),
                                _ => None,
                            }
                        };
                    if let Operand::Tmp(dst) = cur.result
                        && !produced_tmps.contains(&dst)
                        && let Some(mut left) = resolve_const_str(cur.op1, &inter_ops)
                        && let Some(right) = resolve_const_str(cur.op2, &inter_ops)
                    {
                        left.extend_from_slice(&right);
                        let folded = Zval::Str(crate::zval::ZStr::new(left));
                        produced_tmps.push(dst);
                        inter_ops.push(VirtualInterOp::FoldedConst {
                            dst_tmp: dst,
                            val: folded,
                        });
                    } else if let Operand::Tmp(dst) = cur.result
                        && !produced_tmps.contains(&dst)
                        && is_readable_op(cur.op1)
                        && is_readable_op(cur.op2)
                    {
                        produced_tmps.push(dst);
                        inter_ops.push(VirtualInterOp::Concat {
                            op1: cur.op1,
                            op2: cur.op2,
                            dst_tmp: dst,
                        });
                    } else {
                        ok = false;
                        break;
                    }
                }
                Opcode::FetchDimR | Opcode::FetchDimIs => {
                    let op_ok = |o: Operand| {
                        matches!(o, Operand::Cv(_) | Operand::Const(_))
                            || matches!(o, Operand::Tmp(t) if produced_tmps.contains(&t))
                    };
                    if let Operand::Tmp(dst) = cur.result
                        && op_ok(cur.op1)
                        && op_ok(cur.op2)
                        && !produced_tmps.contains(&dst)
                    {
                        produced_tmps.push(dst);
                        inter_ops.push(VirtualInterOp::FetchDimR {
                            container: cur.op1,
                            key: cur.op2,
                            is_is: cur.code == Opcode::FetchDimIs,
                            dst_tmp: dst,
                        });
                    } else {
                        ok = false;
                        break;
                    }
                }
                Opcode::Strlen
                    if let (Operand::Cv(src), Operand::Tmp(dst)) = (cur.op1, cur.result)
                        && !produced_tmps.contains(&dst) =>
                {
                    produced_tmps.push(dst);
                    inter_ops.push(VirtualInterOp::StringLength { src, dst });
                }
                Opcode::InitArray
                    if cur.ext == 0
                        && cur.op2.is_unused()
                        && let Operand::Tmp(dst) = cur.result
                        && !produced_tmps.contains(&dst)
                        && let Some((end, values)) = packed_argument(
                            vm,
                            oa,
                            scope_id,
                            p,
                            max_end,
                            jump_targets,
                            &mut produced_tmps,
                            &mut inter_ops,
                        ) =>
                {
                    produced_tmps.push(dst);
                    inter_ops.push(VirtualInterOp::ArrayArgument { values, dst });
                    p = end;
                    continue;
                }
                Opcode::InitArray if cur.ext & 1 == 0 => {
                    let op_ok = |o: Operand| {
                        o.is_unused()
                            || matches!(o, Operand::Cv(_) | Operand::Const(_))
                            || matches!(o, Operand::Tmp(t) if produced_tmps.contains(&t))
                    };
                    if let Operand::Tmp(dst) = cur.result
                        && op_ok(cur.op1)
                        && op_ok(cur.op2)
                        && !produced_tmps.contains(&dst)
                    {
                        produced_tmps.push(dst);
                        inter_ops.push(VirtualInterOp::InitArray {
                            key: (!cur.op2.is_unused()).then_some(cur.op2),
                            val: (!cur.op1.is_unused()).then_some(cur.op1),
                            dst_tmp: dst,
                        });
                    } else {
                        ok = false;
                        break;
                    }
                }
                Opcode::Add | Opcode::Sub | Opcode::Mul | Opcode::Mod
                    if let Some(arg) = builtins::final_arithmetic(
                        ops,
                        p,
                        max_end,
                        jump_targets,
                        &sends,
                        &produced_tmps,
                    ) =>
                {
                    sends.push((Opcode::SendVal, arg));
                    p += 2;
                    continue;
                }
                Opcode::Add
                | Opcode::Sub
                | Opcode::Mul
                | Opcode::Mod
                | Opcode::IsIdentical
                | Opcode::IsNotIdentical => {
                    if let Operand::Tmp(dst) = cur.result
                        && is_readable_op(cur.op1)
                        && is_readable_op(cur.op2)
                        && !produced_tmps.contains(&dst)
                    {
                        produced_tmps.push(dst);
                        inter_ops.push(VirtualInterOp::IntBinOp {
                            code: cur.code,
                            op1: cur.op1,
                            op2: cur.op2,
                            dst_tmp: dst,
                        });
                    } else {
                        ok = false;
                        break;
                    }
                }
                _ => {
                    ok = false;
                    break;
                }
            }
            p += 1;
        }
        let Some(end) = do_ip else {
            i += 1;
            continue;
        };
        if !ok || sends.is_empty() || sends.len() > 5 {
            i += 1;
            continue;
        }
        // A projected value is borrowed only inside the fast evaluator.
        // Keep all other arguments replayable, including on a failed lookup.
        let dimensions = sends
            .iter()
            .filter(|(_, arg)| matches!(arg, VirtualArg::ThisDim { .. }))
            .count();
        if dimensions != 0
            && (dimensions != 1
                || !matches!(dispatch, BuiltinDispatch::Fast(_))
                || !inter_ops.is_empty()
                || !func.accepts_positional_values(sends.len()))
        {
            i += 1;
            continue;
        }
        // On a miss the enclosing call restarts at INIT. Only plain
        // positional reads may accompany the projected temporary.
        if let Some(VirtualInterOp::SplitFirst(plan)) = inter_ops.first()
            && (inter_ops.len() != 1
                || sends.iter().any(|(_, arg)| {
                    !matches!(arg, VirtualArg::Op(Operand::Cv(_) | Operand::Const(_)))
                        && *arg != VirtualArg::Op(Operand::Tmp(plan.result))
                })
                || !func.accepts_positional_values(sends.len()))
        {
            i += 1;
            continue;
        }
        // Default selection and scalar casts may cross only plain reads.
        // Leave calls, property reads and writable arguments to normal dispatch.
        let derived = sends
            .iter()
            .any(|(_, arg)| matches!(arg, VirtualArg::Defaulted { .. }))
            || inter_ops
                .iter()
                .any(|op| matches!(op, VirtualInterOp::ScalarCast { .. }));
        if derived
            && (inter_ops
                .iter()
                .any(|op| !matches!(op, VirtualInterOp::ScalarCast { .. }))
                || sends.iter().any(|(_, arg)| arg.uses_this()))
        {
            i += 1;
            continue;
        }

        // Reject duplicate Tmp arguments
        let mut valid_order = true;
        for (idx, &(_, arg)) in sends.iter().enumerate() {
            if let VirtualArg::Op(Operand::Tmp(_)) = arg
                && sends[idx + 1..].iter().any(|&(_, other)| other == arg)
            {
                valid_order = false;
                break;
            }
        }
        if !valid_order {
            i += 1;
            continue;
        }

        let preg_matches_cv = if !derived
            && matches!(dispatch, BuiltinDispatch::Fast(FastBuiltin::PregMatch))
            && (3..=5).contains(&sends.len())
            && sends[2].0 == Opcode::SendVarEx
            && let VirtualArg::Op(Operand::Cv(mcv)) = sends[2].1
        {
            Some(mcv)
        } else {
            None
        };

        if preg_matches_cv.is_none() && !func.accepts_positional_values(sends.len()) {
            i += 1;
            continue;
        }
        if !matches!(ops[end].result, Operand::Tmp(_) | Operand::Unused) {
            i += 1;
            continue;
        }

        // A change of encoding updates the mbstring deprecation cache.
        // Use the actual handler for known non-deprecated codecs, with a
        // string guard below so no recursive array walk or coercion can run.
        let dispatch = if matches!(
            dispatch,
            BuiltinDispatch::Fast(FastBuiltin::MbCheckEncoding)
        ) && inter_ops.is_empty()
            && let [
                (_, VirtualArg::Op(Operand::Cv(_))),
                (_, VirtualArg::Op(Operand::Const(k))),
            ] = sends.as_slice()
            && let Some(Zval::Str(codec)) = literals.get(*k as usize)
            && (codec.eq_ignore_ascii_case(b"UTF-8")
                || codec.eq_ignore_ascii_case(b"UTF8")
                || codec.eq_ignore_ascii_case(b"ASCII"))
        {
            BuiltinDispatch::Direct(func.clone())
        } else {
            dispatch
        };
        let args = sends.into_iter().map(|(_, a)| a).collect();
        out.insert(
            i,
            VirtualBuiltinCall {
                init_ip: i,
                do_ip: end,
                dispatch,
                args,
                preg_matches_cv,
                byte_table: None,
                produced_tmps,
                inter_ops,
                nested_user_call: None,
            },
        );
        i = end + 1;
    }
    out
}
