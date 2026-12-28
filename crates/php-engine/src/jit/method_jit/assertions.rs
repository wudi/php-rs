//! Guard successful assertions before opening a pending call. The preceding
//! ASSERT_CHECK still controls whether the expression executes at all.

use super::{
    Assembler, ClassId, Cond, FuncBody, FuncRef, Label, MJ_SCR0, MJ_SCR1, MJ_SCR2, MJ_SCR3,
    MJ_SLOTS, Op, OpArray, Opcode, Operand, PinnedTables, RET0, Vm, Zval, ZvalAbi,
    emit_guard_plain_value, emit_guard_scalar_slot, emit_store_bool_const, emit_strict_identity,
    emit_subtype_check,
};

/// AssertCheck identifies the compiler's assertion call. A namespace
/// fallback can still resolve to a user function, so require the bundled
/// target named by the fallback operand before using the success path.
pub(super) fn assertion_target(vm: &Vm<'_>, oa: &OpArray, ip: usize) -> Option<FuncRef> {
    if oa.ops.get(ip.checked_sub(1)?)?.code != Opcode::AssertCheck {
        return None;
    }
    let op = &oa.ops[ip];
    let Operand::Const(ci) = (if op.code == Opcode::InitNsFcallByName {
        op.op1
    } else {
        op.op2
    }) else {
        return None;
    };
    let Zval::Str(name) = oa.literals.get(ci as usize)? else {
        return None;
    };
    let name = name.strip_prefix(b"\\").unwrap_or(name);
    let func = oa.cached_function(ip).or_else(|| {
        if op.code != Opcode::InitFcallByName {
            return None;
        }
        vm.functions
            .get(name.to_ascii_lowercase().as_slice())
            .cloned()
    })?;
    (matches!(func.body, FuncBody::Builtin(_))
        && func.name.eq_ignore_ascii_case(name)
        && vm.bundled_function_semantics(&func))
    .then_some(func)
}

pub(super) fn assertion_sends(ops: &[Op], send: usize, targets: &[bool]) -> bool {
    let [arg, description, call, ..] = &ops[send..] else {
        return false;
    };
    matches!(
        arg.code,
        Opcode::SendVal | Opcode::SendVar | Opcode::SendVarEx
    ) && arg.op2.is_unused()
        && matches!(arg.op1, Operand::Cv(_) | Operand::Tmp(_))
        && description.code == Opcode::SendVal
        && matches!(description.op1, Operand::Const(_))
        && description.op2.is_unused()
        && call.code == Opcode::DoFcall
        && matches!(call.result, Operand::Tmp(_) | Operand::Unused)
        && !targets[send..=send + 2].contains(&true)
}

pub(super) enum Test {
    InstanceOf(u32, ClassId),
    Identity(u32),
}

impl Test {
    pub(super) fn analyze(vm: &Vm<'_>, oa: &OpArray, ip: usize, targets: &[bool]) -> Option<Self> {
        let ops = &oa.ops;
        if !matches!(
            ops[ip].code,
            Opcode::InitFcallByName | Opcode::InitNsFcallByName
        ) || ip + 4 >= ops.len()
            || targets[ip + 1]
            || !assertion_sends(ops, ip + 2, targets)
        {
            return None;
        }
        let test = &ops[ip + 1];
        if !matches!(test.result, Operand::Tmp(_)) || ops[ip + 2].op1 != test.result {
            return None;
        }
        assertion_target(vm, oa, ip)?;
        match (test.code, test.op1, test.op2) {
            (Opcode::InstanceOf, Operand::Cv(src), _) => {
                let target = oa.cached_class(ip + 1).map(|ce| ce.id).or_else(|| {
                    let Operand::Const(ci) = test.op2 else {
                        return None;
                    };
                    let Zval::Str(name) = oa.literals.get(ci as usize)? else {
                        return None;
                    };
                    let name = name.strip_prefix(b"\\").unwrap_or(name);
                    vm.classes
                        .get(name.to_ascii_lowercase().as_slice())
                        .map(|ce| ce.id)
                })?;
                Some(Self::InstanceOf(src, target))
            }
            (Opcode::IsIdentical | Opcode::IsNotIdentical, Operand::Cv(src), Operand::Const(i))
            | (Opcode::IsIdentical | Opcode::IsNotIdentical, Operand::Const(i), Operand::Cv(src))
                if matches!(
                    oa.literals[i as usize],
                    Zval::Null | Zval::Bool(_) | Zval::Long(_) | Zval::Str(_)
                ) =>
            {
                Some(Self::Identity(src))
            }
            _ => None,
        }
    }

    pub(super) fn emit(
        self,
        a: &mut Assembler,
        abi: &ZvalAbi,
        oa: &OpArray,
        ip: usize,
        slow: Label,
        tables: &mut PinnedTables,
    ) {
        let test = &oa.ops[ip + 1];
        let call = &oa.ops[ip + 4];
        let result = match call.result {
            Operand::Tmp(dst) if call.ext & crate::compile::stmt::RESULT_UNUSED == 0 => {
                emit_guard_scalar_slot(a, abi, MJ_SLOTS, dst, slow);
                Some(dst)
            }
            _ => None,
        };
        // Leave both destinations untouched until all guards pass. A false
        // test resumes at INIT, with normal exception and description handling.
        if let Operand::Tmp(tmp) = test.result
            && Some(tmp) != result
        {
            emit_guard_scalar_slot(a, abi, MJ_SLOTS, tmp, slow);
        }
        let ok = a.label();
        match self {
            Self::Identity(src) => {
                emit_guard_plain_value(a, abi, &oa.literals, Operand::Cv(src), slow);
                let (equal, different) = if test.code == Opcode::IsIdentical {
                    (ok, slow)
                } else {
                    (slow, ok)
                };
                emit_strict_identity(
                    a,
                    abi,
                    &oa.literals,
                    test.op1,
                    test.op2,
                    equal,
                    different,
                    slow,
                );
            }
            Self::InstanceOf(src, target) => {
                a.ldrb_slot(MJ_SCR0, MJ_SLOTS, src, MJ_SCR3);
                a.cmp_w_imm(MJ_SCR0, abi.tag_obj as u16);
                a.b_cond(Cond::Ne, slow);
                a.ldr_slot_payload(MJ_SCR1, MJ_SLOTS, src, MJ_SCR3);
                a.ldr(MJ_SCR2, MJ_SCR1, abi.zobj_rc_delta + abi.zobj_ce_off);
                a.ldr_w(MJ_SCR2, MJ_SCR2, abi.ce_rc_id_off);
                a.cmp_u32(MJ_SCR2, target, MJ_SCR3);
                a.b_cond(Cond::Eq, ok);
                emit_subtype_check(a, abi, MJ_SCR1, MJ_SCR2, target, tables);
                a.cbz(RET0, slow);
            }
        }
        a.bind(ok);
        if let Some(dst) = result {
            emit_store_bool_const(a, abi, MJ_SLOTS, dst, true);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jit::method_jit::collect_jump_targets;

    #[test]
    fn framed_identity_guards_resume_failed_assertions_at_init() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        vm.capture_output();
        assert_eq!(
            vm.run_direct(
                r#"
            function checked($value) {
                static $n = 0;
                ++$n;
                assert(null !== $value, 'null');
                assert($value === 'ok', 'unexpected');
                return $n;
            }
            for ($i = 0; $i < 150; ++$i) checked('ok');
            foreach ([null, 'no', 'ok'] as $arg) {
                try { echo checked($arg); }
                catch (AssertionError $e) { echo $e->getMessage(), ':'; }
            }
        "#
            ),
            0
        );
        assert_eq!(vm.take_output(), b"null:unexpected:153");
        let oa = vm.functions[b"checked".as_slice()].op_array().unwrap();
        let targets = collect_jump_targets(oa);
        let count = (0..oa.ops.len())
            .filter(|&ip| {
                matches!(
                    Test::analyze(&vm, oa, ip, &targets),
                    Some(Test::Identity(_))
                )
            })
            .count();
        assert_eq!(count, 2);
    }
}
