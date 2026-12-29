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

/// An unobserved singleton needs only its fetched value and snapshot
/// owner. Keep every original entry for guard misses and other branches.
struct LiteralLoop {
    value: Operand,
    array: u32,
    forwarded: Option<u32>,
    iter: u32,
    fetch: super::foreach::Singleton,
}

pub(super) fn emit_literal_loop(
    a: &mut Assembler,
    control: &super::ScalarOps<'_>,
    ip: usize,
    tables: &mut super::PinnedTables,
) {
    let ops = &control.oa.ops;
    let [init, next, ..] = &ops[ip..] else {
        return;
    };
    // A ternary or coalesce can forward the literal through a second TMP.
    // Follow only this arm's unconditional forward edge to the common RESET.
    let mut reset_ip = ip + 1;
    let mut source = init.result;
    if next.code == Opcode::QmAssign && next.op1 == source && matches!(next.result, Operand::Tmp(_))
    {
        source = next.result;
        reset_ip += 1;
        if let Some(jump) = ops.get(reset_ip)
            && jump.code == Opcode::Jmp
            && jump.jmp as usize > reset_ip
        {
            reset_ip = jump.jmp as usize;
        }
    }
    let Some([reset, fetch, _, ..]) = ops.get(reset_ip..) else {
        return;
    };
    let (Operand::Tmp(array), Operand::Tmp(input), Operand::Tmp(iter)) =
        (init.result, source, reset.result)
    else {
        return;
    };
    if !control.oa.try_catch.is_empty()
        || init.ext != 0
        || !init.op2.is_unused()
        || !matches!(init.op1, Operand::Cv(_) | Operand::Tmp(_))
        || reset.code != Opcode::FeResetR
        || reset.op1 != source
        || fetch.code != Opcode::FeFetchR
        || fetch.op1 != reset.result
        || array == iter
        || input == iter
        || init.op1 == reset.result
    {
        return;
    }
    let Some(fetch) = super::foreach::Singleton::new(fetch) else {
        return;
    };
    let plan = tables.pin(LiteralLoop {
        value: init.op1,
        array,
        forwarded: (input != array).then_some(input),
        iter,
        fetch,
    });
    a.mov(ARG0, super::MJ_VM);
    super::load_fi_or_depth(a, ARG1);
    a.mov_imm64(ARG2, plan as u64);
    a.add_imm(ARG3, SP, super::foreach::VIEW as u16);
    a.call_abs(CALL_TMP, literal_loop as *const () as usize);
    a.cbnz(RET0, control.labels[reset_ip + 2]);
}

extern "C" fn literal_loop(
    vm: &mut super::Vm<'_>,
    fi: usize,
    plan: &LiteralLoop,
    view: &mut std::mem::MaybeUninit<super::foreach::FramedCursor>,
) -> usize {
    let frame = &vm.frames[fi];
    let (Operand::Cv(src) | Operand::Tmp(src)) = plan.value else {
        unreachable!()
    };
    let value = &frame.slots[src as usize];
    if value.is_undef()
        || !super::foreach::singleton_value(value)
        || (src != plan.array && !frame.slots[plan.array as usize].is_undef())
        || plan
            .forwarded
            .is_some_and(|slot| !frame.slots[slot as usize].is_undef())
        || !plan.fetch.ready(frame, plan.iter)
        || !vm.can_inline_initializer()
        || !crate::mem::has_reference_headroom()
    {
        return 0;
    }
    // Keep the original element owner alive until FREE, including when
    // the loop writes into the row or overwrites its source CV.
    let snapshot = match value {
        Zval::Str(s) => Zval::Str(s.clone()),
        Zval::Arr(row) => Zval::Arr(row.clone()),
        _ => Zval::Undef,
    };
    let value = vm.rd_raw(fi, plan.value);
    plan.fetch
        .install(&mut vm.frames[fi], plan.iter, snapshot, value, view);
    #[cfg(test)]
    ELIDED.set(ELIDED.get() + 1);
    1
}

#[cfg(test)]
thread_local! {
    static ELIDED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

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
    a.call_abs(CALL_TMP, jit_init_array::<false> as *const () as usize);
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
    fn literal_loop_keeps_the_value_across_calls_and_replays_reference_writes() {
        let _request = crate::RequestGuard::begin();
        let mut vm = crate::Vm::new();
        vm.capture_output();
        let before = ELIDED.get();
        assert_eq!(
            vm.run_direct(
                r#"
            function one($s, &$target, $bind) {
                static $n=0; ++$n;
                if ($bind) $v =& $target;
                foreach ([$s] as $s) $out = strtoupper($s);
                foreach ([$s . '!'] as $k => $v) $out .= $k . $v;
                foreach ([$k] as $w) $out .= $w;
                return $out;
            }
            for ($i=0; $i<160; ++$i) $out = one('a', $v, false);
            echo $out, one('b', $v, true), $v;
        "#
            ),
            0
        );
        assert_eq!(vm.take_output(), b"A0a!0B0b!0b!");
        assert!(ELIDED.get() - before > 160);
    }

    #[test]
    fn conditional_literal_arms_bypass_allocation_without_skipping_other_sources() {
        let _request = crate::RequestGuard::begin();
        let mut vm = crate::Vm::new();
        vm.capture_output();
        let before = ELIDED.get();
        assert_eq!(
            vm.run_direct(
                r#"
            function choose($rows, $s) {
                static $calls=0; ++$calls;
                $out = '';
                foreach ($rows === null ? [$s] : $rows as $v) $out .= $v;
                foreach ($rows !== null ? $rows : [$s] as $k => $v) $out .= $k . $v;
                foreach ($rows ?? [$s . '!'] as $v) $out .= $v;
                return $out;
            }
            for ($i=0; $i<160; ++$i) $out = choose(null, 'x');
            echo $out, '|', choose(['a','b'], 'z'), '|', choose([], 'w');
        "#
            ),
            0
        );
        assert_eq!(vm.take_output(), b"x0xx!|ab0a1bab|");
        assert!(ELIDED.get() - before > 320);
    }

    #[test]
    fn literal_rows_keep_a_snapshot_across_writes_and_decline_complex_owners() {
        let _request = crate::RequestGuard::begin();
        let mut vm = crate::Vm::new();
        vm.capture_output();
        let before = ELIDED.get();
        assert_eq!(
            vm.run_direct(
                r#"
            function editRow($row) {
                static $calls=0; ++$calls;
                $v = [99];
                foreach ([$row] as $k => $v) { $v[0] = 7; }
                return $k . $row[0] . $v[0];
            }
            for ($i=0; $i<160; ++$i) $s = editRow([3]);
            echo $s;
            class Item {
                function __toString() { return 'x'; }
                function __destruct() { echo 'd'; }
            }
            echo editRow([new Item]);
            $a = 4;
            echo editRow([&$a]), $a;
        "#
            ),
            0
        );
        assert_eq!(vm.take_output(), b"037d0x70777");
        assert!(ELIDED.get() - before > 100);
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
