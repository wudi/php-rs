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
                (Add | Sub | BwOr | BwXor, _, Kind::Const(0)) | (Mul, _, Kind::Const(1)) => {
                    Kind::Copy(x)
                }
                (Add | BwOr | BwXor, Kind::Const(0), _) | (Mul, Kind::Const(1), _) => Kind::Copy(y),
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

// Short-circuit tests often fetch the same byte once per label. On a
// single-predecessor fallthrough the first fetch already checked bounds.
// Pass its result explicitly so no register must stay live across blocks.
fn forward_bytes(g: &mut Graph) {
    let mut incoming = vec![0; g.blocks.len()];
    for edge in g.blocks.iter().flat_map(Block::edges) {
        if let Edge::Jump(dest, _) = edge {
            incoming[dest.0] += 1;
        }
    }
    let mut last = None;
    for (i, count) in incoming.into_iter().enumerate() {
        let (before, rest) = g.blocks.split_at_mut(i);
        let block = &mut rest[0];
        let previous = last.take();
        for &id in &block.body {
            let v = &mut g.values[id.0];
            let Kind::Fetch { data, len, index } = v.kind else {
                continue;
            };
            if v.ty != Type::Byte {
                continue;
            }
            last = Some((id, data, len, index));
            let Some((byte, ptr, size, offset)) = previous else {
                continue;
            };
            if count != 1 || (ptr, size) != (data, len) {
                continue;
            }
            let Some(Edge::Jump(dest, args)) = &mut before[i - 1].next else {
                continue;
            };
            if dest.0 == i
                && (index == offset
                    || block
                        .params
                        .iter()
                        .zip(args.iter())
                        .any(|(&p, &arg)| p == index && arg == offset))
            {
                args.push(byte);
                block.params.push(id);
                v.kind = Kind::Param;
                v.exit = None;
            }
        }
        block.body.retain(|id| g.values[id.0].kind != Kind::Param);
    }
}

pub(super) fn optimize(g: &mut Graph) {
    let mut aliases: Vec<_> = (0..g.values.len()).map(ValueId).collect();
    let mut invariant = vec![false; g.values.len()];
    let mut pre = Vec::<ValueId>::new();
    let mut byte_fetches = 0;
    for block in std::iter::once(&mut g.entry).chain(&mut g.blocks) {
        let mut local = Vec::<ValueId>::new();
        for id in block.body.drain(..) {
            let v = &mut g.values[id.0];
            v.kind.operands(|x| *x = aliases[x.0]);
            if let Some(s) = &mut v.exit {
                rewrite_state(s, &aliases);
            }
            let kind = simplify(v.kind, &g.values);
            let v = &mut g.values[id.0];
            v.kind = kind;
            if matches!(kind, Kind::Const(_)) {
                v.exit = None;
            }
            if let Kind::Copy(src) = v.kind {
                aliases[id.0] = src;
                continue;
            }
            let hoist = match v.kind {
                Kind::IssetOffset { len, index } => invariant[len.0] && invariant[index.0],
                Kind::Len(x) | Kind::Data(x) | Kind::ToFloat(x) => invariant[x.0],
                Kind::Slice(s, start, len) => {
                    invariant[s.0] && invariant[start.0] && len.is_none_or(|x| invariant[x.0])
                }
                Kind::Scan(Search::Span { .. }, s, mask, off, len)
                    if invariant[s.0]
                        && invariant[mask.0]
                        && off.is_none_or(|x| invariant[x.0])
                        && len.is_none_or(|x| invariant[x.0]) =>
                {
                    // Inputs are exact strings and integers. Even a defensive
                    // ABI miss here must restart before any loop effects.
                    v.exit = Some(Snapshot {
                        ip: g.poll.ip,
                        slots: vec![],
                    });
                    true
                }
                Kind::LoadSlot(_)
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
