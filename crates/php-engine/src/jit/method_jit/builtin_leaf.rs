//! Borrow the sole argument of a resolved wrapper and compute its return value.

use super::{
    ARG0, ARG1, ARG2, ARG3, Assembler, BuiltinDispatch, ByteTable, CALL_TMP, Cond, FastBuiltin,
    FuncRef, HashMap, Label, MJ_SCR1, MJ_SCR3, MJ_SLOTS, MJ_TIMEOUT, MJ_VM, OpArray, Opcode,
    Operand, PinnedTables, RET0, RET1, UserCallArm, VirtualArg, VirtualInterOp, Vm, Zval,
    analyze_virtual_builtin_calls, collect_jump_targets, emit_leaf_capacity, emit_varg_ptr,
    is_frameless_eligible, is_inline_literal_copyable, leaf,
};
use crate::jit::abi;
use crate::zval::ZStr;

/// A one-parameter function that returns a byte-table operation or a
/// strict test of a builtin result. All operands except the borrowed input
/// must already be constants. The caller owns every embedded address.
pub(super) enum BuiltinLeaf {
    Table(ByteTable),
    Edge {
        suffix: bool,
        needle: ZStr,
    },
    Test(*const BuiltinTest),
    PregMatch {
        pattern: *const ZStr,
        positive: bool,
    },
}

pub(super) struct BuiltinTest {
    builtin: FastBuiltin,
    args: Box<[Zval]>,
    input: usize,
    expected: Zval,
    negate: bool,
}

impl BuiltinLeaf {
    pub(super) fn analyze(
        vm: &Vm<'_>,
        func: &FuncRef,
        oa: &OpArray,
        tables: &mut PinnedTables,
    ) -> Option<Self> {
        use crate::zval::Ty;
        let [param] = func.params.as_slice() else {
            return None;
        };
        let [recv, init, ..] = &*oa.ops else {
            return None;
        };
        if recv.code != Opcode::Recv
            || recv.result != Operand::Cv(0)
            || !matches!(
                init.code,
                Opcode::InitFcallByName | Opcode::InitNsFcallByName
            )
            || oa.ops.len() > 24
            || !oa.try_catch.is_empty()
            || !oa.statics.is_empty()
            || func.hook.is_some()
            || func.is_closure()
            || param.by_ref
            || param.variadic
            || param
                .ty
                .as_ref()
                .is_some_and(|ty| !ty.accepts_scalar(Ty::String))
            || !is_frameless_eligible(func, oa)
        {
            return None;
        }
        // Reuse the same resolution, scope, constant folding and positional
        // argument checks as the callee. Never guess a cold namespace target.
        oa.cached_function(1)?.fast_builtin()?;
        let call = analyze_virtual_builtin_calls(
            vm,
            oa,
            func.scope,
            None,
            &HashMap::new(),
            &collect_jump_targets(oa),
            tables,
            &mut Vec::new(),
        )
        .remove(&1)?;
        let BuiltinDispatch::Fast(builtin) = call.dispatch else {
            return None;
        };
        let result = &oa.ops[call.do_ip];
        if !matches!(result.result, Operand::Tmp(_))
            || result.ext & crate::compile::stmt::RESULT_UNUSED != 0
            || call.preg_matches_cv.is_some()
        {
            return None;
        }
        let accepts = |t| func.ret_type.as_ref().is_none_or(|ty| ty.accepts_scalar(t));
        let tail = &oa.ops[call.do_ip + 1..];
        if let Some(table) = call.byte_table {
            leaf::getter_return_verification(tail, result.result)?;
            return (call.args == [VirtualArg::Op(Operand::Cv(0))]
                && accepts(Ty::String)
                && (builtin != FastBuiltin::Strpbrk || accepts(Ty::False)))
            .then_some(Self::Table(table));
        }
        if matches!(
            builtin,
            FastBuiltin::StrStartsWith | FastBuiltin::StrEndsWith
        ) && accepts(Ty::True)
            && accepts(Ty::False)
            && call.inter_ops.is_empty()
            && let [
                VirtualArg::Op(Operand::Cv(0)),
                VirtualArg::Op(Operand::Const(i)),
            ] = call.args.as_slice()
            && let Some(Zval::Str(needle)) = oa.literals.get(*i as usize)
            && leaf::getter_return_verification(tail, result.result).is_some()
        {
            return Some(Self::Edge {
                suffix: builtin == FastBuiltin::StrEndsWith,
                needle: needle.clone(),
            });
        }
        let (test, tail) = tail.split_first()?;
        if !matches!(test.code, Opcode::IsIdentical | Opcode::IsNotIdentical)
            || !matches!(test.result, Operand::Tmp(_))
            || !accepts(Ty::True)
            || !accepts(Ty::False)
            || !call
                .inter_ops
                .iter()
                .all(|op| matches!(op, VirtualInterOp::FoldedConst { .. }))
        {
            return None;
        }
        leaf::getter_return_verification(tail, test.result)?;
        let literal = match (test.op1, test.op2) {
            (value, Operand::Const(i)) | (Operand::Const(i), value) if value == result.result => i,
            _ => return None,
        };
        let expected = oa.literals.get(literal as usize)?;
        if !is_inline_literal_copyable(expected) {
            return None;
        }
        let mut input = None;
        let mut args = Vec::new();
        for arg in call.args {
            let value = match arg {
                VirtualArg::Op(Operand::Cv(0)) if input.is_none() => {
                    input = Some(args.len());
                    args.push(Zval::Undef);
                    continue;
                }
                VirtualArg::Op(Operand::Const(i)) => oa.literals.get(i as usize)?,
                VirtualArg::Op(Operand::Tmp(t)) => {
                    call.inter_ops.iter().find_map(|op| match op {
                        VirtualInterOp::FoldedConst { dst_tmp, val } if *dst_tmp == t => Some(val),
                        _ => None,
                    })?
                }
                _ => return None,
            };
            if !is_inline_literal_copyable(value) {
                return None;
            }
            args.push(value.clone());
        }
        let input = input?;
        let negate = test.code == Opcode::IsNotIdentical;
        // The cached matcher returns only integer 0 or 1 on success. An
        // error must replay the call, since false is distinct from both.
        if builtin == FastBuiltin::PregMatch
            && input == 1
            && let [Zval::Str(pattern), _] = args.as_slice()
            && let Zval::Long(wanted @ (0 | 1)) = expected
        {
            return Some(Self::PregMatch {
                pattern: tables.pin(pattern.clone()),
                positive: (*wanted == 1) != negate,
            });
        }
        Some(Self::Test(tables.pin(BuiltinTest {
            builtin,
            args: args.into_boxed_slice(),
            input,
            expected: expected.clone(),
            negate,
        })))
    }

    /// Probe before setting up the ordinary call. Every bridge requires a
    /// string, which also proves the borrowed input is a plain SEND value.
    /// On a miss no ownership has moved and the caller can reload the entry.
    pub(super) fn emit(
        &self,
        a: &mut Assembler,
        vm: &Vm<'_>,
        tables: &mut PinnedTables,
        arm: UserCallArm,
        input: VirtualArg,
        dst: u32,
    ) -> Label {
        let done = a.label();
        let miss = a.label();
        a.mov_imm64(MJ_SCR1, arm.entry_slot_ptr as u64);
        a.ldr(MJ_SCR1, MJ_SCR1, 0);
        a.cbz(MJ_SCR1, miss);
        a.cmp_imm(MJ_TIMEOUT, 1);
        a.b_cond(Cond::Ls, miss);
        if matches!(self, Self::Edge { .. }) {
            // The other leaves validate live request state in their helpers.
            leaf::emit_leaf_guard(a, vm, arm.callee_num_slots, miss, None);
        } else {
            emit_leaf_capacity(a, arm.callee_num_slots, miss);
        }
        let emit_test = |a: &mut Assembler, plan, helper: *const ()| {
            a.mov(ARG0, MJ_VM);
            a.mov_imm64(ARG1, plan);
            emit_varg_ptr(a, input, ARG2);
            // Only a CV or literal is borrowed. The guarded result TMP
            // is disjoint and the helper writes it only on success.
            a.slot_addr(ARG3, MJ_SLOTS, dst);
            a.call_abs(CALL_TMP, helper as usize);
            a.cbz(RET0, miss);
        };
        match self {
            Self::Edge { suffix, needle } => {
                emit_varg_ptr(a, input, ARG0);
                a.mov_imm64(ARG1, tables.pin(Zval::Str(needle.clone())) as u64);
                let hit = super::identity::emit_string_edge(
                    a,
                    abi::ZvalAbi::get(),
                    *suffix,
                    Some(needle.as_bytes()),
                    miss,
                );
                // Transferred buffers and long needles use the original call.
                a.b(miss);
                a.bind(hit);
                a.load_scratch(RET0, RET1);
                a.stp_slot(RET0, RET1, MJ_SLOTS, dst, MJ_SCR3);
            }
            Self::Table(table) => {
                table.emit::<true>(a, input, miss);
                a.load_scratch(RET0, RET1);
                a.stp_slot(RET0, RET1, MJ_SLOTS, dst, MJ_SCR3);
            }
            Self::Test(plan) => emit_test(a, *plan as u64, jit_builtin_test as *const ()),
            Self::PregMatch { pattern, positive } => {
                let helper = if *positive {
                    preg_test::<true> as *const ()
                } else {
                    preg_test::<false> as *const ()
                };
                emit_test(a, *pattern as u64, helper);
            }
        }
        a.sub_imm(MJ_TIMEOUT, MJ_TIMEOUT, 1);
        a.b(done);
        a.bind(miss);
        done
    }
}

extern "C" fn preg_test<const POSITIVE: bool>(
    vm: &Vm<'_>,
    pattern: &ZStr,
    input: &Zval,
    out: &mut std::mem::MaybeUninit<Zval>,
) -> usize {
    let Zval::Str(subject) = input else { return 0 };
    if !abi::leaf_context_available(vm) {
        return 0;
    }
    let Some(Zval::Long(hit)) =
        crate::builtins::pcre::fast_preg_match_2(vm, pattern, subject.as_bytes())
    else {
        return 0;
    };
    if crate::mem::overflow_pending() {
        return 0;
    }
    #[cfg(test)]
    PREG_TEST_HITS.set(PREG_TEST_HITS.get() + 1);
    out.write(Zval::Bool(hit == i64::from(POSITIVE)));
    1
}

extern "C" fn jit_builtin_test(
    vm: &mut Vm<'_>,
    plan: &BuiltinTest,
    input: &Zval,
    out: &mut std::mem::MaybeUninit<Zval>,
) -> usize {
    if !matches!(input, Zval::Str(_)) || !abi::leaf_context_available(vm) {
        return 0;
    }
    let mut args = [&Zval::Undef; 5];
    for (dst, value) in args.iter_mut().zip(&plan.args) {
        *dst = value;
    }
    args[plan.input] = input;
    let Some(value) = vm.eval_fast_fused_builtin(plan.builtin, &args[..plan.args.len()]) else {
        return 0;
    };
    if crate::mem::overflow_pending() {
        return 0;
    }
    // The constant is scalar. Identity cannot enter recursive array comparison.
    let equal = crate::vm::ops::is_identical(vm, &value, &plan.expected);
    out.write(Zval::Bool(equal != plan.negate));
    1
}

#[cfg(test)]
thread_local! {
    static PREG_TEST_HITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[test]
fn strict_predicates_use_cached_matches_and_replay_errors() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    vm.capture_output();
    let before = PREG_TEST_HITS.get();
    assert_eq!(vm.run_direct(r#"
        class Words {
            const LETTERS = '[a-z]+';
            static function accepts(string $s): bool {
                return preg_match('/^' . self::LETTERS . '$/Du', $s) === 1;
            }
            static function rejects(string $s): bool {
                return 1 !== preg_match('/^[a-z]+$/Du', $s);
            }
        }
        function classify($s) {
            return (int) Words::accepts($s) + 2 * (int) Words::rejects($s);
        }
        $n = 0;
        for ($i = 0; $i < 200; ++$i) {
            $n += classify($i & 1 ? 'alpha' : '123');
        }
        echo $n, ',', classify("\xff"), ',', preg_last_error(), ',', classify('ok'), ',', preg_last_error();
    "#), 0);
    assert_eq!(vm.take_output(), b"300,2,4,1,0");
    assert!(PREG_TEST_HITS.get() > before);
}

#[test]
fn string_edge_wrappers_preserve_binary_data_and_coercions() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    vm.capture_output();
    assert_eq!(
        vm.run_direct(
            r#"
        function prefix(string $s): bool { return str_starts_with($s, "\0\xff"); }
        function suffix($s): bool { return str_ends_with($s, "x\0\xfe"); }
        function emptyNeedle($s) { return str_ends_with($s, ""); }
        function edges($s) { return (int)prefix($s) + 2*(int)suffix($s) + 4*(int)emptyNeedle($s); }
        for ($i = 0; $i < 160; ++$i) $n = edges("\0\xffx\0\xfe");
        echo $n, edges(""), edges("\0\xff"), edges("x\0\xfe"), edges(123);
        try { edges([]); } catch (TypeError $e) { echo 'T'; }
    "#
        ),
        0
    );
    assert_eq!(vm.take_output(), b"74564T");
    for name in ["prefix", "suffix", "emptyneedle"] {
        let func = &vm.functions[name.as_bytes()];
        let mut tables = PinnedTables::default();
        assert!(
            matches!(
                BuiltinLeaf::analyze(&vm, func, func.op_array().unwrap(), &mut tables),
                Some(BuiltinLeaf::Edge { .. })
            ),
            "{name}"
        );
    }
}
