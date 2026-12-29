//! Linear scan over block-local SSA intervals and loop-wide invariants.
//! Edges transfer values in parallel. No value is implicitly live through
//! a join, so a successor's parameters may reuse its predecessor's registers.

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
pub(super) const ENTRY_BUDGET: u32 = CASE_FLAG + 16;

pub(super) fn allocate(g: &Graph) -> Option<Plan> {
    let mut order = Vec::new();
    let mut calls = Vec::new();
    let mut last = vec![0; g.values.len()];
    let mut pos = 0;
    let mut scratch_slots = 1;
    let mut note = |s: &Snapshot| {
        scratch_slots =
            scratch_slots.max(s.slots.iter().filter(|(_, v)| g.ty(*v).is_string()).count());
    };
    note(&g.poll);
    for block in std::iter::once(&g.entry).chain(&g.blocks) {
        for &id in block.params.iter().chain(&block.body) {
            let value = &g.values[id.0];
            if value.kind.calls() {
                calls.push(pos);
            }
            if let Some(s) = &value.exit {
                note(s);
            }
            order.push((id, pos));
            last[id.0] = pos;
            value.uses(|v| last[v.0] = pos);
            if matches!(value.kind, Kind::Param) {
                // All parameters are defined simultaneously, including
                // values used only by the header's timeout snapshot.
                last[id.0] = pos + block.params.len();
            }
            pos += 1;
        }
        for edge in block.edges() {
            if let Edge::Exit(s) = edge {
                note(s);
            }
        }
        block.terminator_uses(|v| last[v.0] = pos);
        pos += 1;
    }
    // A byte is already zero-extended. Keep its location live through
    // every use of ord(), including after calls and in exit snapshots.
    for &(id, _) in &order {
        if let Kind::Ord(Bytes::Byte(src)) = g.values[id.0].kind {
            last[src.0] = last[src.0].max(last[id.0]);
        }
    }
    let entry_end = g.entry.body.len();
    let mut loc = vec![Loc::Imm(0); g.values.len()];
    let mut active = Vec::<(usize, Loc)>::new();
    let mut free = Vec::new();
    let mut area = vec![0; g.values.len()];
    let mut next = ENTRY_BUDGET + 8;
    for (id, start) in order {
        let v = &g.values[id.0];
        match v.kind {
            Kind::Ord(Bytes::Byte(src)) => {
                loc[id.0] = loc[src.0];
                continue;
            }
            Kind::Const(bits) => {
                loc[id.0] = Loc::Imm(bits);
                continue;
            }
            Kind::VerifyCall(..)
            | Kind::GuardTag(..)
            | Kind::GuardWritable(_)
            | Kind::GuardSubstring(_) => continue,
            Kind::Mask(_) => {
                area[id.0] = next;
                next += 32;
            }
            _ if v.ty == Type::Slice
                && (matches!(v.kind, Kind::Slice(..)) || g.blocks[0].params.contains(&id)) =>
            {
                area[id.0] = next;
                next += std::mem::size_of::<super::emit::Slice>() as u32;
            }
            Kind::Property(_, 1..) | Kind::PackedData(_) => {
                area[id.0] = next;
                next += 8;
            }
            _ => {}
        }
        let mut end = last[id.0];
        if start < entry_end && end > entry_end {
            end = pos;
        }
        active.retain(|&(until, place)| {
            if until < start
                && let Loc::Stack(off) = place
            {
                free.push(off);
            }
            until >= start
        });
        // Call operands must also survive argument setup. A helper result
        // starts after the clobber, so it may use a volatile register.
        let crosses = calls.iter().any(|&p| start < p && p <= end);
        let available = |r: &Loc| !active.iter().any(|&(_, l)| l == *r);
        let reg = if v.ty == Type::Float {
            LOOP_CV_FPRS
                .iter()
                .filter(|_| !crosses || LOOP_FPRS_PRESERVED)
                .chain(LOOP_TMP_FPRS.iter().filter(|_| !crosses))
                .copied()
                .map(Loc::Fpr)
                .find(available)
        } else {
            LOOP_CV_GPRS
                .iter()
                .chain(LOOP_TMP_GPRS.iter().filter(|_| !crosses))
                .copied()
                .map(Loc::Gpr)
                .find(available)
        };
        let place = reg.unwrap_or_else(|| {
            Loc::Stack(free.pop().unwrap_or_else(|| {
                let off = next;
                next += 8;
                off
            }))
        });
        loc[id.0] = place;
        active.push((end, place));
    }
    let frame = align_frame_size(next + 16 * scratch_slots as u32);
    (frame < 4080).then_some(Plan {
        loc,
        frame,
        area,
        scratch: next,
    })
}
