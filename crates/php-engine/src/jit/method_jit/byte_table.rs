//! Compile immutable string arguments into request-local lookup tables.

use super::{
    ARG0, ARG1, ARG2, ARG3, Assembler, BuiltinDispatch, CALL_TMP, ClassId, FastBuiltin, FuncRef,
    Label, MJ_VM, OFF_SCRATCH_ZVAL, OpArray, Opcode, Operand, PinnedTables, RET0, SP, VirtualArg,
    VirtualBuiltinCall, VirtualInterOp, Vm, Zval, emit_varg_ptr, fetch_class, nested_builtin,
};
use crate::array::{ArrayHandle, Key};
use crate::jit::abi;
use crate::zval::ZStr;

#[derive(Clone, Copy)]
pub(super) enum ByteTable {
    Translate(*const [u8; 256]),
    Search(*const [u8; 256]),
    ReplaceMiss(*const [u8; 256]),
    Replace(*const Replacements),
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
            Self::Replace(t) => (t as u64, replace::<LEAF> as *const ()),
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

pub(super) struct Replacements {
    starts: [u8; 256],
    pairs: Box<[(ZStr, ZStr)]>,
}

extern "C" fn replace<const LEAF: bool>(
    input: &Zval,
    plan: &Replacements,
    out: &mut std::mem::MaybeUninit<Zval>,
    vm: &Vm<'_>,
) -> usize {
    let Zval::Str(text) = input else { return 0 };
    if abi::jit_replace_miss::<LEAF>(input, &plan.starts, out, vm) != 0 {
        return 1;
    }
    if !abi::leaf_context_available(vm) || !crate::mem::has_reference_headroom() {
        return 0;
    }
    // Each substitution sees the previous result, including text inserted
    // by an earlier pair. Only plain immutable strings reach this loop.
    let _guard = crate::mem::infallible();
    let mut subject = text.clone();
    for (search, replacement) in &plan.pairs {
        let Some(Zval::Str(next)) =
            crate::builtins::string::fast_str_replace(search, replacement, &subject)
        else {
            return 0;
        };
        if crate::mem::overflow_pending() {
            return 0;
        }
        if next.is_empty() {
            subject = ZStr::interned_empty();
            break;
        }
        subject = next;
    }
    out.write(Zval::Str(subject));
    1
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
    vm: &Vm<'_>,
    oa: &OpArray,
    scope: Option<ClassId>,
    func: &FuncRef,
    init: usize,
    targets: &[bool],
    tables: &mut PinnedTables,
) -> Option<VirtualBuiltinCall> {
    let builtin = func.fast_builtin()?;
    let ops = &oa.ops;
    let input_at = |ip: usize| {
        let send = ops.get(ip)?;
        (matches!(
            send.code,
            Opcode::SendVar | Opcode::SendVarEx | Opcode::SendVal
        ) && matches!(
            send.op1,
            Operand::Cv(_) | Operand::Const(_) | Operand::Tmp(_)
        ) && send.op2.is_unused())
        .then_some(send.op1)
    };
    // A nested call produces its input inside the span. Only replay a
    // resolved, by-value substring with plain reads if translation misses.
    let mut input_ip = init + 1;
    let mut produced_tmps = Vec::new();
    let mut inter_ops = Vec::new();
    if builtin == FastBuiltin::Strtr
        && matches!(
            ops.get(input_ip)?.code,
            Opcode::InitFcallByName | Opcode::InitNsFcallByName
        )
    {
        let (end, FastBuiltin::Substr, args) = nested_builtin(
            vm,
            oa,
            scope,
            None,
            targets,
            input_ip,
            (input_ip + 5).min(ops.len()),
        )?
        else {
            return None;
        };
        let Operand::Tmp(dst_tmp) = ops[end].result else {
            return None;
        };
        input_ip = end + 1;
        if ops[end].ext & crate::compile::stmt::RESULT_UNUSED != 0
            || input_at(input_ip)? != Operand::Tmp(dst_tmp)
            || !args
                .iter()
                .all(|arg| matches!(arg, VirtualArg::Op(Operand::Cv(_) | Operand::Const(_))))
        {
            return None;
        }
        produced_tmps.push(dst_tmp);
        inter_ops.push(VirtualInterOp::NestedBuiltin {
            builtin: FastBuiltin::Substr,
            args,
            dst_tmp,
        });
    }
    // str_replace takes its subject after both constant arguments.
    let mut ip = input_ip + usize::from(builtin != FastBuiltin::StrReplace);
    let mut next_literal = || {
        let op = ops.get(ip)?;
        let value = if op.code == Opcode::FetchClassConstant
            && op.jmp != 0
            && matches!(op.result, Operand::Tmp(_))
        {
            // Named cache slots belong to one literal class and constant.
            // Both cache lookups enforce the visibility scope recorded by
            // the VM. A dynamic class or late static binding must replay.
            let cache = &oa.class_constant_cache;
            let value = match op.op1 {
                Operand::Unused if op.ext & 0xff == fetch_class::SELF => {
                    cache.get_const_value(op.jmp, scope?, scope)?
                }
                Operand::Const(_) => cache.get_named_const_value(op.jmp, scope)?,
                _ => return None,
            };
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
    let mut replacements = None;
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
                Zval::Arr(values) if terms.len() == values.len() && terms.len() <= 32 => {
                    // Copy the bytes so a compiled plan adds no visible owners
                    // to a class constant or any of its element strings.
                    let _pause = crate::mem::pause();
                    let mut pairs = Vec::with_capacity(terms.len());
                    for (term, value) in terms.values().zip(values.values()) {
                        let (Zval::Str(needle), Zval::Str(replacement)) = (&*term, &*value) else {
                            return None;
                        };
                        pairs.push((ZStr::from_slice(needle), ZStr::from_slice(replacement)));
                    }
                    replacements = Some(pairs.into_boxed_slice());
                }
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
        input_at(input_ip)?
    };
    // Require DO_FCALL immediately after the last argument. In particular,
    // a fourth str_replace argument needs a write to the count variable.
    let call = ops.get(ip)?;
    if call.code != Opcode::DoFcall
        || !matches!(call.result, Operand::Tmp(_))
        || call.ext & crate::compile::stmt::RESULT_UNUSED != 0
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
        (FastBuiltin::StrReplace, _) => match replacements {
            Some(pairs) => ByteTable::Replace(tables.pin(Replacements {
                starts: table,
                pairs,
            })),
            None => ByteTable::ReplaceMiss(tables.pin(table)),
        },
        _ => unreachable!(),
    };
    Some(VirtualBuiltinCall {
        init_ip: init,
        do_ip: ip,
        dispatch: BuiltinDispatch::Fast(builtin),
        args: vec![VirtualArg::Op(input)],
        preg_matches_cv: None,
        byte_table: Some(plan),
        produced_tmps,
        inter_ops,
        nested_user_call: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jit::method_jit::{analyze_virtual_builtin_calls, collect_jump_targets};

    #[test]
    fn ordered_replacements_keep_cascades_and_empty_results_native() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        vm.capture_output();
        assert_eq!(
            vm.run_direct(
                r#"
            class Change {
                static function apply(string $text): string {
                    return str_replace(['a', 'bb', 'x', ''], ['bb', 'xx', '', 'z'], $text);
                }
            }
            for ($i = 0; $i < 160; ++$i) {
                $a = Change::apply('aba');
                $b = Change::apply('a');
                $c = Change::apply('untouched');
            }
            echo $a, ':', $b, ':', $c;
        "#
            ),
            0
        );
        assert_eq!(vm.take_output(), b"b::untouched");
        let jit = vm.classes[b"change".as_slice()].methods[b"apply".as_slice()]
            .op_array()
            .unwrap()
            .jit();
        let state = jit.frameless_state.borrow();
        let crate::jit::FramelessState::Compiled(f) = &*state else {
            panic!("missing entry")
        };
        assert_ne!(jit.frameless_entry.get(), 0);
        assert_eq!(f.meta.exit_score.get(), 0);
    }

    #[test]
    fn translation_plans_follow_constant_sends_and_replay_substrings() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        vm.capture_output();
        assert_eq!(vm.run_direct(r#"
            class Alphabet {
                const FROM = 'ABB';
                const TO = 'xyz';
                static function direct($s) { return strtr($s, self::FROM, self::TO); }
                static function nested($s) { return strtr(substr($s, 1), Alphabet::FROM, Alphabet::TO); }
                static function late($s) { return strtr($s, static::FROM, self::TO); }
            }
            class Other extends Alphabet { const FROM = 'BA'; }
            for ($i = 0; $i < 180; ++$i) {
                $a = Alphabet::direct('BA');
                $b = Alphabet::nested('-AB');
                $c = Alphabet::late('AB');
            }
            echo $a, $b, $c, Other::late('AB');
            try { Alphabet::nested([]); } catch (TypeError $e) { echo 'type'; }
        "#), 0);
        assert_eq!(vm.take_output(), b"zxxzxzyxtype");
        let ce = vm.find_class_noload(b"alphabet").unwrap();
        for name in ["direct", "nested", "late"] {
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
            let translation = calls
                .values()
                .find(|call| matches!(call.byte_table, Some(ByteTable::Translate(_))));
            assert_eq!(translation.is_some(), name != "late", "{name}");
            if name == "nested" {
                let call = translation.unwrap();
                let [
                    VirtualInterOp::NestedBuiltin {
                        builtin: FastBuiltin::Substr,
                        dst_tmp,
                        ..
                    },
                ] = call.inter_ops.as_slice()
                else {
                    panic!("substring must feed the table");
                };
                assert_eq!(call.produced_tmps, [*dst_tmp]);
                assert!(call.args == [VirtualArg::Op(Operand::Tmp(*dst_tmp))]);
            }
        }
    }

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
