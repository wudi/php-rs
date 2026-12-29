//! Linear scan over conservative CFG intervals. Eviction changes the whole
//! interval location before emission, so no split-point shuffles are required.

use super::graph::*;
use crate::jit::arch::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Loc {
    Gpr(Reg),
    Fpr(FReg),
    Stack(u32),
    Imm(u64),
}

pub(super) struct Plan {
    pub loc: Vec<Loc>,
    pub frame: u32,
    /// Stable stack storage for addressable masks and secondary ABI results.
    pub area: Vec<u32>,
    pub scratch: u32,
}

// Fixed stack packet for entry arguments, search inputs, result and budget.
// All remaining slots are allocator-owned.
pub(super) const VM: u32 = LOOP_SAVE_BYTES;
pub(super) const LITERALS: u32 = VM + 8;
pub(super) const OA: u32 = VM + 16;
pub(super) const FI: u32 = VM + 24;
pub(super) const OFFSET: u32 = VM + 32;
pub(super) const LENGTH: u32 = OFFSET + 16;
pub(super) const OUTPUT: u32 = LENGTH + 16;
pub(super) const CASE_FLAG: u32 = OUTPUT + 16;
pub(super) const FIRST_TRIP: u32 = CASE_FLAG + 16;

#[derive(Clone, Default)]
struct Interval {
    start: usize,
    end: usize,
    weight: usize,
    hints: Vec<(usize, ValueId)>,
}

impl Interval {
    fn touch(&mut self, at: usize, weight: usize) {
        self.end = self.end.max(at);
        self.weight += weight;
    }
}

pub(super) fn allocate(g: &Graph) -> Option<Plan> {
    let cfg = super::cfg::Cfg::new(g);
    let live = super::liveness::Liveness::compute(g, &cfg);
    let mut ranges = vec![Interval::default(); g.values.len()];
    let mut order = vec![];
    let mut calls = vec![];
    // A dynamic span mask shares the lifetime of its invariant string.
    // Building it calls a leaf at the definition, before assigning its GPR.
    let mut masks = vec![false; g.values.len()];
    for b in std::iter::once(&g.entry).chain(&g.blocks) {
        for &id in &b.body {
            if let Kind::Scan(Search::Span { .. }, _, pattern, ..) = g.values[id.0].kind
                && g.ty(pattern) == Type::StrPtr
            {
                masks[pattern.0] = true;
            }
        }
    }
    let mut pos = 0;
    let mut scratch_bytes = 16;
    let mut note = |s: &Snapshot| {
        scratch_bytes = scratch_bytes.max(
            16 * s
                .slots
                .iter()
                .filter(|(slot, v)| {
                    g.ty(*v).is_string() || matches!(slot, Slot::Cursor(..) | Slot::Prefix(..))
                })
                .count(),
        );
    };
    note(&g.poll);
    for (index, b) in
        std::iter::once((None, &g.entry)).chain(cfg.order.iter().map(|&i| (Some(i), &g.blocks[i])))
    {
        let weight = 1 << index.map_or(0, |i| cfg.depth[i].min(8) * 2);
        if let Some(i) = index {
            for &v in &live.live_in[i] {
                ranges[v.0].touch(pos, 0);
            }
        }
        for &p in &b.params {
            order.push(p);
            ranges[p.0].start = pos;
            ranges[p.0].touch(pos, weight);
        }
        if index == Some(0) {
            for &(_, v) in &g.poll.slots {
                ranges[v.0].touch(pos, 1);
            }
        }
        pos += 1;
        for &id in &b.body {
            let v = &g.values[id.0];
            if v.kind.calls() || masks[id.0] {
                calls.push(pos);
            }
            if let Some(s) = &v.exit {
                note(s);
            }
            order.push(id);
            ranges[id.0].start = pos;
            ranges[id.0].touch(pos, weight);
            // A recovery value must survive the guard, but does not cost a
            // load on the success path. Favor addresses and cursors actually
            // used by the loop over values only needed on a cold exit.
            if let Some(s) = &v.exit {
                for &(_, x) in &s.slots {
                    ranges[x.0].touch(pos, 0);
                }
            }
            let mut kind = v.kind;
            kind.operands(|x| ranges[x.0].touch(pos, weight));
            pos += 1;
        }
        for edge in b.edges() {
            match edge {
                Edge::FuncRet(_) => {}
                Edge::Exit(s) => note(s),
                Edge::Jump(dest, args) => {
                    let hot = if index.is_some_and(|i| cfg.dominates(dest.0, i)) {
                        weight * 4
                    } else {
                        weight
                    };
                    for (&p, &v) in g.blocks[dest.0].params.iter().zip(args) {
                        ranges[p.0].hints.push((hot, v));
                        ranges[v.0].hints.push((hot, p));
                    }
                }
            }
        }
        b.terminator_uses(|v| ranges[v.0].touch(pos, weight));
        if let Some(i) = index {
            for &v in &live.live_out[i] {
                ranges[v.0].touch(pos, 0);
            }
        }
        pos += 1;
    }
    // ord(byte) is a representation alias, including across calls and joins.
    for &id in order.iter().rev() {
        if let Kind::Ord(Bytes::Byte(src)) = g.values[id.0].kind {
            let (end, weight) = (ranges[id.0].end, ranges[id.0].weight);
            ranges[src.0].touch(end, weight);
        }
    }
    let mut loc = vec![Loc::Imm(0); g.values.len()];
    let mut active = Vec::<ValueId>::new();
    let mut area = vec![0; g.values.len()];
    let mut next = if g.function.is_some() {
        FUNC_SAVE_BYTES
    } else {
        FIRST_TRIP + 8
    };
    let mut slice_params = 0;
    for &id in &order {
        let v = &g.values[id.0];
        match v.kind {
            Kind::Ord(Bytes::Byte(_)) => continue,
            Kind::Const(bits) => {
                loc[id.0] = Loc::Imm(bits);
                continue;
            }
            Kind::Poll
            | Kind::InitChild(..)
            | Kind::Store { .. }
            | Kind::VerifyCall(..)
            | Kind::VerifyClosure(..)
            | Kind::CheckCounter(_)
            | Kind::GuardTag(..)
            | Kind::GuardWritable(_)
            | Kind::GuardSubstring(_) => continue,
            Kind::Mask(_) => {
                // Its only use is an ABI argument. Rematerialize SP + area
                // there instead of carrying a pointer around the backedge.
                area[id.0] = next;
                next += 32;
                continue;
            }
            _ if masks[id.0] => {
                area[id.0] = next;
                next += 32;
            }
            Kind::Slice(..) | Kind::Param if v.ty == Type::Slice => {
                area[id.0] = next;
                next += std::mem::size_of::<super::emit::Slice>() as u32;
                slice_params += usize::from(v.kind == Kind::Param);
            }
            Kind::CursorData(..) => {
                area[id.0] = next;
                next += 24;
            }
            Kind::Property(_, 1..)
            | Kind::PackedData(_)
            | Kind::WritableData(_)
            | Kind::BindRow { column: None, .. } => {
                area[id.0] = next;
                next += 8;
            }
            _ => {}
        }
        let r = &ranges[id.0];
        // Function calls consume even the failure cleanup input before
        // writing the result. A dying argument can donate its register.
        let reuse = matches!(
            v.kind,
            Kind::CallSelf(..) | Kind::CallMethod(..) | Kind::NewPair(..)
        );
        active
            .retain(|old| ranges[old.0].end > r.start || (!reuse && ranges[old.0].end == r.start));
        // Inputs must survive ABI argument setup too. Results start after
        // the call, so a result dying before the next call may be volatile.
        let crosses = calls
            .get(calls.partition_point(|&p| p <= r.start))
            .is_some_and(|&p| p <= r.end);
        let regs: Vec<_> = if v.ty == Type::Float {
            LOOP_CV_FPRS
                .iter()
                .filter(|_| !crosses || LOOP_FPRS_PRESERVED)
                .chain(LOOP_TMP_FPRS.iter().filter(|_| !crosses))
                .copied()
                .map(Loc::Fpr)
                .collect()
        } else if let Some(function) = &g.function {
            // Entry words are read sequentially. Keep their destinations out of
            // the incoming register bank until the last word has been captured.
            let preserved = crosses || matches!(v.kind, Kind::FuncArg(_));
            let bank = if function.factory {
                &[FACTORY_D, FACTORY_LEFT][..]
            } else {
                FUNC_ALLOC_GPRS
            };
            bank.iter()
                .chain(
                    LOOP_TMP_GPRS
                        .iter()
                        .filter(|r| !preserved && ![FUNC_SCR3, FUNC_SCR4, FUNC_SCR5].contains(r)),
                )
                .copied()
                .map(Loc::Gpr)
                .collect()
        } else {
            LOOP_CV_GPRS
                .iter()
                .chain(LOOP_TMP_GPRS.iter().filter(|_| !crosses))
                .copied()
                .map(Loc::Gpr)
                .collect()
        };
        let available = regs
            .iter()
            .copied()
            .filter(|&reg| !active.iter().any(|x| loc[x.0] == reg))
            .max_by_key(|&reg| {
                r.hints
                    .iter()
                    .filter(|(_, p)| loc[p.0] == reg)
                    .map(|x| x.0)
                    .sum::<usize>()
            });
        let place = available.unwrap_or_else(|| {
            // Prefer keeping frequently used inner-loop values. Break ties
            // by evicting the interval with the most distant end.
            let priority = |x: ValueId| (ranges[x.0].weight, std::cmp::Reverse(ranges[x.0].end));
            let victim = active
                .iter()
                .copied()
                .filter(|x| regs.contains(&loc[x.0]))
                .min_by_key(|&x| priority(x));
            if let Some(old) = victim
                && priority(old) < priority(id)
            {
                active.retain(|&x| x != old);
                std::mem::replace(&mut loc[old.0], Loc::Stack(0))
            } else {
                Loc::Stack(0)
            }
        });
        loc[id.0] = place;
        if !matches!(place, Loc::Stack(_)) {
            active.push(id);
        }
    }
    // An evicted interval starts before the eviction point. Color spill
    // slots in definition order only after all victims have been chosen.
    let mut spills = Vec::new();
    for id in order {
        if let Kind::Ord(Bytes::Byte(src)) = g.values[id.0].kind {
            loc[id.0] = loc[src.0];
        } else if let Loc::Stack(_) = loc[id.0] {
            let r = &ranges[id.0];
            let i = spills
                .iter()
                .position(|&end| end < r.start)
                .unwrap_or_else(|| {
                    spills.push(0);
                    spills.len() - 1
                });
            spills[i] = r.end;
            loc[id.0] = Loc::Stack(next + 8 * i as u32);
        }
    }
    next += 8 * spills.len() as u32;
    if slice_params != 0 {
        for b in &g.blocks {
            scratch_bytes = scratch_bytes.max(
                b.params.iter().filter(|&&p| g.ty(p) == Type::Slice).count()
                    * std::mem::size_of::<super::emit::Slice>(),
            );
        }
    }
    let frame = align_frame_size(next.checked_add(u32::try_from(scratch_bytes).ok()?)?);
    (frame < 4080).then_some(Plan {
        loc,
        frame,
        area,
        scratch: next,
    })
}
