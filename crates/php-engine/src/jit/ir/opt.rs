//! Value numbering is local except for expressions proven invariant for
//! the entire activation. Guards promoted with them restart at the header,
//! before any bytecode effects. Checked arithmetic stays at its original IP.

use super::graph::*;
use crate::opcode::Opcode;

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
    for (_, v) in &mut s.slots {
        *v = aliases[v.0];
    }
}

fn rewrite_edge(edge: &mut Edge, aliases: &[ValueId]) {
    match edge {
        Edge::Exit(s) => rewrite_state(s, aliases),
        Edge::Jump(_, args) => {
            for v in args {
                *v = aliases[v.0];
            }
        }
    }
}

// Short-circuit tests and else-if chains often fetch the same byte once
// per label. A single predecessor has already checked bounds on either arm.
// Pass its result explicitly so no register must stay live across blocks.
fn forward_bytes(g: &mut Graph) {
    // The builder permits backward jumps only to the polling header.
    // Every other block has seen all of its predecessors when we reach it.
    let mut incoming = vec![(0, None); g.blocks.len()];
    for i in 0..g.blocks.len() {
        let (before, rest) = g.blocks.split_at_mut(i);
        let block = &mut rest[0];
        let mut last = None;
        for &id in &block.body {
            let v = &mut g.values[id.0];
            let Kind::Fetch { data, len, index } = v.kind else {
                continue;
            };
            if v.ty != Type::Byte {
                continue;
            }
            last = Some((BlockId(i), id, data, len, index));
            let (1, Some((BlockId(from), byte, ptr, size, offset))) = incoming[i] else {
                continue;
            };
            if (ptr, size) != (data, len) {
                continue;
            }
            let parent = &mut before[from];
            let Some(Edge::Jump(_, args)) = parent
                .branch
                .iter_mut()
                .map(|b| &mut b.2)
                .chain(&mut parent.next)
                .find(|edge| matches!(edge, Edge::Jump(dest, _) if dest.0 == i))
            else {
                continue;
            };
            if index == offset
                || block
                    .params
                    .iter()
                    .zip(args.iter())
                    .any(|(&p, &arg)| p == index && arg == offset)
            {
                args.push(byte);
                block.params.push(id);
                v.kind = Kind::Param;
                v.exit = None;
            }
        }
        block.body.retain(|id| g.values[id.0].kind != Kind::Param);
        for edge in block.edges() {
            if let Edge::Jump(dest, _) = edge {
                let (count, source) = &mut incoming[dest.0];
                *count += 1;
                *source = last;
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

pub(super) fn optimize(g: &mut Graph) {
    let mut aliases: Vec<_> = (0..g.values.len()).map(ValueId).collect();
    let mut invariant = vec![false; g.values.len()];
    let mut pre = Vec::<ValueId>::new();
    let mut byte_fetches = 0;
    let mut has_isset = false;
    for block in std::iter::once(&mut g.entry).chain(&mut g.blocks) {
        let mut local = Vec::<ValueId>::new();
        for id in block.body.drain(..) {
            let v = &mut g.values[id.0];
            v.kind.operands(|x| *x = aliases[x.0]);
            if let Some(s) = &mut v.exit {
                rewrite_state(s, &aliases);
            }
            let kind = simplify(v.kind, &g.values);
            let safe_shift = matches!(kind, Kind::Binary(Opcode::Sl | Opcode::Sr, _, y)
                if matches!(g.values[y.0].kind, Kind::Const(n) if (n as i64) >= 0));
            let v = &mut g.values[id.0];
            v.kind = kind;
            if matches!(kind, Kind::Const(_)) || safe_shift {
                v.exit = None;
            }
            if let Kind::Copy(src) = v.kind {
                aliases[id.0] = src;
                continue;
            }
            let hoist = match v.kind {
                Kind::IssetOffset { len, index } => {
                    has_isset = true;
                    invariant[len.0] && invariant[index.0]
                }
                Kind::Len(x) | Kind::Data(x) | Kind::ToFloat(x) => invariant[x.0],
                Kind::GuardSubstring(len) if invariant[len.0] => {
                    v.exit = Some(Snapshot {
                        ip: g.poll.ip,
                        slots: vec![],
                    });
                    true
                }
                Kind::Slice(s, start, len) => {
                    invariant[s.0] && invariant[start.0] && len.is_none_or(|x| invariant[x.0])
                }
                Kind::Scan(
                    Search::Span { .. } | Search::AcceptBytes | Search::StopBytes,
                    s,
                    mask,
                    off,
                    len,
                ) if invariant[s.0]
                    && invariant[mask.0]
                    && off.is_none_or(|x| invariant[x.0])
                    && len.is_none_or(|x| invariant[x.0]) =>
                {
                    // Inputs are exact strings and integers. Even a defensive
                    // ABI miss here must restart before any loop effects.
                    if let Some(exit) = &mut v.exit {
                        exit.ip = g.poll.ip;
                        exit.slots.clear();
                    }
                    true
                }
                Kind::LoadSlot(_)
                | Kind::ArrayCount(_)
                | Kind::PackedData(_)
                | Kind::PackedLen(_)
                | Kind::LoadByte(_)
                | Kind::GuardTag(..)
                | Kind::GuardWritable(_)
                | Kind::Literal(_)
                | Kind::Const(_)
                | Kind::VerifyCall(..)
                | Kind::Property(..)
                | Kind::Mask(_) => true,
                _ => false,
            };
            let pool = if hoist { &mut pre } else { &mut local };
            let v = &g.values[id.0];
            // Equal checked expressions in the same block already passed
            // their guards on the dominating evaluation.
            if let Some(&old) = pool.iter().find(|x| {
                let old = &g.values[x.0];
                old.kind == v.kind && old.ty == v.ty
            }) {
                aliases[id.0] = old;
            } else {
                if v.ty == Type::Byte && matches!(v.kind, Kind::Fetch { .. }) {
                    byte_fetches += 1;
                }
                invariant[id.0] = hoist;
                pool.push(id);
            }
        }
        block.body = local;
        if let Some((test, _, edge)) = &mut block.branch {
            *test = aliases[test.0];
            rewrite_edge(edge, &aliases);
        }
        if let Some(edge) = &mut block.next {
            rewrite_edge(edge, &aliases);
        }
    }
    // All slot guards dominate every block. A precise scalar guard also
    // proves the slot can be reused without running a destructor.
    let scalars: std::collections::BTreeSet<_> = pre
        .iter()
        .filter_map(|id| match g.values[id.0].kind {
            Kind::GuardTag(slot, Type::Int | Type::Bool | Type::Float) => Some(slot),
            _ => None,
        })
        .collect();
    pre.retain(|id| !matches!(g.values[id.0].kind, Kind::GuardTag(slot, Type::Any) if scalars.contains(&slot)));
    g.entry.body = pre;
    rewrite_state(&mut g.poll, &aliases);
    if byte_fetches > 1 {
        forward_bytes(g);
    }
    if has_isset && byte_fetches != 0 {
        forward_offset(g, &invariant);
    }
    // A side exit is an observable use. Keeping its snapshot live also
    // preserves temporaries consumed by the failing bytecode instruction.
    let mut live = vec![false; g.values.len()];
    for b in g.blocks.iter_mut().rev().chain([&mut g.entry]) {
        b.terminator_uses(|v| live[v.0] = true);
        for id in b.body.iter().rev() {
            let v = &g.values[id.0];
            if live[id.0] || v.exit.is_some() {
                live[id.0] = true;
                v.uses(|x| live[x.0] = true);
            }
        }
        b.body.retain(|id| live[id.0]);
    }
}
