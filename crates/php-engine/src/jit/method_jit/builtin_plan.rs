//! Resolve builtin call spans and track the temporaries needed for replay.

use super::projection::Projection;
use super::{
    ARG0, ARG1, ARG2, ARG3, Assembler, CALL_TMP, FuncRef, Label, MJ_VM, OFF_SCRATCH_ZVAL, RET0, SP,
    emit_varg_ptr,
};
use super::{
    BuiltinDispatch, ClassId, FastBuiltin, HashMap, InlinedLeafCall, OpArray, Opcode, Operand,
    PinnedTables, VirtualArg, VirtualBuiltinCall, VirtualInterOp, Vm, Zval, builtins, fetch_class,
    is_inline_literal_copyable, is_readable_op, packed_argument, path_base, positional_cast,
    resolve_folded_class_const, resolve_folded_global_const, resolve_this_prop_slot,
};
use crate::array::{ArrayHandle, Key};
use crate::builtins::fast_spec::{FastBuiltinKind, FastBuiltinSpec, Shape};
use crate::jit::abi;
use crate::zval::ZStr;

/// Recognize a by-value argument path without constructing a writable
/// location. A missing offset, reference or non-array must replay INIT.
fn builtin_path_send(
    oa: &OpArray,
    scope: Option<ClassId>,
    expected: Option<ClassId>,
    targets: &[bool],
    start: usize,
    end: usize,
) -> Option<(VirtualArg, usize)> {
    let [base, prop, rest @ ..] = &oa.ops[start..end] else {
        return None;
    };
    if base.code != Opcode::PathBegin {
        return None;
    }
    let offset = |op: &super::Op| {
        op.code == Opcode::PathDim
            && op.op1 == Operand::Path
            && matches!(op.op2, Operand::Cv(_) | Operand::Const(_))
    };
    let (arg, send_ip) = match (base.ext, base.op1) {
        (path_base::VAR, Operand::Cv(cv)) if offset(prop) => {
            (VirtualArg::LocalDim { cv, key: prop.op2 }, start + 2)
        }
        (path_base::THIS, Operand::Unused)
            if prop.code == Opcode::PathObj && prop.op1 == Operand::Path && prop.jmp != 0 =>
        {
            let slot =
                resolve_this_prop_slot(oa, scope, expected, prop.jmp, prop.op2, &oa.literals)?;
            match rest {
                [dim, ..] if offset(dim) => (VirtualArg::ThisDim { slot, key: dim.op2 }, start + 3),
                _ => (VirtualArg::ThisProp(slot), start + 2),
            }
        }
        _ => return None,
    };
    let send = oa.ops.get(send_ip)?;
    (send_ip < end
        && !targets[start + 1..=send_ip].contains(&true)
        && send.code == Opcode::SendVarEx
        && send.op1 == Operand::Path
        && send.op2.is_unused())
    .then_some((arg, send_ip + 1))
}

/// A nested builtin must be replayable if the enclosing call misses.
pub(super) fn nested_builtin(
    vm: &Vm<'_>,
    oa: &OpArray,
    scope: Option<ClassId>,
    expected: Option<ClassId>,
    targets: &[bool],
    init: usize,
    end: usize,
) -> Option<(usize, FastBuiltin, Vec<VirtualArg>)> {
    let func = oa.cached_function(init)?;
    let spec = FastBuiltinSpec::resolve(vm, &func)?;
    let FastBuiltinKind::Fast(builtin) = spec.kind else {
        return None;
    };
    if !spec.has(FastBuiltinSpec::REPLAYABLE) {
        return None;
    }
    let mut args: Vec<VirtualArg> = Vec::new();
    let mut ip = init + 1;
    while ip < end && !targets[ip] {
        let op = &oa.ops[ip];
        match op.code {
            Opcode::DoFcall => {
                return (spec.accepts_inputs(args.len())
                    && func.accepts_positional_values(args.len())
                    && args.iter().filter(|a| a.offset().is_some()).count() <= 1)
                    .then_some((ip, builtin, args));
            }
            Opcode::PathBegin => {
                let (arg, next) = builtin_path_send(oa, scope, expected, targets, ip, end)?;
                args.push(arg);
                ip = next;
            }
            Opcode::SendVal | Opcode::SendVar | Opcode::SendVarEx
                if op.op2.is_unused() && matches!(op.op1, Operand::Cv(_) | Operand::Const(_)) =>
            {
                args.push(VirtualArg::Op(op.op1));
                ip += 1;
            }
            _ => return None,
        }
    }
    None
}

#[allow(
    clippy::too_many_arguments,
    reason = "All call analyses share the same jump targets, cached leaves and request-local tables."
)]
pub(super) fn analyze_virtual_builtin_calls(
    vm: &Vm<'_>,
    oa: &OpArray,
    scope_id: Option<ClassId>,
    expected_this_ce: Option<ClassId>,
    inlined_leaf_calls: &HashMap<usize, InlinedLeafCall>,
    jump_targets: &[bool],
    pinned_tables: &mut PinnedTables,
    cold_sites: &mut Vec<u32>,
) -> HashMap<usize, VirtualBuiltinCall> {
    let ops = &oa.ops;
    let literals = &oa.literals;
    let mut out = HashMap::new();
    let mut i = 0usize;

    while i < ops.len() {
        let op = &ops[i];
        if !matches!(op.code, Opcode::InitFcallByName | Opcode::InitNsFcallByName) {
            i += 1;
            continue;
        }
        let Some(func) = oa.cached_function(i) else {
            cold_sites.push(i as u32);
            i += 1;
            continue;
        };
        let Some(spec) = FastBuiltinSpec::resolve(vm, &func) else {
            i += 1;
            continue;
        };
        let dispatch = match spec.kind {
            FastBuiltinKind::Fast(builtin) => BuiltinDispatch::Fast(builtin),
            FastBuiltinKind::Direct => BuiltinDispatch::Direct(func.clone()),
        };

        if let BuiltinDispatch::Fast(builtin) = dispatch
            && let Some(call) = Projection::standalone(vm, oa, &func, builtin, jump_targets, i)
        {
            i = call.do_ip + 1;
            out.insert(call.init_ip, call);
            continue;
        }

        if spec.has(FastBuiltinSpec::BYTE_TABLE)
            && let Some(call) =
                constant_byte_table(vm, oa, scope_id, &func, i, jump_targets, pinned_tables)
        {
            i = call.do_ip + 1;
            out.insert(call.init_ip, call);
            continue;
        }

        let mut sends: Vec<(Opcode, VirtualArg)> = Vec::new();
        let mut produced_tmps: Vec<u32> = Vec::new();
        let mut inter_ops: Vec<VirtualInterOp> = Vec::new();
        let mut do_ip = None;
        let mut ok = true;
        let max_end = (i + 40).min(ops.len());
        let mut p = i + 1;

        while p < max_end {
            if jump_targets[p] {
                ok = false;
                break;
            }
            let cur = &ops[p];
            match cur.code {
                Opcode::DoFcall => {
                    do_ip = Some(p);
                    break;
                }
                // The coalesce joins at its own SEND. Select the original
                // CV or the literal directly, including for undefined locals.
                Opcode::Coalesce
                    if let (Operand::Cv(cv), Operand::Tmp(tmp)) = (cur.op1, cur.result)
                        && p + 2 < max_end
                        && cur.jmp as usize == p + 2
                        && !jump_targets[p + 1]
                        && ops[p + 1].code == Opcode::QmAssign
                        && ops[p + 1].result == cur.result
                        && let Operand::Const(literal) = ops[p + 1].op1
                        && ops[p + 2].code == Opcode::SendVal
                        && ops[p + 2].op1 == cur.result
                        && ops[p + 2].op2.is_unused() =>
                {
                    sends.push((Opcode::SendVal, VirtualArg::Defaulted { cv, tmp, literal }));
                    p += 3;
                    continue;
                }
                Opcode::Cast
                    if let Some((cv, dst_tmp)) =
                        positional_cast(ops, p, jump_targets, &produced_tmps) =>
                {
                    produced_tmps.push(dst_tmp);
                    inter_ops.push(VirtualInterOp::ScalarCast {
                        cv,
                        kind: cur.ext,
                        preserve_null: false,
                        dst_tmp,
                    });
                    sends.push((Opcode::SendVal, VirtualArg::Op(cur.result)));
                    p += 2;
                    continue;
                }
                Opcode::PathBegin
                    if let Some((arg, next)) = builtin_path_send(
                        oa,
                        scope_id,
                        expected_this_ce,
                        jump_targets,
                        p,
                        max_end,
                    ) =>
                {
                    sends.push((Opcode::SendVarEx, arg));
                    p = next;
                    continue;
                }
                Opcode::InitMethodCall
                    if let Some(leaf) = inlined_leaf_calls.get(&p)
                        && !leaf.needs_call_fallback()
                        && leaf.do_ip < max_end
                        && let Operand::Tmp(dst) = ops[leaf.do_ip].result
                        && ops[leaf.do_ip].ext & crate::compile::stmt::RESULT_UNUSED == 0
                        && !produced_tmps.contains(&dst) =>
                {
                    produced_tmps.push(dst);
                    inter_ops.push(VirtualInterOp::Leaf(leaf.clone(), dst));
                    p = leaf.do_ip + 1;
                    continue;
                }
                Opcode::InitFcallByName | Opcode::InitNsFcallByName
                    if matches!(dispatch, BuiltinDispatch::Fast(_))
                        && inter_ops.is_empty()
                        && let Some((plan, next)) = Projection::argument(
                            vm,
                            oa,
                            jump_targets,
                            p,
                            max_end,
                            &mut produced_tmps,
                        ) =>
                {
                    inter_ops.push(plan);
                    p = next;
                    continue;
                }
                // 1-level nested `FastBuiltin` call (e.g. `str_replace("\0", "\u{FFFD}", substr($this->html, ...))`)!
                Opcode::InitFcallByName | Opcode::InitNsFcallByName => {
                    if let Some((end, builtin, args)) =
                        nested_builtin(vm, oa, scope_id, expected_this_ce, jump_targets, p, max_end)
                        && let Operand::Tmp(dst) = ops[end].result
                        && !produced_tmps.contains(&dst)
                    {
                        produced_tmps.push(dst);
                        inter_ops.push(VirtualInterOp::NestedBuiltin {
                            builtin,
                            args,
                            dst_tmp: dst,
                        });
                        p = end + 1;
                        continue;
                    }
                    ok = false;
                    break;
                }
                Opcode::SendVal | Opcode::SendVar | Opcode::SendVarEx => {
                    if !cur.op2.is_unused() || !is_readable_op(cur.op1) {
                        ok = false;
                        break;
                    }
                    sends.push((cur.code, VirtualArg::Op(cur.op1)));
                }
                Opcode::FetchObjR | Opcode::FetchObjIs if cur.op1.is_unused() => {
                    if let Operand::Tmp(dst) = cur.result
                        && let Some(prop_slot) = resolve_this_prop_slot(
                            oa,
                            scope_id,
                            expected_this_ce,
                            cur.ext,
                            cur.op2,
                            literals,
                        )
                        && !produced_tmps.contains(&dst)
                    {
                        produced_tmps.push(dst);
                        inter_ops.push(VirtualInterOp::FetchThisProp {
                            dst_tmp: dst,
                            prop_slot,
                        });
                    } else {
                        ok = false;
                        break;
                    }
                }
                Opcode::FetchConstant => {
                    if let Operand::Tmp(dst) = cur.result
                        && let Some(val) = resolve_folded_global_const(vm, cur, literals)
                        && !produced_tmps.contains(&dst)
                    {
                        produced_tmps.push(dst);
                        inter_ops.push(VirtualInterOp::FoldedConst { dst_tmp: dst, val });
                    } else {
                        ok = false;
                        break;
                    }
                }
                Opcode::FetchClassConstant
                    if cur.jmp != 0 || (cur.ext & 0xff) == fetch_class::SELF =>
                {
                    if let Operand::Tmp(dst) = cur.result
                        && let Some(val) = resolve_folded_class_const(vm, oa, scope_id, cur)
                        && (is_inline_literal_copyable(&val) || matches!(val, Zval::Arr(_)))
                        && !produced_tmps.contains(&dst)
                    {
                        produced_tmps.push(dst);
                        inter_ops.push(VirtualInterOp::FoldedConst { dst_tmp: dst, val });
                    } else {
                        ok = false;
                        break;
                    }
                }
                Opcode::Concat => {
                    // Fold concatenations of literals and resolved string constants.
                    let resolve_const_str =
                        |op: Operand, inter_ops: &[VirtualInterOp]| -> Option<Vec<u8>> {
                            match op {
                                Operand::Const(ci) => match literals.get(ci as usize)? {
                                    Zval::Str(s) => Some(s.as_bytes().to_vec()),
                                    _ => None,
                                },
                                Operand::Tmp(t) => inter_ops.iter().rev().find_map(|io| match io {
                                    VirtualInterOp::FoldedConst {
                                        dst_tmp,
                                        val: Zval::Str(s),
                                    } if *dst_tmp == t => Some(s.as_bytes().to_vec()),
                                    _ => None,
                                }),
                                _ => None,
                            }
                        };
                    if let Operand::Tmp(dst) = cur.result
                        && !produced_tmps.contains(&dst)
                        && let Some(mut left) = resolve_const_str(cur.op1, &inter_ops)
                        && let Some(right) = resolve_const_str(cur.op2, &inter_ops)
                    {
                        left.extend_from_slice(&right);
                        let folded = Zval::Str(crate::zval::ZStr::new(left));
                        produced_tmps.push(dst);
                        inter_ops.push(VirtualInterOp::FoldedConst {
                            dst_tmp: dst,
                            val: folded,
                        });
                    } else if let Operand::Tmp(dst) = cur.result
                        && !produced_tmps.contains(&dst)
                        && is_readable_op(cur.op1)
                        && is_readable_op(cur.op2)
                    {
                        produced_tmps.push(dst);
                        inter_ops.push(VirtualInterOp::Concat {
                            op1: cur.op1,
                            op2: cur.op2,
                            dst_tmp: dst,
                        });
                    } else {
                        ok = false;
                        break;
                    }
                }
                Opcode::FetchDimR | Opcode::FetchDimIs => {
                    let op_ok = |o: Operand| {
                        matches!(o, Operand::Cv(_) | Operand::Const(_))
                            || matches!(o, Operand::Tmp(t) if produced_tmps.contains(&t))
                    };
                    if let Operand::Tmp(dst) = cur.result
                        && op_ok(cur.op1)
                        && op_ok(cur.op2)
                        && !produced_tmps.contains(&dst)
                    {
                        produced_tmps.push(dst);
                        inter_ops.push(VirtualInterOp::FetchDimR {
                            container: cur.op1,
                            key: cur.op2,
                            is_is: cur.code == Opcode::FetchDimIs,
                            dst_tmp: dst,
                        });
                    } else {
                        ok = false;
                        break;
                    }
                }
                Opcode::Strlen
                    if let (Operand::Cv(src), Operand::Tmp(dst)) = (cur.op1, cur.result)
                        && !produced_tmps.contains(&dst) =>
                {
                    produced_tmps.push(dst);
                    inter_ops.push(VirtualInterOp::StringLength { src, dst });
                }
                Opcode::InitArray
                    if cur.ext == 0
                        && cur.op2.is_unused()
                        && let Operand::Tmp(dst) = cur.result
                        && !produced_tmps.contains(&dst)
                        && let Some((end, values)) = packed_argument(
                            vm,
                            oa,
                            scope_id,
                            p,
                            max_end,
                            jump_targets,
                            &mut produced_tmps,
                            &mut inter_ops,
                        ) =>
                {
                    produced_tmps.push(dst);
                    inter_ops.push(VirtualInterOp::ArrayArgument { values, dst });
                    p = end;
                    continue;
                }
                Opcode::InitArray if cur.ext & 1 == 0 => {
                    let op_ok = |o: Operand| {
                        o.is_unused()
                            || matches!(o, Operand::Cv(_) | Operand::Const(_))
                            || matches!(o, Operand::Tmp(t) if produced_tmps.contains(&t))
                    };
                    if let Operand::Tmp(dst) = cur.result
                        && op_ok(cur.op1)
                        && op_ok(cur.op2)
                        && !produced_tmps.contains(&dst)
                    {
                        produced_tmps.push(dst);
                        inter_ops.push(VirtualInterOp::InitArray {
                            key: (!cur.op2.is_unused()).then_some(cur.op2),
                            val: (!cur.op1.is_unused()).then_some(cur.op1),
                            dst_tmp: dst,
                        });
                    } else {
                        ok = false;
                        break;
                    }
                }
                Opcode::Add | Opcode::Sub | Opcode::Mul | Opcode::Mod
                    if let Some(arg) = builtins::final_arithmetic(
                        ops,
                        p,
                        max_end,
                        jump_targets,
                        &sends,
                        &produced_tmps,
                    ) =>
                {
                    sends.push((Opcode::SendVal, arg));
                    p += 2;
                    continue;
                }
                Opcode::Add
                | Opcode::Sub
                | Opcode::Mul
                | Opcode::Mod
                | Opcode::IsIdentical
                | Opcode::IsNotIdentical => {
                    if let Operand::Tmp(dst) = cur.result
                        && is_readable_op(cur.op1)
                        && is_readable_op(cur.op2)
                        && !produced_tmps.contains(&dst)
                    {
                        produced_tmps.push(dst);
                        inter_ops.push(VirtualInterOp::IntBinOp {
                            code: cur.code,
                            op1: cur.op1,
                            op2: cur.op2,
                            dst_tmp: dst,
                        });
                    } else {
                        ok = false;
                        break;
                    }
                }
                _ => {
                    ok = false;
                    break;
                }
            }
            p += 1;
        }
        let Some(end) = do_ip else {
            i += 1;
            continue;
        };
        if !ok || !spec.accepts_inputs(sends.len()) {
            i += 1;
            continue;
        }
        // The projected value lives only through the builtin. Direct
        // handlers receive a scalar snapshot after the array borrow ends.
        // Keep all other arguments replayable, including on a failed lookup.
        let dimensions = sends
            .iter()
            .filter(|(_, arg)| arg.offset().is_some())
            .count();
        if dimensions != 0
            && (dimensions != 1
                || (matches!(dispatch, BuiltinDispatch::Direct(_))
                    && (!func.plain_builtin_arity(sends.len())
                        || sends.iter().any(|(_, arg)| {
                            !matches!(
                                arg,
                                VirtualArg::LocalDim { .. }
                                    | VirtualArg::Op(Operand::Cv(_) | Operand::Const(_))
                            )
                        })))
                || !inter_ops.is_empty()
                || !func.accepts_positional_values(sends.len()))
        {
            i += 1;
            continue;
        }
        // On a miss the enclosing call restarts at INIT. Only plain
        // positional reads may accompany the projected temporary.
        let projection = match inter_ops.first() {
            Some(VirtualInterOp::SplitFirst(plan)) => Some(plan.result),
            Some(VirtualInterOp::Projected(plan, _)) => Some(plan.result),
            _ => None,
        };
        if let Some(result) = projection
            && (inter_ops.len() != 1
                || sends.iter().any(|(_, arg)| {
                    !matches!(arg, VirtualArg::Op(Operand::Cv(_) | Operand::Const(_)))
                        && *arg != VirtualArg::Op(Operand::Tmp(result))
                })
                || !func.accepts_positional_values(sends.len()))
        {
            i += 1;
            continue;
        }
        // Default selection and scalar casts may cross only plain reads.
        // Leave calls, property reads and writable arguments to normal dispatch.
        let derived = sends
            .iter()
            .any(|(_, arg)| matches!(arg, VirtualArg::Defaulted { .. }))
            || inter_ops
                .iter()
                .any(|op| matches!(op, VirtualInterOp::ScalarCast { .. }));
        if derived
            && (inter_ops
                .iter()
                .any(|op| !matches!(op, VirtualInterOp::ScalarCast { .. }))
                || sends.iter().any(|(_, arg)| arg.uses_this()))
        {
            i += 1;
            continue;
        }

        // Reject duplicate Tmp arguments
        let mut valid_order = true;
        for (idx, &(_, arg)) in sends.iter().enumerate() {
            if let VirtualArg::Op(Operand::Tmp(_)) = arg
                && sends[idx + 1..].iter().any(|&(_, other)| other == arg)
            {
                valid_order = false;
                break;
            }
        }
        if !valid_order {
            i += 1;
            continue;
        }

        let preg_matches_cv = if !derived
            && spec.shape == Shape::Captures
            && let Some(&(Opcode::SendVarEx, VirtualArg::Op(Operand::Cv(mcv)))) = sends.get(2)
        {
            Some(mcv)
        } else {
            None
        };

        if preg_matches_cv.is_none() && !func.accepts_positional_values(sends.len()) {
            i += 1;
            continue;
        }
        if !matches!(ops[end].result, Operand::Tmp(_) | Operand::Unused) {
            i += 1;
            continue;
        }

        // A change of encoding updates the mbstring deprecation cache.
        // Use the actual handler for known non-deprecated codecs, with a
        // string guard below so no recursive array walk or coercion can run.
        let dispatch = if spec.shape == Shape::Encoding
            && inter_ops.is_empty()
            && let [
                (_, VirtualArg::Op(Operand::Cv(_))),
                (_, VirtualArg::Op(Operand::Const(k))),
            ] = sends.as_slice()
            && let Some(Zval::Str(codec)) = literals.get(*k as usize)
            && (codec.eq_ignore_ascii_case(b"UTF-8")
                || codec.eq_ignore_ascii_case(b"UTF8")
                || codec.eq_ignore_ascii_case(b"ASCII"))
        {
            BuiltinDispatch::Direct(func.clone())
        } else {
            dispatch
        };
        let args = sends.into_iter().map(|(_, a)| a).collect();
        out.insert(
            i,
            VirtualBuiltinCall {
                init_ip: i,
                do_ip: end,
                dispatch,
                args,
                preg_matches_cv,
                byte_table: None,
                produced_tmps,
                inter_ops,
                nested_user_call: None,
            },
        );
        i = end + 1;
    }
    out
}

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
            Self::Translate(t) => (
                t as u64,
                abi::jit_byte_table::<{ abi::TRANSLATE }, LEAF> as *const (),
            ),
            Self::Search(t) => (
                t as u64,
                abi::jit_byte_table::<{ abi::SEARCH }, LEAF> as *const (),
            ),
            Self::ReplaceMiss(t) => (
                t as u64,
                abi::jit_byte_table::<{ abi::REPLACE_MISS }, LEAF> as *const (),
            ),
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
    if unsafe {
        abi::jit_byte_table::<{ abi::REPLACE_MISS }, LEAF>(
            input,
            &plan.starts,
            out.as_mut_ptr(),
            vm,
        )
    } != 0
    {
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
