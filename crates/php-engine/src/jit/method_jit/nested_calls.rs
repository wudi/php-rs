//! Nested call planning and recovery of pending calls on a side exit.
//! A frameless continuation can reconstruct one outer target and literal
//! prefix. Framed calls can also use the committed call packet.

use super::{
    BuiltinDispatch, ClassId, EmitMode, FastBuiltin, FuncBody, FuncRef, HashMap, InlinedLeafCall,
    Op, OpArray, Opcode, Operand, PinnedTables, Rc, ResolvedUserCall, UserCallArm,
    UserCallReceiver, VirtualArg, VirtualBuiltinCall, VirtualInterOp, VirtualUserCall, Vm, Zval,
    acc, assertion_sends, assertion_target, dispatch::InstanceTargets, fetch_class,
    is_direct_jit_safe_builtin, is_frameless_eligible, is_inline_literal_copyable, is_readable_op,
    lexical_constructor, resolve_folded_class_const, resolve_this_prop_slot,
};
use crate::jit::abi::{PendingOuter, PendingReceiver};

pub(super) enum DeferredDispatch {
    Assertion,
    Fast(FastBuiltin),
}

/// Keep an outer call pending while the usual native lowering evaluates
/// its first argument. Until SEND, the target is the only state to restore.
/// Do not cross another pending continuation or an incoming branch.
pub(super) fn deferred_argument(
    vm: &Vm<'_>,
    oa: &OpArray,
    init: usize,
    calls: &HashMap<usize, VirtualUserCall>,
    targets: &[bool],
) -> Option<(PendingOuter, DeferredDispatch)> {
    let ops = &oa.ops;
    let input = init + 1;
    let (at, value) = if let Some(inner) = calls.get(&input) {
        let result = &ops[inner.do_ip];
        if inner.nested_user_call.is_some()
            || !matches!(result.result, Operand::Tmp(_))
            || result.ext & crate::compile::stmt::RESULT_UNUSED != 0
        {
            return None;
        }
        (inner.do_ip + 1, Some(result.result))
    } else {
        (input, None)
    };
    let op = ops.get(at)?;
    let source = |operand| value.map_or(matches!(operand, Operand::Cv(_)), |v| v == operand);
    let test = match op.code {
        Opcode::IsIdentical | Opcode::IsNotIdentical => {
            (source(op.op1) && matches!(op.op2, Operand::Const(_)))
                || (source(op.op2) && matches!(op.op1, Operand::Const(_)))
        }
        Opcode::TypeCheck => source(op.op1),
        _ => false,
    };
    let (send, arg) = if test && matches!(op.result, Operand::Tmp(_)) {
        (at + 1, op.result)
    } else {
        (at, value?)
    };
    let first = ops.get(send)?;
    if first.code != Opcode::SendVal
        || !first.op2.is_unused()
        || first.op1 != arg
        || targets.get(input..=send)?.contains(&true)
    {
        return None;
    }
    let func = oa.cached_function(init)?;
    if func.flags & (acc::DEPRECATED | acc::NODISCARD | acc::ABSTRACT) != 0
        || !vm.bundled_function_semantics(&func)
    {
        return None;
    }
    let dispatch =
        if assertion_sends(ops, send, targets) && assertion_target(vm, oa, init).is_some() {
            DeferredDispatch::Assertion
        } else {
            let builtin = func.fast_builtin()?;
            let call = ops.get(send + 1)?;
            if !test
                || call.code != Opcode::DoFcall
                || targets[send + 1]
                || !matches!(call.result, Operand::Tmp(_))
                || call.ext & crate::compile::stmt::RESULT_UNUSED != 0
                || !func.plain_builtin_arity(1)
                || !func.accepts_positional_values(1)
            {
                return None;
            }
            DeferredDispatch::Fast(builtin)
        };
    Some((
        PendingOuter {
            resume: input..=send,
            func,
            receiver: PendingReceiver::None,
            literals: Box::default(),
        },
        dispatch,
    ))
}

/// On a side exit the VM must see the original pending target and every
/// argument already sent. Restrict the prefix to literals and the suffix
/// to ordinary reads. A live TMP may have been consumed by the inner call.
fn pending_argument(
    ops: &[Op],
    init: usize,
    inner: &VirtualUserCall,
    end: usize,
    func: &FuncRef,
) -> Option<PendingOuter> {
    let resume_ip = inner.do_ip + 1;
    if inner.nested_user_call.is_some()
        || (!matches!(inner.receiver, UserCallReceiver::NewObject { .. })
            && ops[inner.do_ip].ext & crate::compile::stmt::RESULT_UNUSED != 0)
        || ops[resume_ip + 1..end].iter().any(|op| {
            !matches!(
                op.code,
                Opcode::SendVal | Opcode::SendVar | Opcode::SendVarEx
            ) || !op.op2.is_unused()
                || !matches!(op.op1, Operand::Const(_) | Operand::Cv(_))
        })
    {
        return None;
    }
    let literals = ops[init + 1..inner.init_ip]
        .iter()
        .map(|op| match op.op1 {
            Operand::Const(index) if op.code == Opcode::SendVal && op.op2.is_unused() => {
                Some(index)
            }
            _ => None,
        })
        .collect::<Option<Box<[_]>>>()?;
    Some(PendingOuter {
        resume: resume_ip..=resume_ip,
        func: func.clone(),
        receiver: match (ops[init].code, ops[init].result) {
            (Opcode::InitMethodCall, _) => match ops[init].op1 {
                Operand::Unused => PendingReceiver::This,
                Operand::Cv(slot) => PendingReceiver::Local(slot),
                _ => return None,
            },
            (Opcode::New, Operand::Tmp(slot)) => PendingReceiver::Constructor(slot),
            _ => PendingReceiver::None,
        },
        literals,
    })
}

/// Fuse an outer builtin with a single user call in its arguments.
pub(super) fn promote_nested_builtin_calls(
    vm: &Vm<'_>,
    oa: &OpArray,
    inlined_leaf_calls: &HashMap<usize, InlinedLeafCall>,
    jump_targets: &[bool],
    virtual_builtins: &mut HashMap<usize, VirtualBuiltinCall>,
    virtual_user_calls: &mut HashMap<usize, VirtualUserCall>,
    mut pending: Option<&mut Vec<PendingOuter>>,
) {
    let ops = &oa.ops;
    let literals = &oa.literals;
    let mut i = 0usize;
    while i < ops.len() {
        if let Some(vb) = virtual_builtins.get(&i) {
            i = vb.do_ip + 1;
            continue;
        }
        if let Some(leaf) = inlined_leaf_calls.get(&i) {
            i = leaf.do_ip + 1;
            continue;
        }
        if let Some(uc) = virtual_user_calls.get(&i) {
            i = uc.do_ip + 1;
            continue;
        }
        let op = &ops[i];
        let func_ref = match op.code {
            Opcode::InitFcallByName | Opcode::InitNsFcallByName => oa
                .cached_function(i)
                .or_else(|| {
                    if op.code == Opcode::InitFcallByName
                        && let Operand::Const(ci) = op.op2
                        && let Some(Zval::Str(name)) = literals.get(ci as usize)
                    {
                        let b = name.as_bytes();
                        let trimmed = b.strip_prefix(b"\\").unwrap_or(b);
                        vm.functions
                            .get(trimmed.to_ascii_lowercase().as_slice())
                            .cloned()
                    } else {
                        None
                    }
                })
                .filter(|f| {
                    f.flags & (acc::DEPRECATED | acc::NODISCARD | acc::ABSTRACT) == 0
                        && vm.bundled_function_semantics(f)
                        && f.builtin_handler().is_some()
                        && (f.fast_builtin().is_some()
                            || is_direct_jit_safe_builtin(f.name.as_bytes()))
                        && f.params.iter().all(|p| !p.by_ref && !p.variadic)
                }),
            _ => None,
        };
        let Some(func_ref) = func_ref else {
            i += 1;
            continue;
        };

        let mut args: Vec<VirtualArg> = Vec::new();
        let mut produced_tmps: Vec<u32> = Vec::new();
        let mut nested_ip: Option<usize> = None;
        let mut do_ip = None;
        let mut ok = true;
        let max_end = (i + 40).min(ops.len());
        let mut p = i + 1;
        while p < max_end {
            if jump_targets[p] {
                ok = false;
                break;
            }
            if nested_ip.is_none()
                && let Some(inner) = virtual_user_calls.get(&p)
                && inner.can_promote_into_argument()
                && inner.do_ip + 1 < max_end
                && !jump_targets[inner.do_ip + 1]
                && let Operand::Tmp(dst_tmp) = ops[inner.do_ip].result
                && !produced_tmps.contains(&dst_tmp)
                && matches!(
                    ops[inner.do_ip + 1].code,
                    Opcode::SendVal | Opcode::SendVar | Opcode::SendVarEx
                )
                && ops[inner.do_ip + 1].op1 == Operand::Tmp(dst_tmp)
                && ops[inner.do_ip + 1].op2.is_unused()
            {
                nested_ip = Some(p);
                produced_tmps.push(dst_tmp);
                args.push(VirtualArg::Op(Operand::Tmp(dst_tmp)));
                p = inner.do_ip + 2;
                continue;
            }
            let cur = &ops[p];
            match cur.code {
                Opcode::DoFcall => {
                    do_ip = Some(p);
                    break;
                }
                Opcode::SendVal | Opcode::SendVar | Opcode::SendVarEx
                    if cur.op2.is_unused()
                        && is_readable_op(cur.op1)
                        && !matches!(cur.op1, Operand::Tmp(t) if produced_tmps.contains(&t)) =>
                {
                    args.push(VirtualArg::Op(cur.op1));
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
        let Some(nip) = nested_ip else {
            i += 1;
            continue;
        };
        if !ok
            || args.is_empty()
            || args.len() > 5
            || !matches!(ops[end].result, Operand::Tmp(_) | Operand::Unused)
        {
            i += 1;
            continue;
        }
        let dispatch = if let Some(sites) = pending.as_deref_mut() {
            let Some(builtin) = func_ref.fast_builtin() else {
                i += 1;
                continue;
            };
            let Some(site) = pending_argument(ops, i, &virtual_user_calls[&nip], end, &func_ref)
            else {
                i += 1;
                continue;
            };
            if !matches!(ops[end].result, Operand::Tmp(_))
                || ops[end].ext & crate::compile::stmt::RESULT_UNUSED != 0
                || !func_ref.plain_builtin_arity(args.len())
            {
                i += 1;
                continue;
            }
            sites.push(site);
            BuiltinDispatch::Fast(builtin)
        } else {
            BuiltinDispatch::Direct(func_ref)
        };
        let inner = virtual_user_calls.remove(&nip).unwrap();
        virtual_builtins.insert(
            i,
            VirtualBuiltinCall {
                init_ip: i,
                do_ip: end,
                dispatch,
                args,
                preg_matches_cv: None,
                byte_table: None,
                produced_tmps,
                inter_ops: Vec::new(),
                nested_user_call: Some(Box::new(inner)),
            },
        );
        i = end + 1;
    }
}

/// NEW owns the constructed value, while its DO_FCALL has no result.
/// Its skip edge marks the SEND as a target even with a known constructor.
/// Never absorb an independently reachable SEND into a native continuation.
fn nested_result(
    oa: &OpArray,
    inner: &VirtualUserCall,
    targets: &[bool],
    frameless: bool,
) -> Option<u32> {
    let send = inner.do_ip + 1;
    if let Operand::Tmp(slot) = oa.ops[inner.do_ip].result {
        return (!targets[send]).then_some(slot);
    }
    let UserCallReceiver::NewObject { dst_tmp, .. } = inner.receiver else {
        return None;
    };
    (frameless
        && oa.ops[inner.do_ip].result.is_unused()
        && oa.ops[inner.init_ip].jmp as usize == send
        && !oa
            .ops
            .iter()
            .enumerate()
            .any(|(i, op)| i != inner.init_ip && op.jmp as usize == send)
        && !oa
            .try_catch
            .iter()
            .any(|tc| [tc.catch_op, tc.finally_op, tc.finally_end].contains(&(send as u32))))
    .then_some(dst_tmp)
}

/// Fuse a single user call into a positional argument. Only a framed
/// caller can commit a polymorphic outer target.
#[allow(clippy::too_many_arguments)]
pub(super) fn promote_nested_user_calls(
    vm: &Vm<'_>,
    oa: &OpArray,
    scope_id: Option<ClassId>,
    expected_this_ce: Option<ClassId>,
    virtual_builtins: &HashMap<usize, VirtualBuiltinCall>,
    inlined_leaf_calls: &HashMap<usize, InlinedLeafCall>,
    jump_targets: &[bool],
    pinned_tables: &mut PinnedTables,
    virtual_user_calls: &mut HashMap<usize, VirtualUserCall>,
    mut pending: Option<&mut Vec<PendingOuter>>,
) -> bool {
    let ops = &oa.ops;
    let literals = &oa.literals;
    let mut promoted_any = false;
    let mut i = 0usize;
    while i < ops.len() {
        if let Some(vb) = virtual_builtins.get(&i) {
            i = vb.do_ip + 1;
            continue;
        }
        if let Some(leaf) = inlined_leaf_calls.get(&i) {
            i = leaf.do_ip + 1;
            continue;
        }
        if let Some(uc) = virtual_user_calls.get(&i) {
            i = uc.do_ip + 1;
            continue;
        }
        let op = &ops[i];
        let mut relative_scope = None;
        let (receiver, resolved): (UserCallReceiver, Vec<ResolvedUserCall>) = match op.code {
            Opcode::InitFcallByName | Opcode::InitNsFcallByName if pending.is_some() => {
                let Some(func) = oa.cached_function(i) else {
                    i += 1;
                    continue;
                };
                let FuncBody::User(body) = &func.body else {
                    i += 1;
                    continue;
                };
                (
                    UserCallReceiver::None,
                    vec![(None, func.clone(), body.clone())],
                )
            }
            Opcode::InitMethodCall
                if op.ext != 0
                    && (op.op1.is_unused()
                        || (pending.is_some() && matches!(op.op1, Operand::Cv(_)))) =>
            {
                let targets = InstanceTargets::resolve(oa, op, scope_id, expected_this_ce);
                if pending.is_some() && targets.arms.len() != 1 {
                    i += 1;
                    continue;
                }
                let mut res = Vec::new();
                for (ce, method) in targets.arms {
                    if pending.is_some() && ce.has_internal_handlers {
                        continue;
                    }
                    if let FuncBody::User(body) = &method.body
                        && !method.is_static()
                        && EmitMode::Framed.accepts_target(&method, body)
                    {
                        res.push((Some(ce.id), method.clone(), body.clone()));
                    }
                }
                if res.is_empty() {
                    i += 1;
                    continue;
                }
                // A frameless CV is private until materialization. A framed
                // caller may expose its local via a symbol table during the
                // nested call and must keep the original pending owner.
                let receiver = match op.op1 {
                    Operand::Cv(slot) => UserCallReceiver::Cv(slot),
                    _ => UserCallReceiver::This,
                };
                (receiver, res)
            }
            Opcode::InitStaticMethodCall if op.jmp != 0 => {
                let entries = oa.static_method_cache.entries_at(op.jmp);
                if entries.len() != 1 {
                    i += 1;
                    continue;
                }
                let (ce_id, method_idx) = entries[0];
                let maybe = crate::class::query_class_by_id(ce_id, |ce| {
                    let (_, m) = ce.methods.get_index(method_idx)?;
                    if let FuncBody::User(callee_oa) = &m.body
                        && m.is_static()
                        && EmitMode::Framed.accepts_target(m, callee_oa)
                    {
                        Some((None, m.clone(), callee_oa.clone()))
                    } else {
                        None
                    }
                })
                .flatten();
                let Some(item) = maybe else {
                    i += 1;
                    continue;
                };
                // The committed call packet derives the called class from
                // the declaration. Keep inherited targets in the VM, and
                // guard self:: forwarding before the inner call can run.
                if item.1.scope != Some(ce_id) {
                    i += 1;
                    continue;
                }
                if op.op1.is_unused() {
                    if (op.ext & 0xff) != fetch_class::SELF
                        || scope_id != Some(ce_id)
                        || oa.static_method_cache.get_scoped(op.jmp, ce_id, scope_id)
                            != Some(method_idx)
                    {
                        i += 1;
                        continue;
                    }
                    relative_scope = Some((ce_id, ce_id));
                }
                (UserCallReceiver::None, vec![item])
            }
            Opcode::New
                if let Operand::Tmp(dst_tmp) = op.result
                    && let Some(ce) = oa
                        .cached_class(i)
                        .or_else(|| lexical_constructor(op, scope_id))
                    && (pending.is_none() || ce.magic.dtor.is_none())
                    && ce.plain_instantiation
                    && ce.defaults_ready.get()
                    && let Some(ctor) = &ce.magic.ctor
                    && (ctor.flags & acc::PUBLIC != 0 || ctor.scope == scope_id)
                    && let FuncBody::User(ctor_oa) = &ctor.body
                    && EmitMode::Framed.accepts_target(ctor, ctor_oa) =>
            {
                (
                    UserCallReceiver::NewObject {
                        ce_ptr: Rc::as_ptr(&ce) as usize,
                        dst_tmp,
                    },
                    vec![(Some(ce.id), ctor.clone(), ctor_oa.clone())],
                )
            }
            _ => {
                i += 1;
                continue;
            }
        };

        let mut args: Vec<Operand> = Vec::new();
        let mut produced_tmps: Vec<u32> = Vec::new();
        let mut inter_ops: Vec<VirtualInterOp> = Vec::new();
        let mut nested_ip: Option<usize> = None;
        let mut do_ip = None;
        let mut ok = true;
        let max_end = (i + 48).min(ops.len());
        let mut p = i + 1;
        while p < max_end {
            if jump_targets[p] {
                ok = false;
                break;
            }
            if nested_ip.is_none()
                && let Some(inner) = virtual_user_calls.get(&p)
                && inner.can_promote_into_argument()
                && inner.do_ip + 1 < max_end
                && let Some(dst_tmp) = nested_result(oa, inner, jump_targets, pending.is_some())
                && !produced_tmps.contains(&dst_tmp)
                && matches!(
                    ops[inner.do_ip + 1].code,
                    Opcode::SendVal | Opcode::SendVar | Opcode::SendVarEx
                )
                && ops[inner.do_ip + 1].op1 == Operand::Tmp(dst_tmp)
                && ops[inner.do_ip + 1].op2.is_unused()
            {
                nested_ip = Some(p);
                produced_tmps.push(dst_tmp);
                args.push(Operand::Tmp(dst_tmp));
                p = inner.do_ip + 2;
                continue;
            }
            let cur = &ops[p];
            match cur.code {
                Opcode::DoFcall => {
                    do_ip = Some(p);
                    break;
                }
                Opcode::SendVal | Opcode::SendVar | Opcode::SendVarEx
                    if cur.op2.is_unused() && is_readable_op(cur.op1) =>
                {
                    args.push(cur.op1);
                }
                Opcode::FetchThis if nested_ip.is_none() => {
                    if let Operand::Tmp(dst) = cur.result
                        && !produced_tmps.contains(&dst)
                    {
                        produced_tmps.push(dst);
                        inter_ops.push(VirtualInterOp::FetchThis { dst_tmp: dst });
                    } else {
                        ok = false;
                        break;
                    }
                }
                Opcode::FetchObjR if nested_ip.is_none() && cur.ext != 0 && cur.op1.is_unused() => {
                    if let Operand::Tmp(dst) = cur.result
                        && !produced_tmps.contains(&dst)
                        && let Some(prop_slot) = resolve_this_prop_slot(
                            oa,
                            scope_id,
                            expected_this_ce,
                            cur.ext,
                            cur.op2,
                            literals,
                        )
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
                Opcode::FetchClassConstant
                    if nested_ip.is_none()
                        && (cur.jmp != 0 || (cur.ext & 0xff) == fetch_class::SELF) =>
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
                Opcode::InitArray
                    if nested_ip.is_none()
                        && cur.op1.is_unused()
                        && cur.op2.is_unused()
                        && cur.ext == 0 =>
                {
                    if let Operand::Tmp(dst) = cur.result
                        && !produced_tmps.contains(&dst)
                    {
                        produced_tmps.push(dst);
                        inter_ops.push(VirtualInterOp::InitArray {
                            key: None,
                            val: None,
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
        let Some(nip) = nested_ip else {
            i += 1;
            continue;
        };
        if !ok || args.len() > 8 || !matches!(ops[end].result, Operand::Tmp(_) | Operand::Unused) {
            i += 1;
            continue;
        }
        let mut continuation = None;
        if pending.is_some() {
            let (ce_id, func, body) = &resolved[0];
            let Some(site) = pending_argument(ops, i, &virtual_user_calls[&nip], end, func) else {
                i += 1;
                continue;
            };
            if !inter_ops.is_empty()
                || func.is_closure()
                || func.hook.is_some()
                || !is_frameless_eligible(func, body)
                // The committed native send path reserves only fixed slots.
                || args.len() > func.num_params()
                || func.num_params() > body.num_slots as usize
            {
                i += 1;
                continue;
            }
            body.jit().compile_frameless_for_class(
                vm,
                func,
                body,
                func.scope.map(crate::class::class_by_id),
                *ce_id,
            );
            continuation = Some(site);
        }
        let mut final_arms = Vec::with_capacity(resolved.len().min(4));
        for (ce_id, func, callee_oa) in resolved.into_iter().take(4) {
            if args.len() < func.required as usize || !func.accepts_positional_values(args.len()) {
                continue;
            }
            let entry_slot_ptr = callee_oa.jit().frameless_entry_ptr() as usize;
            let func_ptr = pinned_tables.pin(func.clone()) as usize;
            let oa_ptr = if pending.is_none() {
                pinned_tables.pin(callee_oa.clone()) as usize
            } else {
                0
            };
            final_arms.push(UserCallArm {
                short_call: None,
                ce_id,
                entry_slot_ptr,
                callee_num_slots: callee_oa.num_slots,
                callee_num_params: func.num_params() as u32,
                func_ptr,
                oa_ptr,
            });
        }
        if final_arms.is_empty() {
            i += 1;
            continue;
        }
        // A temporary send transfers its slot exactly once, just as in
        // analyze_virtual_user_calls. Keep repeated operands in the VM.
        if args
            .iter()
            .enumerate()
            .any(|(idx, arg)| matches!(arg, Operand::Tmp(_)) && args[idx + 1..].contains(arg))
        {
            i += 1;
            continue;
        }
        if let (Some(sites), Some(site)) = (pending.as_deref_mut(), continuation) {
            if let PendingReceiver::Constructor(slot) = site.receiver {
                if produced_tmps.contains(&slot) || args.contains(&Operand::Tmp(slot)) {
                    i += 1;
                    continue;
                }
                // The inner call can fail its guards after NEW, before any
                // user code runs. Resume argument evaluation with no sends.
                sites.push(PendingOuter {
                    resume: i + 1..=i + 1,
                    func: site.func.clone(),
                    receiver: site.receiver,
                    literals: Box::default(),
                });
            }
            sites.push(site);
        }
        let inner = virtual_user_calls.remove(&nip).unwrap();
        virtual_user_calls.insert(
            i,
            VirtualUserCall {
                init_ip: i,
                do_ip: end,
                receiver,
                relative_scope,
                arms: final_arms,
                array_predicate: None,
                property_query: None,
                builtin_leaf: None,
                megamorphic_method: None,
                args: args.into_iter().map(VirtualArg::Op).collect(),
                produced_tmps,
                inter_ops,
                nested_user_call: Some(Box::new(inner)),
            },
        );
        promoted_any = true;
        i = end + 1;
    }
    promoted_any
}

#[test]
fn framed_prefix_survives_a_nested_mutation_and_throw() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    vm.capture_output();
    assert_eq!(
        vm.run_direct(
            r#"
        class Sequence {
            public int $value = 0;
            function advance() { return ++$this->value; }
            function combine($before, $after) {
                if ($after === 120) throw new Exception('stop');
                return $before . '/' . $after;
            }
            function run() {
                static $calls = 0;
                ++$calls;
                return $this->combine($this->value, $this->advance());
            }
        }
        $seq = new Sequence;
        for ($i = 0; $i < 160; ++$i) {
            try { $v = $seq->run(); }
            catch (Exception $e) { echo $e->getTrace()[1]['function'], ':', $seq->value, ':'; }
        }
        echo $v;
    "#
        ),
        0
    );
    assert_eq!(vm.take_output(), b"run:120:159/160");
}
