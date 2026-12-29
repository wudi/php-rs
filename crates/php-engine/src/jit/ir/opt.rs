//! Value numbering is local except for expressions proven invariant for
//! the entire activation. Guards promoted with them restart at the header,
//! before any bytecode effects. Checked arithmetic stays at its original IP.

use super::graph::*;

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

pub(super) fn optimize(g: &mut Graph) {
    let mut aliases: Vec<_> = (0..g.values.len()).map(ValueId).collect();
    let mut invariant = vec![false; g.values.len()];
    let mut pre = Vec::<ValueId>::new();
    for block in std::iter::once(&mut g.entry).chain(&mut g.blocks) {
        let mut local = Vec::<ValueId>::new();
        for id in block.body.drain(..) {
            let v = &mut g.values[id.0];
            v.kind.operands(|x| *x = aliases[x.0]);
            if let Some(s) = &mut v.exit {
                rewrite_state(s, &aliases);
            }
            if let Kind::Copy(src) = v.kind {
                aliases[id.0] = src;
                continue;
            }
            let hoist = match v.kind {
                Kind::Len(x) | Kind::Data(x) => invariant[x.0],
                Kind::LoadSlot(_)
                | Kind::PackedData(_)
                | Kind::PackedLen(_)
                | Kind::LoadByte(_)
                | Kind::GuardTag(..)
                | Kind::Literal(_)
                | Kind::Const(_)
                | Kind::VerifyCall(..)
                | Kind::Property(_)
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
    g.entry.body = pre;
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
