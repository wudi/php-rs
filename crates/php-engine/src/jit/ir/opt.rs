//! Dominance-scoped value numbering, invariant motion and SSA cleanup.
//! Entry guards can restart before all effects. Checked PHP operations keep
//! their original recovery state unless a dominating success proves them safe.
use super::cfg::Cfg;
use super::graph::*;
use crate::opcode::Opcode;
use std::collections::HashMap;

// Only replace checked operations whose result is representable. In particular
// an overflow may promote to double, and zero divisors must still throw.
fn fold(op: Opcode, x: i64, y: i64) -> Option<i64> {
    use Opcode::*;
    Some(match op {
        Add => x.checked_add(y)?,
        Sub => x.checked_sub(y)?,
        Mul => x.checked_mul(y)?,
        Mod => x.checked_rem(y)?,
        Sl if y >= 64 => 0,
        Sr if y >= 64 => x >> 63,
        Sl => x.checked_shl(y.try_into().ok()?)?,
        Sr => x.checked_shr(y.try_into().ok()?)?,
        BwAnd => x & y,
        BwOr => x | y,
        BwXor => x ^ y,
        IsIdentical | IsEqual => i64::from(x == y),
        IsNotIdentical | IsNotEqual => i64::from(x != y),
        IsSmaller => i64::from(x < y),
        IsSmallerOrEqual => i64::from(x <= y),
        _ => return None,
    })
}

fn simplify(kind: Kind, values: &[Value]) -> Kind {
    use Opcode::*;
    let value = |x: ValueId| &values[x.0];
    match kind {
        Kind::Unary(op, x) => match (op, value(x).kind) {
            (Bool, _) if value(x).ty == Type::Bool => Kind::Copy(x),
            (BoolNot, Kind::Unary(BoolNot, b)) if value(b).ty == Type::Bool => Kind::Copy(b),
            (BwNot, Kind::Const(n)) => Kind::Const(!n),
            (Bool | BoolNot, Kind::Const(n)) => {
                let falsy = match value(x).ty {
                    Type::Byte => n == u64::from(b'0'),
                    Type::Float => {
                        let v = f64::from_bits(n);
                        if v.is_nan() {
                            return kind;
                        }
                        v == 0.0
                    }
                    _ => n == 0,
                };
                Kind::Const(u64::from(falsy == (op == BoolNot)))
            }
            _ => kind,
        },
        Kind::Binary(op, x, y) if value(x).ty != Type::Float => {
            match (op, value(x).kind, value(y).kind) {
                (_, Kind::Const(a), Kind::Const(b)) => {
                    fold(op, a as i64, b as i64).map_or(kind, |n| Kind::Const(n as u64))
                }
                (Add | Sub | BwOr | BwXor | Sl | Sr, _, Kind::Const(0))
                | (Mul, _, Kind::Const(1)) => Kind::Copy(x),
                (Add | BwOr | BwXor, Kind::Const(0), _) | (Mul, Kind::Const(1), _) => Kind::Copy(y),
                // Put literal bytes and integers on the immediate side of
                // the comparison, also numbering reversed tests together.
                (IsEqual | IsNotEqual | IsIdentical | IsNotIdentical, Kind::Const(_), _) => {
                    Kind::Binary(op, y, x)
                }
                _ => kind,
            }
        }
        _ => kind,
    }
}

fn rewrite_state(s: &mut Snapshot, aliases: &[ValueId]) {
    for (slot, v) in &mut s.slots {
        if let Slot::Property(p) = slot {
            *p = aliases[p.0];
        }
        *v = aliases[v.0];
    }
}

fn rewrite_edge(edge: &mut Edge, aliases: &[ValueId]) {
    match edge {
        Edge::FuncRet(v) => *v = aliases[v.0],
        Edge::Exit(s) => rewrite_state(s, aliases),
        Edge::Jump(_, args) => {
            for v in args {
                *v = aliases[v.0];
            }
        }
    }
}

// A while loop starts at its body. The backedge isset proves the next
// byte exists, but an OSR entry can arrive independently. Check both inputs
// to the header and carry the normalized offset separately from the PHP CV.
fn forward_offset(g: &mut Graph, invariant: &[bool]) {
    let mut backedges = g.blocks.iter().enumerate().filter(|(_, block)| {
        block
            .edges()
            .any(|edge| matches!(edge, Edge::Jump(BlockId(0), _)))
    });
    let Some((i, latch)) = backedges.next() else {
        return;
    };
    if backedges.next().is_some() {
        return;
    }
    let (Some((test, true, Edge::Jump(BlockId(0), args))), Some(Edge::Exit(done))) =
        (&latch.branch, &latch.next)
    else {
        return;
    };
    let Kind::IssetOffset { len, index } = g.values[test.0].kind else {
        return;
    };
    if !invariant[len.0] {
        return;
    }
    let header = &g.blocks[0];
    let Some((fetch, param)) = header.body.iter().find_map(|&id| {
        let v = &g.values[id.0];
        let Kind::Fetch {
            len: size,
            index: offset,
            ..
        } = v.kind
        else {
            return None;
        };
        let p = header.params.iter().position(|&x| x == offset)?;
        (v.ty == Type::Byte && size == len && args[p] == index).then_some((id, p))
    }) else {
        return;
    };
    let Some(Edge::Jump(_, inputs)) = &g.entry.next else {
        return;
    };
    let first = inputs[param];
    let done = done.clone();
    let miss = Snapshot {
        ip: g.poll.ip,
        slots: vec![],
    };
    let initial = g.value(
        Kind::CheckedOffset { len, index: first },
        Type::Int,
        Some(miss),
    );
    let next = g.value(Kind::CheckedOffset { len, index }, Type::Int, Some(done));
    let offset = g.value(Kind::Param, Type::Int, None);
    g.entry.body.push(initial);
    if let Some(Edge::Jump(_, inputs)) = &mut g.entry.next {
        inputs.push(initial);
    }
    let latch = &mut g.blocks[i];
    latch.body.push(next);
    let (_, _, mut edge) = latch.branch.take().unwrap();
    if let Edge::Jump(_, args) = &mut edge {
        args.push(next);
    }
    latch.next = Some(edge);
    g.blocks[0].params.push(offset);
    let v = &mut g.values[fetch.0];
    if let Kind::Fetch { index, .. } = &mut v.kind {
        *index = offset;
        v.exit = None;
    }
}

fn rewrite(g: &mut Graph, aliases: &[ValueId]) {
    for b in std::iter::once(&mut g.entry).chain(&mut g.blocks) {
        for &id in &b.body {
            let v = &mut g.values[id.0];
            v.kind.operands(|x| *x = aliases[x.0]);
            if let Some(s) = &mut v.exit {
                rewrite_state(s, aliases);
            }
        }
        if let Some((test, _, edge)) = &mut b.branch {
            *test = aliases[test.0];
            rewrite_edge(edge, aliases);
        }
        if let Some(edge) = &mut b.next {
            rewrite_edge(edge, aliases);
        }
    }
    rewrite_state(&mut g.poll, aliases);
}

// Collapse trivial phis, including loop-carried inputs unchanged on every
// latch. Remove the corresponding column from every parallel assignment.
fn simplify_params(g: &mut Graph, cfg: &Cfg) {
    let mut aliases: Vec<_> = (0..g.values.len()).map(ValueId).collect();
    for &i in cfg.order.iter().skip(1) {
        let b = &g.blocks[i];
        for (k, &p) in b.params.iter().enumerate() {
            let mut other = None;
            for &pred in &cfg.preds[i] {
                for e in g.blocks[pred].edges() {
                    if let Edge::Jump(dest, args) = e
                        && dest.0 == i
                    {
                        let x = aliases[args[k].0];
                        if x != p {
                            other = Some(if other.is_none_or(|old| old == x) {
                                x
                            } else {
                                p
                            });
                        }
                    }
                }
            }
            if let Some(x) = other {
                aliases[p.0] = x;
            }
        }
    }
    let keep: Vec<Vec<_>> = g
        .blocks
        .iter()
        .map(|b| b.params.iter().map(|&p| aliases[p.0] == p).collect())
        .collect();
    for b in &mut g.blocks {
        b.params.retain(|&p| aliases[p.0] == p);
        for e in b.branch.iter_mut().map(|b| &mut b.2).chain(&mut b.next) {
            if let Edge::Jump(dest, args) = e {
                let mut mask = keep[dest.0].iter();
                args.retain(|_| *mask.next().unwrap());
            }
        }
    }
    g.previous.retain(|&p| aliases[p.0] == p);
    rewrite(g, &aliases);
}

fn numberable(v: &Value) -> bool {
    match v.kind {
        Kind::CallSelf(..)
        | Kind::CallMethod(..)
        | Kind::InitChild(..)
        | Kind::NewPair(..)
        | Kind::Poll
        | Kind::Counter { .. }
        | Kind::CheckCounter(_)
        | Kind::BindRow { .. }
        | Kind::Store { .. }
        | Kind::PackedTest { .. } => false,
        // A fixed view survives writes, but a packed element can change
        // through any alias. Only string bytes are immutable.
        Kind::Fetch { .. } => v.ty == Type::Byte,
        _ => true,
    }
}

fn gvn(g: &mut Graph, cfg: &Cfg) {
    let mut aliases: Vec<_> = (0..g.values.len()).map(ValueId).collect();
    // Bucket by opcode and first operand. Compare the entire typed expression
    // (including literal bits, flags and all operands) before substitution.
    let mut table = HashMap::<_, Vec<(Option<usize>, ValueId)>>::new();
    for index in std::iter::once(None).chain(cfg.order.iter().copied().map(Some)) {
        let b = match index {
            None => &mut g.entry,
            Some(i) => &mut g.blocks[i],
        };
        b.body.retain(|&id| {
            let mut kind = g.values[id.0].kind;
            kind.operands(|x| *x = aliases[x.0]);
            let kind = simplify(kind, &g.values);
            let safe_shift = matches!(kind, Kind::Binary(Opcode::Sl | Opcode::Sr, _, y)
                if matches!(g.values[y.0].kind, Kind::Const(n) if (n as i64) >= 0));
            let v = &mut g.values[id.0];
            v.kind = kind;
            if matches!(kind, Kind::Const(_)) || safe_shift {
                v.exit = None;
            }
            if let Kind::Copy(src) = kind {
                aliases[id.0] = src;
                return false;
            }
            if !numberable(v) {
                return true;
            }
            let ty = v.ty;
            let mut key = None;
            let mut expr = kind;
            expr.operands(|x| {
                key.get_or_insert(x.0);
            });
            let candidates = table
                .entry((std::mem::discriminant(&kind), key))
                .or_default();
            for &(at, old) in candidates.iter().rev() {
                let prior = &g.values[old.0];
                if prior.kind == kind
                    && prior.ty == ty
                    && at.is_none_or(|a| index.is_some_and(|i| cfg.dominates(a, i)))
                {
                    aliases[id.0] = old;
                    return false;
                }
            }
            candidates.push((index, id));
            true
        });
    }
    // Rewrite backedges after visiting their definitions.
    rewrite(g, &aliases);
}

fn licm(g: &mut Graph, cfg: &Cfg) {
    let mut invariant = vec![false; g.values.len()];
    for &v in &g.entry.body {
        invariant[v.0] = true;
    }
    for i in cfg
        .order
        .iter()
        .copied()
        .chain((0..g.blocks.len()).filter(|&i| cfg.idom[i].is_none()))
    {
        g.blocks[i].body.retain(|&id| {
            let v = &mut g.values[id.0];
            let mut safe = numberable(v)
                && (v.exit.is_none()
                    || matches!(
                        v.kind,
                        Kind::GuardTag(..)
                            | Kind::GuardWritable(_)
                            | Kind::GuardSubstring(_)
                            | Kind::Property(..)
                            | Kind::ArrayCount(_)
                            | Kind::PackedData(_)
                            | Kind::WritableData(_)
                            | Kind::LoadByte(_)
                            | Kind::IssetLocal(..)
                            | Kind::VerifyCall(..)
                            | Kind::Receiver(..)
                            | Kind::VerifyClosure(..)
                            | Kind::CheckedOffset { .. }
                            | Kind::Scan(Search::Span { .. } | Search::StopBytes, ..)
                    ));
            v.kind.operands(|x| safe &= invariant[x.0]);
            if safe {
                if let Some(s) = &mut v.exit {
                    s.ip = g.poll.ip;
                    s.slots.clear();
                }
                invariant[id.0] = true;
                g.entry.body.push(id);
            }
            !safe
        });
    }
    // An inner loop can also depend on an outer induction variable. Move
    // unguarded expressions to its unique dedicated preheader, inside out.
    for lp in cfg.loops.iter().rev().filter(|lp| lp.header != 0) {
        let mut outside = cfg.preds[lp.header]
            .iter()
            .copied()
            .filter(|&p| !lp.members[p]);
        let Some(pre) = outside.next() else { continue };
        if outside.next().is_some() || g.blocks[pre].branch.is_some() {
            continue;
        }
        let mut local = vec![false; g.values.len()];
        for &i in &cfg.order {
            if lp.members[i] {
                let b = &g.blocks[i];
                for v in b.params.iter().chain(&b.body) {
                    local[v.0] = true;
                }
            }
        }
        let mut moved = vec![];
        for &i in &cfg.order {
            if !lp.members[i] {
                continue;
            }
            g.blocks[i].body.retain(|&id| {
                let v = &mut g.values[id.0];
                let mut safe = v.exit.is_none() && numberable(v);
                v.kind.operands(|x| safe &= !local[x.0]);
                if safe {
                    moved.push(id);
                    local[id.0] = false;
                }
                !safe
            });
        }
        g.blocks[pre].body.extend(moved);
    }
}

fn dce(g: &mut Graph) {
    let mut stack = vec![];
    let mut live = vec![false; g.values.len()];
    stack.extend(g.poll.slots.iter().map(|&(_, x)| x));
    for b in std::iter::once(&g.entry).chain(&g.blocks) {
        b.terminator_uses(|v| stack.push(v));
        for &id in &b.body {
            let v = &g.values[id.0];
            if v.exit.is_some()
                || matches!(
                    v.kind,
                    Kind::Store { .. } | Kind::Poll | Kind::InitChild(..)
                )
            {
                stack.push(id);
            }
        }
    }
    while let Some(id) = stack.pop() {
        if !std::mem::replace(&mut live[id.0], true) {
            g.values[id.0].uses(|x| stack.push(x));
        }
    }
    for b in std::iter::once(&mut g.entry).chain(&mut g.blocks) {
        b.body.retain(|id| live[id.0]);
    }
}

pub(super) fn optimize(g: &mut Graph) {
    let cfg = Cfg::new(g);
    simplify_params(g, &cfg);
    gvn(g, &cfg);
    licm(g, &cfg);
    // Hoisting creates new dominance relations between sibling expressions.
    gvn(g, &cfg);
    let mut invariant = vec![false; g.values.len()];
    let mut precise = std::collections::BTreeSet::new();
    for &id in &g.entry.body {
        invariant[id.0] = true;
        if let Kind::GuardTag(slot, Type::Int | Type::Bool | Type::Float) = g.values[id.0].kind {
            precise.insert(slot);
        }
    }
    g.entry.body.retain(|id| {
        !matches!(g.values[id.0].kind,
        Kind::GuardTag(slot, Type::Any) | Kind::GuardWritable(slot) if precise.contains(&slot))
    });
    forward_offset(g, &invariant);
    dce(g);
}
