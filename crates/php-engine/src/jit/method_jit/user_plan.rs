//! Plan direct user calls, their positional sends and replayable argument
//! expressions before emitting either framed or frameless code.

use super::{
    BuiltinDispatch, BuiltinLeaf, ClassEntry, ClassId, EmitMode, FastBuiltin, FuncBody, HashMap,
    InlinedLeafCall, METHOD_NAME_LOWERCASE, MethodMiss, Op, OpArray, Opcode, Operand, PinnedTables,
    Rc, ResolvedUserCall, UserCallArm, UserCallReceiver, VirtualArg, VirtualBuiltinCall,
    VirtualInterOp, VirtualUserCall, Vm, Zval, acc, array_predicate, cflags,
    declared_this_prop_slot,
    dispatch::{InstanceTargets, direct_instance, method_name},
    fetch_class, initializer_plan, is_frameless_eligible, is_inline_literal_copyable,
    is_readable_op, nested_builtin, packed_argument, path_base, positional_cast,
    resolve_folded_class_const, resolve_folded_global_const, resolve_this_prop_slot,
};
use crate::jit::abi;

/// A literal self:: or parent:: can name an instance method without
/// consulting the receiver's overrides. Constructors use the effective
/// constructor of the lookup class, including inherited declarations.
fn forwarded_instance_method(
    oa: &OpArray,
    ip: usize,
    scope: ClassId,
    mode: EmitMode,
) -> Option<ResolvedUserCall> {
    let op = &oa.ops[ip];
    let Operand::Const(ci) = op.op2 else {
        return None;
    };
    let Zval::Str(name) = oa.literals.get(ci as usize)? else {
        return None;
    };
    crate::opcode::adjacent_call_end(&oa.ops, ip)?;
    let lexical = crate::class::class_by_id(scope);
    let target = match op.ext & 0xff {
        fetch_class::SELF => &lexical,
        fetch_class::PARENT => lexical.parent.as_ref()?,
        _ => return None,
    };
    if target.is_trait() || target.is_interface() || op.ext & crate::opcode::PARENT_HOOK != 0 {
        return None;
    }
    let method = if name.eq_ignore_ascii_case(b"__construct") {
        // Like INIT_STATIC_METHOD_CALL this is an ordinary forwarded call,
        // not NEW. The original constructor frame retains failure ownership.
        let ctor = target.magic.ctor.as_ref()?;
        if ctor.flags & (acc::PRIVATE | acc::STATIC | acc::CHANGED) != 0 || ctor.hook.is_some() {
            return None;
        }
        ctor
    } else {
        let method = target.methods.get(&name.to_ascii_lowercase())?;
        if method.flags & (acc::STATIC | acc::CTOR | acc::CHANGED) != 0
            || method.scope != Some(target.id)
            || (method.visibility() == acc::PRIVATE && target.id != scope)
        {
            return None;
        }
        method
    };
    let FuncBody::User(body) = &method.body else {
        return None;
    };
    if !mode.accepts_target(method, body) {
        return None;
    }
    Some((None, method.clone(), body.clone()))
}

/// A lexical NEW has no class cache. The declaring class is fixed even
/// in an inherited method. Keep late static binding on the VM path.
pub(super) fn lexical_constructor(op: &Op, scope: Option<ClassId>) -> Option<Rc<ClassEntry>> {
    if !op.op1.is_unused() || op.ext & 0xff != fetch_class::SELF {
        return None;
    }
    let ce = crate::class::class_by_id(scope?);
    (ce.statics_ready.get()
        && ce.flags & cflags::DEPRECATED == 0
        && ce.magic.dtor.is_none()
        && ce.magic.ctor.as_ref()?.scope == Some(ce.id))
    .then_some(ce)
}

#[allow(
    clippy::too_many_arguments,
    reason = "The call passes share the caller's scope, control-flow data and native tables."
)]
pub(super) fn analyze_virtual_user_calls(
    vm: &Vm<'_>,
    oa: &OpArray,
    scope_id: Option<ClassId>,
    expected_this_ce: Option<ClassId>,
    mode: EmitMode,
    virtual_builtins: &HashMap<usize, VirtualBuiltinCall>,
    inlined_leaf_calls: &HashMap<usize, InlinedLeafCall>,
    jump_targets: &[bool],
    pinned_tables: &mut PinnedTables,
    cold_sites: &mut Vec<u32>,
) -> HashMap<usize, VirtualUserCall> {
    let ops = &oa.ops;
    let planner = ArgumentPlanner {
        vm,
        oa,
        scope_id,
        expected_this_ce,
        virtual_builtins,
        inlined_leaf_calls,
        jump_targets,
    };
    let mut out = HashMap::new();
    let mut i = 0usize;

    while i < ops.len() {
        if let Some(vb) = virtual_builtins.get(&i) {
            i = vb.do_ip + 1;
            continue;
        }
        if let Some(leaf) = inlined_leaf_calls.get(&i)
            && (leaf.do_ip + 1 >= ops.len()
                || (!matches!(leaf.receiver, UserCallReceiver::Cv(_))
                    && !leaf.needs_call_fallback()))
        {
            i = leaf.do_ip + 1;
            continue;
        }
        let op = &ops[i];

        // Determine receiver + cached callee arms (up to 4 PIC arms + megamorphic fallback for methods).
        let mut relative_scope = None;
        let mut megamorphic_method = None;
        let (receiver, arms): (UserCallReceiver, Vec<ResolvedUserCall>) = match op.code {
            Opcode::InitMethodCall if op.ext != 0 => {
                let site = op.ext & !METHOD_NAME_LOWERCASE;
                let recv = match op.op1 {
                    Operand::Unused => UserCallReceiver::This,
                    Operand::Cv(cv) => UserCallReceiver::Cv(cv),
                    Operand::Tmp(t) => UserCallReceiver::Tmp(t),
                    _ => {
                        i += 1;
                        continue;
                    }
                };
                let targets = InstanceTargets::resolve(oa, op, scope_id, expected_this_ce);
                let count = targets.arms.len();
                let mut resolved = Vec::with_capacity(count);
                for (ce, method) in targets.arms {
                    if let FuncBody::User(body) = &method.body
                        && !ce.has_internal_handlers
                        && direct_instance(&method)
                        && mode.accepts_target(&method, body)
                    {
                        resolved.push((Some(ce.id), method.clone(), body.clone()));
                    }
                }
                // A framed caller can let the VM try its specialized
                // function and loop tiers before linking positional calls.
                // Frameless callers link cold adjacent sends after nested
                // promotion, once all remaining arguments are replayable.
                if targets.cold
                    && resolved.is_empty()
                    && (recv == UserCallReceiver::This
                        || !ops
                            .get(i + 1)
                            .is_some_and(|next| next.code == Opcode::DoFcall))
                {
                    cold_sites.push(i as u32);
                    i += 1;
                    continue;
                }
                if (recv != UserCallReceiver::This || count >= 2 || resolved.is_empty())
                    && let Some(name) = method_name(oa, op)
                {
                    megamorphic_method = Some(MethodMiss::Lookup {
                        name,
                        scope: scope_id,
                        cold_cache: (targets.cold && site != 0).then_some((&oa.method_cache, site)),
                    });
                }
                if resolved.is_empty() && megamorphic_method.is_none() {
                    i += 1;
                    continue;
                }
                (recv, resolved)
            }
            Opcode::InitStaticMethodCall
                if op.op1.is_unused()
                    && let Some(scope) = scope_id
                    && let Some(item) = forwarded_instance_method(oa, i, scope, mode) =>
            {
                let constructor = item.1.flags & acc::CTOR != 0;
                (
                    UserCallReceiver::Forwarded { scope, constructor },
                    vec![item],
                )
            }
            Opcode::InitStaticMethodCall if op.jmp != 0 => {
                let entries = oa.static_method_cache.entries_at(op.jmp);
                if entries.is_empty() {
                    cold_sites.push(i as u32);
                    i += 1;
                    continue;
                }
                if entries.len() != 1 {
                    i += 1;
                    continue;
                }
                let (ce_id, method_idx) = entries[0];
                if op.op1.is_unused() {
                    // A cache entry from another lexical scope cannot prove
                    // visibility. The called class is checked at the call site.
                    let Some(scope) = scope_id else {
                        i += 1;
                        continue;
                    };
                    if oa
                        .static_method_cache
                        .get_scoped(op.jmp, ce_id, Some(scope))
                        != Some(method_idx)
                    {
                        i += 1;
                        continue;
                    }
                    relative_scope = Some((scope, ce_id));
                }
                let Some(item) = crate::class::query_class_by_id(ce_id, |ce| {
                    let (_, m) = ce.methods.get_index(method_idx)?;
                    if m.flags & acc::STATIC != 0
                        && let FuncBody::User(callee_oa) = &m.body
                        && mode.accepts_target(m, callee_oa)
                    {
                        Some((None, m.clone(), callee_oa.clone()))
                    } else {
                        None
                    }
                })
                .flatten() else {
                    i += 1;
                    continue;
                };
                let receiver = if item.1.scope == Some(ce_id) {
                    UserCallReceiver::None
                } else {
                    // Keep relative forwarding and unrepresentable class IDs
                    // on the VM path. A named cache hit already proves visibility.
                    if !matches!(op.op1, Operand::Const(_))
                        || crate::opcode::adjacent_call_end(ops, i).is_none()
                        || ce_id as usize > abi::CALL_CONTEXT_MASK
                        || !is_frameless_eligible(&item.1, &item.2)
                    {
                        i += 1;
                        continue;
                    }
                    UserCallReceiver::InheritedStatic(ce_id)
                };
                (receiver, vec![item])
            }
            Opcode::InitFcallByName | Opcode::InitNsFcallByName => {
                let Some(func) = oa.cached_function(i) else {
                    cold_sites.push(i as u32);
                    i += 1;
                    continue;
                };
                let FuncBody::User(callee_oa) = &func.body else {
                    i += 1;
                    continue;
                };
                if !mode.accepts_target(&func, callee_oa) {
                    i += 1;
                    continue;
                }
                (
                    UserCallReceiver::None,
                    vec![(None, func.clone(), callee_oa.clone())],
                )
            }
            Opcode::InitDynamicCall if matches!(op.op2, Operand::Cv(_)) => {
                let Operand::Cv(cv) = op.op2 else {
                    unreachable!()
                };
                (UserCallReceiver::DynamicClosureCv(cv), Vec::new())
            }
            Opcode::InitDynamicCall if matches!(op.op2, Operand::Tmp(_)) => {
                let Operand::Tmp(tmp) = op.op2 else {
                    unreachable!()
                };
                (UserCallReceiver::DynamicClosureTmp(tmp), Vec::new())
            }
            Opcode::New if matches!(op.op1, Operand::Const(_)) && oa.cached_class(i).is_none() => {
                // Eager compilation can precede the first autoload. Let the
                // VM resolve the class and refresh the caller after warmup.
                cold_sites.push(i as u32);
                i += 1;
                continue;
            }
            Opcode::New
                if matches!(op.op1, Operand::Const(_))
                    && let Operand::Tmp(dst_tmp) = op.result
                    && let Some(ce) = oa.cached_class(i)
                    && let Some(plan) = initializer_plan(&ce) =>
            {
                (UserCallReceiver::InitProps { plan, dst_tmp }, Vec::new())
            }
            Opcode::New
                if let Operand::Tmp(dst_tmp) = op.result
                    && let Some(ce) = oa.cached_class(i).or_else(|| {
                        crate::opcode::adjacent_call_end(ops, i)?;
                        lexical_constructor(op, scope_id)
                    })
                    && (!mode.is_frameless() || ce.magic.dtor.is_none())
                    && ce.plain_instantiation
                    && ce.defaults_ready.get()
                    && let Some(ctor) = &ce.magic.ctor
                    && (ctor.flags & acc::PUBLIC != 0 || ctor.scope == scope_id)
                    && let FuncBody::User(ctor_oa) = &ctor.body
                    && mode.accepts_target(ctor, ctor_oa) =>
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

        let Some(Arguments {
            end,
            args,
            produced_tmps,
            inter_ops,
        }) = planner.scan(i, receiver)
        else {
            i += 1;
            continue;
        };
        let is_dynamic_closure = matches!(
            receiver,
            UserCallReceiver::DynamicClosureCv(_) | UserCallReceiver::DynamicClosureTmp(_)
        );
        let mut final_arms = Vec::new();
        let mut array_predicate = None;
        let property_query = if let [(Some(class), func, body)] = arms.as_slice()
            && op.code == Opcode::InitMethodCall
            && inter_ops.is_empty()
            && end + 1 < ops.len()
            && crate::opcode::adjacent_call_end(ops, i) == Some(end)
            && let Operand::Tmp(dst) = ops[end].result
            && ops[end].ext & crate::compile::stmt::RESULT_UNUSED == 0
            && receiver != UserCallReceiver::Tmp(dst)
        {
            array_predicate::PropertyQuery::analyze(*class, func, body, &args, dst)
        } else {
            None
        };
        let mut builtin_leaf = None;
        for (ce_id, callee_func, callee_oa) in arms {
            let num_params = callee_func.num_params();
            if (op.code != Opcode::InitMethodCall || args.len() >= callee_func.required as usize)
                && num_params <= callee_oa.num_slots as usize
                && callee_func.accepts_positional_values(args.len().min(num_params))
            {
                // Publish the native entry before a caller tries its first direct send.
                if is_frameless_eligible(&callee_func, &callee_oa) {
                    let callee_scope = callee_func.scope.map(crate::class::class_by_id);
                    callee_oa.jit().compile_frameless_for_class(
                        vm,
                        &callee_func,
                        &callee_oa,
                        callee_scope,
                        ce_id,
                    );
                }
                if receiver == UserCallReceiver::None
                    && matches!(args.len(), 1 | 2)
                    && inter_ops.is_empty()
                    && crate::opcode::adjacent_call_end(ops, i) == Some(end)
                    && let Operand::Tmp(_) = ops[end].result
                    && ops[end].ext & crate::compile::stmt::RESULT_UNUSED == 0
                {
                    if let [VirtualArg::Op(Operand::Cv(_) | Operand::Const(_))] = args.as_slice() {
                        builtin_leaf =
                            BuiltinLeaf::analyze(vm, &callee_func, &callee_oa, pinned_tables);
                    }
                    array_predicate = array_predicate::ArrayPredicate::analyze(
                        vm,
                        &callee_func,
                        &callee_oa,
                        &args,
                    );
                }
                let (func_ptr, oa_ptr) = if mode.has_frame_packet() {
                    (
                        pinned_tables.pin(callee_func.clone()) as usize,
                        pinned_tables.pin(callee_oa.clone()) as usize,
                    )
                } else {
                    (0, 0)
                };
                final_arms.push(UserCallArm {
                    ce_id,
                    entry_slot_ptr: callee_oa.jit().frameless_entry_ptr() as usize,
                    callee_num_slots: callee_oa.num_slots,
                    callee_num_params: num_params as u32,
                    func_ptr,
                    oa_ptr,
                });
            }
        }
        if !is_dynamic_closure
            && !matches!(receiver, UserCallReceiver::InitProps { .. })
            && final_arms.is_empty()
            && megamorphic_method.is_none()
        {
            i += 1;
            continue;
        }
        out.insert(
            i,
            VirtualUserCall {
                init_ip: i,
                do_ip: end,
                receiver,
                relative_scope,
                arms: final_arms,
                array_predicate,
                property_query,
                builtin_leaf,
                megamorphic_method,
                args,
                produced_tmps,
                inter_ops,
                nested_user_call: None,
            },
        );
        i = end + 1;
    }
    out
}

/// Complete the framed plan from the inside out. A cache miss must run
/// the original INIT before any argument is evaluated. Already lowered
/// spans keep their original guards and call bodies.
#[allow(clippy::too_many_arguments)]
pub(super) fn link_framed_calls(
    vm: &Vm<'_>,
    oa: &OpArray,
    scope_id: Option<ClassId>,
    targets: &[bool],
    builtins: &HashMap<usize, VirtualBuiltinCall>,
    leaves: &HashMap<usize, InlinedLeafCall>,
    calls: &mut HashMap<usize, VirtualUserCall>,
    tables: &mut PinnedTables,
) {
    let ops = &oa.ops;
    let mut candidates = Vec::new();
    let mut ip = 0;
    while ip < ops.len() {
        if let Some(end) = calls
            .get(&ip)
            .map(|c| c.do_ip)
            .or_else(|| builtins.get(&ip).map(|c| c.do_ip))
            .or_else(|| leaves.get(&ip).map(|c| c.do_ip))
        {
            ip = end + 1;
            continue;
        }
        let op = &ops[ip];
        let receiver = match op.code {
            Opcode::InitMethodCall
                if op.ext & !METHOD_NAME_LOWERCASE != 0 && matches!(op.op2, Operand::Const(_)) =>
            {
                match op.op1 {
                    Operand::Cv(slot) => Some(UserCallReceiver::Cv(slot)),
                    Operand::Tmp(slot) => Some(UserCallReceiver::Tmp(slot)),
                    Operand::Unused => Some(UserCallReceiver::This),
                    _ => None,
                }
            }
            Opcode::InitFcallByName | Opcode::InitNsFcallByName
                if let Operand::Const(index) = op.op2
                    && let Some(Zval::Str(name)) = oa.literals.get(index as usize)
                    && !vm
                        .builtin_fns
                        .contains_key(name.to_ascii_lowercase().as_bytes())
                    && oa
                        .cached_function(ip)
                        .is_none_or(|f| f.op_array().is_some()) =>
            {
                Some(UserCallReceiver::None)
            }
            Opcode::New
                if matches!(op.op1, Operand::Const(_))
                    && let Operand::Tmp(dst_tmp) = op.result
                    && oa.cached_class(ip).is_none() =>
            {
                Some(UserCallReceiver::CachedNew { dst_tmp })
            }
            _ => None,
        };
        if let Some(receiver) = receiver {
            candidates.push((ip, receiver));
        }
        ip += 1;
    }
    let planner = ArgumentPlanner {
        vm,
        oa,
        scope_id,
        expected_this_ce: None,
        virtual_builtins: builtins,
        inlined_leaf_calls: leaves,
        jump_targets: targets,
    };
    for (ip, receiver) in candidates.into_iter().rev() {
        let mut inner = None;
        let arguments = if let Some(args) = planner.scan(ip, receiver) {
            args
        } else if matches!(
            receiver,
            UserCallReceiver::None
                | UserCallReceiver::This
                | UserCallReceiver::Cv(_)
                | UserCallReceiver::CachedNew { .. }
        ) && let Some((args, at)) = nested_sends(ops, ip, targets, calls)
            && !matches!(receiver, UserCallReceiver::CachedNew { dst_tmp } if args.produced_tmps.contains(&dst_tmp))
        {
            inner = calls.remove(&at).map(Box::new);
            args
        } else {
            continue;
        };
        let Arguments {
            end,
            args,
            produced_tmps,
            inter_ops,
        } = arguments;
        let site = tables.pin(super::pic::CachedCall::new(ip, args.len(), inner.is_some()));
        calls.insert(
            ip,
            VirtualUserCall {
                init_ip: ip,
                do_ip: end,
                receiver,
                relative_scope: None,
                arms: Vec::new(),
                array_predicate: None,
                property_query: None,
                builtin_leaf: None,
                megamorphic_method: Some(MethodMiss::Cached(site)),
                args,
                produced_tmps,
                inter_ops,
                nested_user_call: inner,
            },
        );
    }
}

/// The inner result is consumed by the very next SEND. Only literals can
/// straddle arbitrary PHP code without snapshotting a mutable local.
fn nested_sends(
    ops: &[Op],
    init: usize,
    targets: &[bool],
    calls: &HashMap<usize, VirtualUserCall>,
) -> Option<(Arguments, usize)> {
    let mut p = init + 1;
    let mut args = Vec::new();
    let mut nested = None;
    let mut produced_tmps = Vec::new();
    while !*targets.get(p)? {
        let op = &ops[p];
        if op.code == Opcode::DoFcall {
            return Some((
                Arguments {
                    end: p,
                    args,
                    produced_tmps,
                    inter_ops: Vec::new(),
                },
                nested?,
            ));
        }
        if args.len() == crate::opcode::MAX_ADJACENT_ARGS as usize {
            return None;
        }
        if nested.is_none()
            && let Some(inner) = calls.get(&p)
        {
            let result = &ops[inner.do_ip];
            let Operand::Tmp(slot) = result.result else {
                return None;
            };
            if inner.nested_user_call.is_some()
                || !inner.can_promote_into_argument()
                || result.ext & crate::compile::stmt::RESULT_UNUSED != 0
            {
                return None;
            }
            nested = Some(p);
            produced_tmps.push(slot);
            p = inner.do_ip + 1;
            if *targets.get(p)? || ops[p].op1 != result.result {
                return None;
            }
        } else if !matches!(op.op1, Operand::Const(_)) {
            return None;
        }
        let send = &ops[p];
        if !matches!(
            send.code,
            Opcode::SendVal | Opcode::SendVar | Opcode::SendVarEx
        ) || !send.op2.is_unused()
            || send.ext & crate::compile::expr::SEND_ARGS != args.len() as u32 + 1
        {
            return None;
        }
        args.push(VirtualArg::Op(send.op1));
        p += 1;
    }
    None
}

struct Arguments {
    end: usize,
    args: Vec<VirtualArg>,
    produced_tmps: Vec<u32>,
    inter_ops: Vec<VirtualInterOp>,
}

struct ArgumentPlanner<'a, 'vm> {
    vm: &'a Vm<'vm>,
    oa: &'a OpArray,
    scope_id: Option<ClassId>,
    expected_this_ce: Option<ClassId>,
    virtual_builtins: &'a HashMap<usize, VirtualBuiltinCall>,
    inlined_leaf_calls: &'a HashMap<usize, InlinedLeafCall>,
    jump_targets: &'a [bool],
}

impl ArgumentPlanner<'_, '_> {
    /// Collect replayable operations through the matching DO_FCALL. A miss
    /// discards this candidate without advancing the enclosing call scan.
    fn scan(&self, i: usize, receiver: UserCallReceiver) -> Option<Arguments> {
        let Self {
            vm,
            oa,
            scope_id,
            expected_this_ce,
            virtual_builtins,
            inlined_leaf_calls,
            jump_targets,
        } = *self;
        let ops = &oa.ops;
        let literals = &oa.literals;
        let mut args: Vec<VirtualArg> = Vec::new();
        let mut produced_tmps: Vec<u32> = Vec::new();
        let mut inter_ops: Vec<VirtualInterOp> = Vec::new();
        let mut do_ip = None;
        let max_end = (i + 40).min(ops.len());
        let mut p = i + 1;
        let mut allow_jump_target_at = usize::MAX;

        while p < max_end {
            // A simple ternary inside the argument list:
            // `p: JmpZ(cond, p+3), p+1: QmAssign(t, a), p+2: Jmp(p+4), p+3: QmAssign(t, b)` (jumps only to p+3 and p+4).
            if (!jump_targets[p] || p == allow_jump_target_at)
                && p + 4 < max_end
                && ops[p].code == Opcode::JmpZ
                && ops[p].jmp as usize == p + 3
                && is_readable_op(ops[p].op1)
                && !matches!(ops[p].op1, Operand::Tmp(_))
                && !jump_targets[p + 1]
                && ops[p + 1].code == Opcode::QmAssign
                && let Operand::Tmp(dst) = ops[p + 1].result
                && is_readable_op(ops[p + 1].op1)
                && !matches!(ops[p + 1].op1, Operand::Tmp(_))
                && !jump_targets[p + 2]
                && ops[p + 2].code == Opcode::Jmp
                && ops[p + 2].jmp as usize == p + 4
                && ops[p + 3].code == Opcode::QmAssign
                && ops[p + 3].result == Operand::Tmp(dst)
                && is_readable_op(ops[p + 3].op1)
                && !matches!(ops[p + 3].op1, Operand::Tmp(_))
                && !produced_tmps.contains(&dst)
            {
                produced_tmps.push(dst);
                inter_ops.push(VirtualInterOp::TernarySelect {
                    cond: ops[p].op1,
                    true_val: ops[p + 1].op1,
                    false_val: ops[p + 3].op1,
                    dst_tmp: dst,
                });
                p += 4;
                allow_jump_target_at = p;
                continue;
            }
            if jump_targets[p] && p != allow_jump_target_at {
                return None;
            }
            let cur = &ops[p];
            // Recognize `$this->prop[$key] ?? $fallback` (`FetchObjIs`/`FetchObjR` + `FetchDimIs` + `Coalesce` + `QmAssign`)
            // without allocating intermediate temporaries or cloning the property array.
            if p + 4 < max_end
                && matches!(cur.code, Opcode::FetchObjR | Opcode::FetchObjIs)
                && cur.op1.is_unused()
                && let Operand::Tmp(prop_tmp) = cur.result
                && !jump_targets[p + 1]
                && ops[p + 1].code == Opcode::FetchDimIs
                && ops[p + 1].op1 == Operand::Tmp(prop_tmp)
                && (matches!(ops[p + 1].op2, Operand::Cv(_) | Operand::Const(_))
                    || matches!(ops[p + 1].op2, Operand::Tmp(t) if produced_tmps.contains(&t)))
                && let Operand::Tmp(dim_tmp) = ops[p + 1].result
                && !jump_targets[p + 2]
                && ops[p + 2].code == Opcode::Coalesce
                && ops[p + 2].op1 == Operand::Tmp(dim_tmp)
                && ops[p + 2].jmp as usize == p + 4
                && let Operand::Tmp(dst) = ops[p + 2].result
                && !jump_targets[p + 3]
                && ops[p + 3].code == Opcode::QmAssign
                && ops[p + 3].result == Operand::Tmp(dst)
                && (matches!(ops[p + 3].op1, Operand::Cv(_) | Operand::Const(_))
                    || matches!(ops[p + 3].op1, Operand::Tmp(t) if produced_tmps.contains(&t)))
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
                inter_ops.push(VirtualInterOp::CoalesceThisPropDim {
                    prop_slot,
                    key: ops[p + 1].op2,
                    fallback: ops[p + 3].op1,
                    dst_tmp: dst,
                });
                p += 4;
                allow_jump_target_at = p;
                continue;
            }
            // Keep the property read on the null edge. The intermediate
            // fetch and QM_ASSIGN collapse into a single owned argument.
            if p + 3 < max_end
                && cur.code == Opcode::Coalesce
                && cur.jmp as usize == p + 3
                && let Operand::Cv(cv) = cur.op1
                && let Operand::Tmp(dst) = cur.result
                && !jump_targets[p + 1..=p + 2].contains(&true)
                && let fetch = &ops[p + 1]
                && fetch.code == Opcode::FetchObjR
                && fetch.op1.is_unused()
                && let Operand::Tmp(scratch) = fetch.result
                && ops[p + 2].code == Opcode::QmAssign
                && ops[p + 2].op1 == fetch.result
                && ops[p + 2].result == cur.result
                && !produced_tmps.contains(&dst)
                && !produced_tmps.contains(&scratch)
                && let Some(slot) = declared_this_prop_slot(scope_id, fetch.op2, literals)
            {
                produced_tmps.push(dst);
                if scratch != dst {
                    produced_tmps.push(scratch);
                }
                inter_ops.push(VirtualInterOp::CoalesceThisProp {
                    cv,
                    slot,
                    dst_tmp: dst,
                });
                p += 3;
                allow_jump_target_at = p;
                continue;
            }
            // Recognize general `Coalesce(val, p+2) + QmAssign(fallback)` inside arg list.
            if p + 2 < max_end
                && cur.code == Opcode::Coalesce
                && cur.jmp as usize == p + 2
                && (matches!(cur.op1, Operand::Cv(_) | Operand::Const(_))
                    || matches!(cur.op1, Operand::Tmp(t) if produced_tmps.contains(&t)))
                && let Operand::Tmp(dst) = cur.result
                && !jump_targets[p + 1]
                && ops[p + 1].code == Opcode::QmAssign
                && ops[p + 1].result == Operand::Tmp(dst)
                && (matches!(ops[p + 1].op1, Operand::Cv(_) | Operand::Const(_))
                    || matches!(ops[p + 1].op1, Operand::Tmp(t) if produced_tmps.contains(&t)))
                && !produced_tmps.contains(&dst)
            {
                produced_tmps.push(dst);
                inter_ops.push(VirtualInterOp::Coalesce {
                    val: cur.op1,
                    fallback: ops[p + 1].op1,
                    dst_tmp: dst,
                });
                p += 2;
                allow_jump_target_at = p;
                continue;
            }
            match cur.code {
                Opcode::DoFcall => {
                    do_ip = Some(p);
                    break;
                }
                Opcode::SendVal | Opcode::SendVar | Opcode::SendVarEx => {
                    if !cur.op2.is_unused() || !is_readable_op(cur.op1) {
                        return None;
                    }
                    args.push(VirtualArg::Op(cur.op1));
                }
                // A positional property send needs a writable path only if the
                // resolved parameter takes a reference. Each direct arm and
                // the runtime method/closure lookup check the supplied prefix.
                Opcode::PathBegin
                    if !matches!(receiver, UserCallReceiver::InitProps { .. })
                        && cur.ext == path_base::THIS
                        && cur.op1.is_unused()
                        && p + 2 < max_end
                        && !jump_targets[p + 1]
                        && !jump_targets[p + 2]
                        && ops[p + 1].code == Opcode::PathObj
                        && ops[p + 2].code == Opcode::SendVarEx
                        && ops[p + 2].op1 == Operand::Path
                        && ops[p + 2].op2.is_unused()
                        && let Some(slot) =
                            declared_this_prop_slot(scope_id, ops[p + 1].op2, literals) =>
                {
                    args.push(VirtualArg::ThisProp(slot));
                    p += 3;
                    continue;
                }
                // $v !== null ? (string) $v : null. Neither branch
                // performs a call. Check every elided temporary before
                // executing the cast so a miss can replay the full span.
                Opcode::IsNotIdentical
                    if p + 6 < max_end
                        && let (Operand::Cv(cv), Operand::Const(ci), Operand::Tmp(test)) =
                            (cur.op1, cur.op2, cur.result)
                        && matches!(literals.get(ci as usize), Some(Zval::Null))
                        && !jump_targets[p + 1..=p + 4].contains(&true)
                        && ops[p + 1].code == Opcode::JmpZ
                        && ops[p + 1].op1 == cur.result
                        && ops[p + 1].jmp as usize == p + 5
                        && ops[p + 2].code == Opcode::Cast
                        && ops[p + 2].op1 == cur.op1
                        && ops[p + 2].ext == crate::compile::expr::CAST_STRING
                        && let Operand::Tmp(converted) = ops[p + 2].result
                        && ops[p + 3].code == Opcode::QmAssign
                        && ops[p + 3].op1 == ops[p + 2].result
                        && let Operand::Tmp(dst_tmp) = ops[p + 3].result
                        && ops[p + 4].code == Opcode::Jmp
                        && ops[p + 4].jmp as usize == p + 6
                        && ops[p + 5].code == Opcode::QmAssign
                        && ops[p + 5].op1 == cur.op2
                        && ops[p + 5].result == ops[p + 3].result
                        && ops[p + 6].code == Opcode::SendVal
                        && ops[p + 6].op1 == ops[p + 3].result
                        && ops[p + 6].op2.is_unused()
                        && [test, converted, dst_tmp].iter().all(|t| {
                            !produced_tmps.contains(t)
                                && !args.contains(&VirtualArg::Op(Operand::Tmp(*t)))
                        }) =>
                {
                    for slot in [test, converted, dst_tmp] {
                        if !produced_tmps.contains(&slot) {
                            produced_tmps.push(slot);
                        }
                    }
                    inter_ops.push(VirtualInterOp::ScalarCast {
                        cv,
                        kind: ops[p + 2].ext,
                        preserve_null: true,
                        dst_tmp,
                    });
                    args.push(VirtualArg::Op(Operand::Tmp(dst_tmp)));
                    p += 7;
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
                }
                Opcode::FetchThis => {
                    if let Operand::Tmp(dst) = cur.result
                        && !produced_tmps.contains(&dst)
                    {
                        produced_tmps.push(dst);
                        inter_ops.push(VirtualInterOp::FetchThis { dst_tmp: dst });
                    } else {
                        return None;
                    }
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
                    {
                        // Clone directly from a declared property.
                        if p + 1 < max_end
                            && !jump_targets[p + 1]
                            && ops[p + 1].code == Opcode::Clone
                            && ops[p + 1].op1 == Operand::Tmp(dst)
                            && let Operand::Tmp(clone_dst) = ops[p + 1].result
                            && !produced_tmps.contains(&clone_dst)
                        {
                            produced_tmps.push(clone_dst);
                            inter_ops.push(VirtualInterOp::CloneThisProp {
                                prop_slot,
                                dst_tmp: clone_dst,
                            });
                            p += 2;
                            continue;
                        }
                        if !produced_tmps.contains(&dst) {
                            produced_tmps.push(dst);
                            inter_ops.push(VirtualInterOp::FetchThisProp {
                                dst_tmp: dst,
                                prop_slot,
                            });
                        } else {
                            return None;
                        }
                    } else {
                        return None;
                    }
                }
                Opcode::FetchStaticPropR | Opcode::FetchStaticPropIs
                    if let Operand::Tmp(dst_tmp) = cur.result
                        && !produced_tmps.contains(&dst_tmp)
                        && let Some(cell) = super::properties::resolve_static_prop_cell(
                            vm, scope_id, cur, literals,
                        ) =>
                {
                    produced_tmps.push(dst_tmp);
                    inter_ops.push(VirtualInterOp::FetchStaticProp { dst_tmp, cell });
                }
                Opcode::FetchConstant => {
                    if let Operand::Tmp(dst) = cur.result
                        && let Some(val) = resolve_folded_global_const(vm, cur, literals)
                        && !produced_tmps.contains(&dst)
                    {
                        produced_tmps.push(dst);
                        inter_ops.push(VirtualInterOp::FoldedConst { dst_tmp: dst, val });
                    } else {
                        return None;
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
                        return None;
                    }
                }
                Opcode::Concat => {
                    // Fold concatenations of literal and resolved constant strings.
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
                        return None;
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
                        return None;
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
                        return None;
                    }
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
                        return None;
                    }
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
                // A guarded getter can feed a replayable builtin before
                // the outer call. Its SEND and the builtin result may share
                // a slot. No other temporary can be consumed on this path.
                Opcode::InitFcallByName | Opcode::InitNsFcallByName
                    if let Some(call) = virtual_builtins.get(&p)
                        && let BuiltinDispatch::Fast(builtin) = call.dispatch
                        && builtin != FastBuiltin::PregMatch
                        && call.do_ip < max_end
                        && let [VirtualInterOp::Leaf(leaf, slot)] = call.inter_ops.as_slice()
                        && ops[call.do_ip].result == Operand::Tmp(*slot)
                        && ops[call.do_ip].ext & crate::compile::stmt::RESULT_UNUSED == 0
                        && !produced_tmps.contains(slot)
                        && call.args.contains(&VirtualArg::Op(Operand::Tmp(*slot)))
                        && call.args.iter().all(|arg| {
                            matches!(
                                arg,
                                VirtualArg::Op(Operand::Const(_) | Operand::Cv(_))
                                    | VirtualArg::Arithmetic { .. }
                            ) || *arg == VirtualArg::Op(Operand::Tmp(*slot))
                        }) =>
                {
                    produced_tmps.push(*slot);
                    inter_ops.push(VirtualInterOp::Leaf(leaf.clone(), *slot));
                    inter_ops.push(VirtualInterOp::NestedBuiltin {
                        builtin,
                        args: call.args.clone(),
                        dst_tmp: *slot,
                    });
                    p = call.do_ip + 1;
                    continue;
                }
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
                    return None;
                }
                Opcode::BoolNot => {
                    if let Operand::Tmp(dst) = cur.result
                        && is_readable_op(cur.op1)
                        && !matches!(cur.op1, Operand::Tmp(_))
                        && !produced_tmps.contains(&dst)
                    {
                        produced_tmps.push(dst);
                        inter_ops.push(VirtualInterOp::BoolNot {
                            op1: cur.op1,
                            dst_tmp: dst,
                        });
                    } else {
                        return None;
                    }
                }
                Opcode::New
                    if matches!(cur.op1, Operand::Const(_))
                        && let Operand::Tmp(dst) = cur.result
                        && !produced_tmps.contains(&dst)
                        && let Some(ce) = oa.cached_class(p)
                        && let Some(plan) = initializer_plan(&ce) =>
                {
                    let arity = plan.arity as usize;
                    let mut inner_args = Vec::with_capacity(arity);
                    let mut q = p + 1;
                    let inner_limit = (q + 16).min(max_end);
                    let mut inner_do = None;
                    while q < inner_limit {
                        let iop = &ops[q];
                        match iop.code {
                            Opcode::SendVal | Opcode::SendVar | Opcode::SendVarEx
                                if is_readable_op(iop.op1) =>
                            {
                                inner_args.push(iop.op1);
                            }
                            Opcode::Add
                            | Opcode::Sub
                            | Opcode::Mod
                            | Opcode::IsIdentical
                            | Opcode::IsNotIdentical
                                if let Operand::Tmp(idst) = iop.result
                                    && is_readable_op(iop.op1)
                                    && is_readable_op(iop.op2)
                                    && !produced_tmps.contains(&idst) =>
                            {
                                produced_tmps.push(idst);
                                inter_ops.push(VirtualInterOp::IntBinOp {
                                    code: iop.code,
                                    op1: iop.op1,
                                    op2: iop.op2,
                                    dst_tmp: idst,
                                });
                            }
                            Opcode::DoFcall => {
                                inner_do = Some(q);
                                break;
                            }
                            _ => return None,
                        }
                        q += 1;
                    }
                    if let Some(done_q) = inner_do
                        && inner_args.len() == arity
                        && inner_args.len() <= 8
                    {
                        produced_tmps.push(dst);
                        inter_ops.push(VirtualInterOp::InitProps {
                            plan,
                            args: inner_args,
                            dst_tmp: dst,
                        });
                        // NEW can skip DO_FCALL for a constructorless class.
                        // Consume its merge target here if it is a positional send.
                        if done_q + 1 == cur.jmp as usize
                            && done_q + 1 < max_end
                            && let next = &ops[done_q + 1]
                            && matches!(
                                next.code,
                                Opcode::SendVal | Opcode::SendVar | Opcode::SendVarEx
                            )
                            && next.op2.is_unused()
                            && is_readable_op(next.op1)
                        {
                            args.push(VirtualArg::Op(next.op1));
                            p = done_q + 1;
                        } else {
                            p = done_q;
                        }
                    } else {
                        return None;
                    }
                }
                _ => return None,
            }
            p += 1;
        }
        let end = do_ip?;
        if args.len() > 8 || !matches!(ops[end].result, Operand::Tmp(_) | Operand::Unused) {
            return None;
        }
        // A temporary has one owner. Moving a receiver or argument twice
        // would expose an empty slot on the second use.
        if let UserCallReceiver::Tmp(t) | UserCallReceiver::DynamicClosureTmp(t) = receiver
            && (args.contains(&VirtualArg::Op(Operand::Tmp(t))) || produced_tmps.contains(&t))
        {
            return None;
        }
        for (idx, &arg) in args.iter().enumerate() {
            if matches!(arg, VirtualArg::Op(Operand::Tmp(_))) && args[idx + 1..].contains(&arg) {
                return None;
            }
        }
        // Only speculate on computations which produce unowned scalars
        // and can be replayed at NEW after a failed guard. Every TMP send
        // must come from this span, so no pre-existing owner is consumed.
        if let UserCallReceiver::InitProps { plan, dst_tmp } = receiver
            && (args.len() != plan.arity as usize
                || !ops[end].result.is_unused()
                || produced_tmps.contains(&dst_tmp)
                || args.iter().any(
                    |a| matches!(a, VirtualArg::Op(Operand::Tmp(t)) if !produced_tmps.contains(t)),
                )
                || inter_ops.iter().any(|op| {
                    !matches!(
                        op,
                        VirtualInterOp::IntBinOp { .. } | VirtualInterOp::BoolNot { .. }
                    )
                }))
        {
            return None;
        }
        Some(Arguments {
            end,
            args,
            produced_tmps,
            inter_ops,
        })
    }
}

#[test]
fn native_early_return_materializes_only_for_argument_inspection() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    vm.capture_output();
    assert_eq!(
        vm.run_direct(
            r#"
        function inspectArgs($v, $fallback = 8) {
            if ($v) return $fallback;
            return implode(',', func_get_args());
        }
        function forwardArgs($v) { return inspectArgs($v, 2, 3); }
        for ($i = 0; $i < 160; ++$i) $n = forwardArgs(1);
        echo $n, ':', forwardArgs(0), ':', inspectArgs(0);
    "#
        ),
        0
    );
    assert_eq!(vm.take_output(), b"2:0,2,3:0");
    let func = &vm.functions[b"inspectargs".as_slice()];
    let oa = func.op_array().unwrap();
    assert!(oa.ops.iter().any(|op| op.code == Opcode::FuncGetArgs));
    assert_ne!(oa.jit().frameless_entry.get(), 0);
}

#[test]
fn cold_frame_operations_preserve_native_calls_and_exception_state() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    vm.capture_output();
    assert_eq!(
        vm.run_direct(
            r#"
        class Fold {
            private static int $bias = 1;
            function add($n, $v) {
                if ($v < 0) throw new Exception('negative');
                return $n + $v;
            }
            function run($rows, $edit = false) {
                if ($edit) {
                    foreach ($rows as &$item) $item++;
                    unset($item);
                }
                $n = 0;
                try {
                    foreach ($rows as $v) $n = $this->add($n + self::$bias, $v);
                } catch (Exception $e) {
                    return $e->getMessage() . ':' . $n;
                }
                return $n;
            }
            function inspect($show) {
                if ($show) return implode(',', func_get_args());
                return 42;
            }
            function countCalls($slow) {
                if (!$slow) return 0;
                static $calls = 0;
                return ++$calls;
            }
            static function change() { self::$bias = 3; }
        }
        $f = new Fold;
        for ($i = 0; $i < 160; ++$i) {
            $a = $f->run([2, 4]);
            $b = $f->inspect(false);
            $c = $f->countCalls(false);
        }
        echo $a, ':', $b, ':', $c, '|';
        Fold::change();
        echo $f->run([2, 4]), ':', $f->run([2, -1, 4]), ':', $f->run([2, 4], true), '|';
        echo $f->inspect(true, 7), ':', $f->countCalls(true), ':', $f->countCalls(true);
        for ($i = 0; $i < 32; ++$i) {
            $f->run([2, 4]);
            $f->inspect(false);
            $f->countCalls(false);
        }
    "#
        ),
        0
    );
    assert_eq!(vm.take_output(), b"8:42:0|12:negative:5:14|1,7:1:2");
    let class = &vm.classes[b"fold".as_slice()];
    for name in ["run", "inspect", "countcalls"] {
        let method = &class.methods[name.as_bytes()];
        let oa = method.op_array().unwrap();
        assert!(is_frameless_eligible(method, oa), "{name}");
        let jit = oa.jit();
        assert_ne!(jit.frameless_entry.get(), 0, "{name}");
        let state = jit.frameless_state.borrow();
        let crate::jit::FramelessState::Compiled(entry) = &*state else {
            panic!("missing frameless entry for {name}");
        };
        assert_eq!(entry.meta.exit_score.get(), 0, "{name}");
    }
}
