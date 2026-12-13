//! Reuse temporary storage whose lifetime ends with an explicit take.

use crate::opcode::{NewLive, Op, OpArray, Opcode, Operand};
use std::cmp::Reverse;
use std::collections::BinaryHeap;

/// Discarded expression results can leave holes in the temporary numbering.
/// Compact only completely absent operands, preserving the order of owners
/// even for generators, exception handlers and compiled regions.
pub(super) fn number_temporaries(ops: &mut [Op], cvs: u32, count: u32) -> (u32, Vec<NewLive>) {
    #[derive(Clone, Copy, Default)]
    struct Usage {
        slot: u32,
        read_end: u32,
        last_free: u32,
    }
    if count == 0 {
        return (cvs, Vec::new());
    }
    let mut usage = vec![Usage::default(); count as usize];
    for (ip, op) in ops.iter().enumerate() {
        for operand in [op.op1, op.op2] {
            if let Operand::Tmp(t) = operand {
                usage[t as usize].read_end = ip as u32 + 1;
            }
        }
        if let Operand::Tmp(t) = op.result {
            // Mark even write-only operands before assigning physical slots.
            usage[t as usize].slot = 1;
        }
        if matches!(op.code, Opcode::Free | Opcode::FeFree)
            && let Operand::Tmp(t) = op.op1
        {
            usage[t as usize].last_free = ip as u32;
        }
    }
    let mut next = cvs;
    for temp in &mut usage {
        if temp.slot != 0 || temp.read_end != 0 {
            temp.slot = next;
            next += 1;
        }
    }
    let mut new_live = Vec::new();
    for ip in 0..ops.len() {
        let op = &ops[ip];
        // ZEND_FREE_ON_RETURN attributes exceptions to the loop's own free.
        // A nested loop's tail may itself have a forwarding distance.
        if matches!(op.code, Opcode::Free | Opcode::FeFree)
            && op.ext & 1 != 0
            && let Operand::Tmp(t) = op.op1
        {
            let last = usage[t as usize].last_free as usize;
            if last > ip {
                let tail = &ops[last];
                let extra = if tail.ext & 1 != 0 { tail.jmp } else { 0 };
                ops[ip].jmp = (last - ip) as u32 + extra;
            }
        }
        let op = &mut ops[ip];
        if op.code == Opcode::New
            && let Operand::Tmp(t) = op.result
        {
            let temp = usage[t as usize];
            let start = ip as u32 + 1;
            new_live.push(NewLive {
                start,
                call: op.jmp,
                end: if temp.read_end == 0 {
                    start
                } else {
                    temp.read_end
                },
                slot: temp.slot,
            });
        }
        for operand in [&mut op.op1, &mut op.op2, &mut op.result] {
            if let Operand::Tmp(t) = operand {
                *t = usage[*t as usize].slot;
            }
        }
    }
    (next, new_live)
}

#[derive(Default)]
struct Temp {
    definition: Option<usize>,
    read: Option<usize>,
    pinned: bool,
    taken: bool,
    scalar_only: bool,
}

fn jump_target(op: &Op) -> bool {
    use Opcode::*;
    matches!(
        op.code,
        Jmp | JmpZ
            | JmpNz
            | JmpZEx
            | JmpNzEx
            | JmpSet
            | Coalesce
            | JmpNull
            | Catch
            | FastCall
            | FeResetR
            | FeResetRw
            | FeFetchR
            | FeFetchRw
            | AssertCheck
            | New
    ) || (op.code == BindStatic && op.ext & super::stmt::STATIC_INIT_OR_JMP != 0)
}

fn takes_operand(code: Opcode, operand: usize, previous: Option<Opcode>) -> bool {
    use Opcode::*;
    match (code, operand) {
        (Assign, 1) => true,
        (OpData, 0) => matches!(previous, Some(AssignObj | AssignObjOp)),
        (
            Concat | Mod | Sl | Sr | Pow | BoolXor | FetchDimR | FetchDimIs | FetchObjR
            | FetchObjIs,
            _,
        ) => true,
        (
            Free | BoolNot | Bool | BwNot | Cast | QmAssign | Count | Strlen | TypeCheck | JmpZEx
            | JmpNzEx | JmpSet | VerifyReturnType | Return | ReturnByRef | Throw | Echo | SendVal
            | SendVar | SendVarEx,
            0,
        ) => true,
        _ => false,
    }
}

fn produces_temporary(code: Opcode) -> bool {
    use Opcode::*;
    matches!(
        code,
        FetchObjR
            | FetchObjIs
            | FetchDimR
            | FetchDimIs
            | FetchConstant
            | FetchClassConstant
            | FetchClassName
            | Strlen
            | Count
            | DoFcall
            | Add
            | Sub
            | Mul
            | Div
            | Mod
            | Sl
            | Sr
            | Concat
            | BwOr
            | BwAnd
            | BwXor
            | Pow
            | BoolNot
            | BoolXor
            | IsIdentical
            | IsNotIdentical
            | IsEqual
            | IsNotEqual
            | IsSmaller
            | IsSmallerOrEqual
            | Spaceship
            | Bool
            | Cast
            | VerifyReturnType
            | TypeCheck
    )
}

/// Opcodes whose result is always a plain scalar (`Bool`/`Long`/`Null`), never
/// holding heap storage or invoking a destructor when overwritten or unwound.
fn produces_scalar_temporary(code: Opcode) -> bool {
    use Opcode::*;
    matches!(
        code,
        IsIdentical
            | IsNotIdentical
            | IsEqual
            | IsNotEqual
            | IsSmaller
            | IsSmallerOrEqual
            | Spaceship
            | Sub
            | Mul
            | Div
            | Mod
            | Sl
            | Sr
            | Pow
            | BoolNot
            | Bool
            | BoolXor
            | TypeCheck
            | IssetIsEmptyCv
            | IssetIsEmptyDimObj
            | IssetIsEmptyPropObj
            | InstanceOf
            | Strlen
            | Count
    )
}

pub(super) fn reuse_temporaries(oa: &mut OpArray) {
    let cvs = oa.vars.len() as u32;
    let temp_count = (oa.num_slots - cvs) as usize;
    if temp_count < 8 || oa.is_generator || !oa.try_catch.is_empty() {
        return;
    }

    let _scratch = crate::mem::pause();
    let mut boundary = vec![false; oa.ops.len() + 1];
    for (ip, op) in oa.ops.iter().enumerate() {
        if jump_target(op) {
            boundary[op.jmp as usize] = true;
            boundary[ip + 1] = true;
        } else if matches!(
            op.code,
            Opcode::Return
                | Opcode::ReturnByRef
                | Opcode::Throw
                | Opcode::MatchError
                | Opcode::Exit
        ) {
            boundary[ip + 1] = true;
        }
    }
    let mut block = 0usize;
    #[cfg(feature = "jit")]
    let protected = {
        let mut protected = vec![false; oa.ops.len()];
        crate::jit::analyze::protect_native_regions(oa, &mut protected);
        protected
    };
    #[cfg(not(feature = "jit"))]
    let protected = vec![false; oa.ops.len()];
    let mut blocks = Vec::with_capacity(oa.ops.len());
    let mut temps: Vec<_> = (0..temp_count).map(|_| Temp::default()).collect();
    let mut previous = None;
    for (ip, op) in oa.ops.iter().enumerate() {
        block += usize::from(boundary[ip]);
        blocks.push(block);
        for (operand, value) in [op.op1, op.op2].into_iter().enumerate() {
            if let Operand::Tmp(slot) = value {
                let temp = &mut temps[(slot - cvs) as usize];
                let multi_read = temp.read.replace(ip).is_some();
                temp.pinned |= multi_read || protected[ip];
                temp.taken = takes_operand(op.code, operand, previous);
            }
        }
        if let Operand::Tmp(slot) = op.result {
            let temp = &mut temps[(slot - cvs) as usize];
            temp.pinned |= temp.definition.replace(ip).is_some() || protected[ip];
            temp.scalar_only = produces_scalar_temporary(op.code);
            if !temp.scalar_only && !produces_temporary(op.code) {
                temp.pinned = true;
            }
        }
        previous = Some(op.code);
    }

    let mut next = cvs;
    let mut mapping = vec![0; temp_count];
    // The two pools own disjoint physical slots. An intervening scalar may
    // allocate a slot, so the most recently allocated slot need not belong
    // to the last heap-owning temporary.
    let mut scalars = BinaryHeap::<Reverse<(usize, u32)>>::new();
    let mut owners = Vec::<(u32, usize)>::new();
    let mut depth = 0;
    let mut last_start = 0;
    for (dest, temp) in mapping.iter_mut().zip(temps) {
        let interval = temp
            .definition
            .zip(temp.read)
            .filter(|&(start, end)| !temp.pinned && start < end && blocks[start] == blocks[end]);
        let Some((start, end)) = interval.filter(|_| temp.scalar_only || temp.taken) else {
            // An owner with unknown lifetime must keep its position relative
            // to every other owner, including on exceptional exits.
            owners.clear();
            depth = 0;
            *dest = next;
            next += 1;
            continue;
        };
        if temp.scalar_only {
            // Only the last use of each scalar slot matters. Intervals are
            // closed because the result cannot overwrite either input.
            *dest = if let Some(&Reverse((last, slot))) = scalars.peek()
                && last < start
            {
                scalars.pop();
                slot
            } else {
                let slot = next;
                next += 1;
                slot
            };
            scalars.push(Reverse((end, *dest)));
            continue;
        }

        // Keep live owners ordered by logical slot. Reuse only an expired
        // suffix, never a hole below another live owner. If allocation and
        // definition order differ, start a fresh run.
        if start < last_start {
            owners.clear();
            depth = 0;
        }
        last_start = start;
        while depth > 0 && owners[depth - 1].1 < start {
            depth -= 1;
        }
        if depth == owners.len() {
            owners.push((next, end));
            next += 1;
        } else {
            owners[depth].1 = end;
        }
        *dest = owners[depth].0;
        depth += 1;
    }
    if next >= oa.num_slots {
        return;
    }

    for op in &mut oa.ops {
        for operand in [&mut op.op1, &mut op.op2, &mut op.result] {
            if let Operand::Tmp(slot) = operand {
                *slot = mapping[(*slot - cvs) as usize];
            }
        }
    }
    for range in &mut oa.new_live {
        range.slot = mapping[(range.slot - cvs) as usize];
    }
    oa.num_slots = next;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn op(code: Opcode, op1: Operand, op2: Operand, result: Operand) -> Op {
        Op {
            code,
            op1,
            op2,
            result,
            ext: 0,
            jmp: 0,
            line: 1,
        }
    }

    #[test]
    fn discarded_results_leave_no_slot_or_gap_in_cleanup_ranges() {
        use Operand::{Cv, Tmp, Unused};
        let mut ops = [
            op(Opcode::PostInc, Cv(0), Unused, Unused),
            op(Opcode::New, Unused, Unused, Tmp(2)),
            op(Opcode::DoFcall, Unused, Unused, Unused),
            op(Opcode::Assign, Cv(0), Tmp(2), Unused),
            op(Opcode::FeFree, Tmp(3), Unused, Unused),
            op(Opcode::FeFree, Tmp(3), Unused, Unused),
        ];
        ops[1].jmp = 2;
        ops[4].ext = 1;
        let (count, ranges) = number_temporaries(&mut ops, 1, 5);
        assert_eq!(count, 3);
        assert_eq!(ops[1].result, Tmp(1));
        assert_eq!(ops[3].op2, Tmp(1));
        assert_eq!(ops[4].op1, Tmp(2));
        assert_eq!(ops[4].jmp, 1);
        let [range] = ranges.as_slice() else {
            panic!("missing NEW range")
        };
        assert_eq!(
            (range.slot, range.start, range.call, range.end),
            (1, 2, 2, 4)
        );
    }

    #[test]
    fn adjacent_consumed_temporaries_share_slots_without_crossing_a_jump() {
        let mut oa = OpArray {
            num_slots: 41,
            vars: vec![crate::zval::ZStr::from("value")],
            ..OpArray::default()
        };
        let ignored = Operand::Unused;
        let value = Operand::Cv(0);
        for slot in 1..41 {
            oa.ops
                .push(op(Opcode::Concat, value, value, Operand::Tmp(slot)));
            if slot == 20 {
                let mut jump = op(Opcode::Jmp, ignored, ignored, ignored);
                jump.jmp = oa.ops.len() as u32 + 1;
                oa.ops.push(jump);
            }
            oa.ops
                .push(op(Opcode::Assign, value, Operand::Tmp(slot), ignored));
        }
        // Echo rules out a whole-function native entry.
        oa.ops.push(op(Opcode::Echo, value, ignored, ignored));
        reuse_temporaries(&mut oa);
        assert_eq!(oa.num_slots, 4);
        let mut reads = oa.ops.iter().filter(|op| op.code == Opcode::Assign);
        for (index, assign) in reads.by_ref().enumerate() {
            let expected = match index {
                0..19 => 1,
                19 => 2,
                _ => 3,
            };
            assert_eq!(assign.op2, Operand::Tmp(expected));
        }
    }

    #[test]
    fn overlapping_scalar_and_owned_values_never_alias() {
        let mut oa = OpArray {
            num_slots: 81,
            vars: vec![crate::zval::ZStr::from("text")],
            ..OpArray::default()
        };
        let cv = Operand::Cv(0);
        let skip = Operand::Unused;
        for i in (1..81).step_by(4) {
            let [a, n, b, c] = [i, i + 1, i + 2, i + 3].map(Operand::Tmp);
            oa.ops.push(op(Opcode::Concat, cv, cv, a));
            oa.ops.push(op(Opcode::Assign, cv, a, skip));
            oa.ops.push(op(Opcode::Strlen, cv, skip, n));
            oa.ops.push(op(Opcode::Concat, cv, cv, b));
            oa.ops.push(op(Opcode::Concat, n, b, c));
            oa.ops.push(op(Opcode::Echo, c, skip, skip));
        }
        reuse_temporaries(&mut oa);
        assert_eq!(oa.num_slots, 4);
        let (expressions, remainder) = oa.ops.as_chunks::<6>();
        assert!(remainder.is_empty());
        for ops in expressions {
            let concat = &ops[4];
            assert_eq!(concat.op1, ops[2].result);
            assert_eq!(concat.op2, ops[3].result);
            assert_ne!(concat.op1, concat.op2);
            assert_ne!(concat.result, concat.op1);
            assert_ne!(concat.result, concat.op2);
            assert_eq!(ops[0].result, ops[3].result);
        }
    }

    #[test]
    fn scalar_temporaries_reuse_slots_across_blocks() {
        let mut oa = OpArray {
            num_slots: 41,
            vars: vec![crate::zval::ZStr::from("value")],
            ..OpArray::default()
        };
        let ignored = Operand::Unused;
        let value = Operand::Cv(0);
        for slot in 1..41 {
            oa.ops
                .push(op(Opcode::Strlen, value, ignored, Operand::Tmp(slot)));
            if slot == 20 {
                let mut jump = op(Opcode::Jmp, ignored, ignored, ignored);
                jump.jmp = oa.ops.len() as u32 + 1;
                oa.ops.push(jump);
            }
            oa.ops
                .push(op(Opcode::Assign, value, Operand::Tmp(slot), ignored));
        }
        oa.ops.push(op(Opcode::Echo, value, ignored, ignored));
        reuse_temporaries(&mut oa);
        assert_eq!(oa.num_slots, 3);
        let mut reads = oa.ops.iter().filter(|op| op.code == Opcode::Assign);
        for (index, assign) in reads.by_ref().enumerate() {
            let expected = if index == 19 { 2 } else { 1 };
            assert_eq!(assign.op2, Operand::Tmp(expected));
        }
    }
}
