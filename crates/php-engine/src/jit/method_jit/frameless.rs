//! Borrowed builtin probes shared by both method tiers. A miss falls through
//! to the existing lowering at INIT, with every PHP slot still intact.

use super::{
    ARG0, ARG1, ARG2, ARG3, ARG4, ARG5, Assembler, BuiltinDispatch, CALL_TMP, ClassId, FuncRef,
    MJ_SCR0, MJ_SCR2, MJ_SLOTS, MJ_THIS, MJ_VM, OFF_ARG_PTRS, OFF_ARGV, Opcode, Operand,
    PinnedTables, RET0, SP, VirtualArg, VirtualBuiltinCall, VirtualInterOp, Vm, ZObject, Zval,
    ZvalAbi, acc, emit_guard_scalar_slot, emit_integer_argument, emit_operand_ptr, fcall::Calls,
};
use crate::builtins::{array, pcre};
use crate::func::BuiltinFn;
use crate::jit::abi::leaf_context_available;
use std::mem::MaybeUninit;

pub(super) fn emit_probe(
    a: &mut Assembler,
    calls: &Calls<'_, '_>,
    ip: usize,
    tables: &mut PinnedTables,
) {
    if let Some(call) = calls.builtins.get(&ip) {
        if let BuiltinDispatch::Direct(func) = &call.dispatch {
            emit_query(a, calls, call, func, tables);
        }
    } else if let Some(plan) = MethodReplacement::analyze(calls, ip) {
        plan.emit(a, calls, ip, tables);
    }
}

// The ordinary direct handler builds Arguments and rejects variadic
// signatures. Exact scalar queries and two-array overlays can use the
// same implementations as adjacent VM sends.
fn emit_query(
    a: &mut Assembler,
    calls: &Calls<'_, '_>,
    call: &VirtualBuiltinCall,
    func: &FuncRef,
    tables: &mut PinnedTables,
) {
    let control = calls.control;
    let op = &control.oa.ops[call.do_ip];
    let Operand::Tmp(dst) = op.result else { return };
    let Some(&done) = control.labels.get(call.do_ip + 1) else {
        return;
    };
    if call.nested_user_call.is_some() || op.ext & crate::compile::stmt::RESULT_UNUSED != 0 {
        return;
    }
    let helper = match call.args.len() {
        2 if func.builtin_handler().is_some_and(|handler| {
            std::ptr::fn_addr_eq(handler, array::array_replace as BuiltinFn)
        }) =>
        {
            replace_pair as *const ()
        }
        n if func.flags & acc::FAST_STRING_QUERY != 0 => match n {
            1 => string_query::<1> as *const (),
            2 => string_query::<2> as *const (),
            3 => string_query::<3> as *const (),
            4 => string_query::<4> as *const (),
            _ => return,
        },
        _ => return,
    };
    // Use the same arithmetic representation for every independent
    // producer. Reject chains and any producer left without a SEND.
    let mut inputs = [VirtualArg::Op(Operand::Unused); 4];
    let args = &mut inputs[..call.args.len()];
    let mut producers = call.inter_ops.iter();
    for (arg, &src) in args.iter_mut().zip(&call.args) {
        *arg = match src {
            VirtualArg::Op(Operand::Cv(_) | Operand::Const(_)) | VirtualArg::Arithmetic { .. } => {
                src
            }
            VirtualArg::Op(Operand::Tmp(t)) => {
                let Some(&VirtualInterOp::IntBinOp {
                    code: code @ (Opcode::Add | Opcode::Sub | Opcode::Mul | Opcode::Mod),
                    op1: lhs @ (Operand::Cv(_) | Operand::Const(_)),
                    op2: rhs @ (Operand::Cv(_) | Operand::Const(_)),
                    dst_tmp,
                }) = producers.next()
                else {
                    return;
                };
                if t != dst_tmp {
                    return;
                }
                VirtualArg::Arithmetic {
                    code,
                    lhs,
                    rhs,
                    elided: Some(t),
                }
            }
            _ => return,
        };
    }
    if producers.next().is_some() {
        return;
    }

    let miss = a.label();
    let abi = ZvalAbi::get();
    emit_guard_scalar_slot(a, abi, MJ_SLOTS, dst, miss);
    // Adjacent locals already have the slice layout used by the query.
    // No SEND consumes a CV, and the result cannot overlap the borrow.
    if func.flags & acc::FAST_STRING_QUERY != 0
        && let Some(start) = contiguous_inputs(args, dst)
    {
        let query = match args.len() {
            1 => contiguous_query::<1> as *const (),
            2 => contiguous_query::<2> as *const (),
            3 => contiguous_query::<3> as *const (),
            4 => contiguous_query::<4> as *const (),
            _ => unreachable!(),
        };
        a.mov(ARG0, MJ_VM);
        a.mov_imm64(ARG1, tables.pin(func.clone()) as u64);
        a.slot_addr(ARG2, MJ_SLOTS, start);
        a.slot_addr(ARG3, MJ_SLOTS, dst);
        a.call_abs(CALL_TMP, query as usize);
        a.cbnz(RET0, done);
        a.bind(miss);
        return;
    }
    // Four scratch values fit in the eight unused outgoing pointer slots.
    // Even when an input TMP aliases the result, a miss leaves it intact.
    const { assert!(OFF_ARG_PTRS + 4 * 16 <= super::OFF_CALLEE_THIS) };
    for (i, &arg) in args.iter().enumerate() {
        match arg {
            VirtualArg::Op(op) => emit_operand_ptr(a, op, MJ_SCR0),
            VirtualArg::Arithmetic {
                code,
                lhs,
                rhs,
                elided,
            } => {
                if let Some(t) = elided
                    && t != dst
                {
                    emit_guard_scalar_slot(a, abi, MJ_SLOTS, t, miss);
                }
                let offset = OFF_ARG_PTRS + i as u32 * 16;
                emit_integer_argument(a, abi, &control.oa.literals, code, lhs, rhs, miss);
                a.mov_imm64(MJ_SCR0, abi.raw_long_tag_word);
                a.stp(MJ_SCR0, MJ_SCR2, SP, offset as i32);
                a.add_imm(MJ_SCR0, SP, offset as u16);
            }
            _ => unreachable!(),
        }
        a.str(MJ_SCR0, SP, OFF_ARGV + i as u32 * 8);
    }
    a.mov(ARG0, MJ_VM);
    a.mov_imm64(ARG1, tables.pin(func.clone()) as u64);
    a.add_imm(ARG2, SP, OFF_ARGV as u16);
    a.slot_addr(ARG3, MJ_SLOTS, dst);
    a.call_abs(CALL_TMP, helper as usize);
    a.cbnz(RET0, done);
    a.bind(miss);
}

fn contiguous_inputs(args: &[VirtualArg], dst: u32) -> Option<u32> {
    let VirtualArg::Op(Operand::Cv(start)) = *args.first()? else {
        return None;
    };
    args.iter()
        .enumerate()
        .all(|(i, arg)| {
            let slot = start + i as u32;
            slot != dst && *arg == VirtualArg::Op(Operand::Cv(slot))
        })
        .then_some(start)
}

extern "C" fn contiguous_query<const N: usize>(
    vm: &Vm<'_>,
    func: &FuncRef,
    inputs: &[Zval; N],
    out: &mut MaybeUninit<Zval>,
) -> usize {
    if !leaf_context_available(vm)
        || !inputs
            .iter()
            .all(|v| matches!(v, Zval::Str(_) | Zval::Long(_) | Zval::Null))
    {
        return 0;
    }
    let Some(value) = crate::builtins::string::fast_string_query(func.name.as_bytes(), inputs)
    else {
        return 0;
    };
    #[cfg(test)]
    CONTIGUOUS_HITS.set(CONTIGUOUS_HITS.get() + 1);
    publish(value, out)
}

extern "C" fn string_query<const N: usize>(
    vm: &Vm<'_>,
    func: &FuncRef,
    inputs: &[&Zval; N],
    out: &mut MaybeUninit<Zval>,
) -> usize {
    if !leaf_context_available(vm) {
        return 0;
    }
    let Some(value) = crate::vm::calls_fast::borrowed_string_query(func, inputs.iter().copied())
    else {
        return 0;
    };
    #[cfg(test)]
    STRING_HITS.set(STRING_HITS.get() + 1);
    publish(value, out)
}

extern "C" fn replace_pair(
    vm: &Vm<'_>,
    _: &FuncRef,
    inputs: &[&Zval; 2],
    out: &mut MaybeUninit<Zval>,
) -> usize {
    let [Zval::Arr(first), Zval::Arr(second)] = inputs else {
        return 0;
    };
    if first.used() > 64
        || second.used() > 64
        || !leaf_context_available(vm)
        || !crate::mem::has_reference_headroom()
    {
        return 0;
    }
    // The CV or literal keeps its owner. Never update that array in place.
    #[cfg(test)]
    PAIR_HITS.set(PAIR_HITS.get() + 1);
    publish(array::replace_pair(&first.clone(), second), out)
}

fn publish(value: Zval, out: &mut MaybeUninit<Zval>) -> usize {
    if crate::mem::overflow_pending() {
        return 0;
    }
    out.write(value);
    1
}

/// A literal [$this, method] is a known callable only for the guarded
/// receiver class and lexical scope. Keep its table index, never a receiver.
struct MethodReplacement {
    class: ClassId,
    index: usize,
    pattern: Operand,
    subject: Operand,
    receiver: u32,
    pair: u32,
    dst: u32,
}

impl MethodReplacement {
    fn analyze(calls: &Calls<'_, '_>, ip: usize) -> Option<Self> {
        use crate::compile::expr::SEND_VAL_EX;
        let control = calls.control;
        let oa = control.oa;
        let [_, pattern, this, pair, item, send, subject, call, ..] = &oa.ops[ip..] else {
            return None;
        };
        let (Operand::Tmp(receiver), Operand::Tmp(array), Operand::Const(name), Operand::Tmp(dst)) =
            (this.result, pair.result, item.op1, call.result)
        else {
            return None;
        };
        let input = |op: &super::Op, index| {
            op.op2.is_unused()
                && match (op.code, op.op1) {
                    (Opcode::SendVarEx, Operand::Cv(_)) => op.ext == index,
                    (Opcode::SendVal, Operand::Const(_)) => op.ext == SEND_VAL_EX | index,
                    _ => false,
                }
        };
        if !input(pattern, 1)
            || this.code != Opcode::FetchThis
            || pair.code != Opcode::InitArray
            || pair.op1 != this.result
            || !pair.op2.is_unused()
            || pair.ext != 0
            || item.code != Opcode::AddArrayElement
            || item.result != pair.result
            || !item.op2.is_unused()
            || item.ext != 0
            || send.code != Opcode::SendVal
            || send.op1 != pair.result
            || !send.op2.is_unused()
            || send.ext != SEND_VAL_EX | 2
            || !input(subject, 3)
            || call.code != Opcode::DoFcall
            || call.ext & crate::compile::stmt::RESULT_UNUSED != 0
            || control.targets[ip + 1..=ip + 7].contains(&true)
            || ip + 8 >= oa.ops.len()
        {
            return None;
        }
        let func = oa.cached_function(ip)?;
        if !std::ptr::fn_addr_eq(
            func.builtin_handler()?,
            pcre::preg_replace_callback as BuiltinFn,
        ) || !calls.vm.bundled_function_semantics(&func)
            || func.flags & (acc::ABSTRACT | acc::DEPRECATED | acc::NODISCARD) != 0
            || !func.plain_builtin_arity(3)
            || !func.accepts_positional_values(3)
        {
            return None;
        }
        let Zval::Str(name) = &oa.literals[name as usize] else {
            return None;
        };
        let class = calls.scope_id?;
        let ce = crate::class::class_by_id(class);
        if ce.has_internal_handlers || name.contains(&b':') {
            return None;
        }
        let (index, _, method) = ce.methods.get_full(&name.to_ascii_lowercase())?;
        if method.scope != Some(class)
            || method.flags
                & (acc::ABSTRACT | acc::CHANGED | acc::STATIC | acc::DEPRECATED | acc::NODISCARD)
                != 0
            || method.hook.is_some()
        {
            return None;
        }
        Some(Self {
            class,
            index,
            pattern: pattern.op1,
            subject: subject.op1,
            receiver,
            pair: array,
            dst,
        })
    }

    fn emit(self, a: &mut Assembler, calls: &Calls<'_, '_>, ip: usize, tables: &mut PinnedTables) {
        let miss = a.label();
        // Guard the old contents before FETCH_THIS and INIT_ARRAY. A hit
        // skips both writes and must never strand an existing owner.
        for slot in [self.receiver, self.pair, self.dst] {
            emit_guard_scalar_slot(a, ZvalAbi::get(), MJ_SLOTS, slot, miss);
        }
        a.mov(ARG0, MJ_VM);
        a.mov(ARG1, MJ_THIS);
        emit_operand_ptr(a, self.pattern, ARG2);
        emit_operand_ptr(a, self.subject, ARG3);
        a.slot_addr(ARG4, MJ_SLOTS, self.dst);
        a.mov_imm64(ARG5, tables.pin(self) as u64);
        a.call_abs(CALL_TMP, replace_method as *const () as usize);
        a.cbnz(RET0, calls.control.labels[ip + 8]);
        a.bind(miss);
    }
}

extern "C" fn replace_method(
    vm: &Vm<'_>,
    receiver: Option<&ZObject>,
    pattern: &Zval,
    subject: &Zval,
    out: &mut MaybeUninit<Zval>,
    plan: &MethodReplacement,
) -> usize {
    let (Some(obj), Zval::Str(pattern), Zval::Str(subject)) = (receiver, pattern, subject) else {
        return 0;
    };
    if obj.ce.id != plan.class
        || obj.gc_idx.get() == 0
        || !leaf_context_available(vm)
        || !crate::mem::has_reference_headroom()
    {
        return 0;
    }
    let Some((_, target)) = obj.ce.methods.get_index(plan.index) else {
        return 0;
    };
    let value = if subject.len() <= pcre::SHORT_SUBJECT
        && let Some(builtin) = vm.capture_transform(target)
    {
        let Some((value, _)) = pcre::cached_callback_replace(vm, pattern, subject, builtin, -1)
        else {
            return 0;
        };
        value
    } else if pcre::replacement_misses(vm, pattern, subject) {
        Zval::Str(subject.clone())
    } else {
        return 0;
    };
    publish(value, out)
}

#[test]
fn literal_method_replacements_guard_receivers_and_replay_callbacks_once() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    vm.capture_output();
    assert_eq!(
        vm.run_direct(
            r#"
        class Edit {
            function apply($pattern, $s) {
                return preg_replace_callback($pattern, [$this, 'change'], $s);
            }
            protected function change($m) { return strtoupper($m[0]); }
        }
        class Child extends Edit {
            public function change($m) { return '!'; }
        }
        class Effect {
            public $calls = 0;
            function apply($pattern, $s) {
                return preg_replace_callback($pattern, [$this, 'change'], $s);
            }
            private function change($m) { ++$this->calls; return 'ok'; }
        }
        $e = new Edit;
        $f = new Effect;
        for ($i=0; $i<200; $i++) {
            $a = $e->apply('/[ab]/', 'abc');
            $b = $f->apply('/z/', 'abc');
        }
        echo $a, ',', $b, ',', $f->apply('/a/', 'abc'), ',', $f->calls, ',',
            (new Child)->apply('/a/', 'abc');
    "#
        ),
        0
    );
    assert_eq!(vm.take_output(), b"ABc,abc,okbc,1,!bc");
    for name in [b"edit".as_slice(), b"effect"] {
        let method = &vm.classes[name].methods[b"apply".as_slice()];
        assert_ne!(
            method.op_array().unwrap().jit().frameless_entry.get(),
            0,
            "{name:?}"
        );
    }
}

#[cfg(test)]
thread_local! {
    static CONTIGUOUS_HITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static STRING_HITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static PAIR_HITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[test]
fn scalar_queries_and_array_overlays_preserve_inputs_and_fallbacks() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    vm.capture_output();
    assert_eq!(
        vm.run_direct(
            r#"
        function edit($s, $i, $flag) { return substr_replace($s, '-', $i - $flag, 1 + $flag); }
        function overlay($a, $b) { return array_replace($a, $b); }
        $a = ['key' => 1, 2 => 5];
        for ($i=0; $i<200; $i++) {
            $s = edit('abcde', 2, (bool)($i % 2));
            $b = overlay($a, ['key' => 2]);
        }
        echo $s, ',', $a['key'], ',', $b['key'], ',', edit('abcde', '2', false);
        try { overlay($a, 0); } catch (TypeError $e) { echo ',caught'; }
    "#
        ),
        0
    );
    assert_eq!(vm.take_output(), b"a-de,1,2,ab-de,caught");
    assert!(STRING_HITS.get() > 100);
    assert!(PAIR_HITS.get() > 100);
}

#[test]
fn adjacent_query_inputs_are_borrowed_in_both_tiers_and_misses_replay_once() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    vm.capture_output();
    let before = CONTIGUOUS_HITS.get();
    assert_eq!(
        vm.run_direct(
            r#"
        function directPart($s, $n) { return parse_url($s, $n); }
        function framedPart($s, $n) { static $calls=0; ++$calls; return parse_url($s, $n); }
        for ($i=0; $i<180; ++$i) {
            $a=directPart('https://example.org/ab', 5);
            $b=framedPart('https://example.org/x', 1);
        }
        echo $a, $b, directPart('/z','5');
        try { framedPart('x', 42); } catch (ValueError $e) { echo '!'; }
    "#
        ),
        0
    );
    assert_eq!(vm.take_output(), b"/abexample.org/z!");
    assert!(
        CONTIGUOUS_HITS.get() - before > 180,
        "hits {}",
        CONTIGUOUS_HITS.get() - before
    );
    let jit = |name: &[u8]| vm.functions[name].op_array().unwrap().jit();
    assert_ne!(jit(b"directpart").frameless_entry.get(), 0);
    assert_eq!(jit(b"framedpart").frameless_entry.get(), 0);
    let cv = |i| VirtualArg::Op(Operand::Cv(i));
    assert_eq!(contiguous_inputs(&[cv(2), cv(3)], 3), None);
    assert_eq!(contiguous_inputs(&[cv(1), cv(1)], 2), None);
    assert_eq!(contiguous_inputs(&[cv(2), cv(1)], 3), None);
}
