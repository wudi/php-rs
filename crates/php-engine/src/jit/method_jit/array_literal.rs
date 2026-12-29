//! Build array literals and identify private literal operands. Only a consumed key or
//! an overlapping input requires staging the result on the native stack.

use super::{
    ARG0, ARG1, ARG2, ARG3, Assembler, CALL_TMP, Cond, Label, MJ_SCR1, MJ_SCR3, MJ_SCR4, MJ_SLOTS,
    OFF_ARGV, OFF_SCRATCH_ZVAL, Op, OpArray, Opcode, Operand, RET0, SP, Zval, ZvalAbi,
    emit_drop_slot_already_guarded, emit_guard_safe_overwrite_or_str, emit_guard_scalar_slot,
    emit_operand_ptr, emit_store_undef,
};
use crate::array::ZArray;
use crate::jit::abi::jit_init_array;

/// A speculative argument always borrows its inputs. A standalone literal
/// owns its temporary inputs and must leave them untouched on guard failure.
pub(super) fn emit_init(
    a: &mut Assembler,
    abi: &ZvalAbi,
    op: &Op,
    dst: u32,
    slow: Label,
    overflow: Label,
    drop_slot: Label,
) {
    let separate = op.op1 != op.result && op.op2 != op.result;
    if separate {
        emit_guard_scalar_slot(a, abi, MJ_SLOTS, dst, slow);
    }
    if let Operand::Tmp(t) = op.op2 {
        emit_guard_safe_overwrite_or_str(a, abi, MJ_SLOTS, t, slow);
    }
    let direct = separate && !matches!(op.op2, Operand::Tmp(_));
    let moving = matches!(op.op1, Operand::Tmp(_));
    emit_build(a, abi, op.op2, op.op1, moving, direct.then_some(dst));
    a.cbz(RET0, slow);
    if let Operand::Tmp(t) = op.op2 {
        a.str(RET0, SP, OFF_ARGV);
        emit_drop_slot_already_guarded(a, abi, MJ_SLOTS, t, drop_slot);
        emit_store_undef(a, abi, MJ_SLOTS, t);
        a.ldr(RET0, SP, OFF_ARGV);
    }
    if !direct {
        // RET0 can alias SCR0. Keep the allocation status live through publication.
        a.load_scratch(MJ_SCR1, MJ_SCR3);
        a.stp_slot(MJ_SCR1, MJ_SCR3, MJ_SLOTS, dst, MJ_SCR4);
    }
    // Status 2 has already transferred ownership to the output.
    a.cmp_imm(RET0, 2);
    a.b_cond(Cond::Eq, overflow);
}

pub(super) fn emit_build(
    a: &mut Assembler,
    abi: &ZvalAbi,
    key: Operand,
    value: Operand,
    moving: bool,
    dst: Option<u32>,
) {
    if key.is_unused() && !value.is_unused() {
        emit_operand_ptr(a, value, ARG0);
        if let Some(dst) = dst {
            a.slot_addr(ARG1, MJ_SLOTS, dst);
        } else {
            // Without a key the only overlap is a consumed value TMP.
            debug_assert!(moving);
            a.add_imm(ARG1, SP, OFF_SCRATCH_ZVAL as u16);
        }
        let helper = if moving {
            move_singleton as *const ()
        } else {
            singleton as *const ()
        };
        a.call_abs(CALL_TMP, helper as usize);
        return;
    }
    for (operand, reg) in [(key, ARG0), (value, ARG1)] {
        if operand.is_unused() {
            a.mov_imm64(reg, 0);
        } else {
            emit_operand_ptr(a, operand, reg);
        }
    }
    a.mov_imm64(ARG2, u64::from(moving));
    if let Some(dst) = dst {
        a.slot_addr(ARG3, MJ_SLOTS, dst);
    } else {
        a.store_constant_pair(SP, OFF_SCRATCH_ZVAL, abi.raw_undef);
        a.add_imm(ARG3, SP, OFF_SCRATCH_ZVAL as u16);
    }
    a.call_abs(CALL_TMP, jit_init_array as *const () as usize);
}

/// The source is borrowed, so clone straight into the one packed bucket.
/// References still require the VM's by-value read and undefined CV check.
extern "C" fn singleton(value: &Zval, out: &mut std::mem::MaybeUninit<Zval>) -> usize {
    if matches!(value, Zval::Undef | Zval::Ref(_) | Zval::Indirect(_)) {
        return 0;
    }
    let values = std::iter::once_with(|| crate::kernel::vec::clone_slot(value));
    out.write(Zval::arr(ZArray::from_exact_values(values)));
    1 + usize::from(crate::safepoint::test(crate::safepoint::OVERFLOW))
}

/// Reserve the packed storage before taking a consumed temporary. The
/// emitter supplies scratch when the result reuses the source slot.
extern "C" fn move_singleton(value: &mut Zval, out: &mut std::mem::MaybeUninit<Zval>) -> usize {
    if matches!(value, Zval::Undef | Zval::Ref(_) | Zval::Indirect(_)) {
        return 0;
    }
    let values = std::iter::once_with(|| std::mem::take(value));
    out.write(Zval::arr(ZArray::from_exact_values(values)));
    1 + usize::from(crate::safepoint::test(crate::safepoint::OVERFLOW))
}

/// Select a straight-line prefix of a literal. Stop at the first computed
/// key, duplicate, reference or expression with its own bytecode. A partial
/// table remains an ordinary array for the rest of the expression.
pub(super) fn array_prefix(
    oa: &OpArray,
    ip: usize,
    targets: &[bool],
) -> Option<(u32, usize, bool)> {
    let init = &oa.ops[ip];
    let Operand::Tmp(dst) = init.result else {
        return None;
    };
    let keyed = !init.op2.is_unused();
    let capacity = (init.ext >> 1) as usize;
    // Bound both the compile-time uniqueness scan and the allocation made
    // without an intervening opcode event check.
    if capacity > 64 || init.ext & 1 != 0 {
        return None;
    }
    let mut end = ip;
    for op in oa.ops[ip..].iter().take(64) {
        if end != ip
            && (op.code != Opcode::AddArrayElement
                || op.ext != 0
                || op.result != init.result
                || targets[end])
        {
            break;
        }
        let prefix = &oa.ops[ip..end];
        match op.op1 {
            Operand::Const(i)
                if !matches!(
                    oa.literals[i as usize],
                    Zval::Undef | Zval::Ref(_) | Zval::Indirect(_)
                ) => {}
            Operand::Cv(_) => {}
            Operand::Tmp(t) if t != dst && !prefix.iter().any(|prev| prev.op1 == op.op1) => {}
            _ => break,
        }
        if keyed {
            let Operand::Const(i) = op.op2 else { break };
            let Zval::Str(key) = &oa.literals[i as usize] else {
                break;
            };
            if crate::array::numeric_key(key).is_some() || prefix.iter().any(|prev| {
                matches!(prev.op2, Operand::Const(j) if matches!(&oa.literals[j as usize], Zval::Str(k) if k == key))
            }) {
                break;
            }
        } else if !op.op2.is_unused() {
            break;
        }
        end += 1;
    }
    let count = end - ip;
    // The packed builder derives its capacity from the supplied values.
    (count >= 2 && (keyed || count >= capacity)).then_some((dst, end, keyed))
}

/// Recognize a private literal, optionally followed by a property read
/// supplying the other operand. Do not cross an incoming control-flow edge.
pub(super) fn fresh_array_lhs(ops: &[Op], ip: usize, targets: &[bool]) -> bool {
    let add = &ops[ip];
    if !matches!(add.op1, Operand::Tmp(_)) || targets[ip] || ip == 0 {
        return false;
    }
    let mut start = ip - 1;
    if ops[start].code == Opcode::FetchObjR
        && ops[start].result == add.op2
        && start > 0
        && !targets[start]
    {
        start -= 1;
    }
    let init = &ops[start];
    init.code == Opcode::InitArray && init.ext & 1 == 0 && init.result == add.op1
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jit::arch::align_frame_size;
    use crate::jit::memory::emit_code;
    use crate::opcode::Opcode;
    use crate::zval::ZRef;

    fn compile(value: Operand, dst: u32) -> extern "C" fn(&mut [Zval; 34]) -> usize {
        let op = Op::new(
            Opcode::InitArray,
            value,
            Operand::Unused,
            Operand::Tmp(dst),
            1,
        );
        let mut a = Assembler::new();
        let frame = align_frame_size(OFF_ARGV + 8);
        let slow = a.label();
        let overflow = a.label();
        a.emit_func_prologue(frame);
        a.mov(MJ_SLOTS, ARG0);
        // Neither shape has a temporary key, so no release stub is needed.
        emit_init(&mut a, ZvalAbi::get(), &op, dst, slow, overflow, slow);
        a.emit_func_epilogue(frame);
        a.bind(slow);
        a.mov_imm64(RET0, 0);
        a.emit_func_epilogue(frame);
        a.bind(overflow);
        a.mov_imm64(RET0, 2);
        a.emit_func_epilogue(frame);
        let (entry, _) = emit_code(a.finish().unwrap()).unwrap();
        // SAFETY: the wrapper accepts one live slot array and returns the
        // bridge status. All embedded code lives until request teardown.
        unsafe { std::mem::transmute(entry) }
    }

    #[test]
    fn singleton_moves_only_valid_temporaries_after_destination_guards() {
        let _request = crate::RequestGuard::begin();
        let _vm = crate::Vm::new();
        let build = compile(Operand::Tmp(1), 33);
        let mut slots = [const { Zval::Undef }; 34];
        slots[1] = Zval::str("owned");
        slots[33] = Zval::new_arr();
        assert_eq!(build(&mut slots), 0);
        assert!(matches!(&slots[1], Zval::Str(s) if s.as_bytes() == b"owned"));
        slots[33] = Zval::Null;
        assert_eq!(build(&mut slots), 1);
        assert!(slots[1].is_undef());
        assert!(matches!(&slots[33], Zval::Arr(a) if a.query_int(0,
            |v| matches!(v, Zval::Str(s) if s.as_bytes() == b"owned")) == Some(true)));
        slots[33] = Zval::Long(3);
        assert_eq!(build(&mut slots), 0);
        slots[1] = Zval::Ref(ZRef::new(Zval::Long(7)));
        assert_eq!(build(&mut slots), 0);
        assert!(matches!(slots[1], Zval::Ref(_)));
        assert!(matches!(slots[33], Zval::Long(3)));
    }

    #[test]
    fn singleton_direct_and_overlapping_outputs_keep_status_and_ownership() {
        let _request = crate::RequestGuard::begin();
        let _vm = crate::Vm::new();
        let copy = compile(Operand::Cv(0), 33);
        let wrap = compile(Operand::Tmp(33), 33);
        let mut slots = [const { Zval::Undef }; 34];
        slots[0] = Zval::Long(17);
        assert_eq!(copy(&mut slots), 1);
        assert!(matches!(slots[0], Zval::Long(17)));
        assert_eq!(copy(&mut slots), 0);
        assert_eq!(wrap(&mut slots), 1);
        let Zval::Arr(outer) = &slots[33] else {
            panic!()
        };
        assert_eq!(
            outer.query_int(0, |inner| {
                let Zval::Arr(inner) = inner else { panic!() };
                inner.query_int(0, |v| matches!(v, Zval::Long(17)))
            }),
            Some(Some(true))
        );
        slots[33] = Zval::Null;
        slots[0] = Zval::Ref(ZRef::new(Zval::Long(8)));
        assert_eq!(copy(&mut slots), 0);
        assert!(matches!(slots[33], Zval::Null));
    }
}
