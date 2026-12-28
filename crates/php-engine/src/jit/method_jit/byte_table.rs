//! Compile immutable string arguments into request-local lookup tables.

use super::{
    ARG0, ARG1, ARG2, ARG3, Assembler, CALL_TMP, ClassId, FastBuiltin, FuncRef, Label, MJ_VM,
    OFF_SCRATCH_ZVAL, OpArray, Opcode, Operand, PinnedTables, RET0, SP, VirtualArg, Vm, Zval,
    emit_varg_ptr, fetch_class,
};
use crate::array::{ArrayHandle, Key};
use crate::jit::abi;

#[derive(Clone, Copy)]
pub(super) enum ByteTable {
    Translate(*const [u8; 256]),
    Search(*const [u8; 256]),
    ReplaceMiss(*const [u8; 256]),
    Map(*const TranslationMap),
}

pub(super) struct TranslationMap {
    starts: [u8; 256],
    rules: ArrayHandle,
}

impl ByteTable {
    pub(super) fn emit<const LEAF: bool>(self, a: &mut Assembler, input: VirtualArg, miss: Label) {
        let (table, helper) = match self {
            Self::Translate(t) => (t as u64, abi::jit_byte_table::<true, LEAF> as *const ()),
            Self::Search(t) => (t as u64, abi::jit_byte_table::<false, LEAF> as *const ()),
            Self::ReplaceMiss(t) => (t as u64, abi::jit_replace_miss::<LEAF> as *const ()),
            Self::Map(t) => (t as u64, translate_map::<LEAF> as *const ()),
        };
        emit_varg_ptr(a, input, ARG0);
        a.mov_imm64(ARG1, table);
        a.add_imm(ARG2, SP, OFF_SCRATCH_ZVAL as u16);
        a.mov(ARG3, MJ_VM);
        a.call_abs(CALL_TMP, helper as usize);
        a.cbz(RET0, miss);
    }
}

extern "C" fn translate_map<const LEAF: bool>(
    input: &Zval,
    map: &TranslationMap,
    out: &mut std::mem::MaybeUninit<Zval>,
    vm: &Vm<'_>,
) -> usize {
    let Zval::Str(s) = input else { return 0 };
    if (LEAF && !abi::leaf_context_available(vm))
        || vm.sandbox.is_some()
        || (vm.timer.armed() && vm.timer.expired())
    {
        return 0;
    }
    // Reuse the normal translator for actual hits, including replacements
    // of different widths. No speculative result escapes an overflow.
    let value = if s.is_empty() {
        Zval::Str(crate::zval::ZStr::interned_empty())
    } else if s.iter().any(|&b| map.starts[usize::from(b)] != 0) {
        let Some(value) = crate::builtins::string::fast_strtr_map(s, &map.rules) else {
            return 0;
        };
        value
    } else {
        Zval::Str(s.clone())
    };
    if crate::safepoint::test(crate::safepoint::OVERFLOW) {
        return 0;
    }
    out.write(value);
    1
}

/// A positional send consumes its TMP. Slot allocation can therefore reuse
/// it for the next constant and the final result. Read each constant at its
/// send site, before the ordinary virtual-call analysis requires distinct TMPs.
pub(super) fn constant_byte_table(
    oa: &OpArray,
    scope: Option<ClassId>,
    func: &FuncRef,
    builtin: FastBuiltin,
    init: usize,
    targets: &[bool],
    tables: &mut PinnedTables,
) -> Option<(usize, Operand, ByteTable)> {
    let ops = &oa.ops;
    let input_at = |ip: usize| {
        let send = ops.get(ip)?;
        (matches!(
            send.code,
            Opcode::SendVar | Opcode::SendVarEx | Opcode::SendVal
        ) && matches!(send.op1, Operand::Cv(_) | Operand::Const(_))
            && send.op2.is_unused())
        .then_some(send.op1)
    };
    // str_replace takes its subject after both constant arguments.
    let mut ip = if builtin == FastBuiltin::StrReplace {
        init + 1
    } else {
        init + 2
    };
    let mut temp = None;
    let mut next_literal = || {
        let op = ops.get(ip)?;
        let value = if op.code == Opcode::FetchClassConstant
            && op.jmp != 0
            && op.op1.is_unused()
            && op.ext & 0xff == fetch_class::SELF
            && matches!(op.result, Operand::Tmp(_))
            && temp.is_none_or(|previous| previous == op.result)
        {
            // Only a successful, scope-checked lookup is eligible. Unresolved,
            // deprecated and late-bound constants retain normal evaluation.
            let value = oa
                .class_constant_cache
                .get_const_value(op.jmp, scope?, scope)?;
            temp = Some(op.result);
            ip += 1;
            if ops.get(ip)?.op1 != op.result {
                return None;
            }
            value
        } else if let Operand::Const(index) = op.op1 {
            oa.literals.get(index as usize)?.clone()
        } else {
            return None;
        };
        let send = ops.get(ip)?;
        if send.code != Opcode::SendVal || !send.op2.is_unused() {
            return None;
        }
        ip += 1;
        Some(value)
    };
    let from = next_literal()?;
    let mut map = None;
    let table = match (builtin, from) {
        (FastBuiltin::Strtr, Zval::Arr(rules)) if rules.len() >= 2 => {
            // A constant byte map needs no per-call key collection or bucket
            // probes on a miss. Conversion, empty keys and integer keys stay
            // on the ordinary path, including their diagnostics.
            let mut starts = [0; 256];
            rules
                .try_for_each_entry(|key, value| {
                    let (Key::Str(key), Zval::Str(_)) = (key, value) else {
                        return Err(());
                    };
                    let [byte] = key.as_bytes() else {
                        return Err(());
                    };
                    starts[usize::from(*byte)] = 1;
                    Ok(())
                })
                .ok()?;
            map = Some(rules);
            starts
        }
        (FastBuiltin::StrReplace, Zval::Arr(terms)) => {
            // If no search string can start, later substitutions cannot
            // cascade. Conversions can run PHP, so require plain strings.
            let mut table = [0; 256];
            terms
                .try_for_each_entry(|_, term| {
                    let Zval::Str(term) = term else {
                        return Err(());
                    };
                    if let Some(&first) = term.first() {
                        table[first as usize] = 1;
                    }
                    Ok(())
                })
                .ok()?;
            match next_literal()? {
                Zval::Str(_) => {}
                Zval::Arr(values) => values
                    .try_for_each_entry(|_, value| {
                        matches!(value, Zval::Str(_)).then_some(()).ok_or(())
                    })
                    .ok()?,
                _ => return None,
            }
            table
        }
        (FastBuiltin::Strtr, Zval::Str(from)) => {
            let Zval::Str(to) = next_literal()? else {
                return None;
            };
            // A single pair uses the byte-search path, which also copies
            // on a match when source and replacement are identical.
            if from.len().min(to.len()) < 2 {
                return None;
            }
            crate::builtins::string::translation_table(&from, &to)
        }
        (FastBuiltin::Strpbrk, Zval::Str(from)) if !from.is_empty() => {
            let mut table = [0; 256];
            for &byte in from.as_bytes() {
                table[byte as usize] = 1;
            }
            table
        }
        _ => return None,
    };
    let input = if builtin == FastBuiltin::StrReplace {
        let subject = input_at(ip)?;
        ip += 1;
        subject
    } else {
        input_at(init + 1)?
    };
    // Require DO_FCALL immediately after the last argument. In particular,
    // a fourth str_replace argument needs a write to the count variable.
    let call = ops.get(ip)?;
    // The result guard also protects the elided temporary, if any.
    if call.code != Opcode::DoFcall
        || !matches!(call.result, Operand::Tmp(_))
        || call.ext & crate::compile::stmt::RESULT_UNUSED != 0
        || temp.is_some_and(|t| t != call.result)
        || targets[init + 1..=ip].contains(&true)
    {
        return None;
    }
    let argc = if map.is_some() || builtin == FastBuiltin::Strpbrk {
        2
    } else {
        3
    };
    if !func.accepts_positional_values(argc) {
        return None;
    }
    let plan = match (builtin, map) {
        (FastBuiltin::Strtr, Some(rules)) => ByteTable::Map(tables.pin(TranslationMap {
            starts: table,
            rules,
        })),
        (FastBuiltin::Strtr, None) => ByteTable::Translate(tables.pin(table)),
        (FastBuiltin::Strpbrk, _) => ByteTable::Search(tables.pin(table)),
        (FastBuiltin::StrReplace, _) => ByteTable::ReplaceMiss(tables.pin(table)),
        _ => unreachable!(),
    };
    Some((ip, input, plan))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jit::method_jit::{analyze_virtual_builtin_calls, collect_jump_targets};

    #[test]
    fn only_immutable_byte_maps_skip_rule_collection() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        vm.capture_output();
        assert_eq!(
            vm.run_direct(
                r#"
            class Rules {
                private const MAP = ['!' => '??', '?' => ''];
                static function apply($s) { return strtr($s, self::MAP); }
                static function wide($s) { return strtr($s, ['!!' => 'x', '?' => 'y']); }
                static function dynamic($s, $rules) { return strtr($s, $rules); }
            }
            for ($i = 0; $i < 180; ++$i) {
                Rules::apply('unchanged');
                Rules::wide('unchanged');
                Rules::dynamic('unchanged', ['!' => 'x', '?' => 'y']);
            }
            echo Rules::apply('a!?b');
        "#
            ),
            0
        );
        assert_eq!(vm.take_output(), b"a??b");
        let ce = vm.find_class_noload(b"rules").unwrap();
        for name in ["apply", "wide", "dynamic"] {
            let oa = ce.methods[name.as_bytes()].op_array().unwrap();
            let mut tables = PinnedTables::default();
            let calls = analyze_virtual_builtin_calls(
                &vm,
                oa,
                Some(ce.id),
                None,
                &Default::default(),
                &collect_jump_targets(oa),
                &mut tables,
                &mut Vec::new(),
            );
            assert_eq!(
                calls
                    .values()
                    .any(|call| matches!(call.byte_table, Some(ByteTable::Map(_)))),
                name == "apply",
                "{name}"
            );
        }
    }
}
