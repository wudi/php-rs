//! SSA parameters are definitions at the destination. Edge arguments are
//! uses in the predecessor, including arguments on only one branch.
use super::{cfg::Cfg, graph::*};
use std::collections::{BTreeSet, VecDeque};

type Set = BTreeSet<ValueId>;

pub(super) struct Liveness {
    pub live_in: Vec<Set>,
    pub live_out: Vec<Set>,
}

impl Liveness {
    pub fn compute(g: &Graph, cfg: &Cfg) -> Self {
        let n = g.blocks.len();
        let mut defs = vec![Set::new(); n];
        let mut live_in = vec![Set::new(); n];
        let mut live_out = vec![Set::new(); n];
        for &i in &cfg.order {
            let b = &g.blocks[i];
            defs[i].extend(&b.params);
            let mut uses = Set::new();
            if i == 0 {
                uses.extend(g.poll.slots.iter().map(|&(_, v)| v));
            }
            for &v in &b.body {
                g.values[v.0].uses(|x| {
                    uses.insert(x);
                });
                defs[i].insert(v);
            }
            b.terminator_uses(|x| {
                uses.insert(x);
            });
            live_in[i].extend(uses.difference(&defs[i]));
        }
        // Propagate only when a predecessor gains an upward-exposed use.
        let mut queue: VecDeque<_> = cfg.order.iter().rev().copied().collect();
        let mut queued = vec![true; n];
        while let Some(i) = queue.pop_front() {
            queued[i] = false;
            for &p in &cfg.preds[i] {
                let before = live_out[p].len();
                live_out[p].extend(&live_in[i]);
                if live_out[p].len() == before {
                    continue;
                }
                let old = live_in[p].len();
                live_in[p].extend(live_out[p].difference(&defs[p]));
                if live_in[p].len() != old && !queued[p] {
                    queue.push_back(p);
                    queued[p] = true;
                }
            }
        }
        Self { live_in, live_out }
    }
}
