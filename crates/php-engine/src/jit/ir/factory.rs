//! Prove the two-field constructor and both return paths before replacing
//! NEW/SEND/DO with NewPair and two moves. No owned value crosses a join.
use super::*;
use crate::opcode::{LeafPlan, Opcode::*};
use crate::vm::calls::accepts_plain_object;

fn constructor(ce: &ClassEntry, defaults: bool) -> Option<bool> {
    if !ZvalAbi::get().zobj_fast_layout
        || !ce.plain_instantiation
        || !ce.defaults_ready.get()
        || !ce.statics_ready.get()
        || ce.slots.len() != 2
        || ce.magic.dtor.is_some()
    {
        return None;
    }
    let ctor = ce.magic.ctor.as_ref()?;
    if ctor.flags & (acc::PRIVATE | acc::PROTECTED | acc::DEPRECATED | acc::ABSTRACT) != 0
        || ctor.is_variadic()
        || ctor.hook.is_some()
        || ctor.params.len() != 2
        || (defaults && ctor.required != 0)
    {
        return None;
    }
    let accepts = |ty: &crate::types::TypeDecl| {
        ty.mask & mask::NULL != 0 && accepts_plain_object(ty, ce, None)
    };
    for p in &ctor.params {
        if p.by_ref
            || !p.ty.as_ref().is_none_or(accepts)
            || (defaults && !matches!(p.default, Some(crate::constexpr::CExpr::Lit(Zval::Null))))
        {
            return None;
        }
    }
    let oa = ctor.op_array()?;
    let LeafPlan::InitTwoThisProps {
        write_slot0,
        write_slot1,
    } = oa.leaf_plan()
    else {
        return None;
    };
    // On cold descent the constructor might not have run yet.
    let resolve = |site, ip: usize| -> Option<usize> {
        if let Some((slot, accepted)) = oa.property_cache.get_write(site, ce.id, ctor.scope) {
            return (accepted.mask & mask::NULL != 0
                && accepted.classes.is_none_or(|cs| cs.contains(&ce.id)))
            .then_some(slot);
        }
        let info = ce.props.get(name(oa, oa.ops.get(ip)?.op2)?)?;
        if info.flags & (acc::STATIC | acc::READONLY | acc::PRIVATE_SET | acc::PROTECTED_SET) != 0
            || info.has_hooks()
            || (info.flags & acc::PUBLIC == 0 && ctor.scope != Some(info.ce))
            || !info.ty.as_ref().is_none_or(accepts)
        {
            return None;
        }
        Some(info.slot as usize)
    };
    match (resolve(write_slot0, 2)?, resolve(write_slot1, 4)?) {
        (0, 1) => Some(false),
        (1, 0) => Some(true),
        _ => None,
    }
}

fn returned(ops: &[Op], mut src: Operand) -> Option<usize> {
    let mut i = 0;
    if ops.first()?.code == VerifyReturnType {
        if ops[0].op1 != src {
            return None;
        }
        src = ops[0].result;
        i += 1;
    }
    (ops.get(i)?.code == Return && ops[i].op1 == src).then_some(i + 1)
}

pub(super) fn build(func: &FuncRef, oa: &OpArray) -> Option<Graph> {
    let ops = &oa.ops;
    let [recv, cmp, branch, leaf, ..] = &ops[..] else {
        return None;
    };
    let le = cmp.code == IsSmallerOrEqual;
    let zero = |x| matches!(literal(oa, x), Some(Zval::Long(0)));
    let arg = Operand::Cv(0);
    if recv.code != Recv
        || recv.result != arg
        || !matches!(cmp.code, IsIdentical | IsEqual | IsSmallerOrEqual)
        || !((cmp.op1 == arg && zero(cmp.op2)) || (!le && cmp.op2 == arg && zero(cmp.op1)))
        || branch.code != JmpZ
        || branch.op1 != cmp.result
        || leaf.code != New
    {
        return None;
    }
    let rec = branch.jmp as usize;
    let parent = ops.get(rec)?;
    if parent.code != New || !name(oa, leaf.op1)?.eq_ignore_ascii_case(name(oa, parent.op1)?) {
        return None;
    }
    let ce = oa.cached_class(3).or_else(|| oa.cached_class(rec))?;
    if [3, rec]
        .iter()
        .any(|&i| oa.cached_class(i).is_some_and(|c| c.id != ce.id))
        || func
            .ret_type
            .as_ref()
            .is_some_and(|rt| !accepts_plain_object(rt, &ce, None))
    {
        return None;
    }
    let arm = ops.get(4..rec)?;
    let sends = arm.iter().position(|op| op.code == DoFcall)?;
    if !matches!(sends, 0 | 2)
        || !arm[..sends].iter().all(|op| {
            op.code == SendVal
                && op.op2.is_unused()
                && matches!(literal(oa, op.op1), Some(Zval::Null))
        })
    {
        return None;
    }
    let swap = constructor(&ce, sends == 0)?;
    let tail = &arm[sends + 1..];
    let join = if let [copy, jmp] = tail
        && copy.code == QmAssign
        && copy.op1 == leaf.result
        && jmp.code == Jmp
    {
        Some((copy.result, jmp.jmp as usize))
    } else {
        if returned(tail, leaf.result)? != tail.len() {
            return None;
        }
        None
    };
    let send = |op: &Op, src| {
        matches!(op.code, SendVal | SendVar | SendVarEx) && op.op2.is_unused() && op.op1 == src
    };
    let mut ip = rec + 1;
    for _ in 0..2 {
        let [init, sub, arg_send, call, child] = ops.get(ip..ip + 5)? else {
            return None;
        };
        if !matches!(init.code, InitFcallByName | InitNsFcallByName)
            || !recursive(func, oa, ip)
            || sub.code != Sub
            || sub.op1 != arg
            || !matches!(literal(oa, sub.op2), Some(Zval::Long(1)))
            || !send(arg_send, sub.result)
            || call.code != DoFcall
            || call.result.is_unused()
            || !send(child, call.result)
        {
            return None;
        }
        ip += 5;
    }
    if ops.get(ip)?.code != DoFcall {
        return None;
    }
    ip += 1;
    let mut src = parent.result;
    if let Some((dst, target)) = join {
        let copy = ops.get(ip)?;
        if copy.code != QmAssign || copy.op1 != src || copy.result != dst || ip + 1 != target {
            return None;
        }
        ip += 1;
        src = dst;
    }
    returned(&ops[ip..], src)?;
    Some(graph(std::rc::Rc::as_ptr(&ce) as usize, le, swap))
}

fn graph(ce: usize, le: bool, swap: bool) -> Graph {
    let mut g = Graph {
        function: Some(Function {
            factory: true,
            #[cfg(feature = "jit-profile")]
            tier: "factory",
            ..Function::default()
        }),
        ..Graph::default()
    };
    let d = argument(&mut g, 0, Type::Int);
    let zero = g.value(Kind::Const(0), Type::Int, None);
    let one = g.value(Kind::Const(1), Type::Int, None);
    g.entry.body.extend([zero, one]);
    g.entry.next = Some(jump(0));
    let op = if le { IsSmallerOrEqual } else { IsEqual };
    let test = g.value(Kind::Binary(op, d, zero), Type::Bool, None);
    g.blocks.push(Block {
        body: vec![test],
        branch: Some((test, true, jump(3))),
        next: Some(jump(1)),
        ..Block::default()
    });
    let mut guard = Block {
        next: Some(jump(2)),
        ..Block::default()
    };
    if !le {
        let negative = g.value(Kind::Binary(IsSmaller, d, zero), Type::Bool, None);
        guard.body.push(negative);
        guard.branch = Some((negative, true, restart()));
    }
    g.blocks.push(guard);
    let dec = g.value(
        Kind::Binary(Sub, d, one),
        Type::Int,
        Some(Snapshot::default()),
    );
    let args = [Some(dec), None, None, None];
    // PHP allocates the parent at NEW, before evaluating constructor
    // arguments. This order is observable through spl_object_id().
    let node = g.value(Kind::NewPair(ce), Type::Any, None);
    let mut body = vec![dec, node];
    for slot in [u32::from(swap), u32::from(!swap)] {
        let child = g.value(
            Kind::CallSelf(args, Some(node)),
            Type::Any,
            Some(Snapshot::default()),
        );
        let init = g.value(Kind::InitChild(node, child, slot), Type::Any, None);
        body.extend([child, init]);
    }
    g.blocks.push(Block {
        body,
        next: Some(Edge::FuncRet(node)),
        ..Block::default()
    });
    let leaf = g.value(Kind::NewPair(ce), Type::Any, None);
    g.blocks.push(Block {
        body: vec![leaf],
        next: Some(Edge::FuncRet(leaf)),
        ..Block::default()
    });
    g
}
