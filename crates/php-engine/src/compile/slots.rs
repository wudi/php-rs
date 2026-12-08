//! Reuse temporary storage whose lifetime ends with an explicit take.

use crate::opcode::{Op, OpArray, Opcode, Operand};

#[derive(Default)]
struct Temp {
    definition: Option<usize>,
    read: Option<usize>,
    dedicated: bool,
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
                if multi_read || protected[ip] {
                    temp.dedicated = true;
                    temp.scalar_only = false;
                } else if !takes_operand(op.code, operand, previous) {
                    temp.dedicated = true;
                }
            }
        }
        if let Operand::Tmp(slot) = op.result {
            let temp = &mut temps[(slot - cvs) as usize];
            let multi_def = temp.definition.replace(ip).is_some();
            if multi_def || protected[ip] {
                temp.dedicated = true;
                temp.scalar_only = false;
            } else if produces_scalar_temporary(op.code) {
                temp.scalar_only = true;
            } else if !produces_temporary(op.code) {
                temp.dedicated = true;
            }
        }
        previous = Some(op.code);
    }

    let mut next = cvs;
    let mut mapping = vec![0; temp_count];
    // Pool of reusable scalar-only temp slots: `(slot, assigned_intervals)`.
    // Because scalar values (`Bool`/`Long`/`Null`) have no destructors, any two
    // non-overlapping single-block scalar temporaries can safely share a slot.
    let mut scalar_pool: Vec<(u32, Vec<(usize, usize)>)> = Vec::new();
    // Only coalesce adjacent logical slots and keep their original order for
    // general (potentially heap-owning) temporaries.
    // An exception can leave a temporary live before its consuming opcode.
    // At most one owner in each group can be live, so frame drop order stays
    // the same even when no consuming opcode runs.
    let mut group: Option<(usize, usize)> = None;
    for (index, temp) in temps.into_iter().enumerate() {
        if temp.scalar_only
            && let (Some(start), Some(end)) = (temp.definition, temp.read)
            && start < end
            && blocks[start] == blocks[end]
        {
            if let Some((slot, intervals)) = scalar_pool
                .iter_mut()
                .find(|(_, ivs)| ivs.iter().all(|&(s, e)| end < s || start > e))
            {
                mapping[index] = *slot;
                intervals.push((start, end));
            } else {
                mapping[index] = next;
                scalar_pool.push((next, vec![(start, end)]));
                next += 1;
            }
            continue;
        }
        let interval = if !temp.dedicated
            && let (Some(start), Some(end)) = (temp.definition, temp.read)
            && start < end
            && blocks[start] == blocks[end]
        {
            Some((start, end))
        } else {
            None
        };
        if let (Some((lo, hi)), Some((start, end))) = (group, interval)
            && (hi < start || end < lo)
        {
            mapping[index] = next - 1;
            group = Some((lo.min(start), hi.max(end)));
            continue;
        }
        mapping[index] = next;
        next += 1;
        group = interval;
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
