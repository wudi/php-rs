//! Block numbers are bytecode order. Use reverse postorder for data flow:
//! a pre-tested loop can jump over its body to reach the condition first.
use super::graph::*;

pub(super) struct Cfg {
    pub order: Vec<usize>,
    pub preds: Vec<Vec<usize>>,
    pub idom: Vec<Option<usize>>,
    pub loops: Vec<NaturalLoop>,
    pub depth: Vec<usize>,
}

pub(super) struct NaturalLoop {
    pub header: usize,
    pub members: Vec<bool>,
}

impl Cfg {
    pub fn new(g: &Graph) -> Self {
        let n = g.blocks.len();
        let mut preds = vec![vec![]; n];
        for (i, block) in g.blocks.iter().enumerate() {
            for edge in block.edges() {
                if let Edge::Jump(dest, _) = edge {
                    preds[dest.0].push(i);
                }
            }
        }
        let mut order = Vec::new();
        let mut rank = vec![usize::MAX; n];
        let mut stack = vec![(0, false)];
        while let Some((i, finish)) = stack.pop() {
            if finish {
                order.push(i);
            } else if i < n && rank[i] == usize::MAX {
                rank[i] = 0;
                stack.push((i, true));
                for e in g.blocks[i].edges() {
                    if let Edge::Jump(to, _) = e {
                        stack.push((to.0, false));
                    }
                }
            }
        }
        order.reverse();
        for (r, &i) in order.iter().enumerate() {
            rank[i] = r;
        }
        // Intersect predecessor chains until even backedges agree.
        let mut idom = vec![None; n];
        if n != 0 {
            idom[0] = Some(0);
        }
        loop {
            let mut changed = false;
            for &i in order.iter().skip(1) {
                let parent = preds[i]
                    .iter()
                    .copied()
                    .filter(|&p| idom[p].is_some())
                    .reduce(|mut a, mut b| {
                        while a != b {
                            if rank[a] > rank[b] {
                                a = idom[a].unwrap();
                            } else {
                                b = idom[b].unwrap();
                            }
                        }
                        a
                    });
                changed |= parent != idom[i];
                idom[i] = parent;
            }
            if !changed {
                break;
            }
        }
        let mut cfg = Self {
            order,
            preds,
            idom,
            loops: vec![],
            depth: vec![0; n],
        };
        for &header in &cfg.order {
            let mut stack: Vec<_> = cfg.preds[header]
                .iter()
                .copied()
                .filter(|&p| cfg.dominates(header, p))
                .collect();
            if stack.is_empty() {
                continue;
            }
            // Multiple latches at the same header form one loop.
            let mut members = vec![false; n];
            members[header] = true;
            while let Some(i) = stack.pop() {
                if !members[i] && cfg.idom[i].is_some() {
                    members[i] = true;
                    stack.extend(&cfg.preds[i]);
                }
            }
            for (depth, &inside) in cfg.depth.iter_mut().zip(&members) {
                *depth += usize::from(inside);
            }
            cfg.loops.push(NaturalLoop { header, members });
        }
        cfg
    }

    pub fn dominates(&self, a: usize, mut b: usize) -> bool {
        while let Some(parent) = self.idom[b] {
            if a == b {
                return true;
            }
            if parent == b {
                break;
            }
            b = parent;
        }
        false
    }
}
