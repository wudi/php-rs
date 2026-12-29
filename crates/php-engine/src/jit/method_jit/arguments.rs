//! Virtual arguments shared by user calls and builtins. Producers write
//! speculative temporaries that the enclosing call retires on a guard miss.

use super::{
    ARG0, ARG1, ARG2, ARG3, Assembler, BLOCKED_OBJ_FLAGS, CALL_TMP, ClassId, Cond, FastBuiltin,
    InMask, InitPropsPlan, InlinedLeafCall, Label, MJ_SCR0, MJ_SCR1, MJ_SCR2, MJ_SCR3, MJ_SCR4,
    MJ_SLOTS, MJ_THIS, MJ_THIS_PROPS, MJ_VM, OFF_ARG_PTRS, OFF_INT_ARG, Op, OpArray, Opcode,
    Operand, OutsideMask, PinnedTables, RET0, RET1, Reg, SP, Vm, Zval, ZvalAbi,
    emit_clone_defined_prop_to_slot, emit_drop_slot_already_guarded, emit_fast_builtin,
    emit_final_arithmetic, emit_guard_plain_value, emit_identity_cast, emit_inlined_leaf_call,
    emit_integer_argument, emit_leaf_guard, emit_load_const_cloned, emit_load_long_or_slow,
    emit_operand_ptr, emit_read_owned_value, emit_split_first, emit_store_bool_const,
    emit_truth_branch, is_inline_literal_copyable, plain_tag_mask, resolve_folded_class_const,
};
use crate::jit::abi::query;
use crate::jit::abi::{
    jit_cast_plain, jit_clone_plain_obj, jit_coalesce_dim, jit_concat_zvals, jit_init_array,
    jit_new_object,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum VirtualArg {
    Op(Operand),
    /// A final scalar argument can live in the outgoing packet. A distinct
    /// bytecode destination still needs an overwrite guard.
    Arithmetic {
        elided: Option<u32>,
        code: Opcode,
        lhs: Operand,
        rhs: Operand,
    },
    /// The original CV or a literal can supply a positional value without
    /// storing the expression result in its otherwise unused temporary.
    Defaulted {
        cv: u32,
        tmp: u32,
        literal: u32,
    },
    /// Borrowed pointer directly into `$this->props[prop_slot]` (from `PathBegin($this)+PathObj+SendVarEx(Path)`).
    ThisProp(usize),
    /// One offset projected only for a positional by-value builtin.
    LocalDim {
        cv: u32,
        key: Operand,
    },
    ThisDim {
        slot: usize,
        key: Operand,
    },
}

impl VirtualArg {
    pub(super) fn offset(self) -> Option<Operand> {
        match self {
            Self::ThisDim { key, .. } | Self::LocalDim { key, .. } => Some(key),
            _ => None,
        }
    }

    pub(super) fn uses_this(self) -> bool {
        matches!(self, Self::ThisProp(_) | Self::ThisDim { .. })
    }
}

pub(super) enum VirtualInterOp {
    SplitFirst(crate::vm::calls_fast::split::SplitFirst),
    Projected(
        super::projection::Projection,
        Option<crate::vm::calls_fast::split::SplitFirst>,
    ),
    StringLength {
        src: u32,
        dst: u32,
    },
    ArrayArgument {
        values: Vec<Operand>,
        dst: u32,
    },
    ScalarCast {
        cv: u32,
        kind: u32,
        preserve_null: bool,
        dst_tmp: u32,
    },
    FetchThis {
        dst_tmp: u32,
    },
    FetchThisProp {
        dst_tmp: u32,
        prop_slot: usize,
    },
    FetchStaticProp {
        dst_tmp: u32,
        cell: usize,
    },
    FoldedConst {
        dst_tmp: u32,
        val: Zval,
    },
    IntBinOp {
        code: Opcode,
        op1: Operand,
        op2: Operand,
        dst_tmp: u32,
    },
    BoolNot {
        op1: Operand,
        dst_tmp: u32,
    },
    /// `JmpZ(cond, L1) + QmAssign(dst, true_val) + Jmp(L2) + L1: QmAssign(dst, false_val)`
    TernarySelect {
        cond: Operand,
        true_val: Operand,
        false_val: Operand,
        dst_tmp: u32,
    },
    /// `FetchObjR($this, prop) -> t1; Clone(t1) -> dst_tmp` (e.g., `clone $this->cursor`)
    CloneThisProp {
        prop_slot: usize,
        dst_tmp: u32,
    },
    /// Dynamic string concatenation `op1 . op2 -> dst_tmp` (e.g., `$cache->get('sku.' . $id, ...)`).
    Concat {
        op1: Operand,
        op2: Operand,
        dst_tmp: u32,
    },
    /// 1-level nested `new Class(args...)` for classes with simple property-initializing constructors.
    InitProps {
        plan: InitPropsPlan,
        args: Vec<Operand>,
        dst_tmp: u32,
    },
    /// 1-level nested `FastBuiltin` call producing `dst_tmp` (e.g., `str_replace(..., substr(...))`).
    NestedBuiltin {
        builtin: FastBuiltin,
        args: Vec<VirtualArg>,
        dst_tmp: u32,
    },
    /// A guarded leaf can also supply a positional argument.
    Leaf(InlinedLeafCall, u32),
    /// Array element read `$arr[$k]` (`FetchDimR` / `FetchDimIs`) producing `dst_tmp`.
    FetchDimR {
        container: Operand,
        key: Operand,
        is_is: bool,
        dst_tmp: u32,
    },
    /// Empty or 1-element array literal `[]` / `[$v]` / `[$k => $v]` producing `dst_tmp`.
    InitArray {
        key: Option<Operand>,
        val: Option<Operand>,
        dst_tmp: u32,
    },
    /// Fused `$this->prop[$key] ?? $fallback` without intermediate `Tmp`s or array cloning.
    CoalesceThisPropDim {
        prop_slot: usize,
        key: Operand,
        fallback: Operand,
        dst_tmp: u32,
    },
    CoalesceThisProp {
        cv: u32,
        slot: usize,
        dst_tmp: u32,
    },
    /// General `Coalesce(val, L_merge) + QmAssign(fallback)` producing `dst_tmp`.
    Coalesce {
        val: Operand,
        fallback: Operand,
        dst_tmp: u32,
    },
}

/// A packed argument can contain computed values as well as lexical
/// constants. Delay allocation until every input is available, crossing
/// only foldable, non-observable reads. The ordinary SEND owns the array.
#[allow(
    clippy::too_many_arguments,
    reason = "Use the enclosing call's scope, control-flow bounds and speculative temporaries."
)]
pub(super) fn packed_argument(
    vm: &Vm<'_>,
    oa: &OpArray,
    scope: Option<ClassId>,
    start: usize,
    end: usize,
    targets: &[bool],
    produced: &mut Vec<u32>,
    inter: &mut Vec<VirtualInterOp>,
) -> Option<(usize, Vec<Operand>)> {
    let init = &oa.ops[start];
    let mut values = Vec::new();
    let mut folded = Vec::new();
    let mut i = start;
    loop {
        let op = &oa.ops[i];
        if op.result != init.result
            || op.ext != 0
            || !op.op2.is_unused()
            || !matches!(op.op1, Operand::Const(_) | Operand::Cv(_))
                && !matches!(op.op1, Operand::Tmp(t) if !values.contains(&op.op1)
                    && (produced.contains(&t) || folded.iter().any(|(slot, _)| *slot == t)))
        {
            return None;
        }
        values.push(op.op1);
        i += 1;
        if i >= end || targets[i] {
            return None;
        }
        let next = &oa.ops[i];
        if next.code == Opcode::SendVal
            && next.op1 == init.result
            && next.op2.is_unused()
            && values.len() >= 2
        {
            break;
        }
        if values.len() >= 8 {
            return None;
        }
        if next.code == Opcode::FetchClassConstant {
            let Operand::Tmp(t) = next.result else {
                return None;
            };
            if next.jmp == 0 && !next.op1.is_unused()
                || next.result == init.result
                || produced.contains(&t)
                || folded.iter().any(|(slot, _)| *slot == t)
                || i + 1 >= end
                || targets[i + 1]
                || oa.ops[i + 1].op1 != next.result
            {
                return None;
            }
            let value = resolve_folded_class_const(vm, oa, scope, next)?;
            if !is_inline_literal_copyable(&value) {
                return None;
            }
            folded.push((t, value));
            i += 1;
        }
        if oa.ops[i].code != Opcode::AddArrayElement {
            return None;
        }
    }
    for (dst_tmp, val) in folded {
        produced.push(dst_tmp);
        inter.push(VirtualInterOp::FoldedConst { dst_tmp, val });
    }
    Some((i, values))
}

pub(super) fn positional_cast(
    ops: &[Op],
    ip: usize,
    targets: &[bool],
    produced: &[u32],
) -> Option<(u32, u32)> {
    use crate::compile::expr::{CAST_DOUBLE, CAST_LONG, CAST_STRING};
    let cast = &ops[ip];
    let send = ops.get(ip + 1)?;
    let (Operand::Cv(cv), Operand::Tmp(dst)) = (cast.op1, cast.result) else {
        return None;
    };
    (matches!(cast.ext, CAST_STRING | CAST_LONG | CAST_DOUBLE)
        && !targets[ip + 1]
        && send.code == Opcode::SendVal
        && send.op1 == cast.result
        && send.op2.is_unused()
        && !produced.contains(&dst))
    .then_some((cv, dst))
}

pub(super) fn emit_fetch_this_to_slot(a: &mut Assembler, abi: &ZvalAbi, dst: u32) {
    a.mov_imm64(RET0, abi.tag_obj as u64);
    a.sub_imm(RET1, MJ_THIS, abi.zobj_rc_delta as u16);
    a.ldr(MJ_SCR3, RET1, 0);
    a.add_imm(MJ_SCR3, MJ_SCR3, 1);
    a.str(MJ_SCR3, RET1, 0);
    a.stp_slot(RET0, RET1, MJ_SLOTS, dst, MJ_SCR4);
}

pub(super) fn emit_varg_ptr(a: &mut Assembler, arg: VirtualArg, dst: Reg) {
    match arg {
        VirtualArg::Op(opnd) => emit_operand_ptr(a, opnd, dst),
        VirtualArg::Arithmetic { .. } => a.add_imm(dst, SP, OFF_INT_ARG as u16),
        VirtualArg::Defaulted { cv, literal, .. } => {
            let abi = ZvalAbi::get();
            let fallback = a.label();
            let done = a.label();
            a.ldrb_slot(dst, MJ_SLOTS, cv, MJ_SCR3);
            a.cmp_w_imm(dst, abi.tag_undef as u16);
            a.b_cond(Cond::Eq, fallback);
            a.cmp_w_imm(dst, abi.tag_null as u16);
            a.b_cond(Cond::Eq, fallback);
            a.slot_addr(dst, MJ_SLOTS, cv);
            a.b(done);
            a.bind(fallback);
            emit_operand_ptr(a, Operand::Const(literal), dst);
            a.bind(done);
        }
        VirtualArg::LocalDim { cv, .. } => a.slot_addr(dst, MJ_SLOTS, cv),
        VirtualArg::ThisProp(slot) | VirtualArg::ThisDim { slot, .. } => {
            a.slot_addr(dst, MJ_THIS_PROPS, slot as u32)
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn emit_virtual_inter_ops(
    a: &mut Assembler,
    abi: &ZvalAbi,
    vm: &Vm<'_>,
    literals: &[Zval],
    inter_ops: &[VirtualInterOp],
    lbl_abort: Label,
    pinned_consts: &mut Vec<Zval>,
    pinned_tables: &mut PinnedTables,
    lbl_stub_clone: Label,
    lbl_stub_drop: Label,
) {
    for inter in inter_ops {
        match inter {
            VirtualInterOp::SplitFirst(plan) => emit_split_first(a, plan, lbl_abort),
            VirtualInterOp::Projected(plan, first) => {
                let done = a.label();
                if let Some(first) = first {
                    let build = a.label();
                    emit_split_first(a, first, build);
                    a.b(done);
                    a.bind(build);
                }
                emit_fast_builtin(a, vm, literals, plan.producer, &plan.args, lbl_abort);
                a.load_scratch(MJ_SCR0, MJ_SCR1);
                a.stp_slot(MJ_SCR0, MJ_SCR1, MJ_SLOTS, plan.array, MJ_SCR3);
                a.mov(ARG0, MJ_VM);
                a.mov_imm64(ARG1, plan.consumer as u64);
                a.mov_imm64(ARG2, 1);
                a.slot_addr(ARG3, MJ_SLOTS, plan.array);
                a.slot_addr(super::ARG4, MJ_SLOTS, plan.result);
                emit_operand_ptr(a, plan.key, super::ARG5);
                a.call_abs(
                    CALL_TMP,
                    crate::jit::abi::jit_builtin_inputs::<true, true> as *const () as usize,
                );
                a.cbz(RET0, lbl_abort);
                a.bind(done);
            }
            VirtualInterOp::StringLength { src, dst } => {
                a.ldrb_slot(MJ_SCR0, MJ_SLOTS, *src, MJ_SCR3);
                a.cmp_w_imm(MJ_SCR0, abi.str_tag_limit as u16);
                a.b_cond(Cond::Hs, lbl_abort);
                a.ldr_slot_payload(MJ_SCR1, MJ_SLOTS, *src, MJ_SCR3);
                a.ldr_w(MJ_SCR2, MJ_SCR1, 16);
                a.mov_imm64(MJ_SCR0, abi.raw_long_tag_word);
                a.stp_slot(MJ_SCR0, MJ_SCR2, MJ_SLOTS, *dst, MJ_SCR3);
            }
            VirtualInterOp::ArrayArgument { values, dst } => {
                let mut moves = 0;
                for (i, &value) in values.iter().enumerate() {
                    if matches!(value, Operand::Tmp(_)) {
                        moves |= 1 << i;
                    }
                    emit_operand_ptr(a, value, MJ_SCR0);
                    a.str(MJ_SCR0, SP, OFF_ARG_PTRS + i as u32 * 8);
                }
                a.add_imm(ARG0, SP, OFF_ARG_PTRS as u16);
                a.mov_imm64(ARG1, values.len() as u64);
                a.slot_addr(ARG3, MJ_SLOTS, *dst);
                a.mov_imm64(ARG2, moves);
                a.call_abs(CALL_TMP, jit_init_array::<true> as *const () as usize);
                a.cbz(RET0, lbl_abort);
            }
            VirtualInterOp::ScalarCast {
                cv,
                kind,
                preserve_null,
                dst_tmp,
            } => {
                let done = a.label();
                if *preserve_null {
                    let convert = a.label();
                    a.ldrb_slot(MJ_SCR0, MJ_SLOTS, *cv, MJ_SCR3);
                    a.cmp_w_imm(MJ_SCR0, abi.tag_null as u16);
                    a.b_cond(Cond::Ne, convert);
                    a.ldp_slot(RET0, RET1, MJ_SLOTS, *cv, MJ_SCR3);
                    a.stp_slot(RET0, RET1, MJ_SLOTS, *dst_tmp, MJ_SCR3);
                    a.b(done);
                    a.bind(convert);
                }
                // Both abort and success release produced_tmps. The destination
                // was checked to contain no owner before the first conversion.
                emit_identity_cast(
                    a,
                    Operand::Cv(*cv),
                    *kind,
                    *dst_tmp,
                    Some(vm),
                    done,
                    lbl_stub_clone,
                );
                a.slot_addr(ARG0, MJ_SLOTS, *cv);
                a.mov_imm64(ARG1, *kind as u64);
                a.slot_addr(ARG2, MJ_SLOTS, *dst_tmp);
                a.call_abs(
                    CALL_TMP,
                    jit_cast_plain::<true, false> as *const () as usize,
                );
                a.cbz(RET0, lbl_abort);
                a.bind(done);
            }
            VirtualInterOp::Leaf(leaf, dst) => {
                emit_leaf_guard(a, vm, leaf.max_slots, lbl_abort, None);
                emit_inlined_leaf_call::<true>(
                    a,
                    abi,
                    leaf,
                    true,
                    lbl_abort,
                    lbl_stub_clone,
                    pinned_tables,
                );
                a.stp_slot(RET0, RET1, MJ_SLOTS, *dst, MJ_SCR3);
            }
            VirtualInterOp::FetchThis { dst_tmp } => {
                a.cbz(MJ_THIS, lbl_abort);
                emit_fetch_this_to_slot(a, abi, *dst_tmp);
            }
            VirtualInterOp::FetchThisProp { dst_tmp, prop_slot } => {
                a.cbz(MJ_THIS_PROPS, lbl_abort);
                a.ldr_w(MJ_SCR0, MJ_THIS, abi.zobj_flags_off);
                a.mov_imm64(MJ_SCR1, BLOCKED_OBJ_FLAGS as u64);
                a.tst_w(MJ_SCR0, MJ_SCR1);
                a.b_cond(Cond::Ne, lbl_abort);
                a.ldp_slot(RET0, RET1, MJ_THIS_PROPS, *prop_slot as u32, MJ_SCR3);
                emit_clone_defined_prop_to_slot(a, abi, *dst_tmp, lbl_abort, lbl_stub_clone, None);
            }
            VirtualInterOp::FetchStaticProp { dst_tmp, cell } => {
                super::prop_read::emit_static_read(a, *cell, *dst_tmp, lbl_abort);
            }
            VirtualInterOp::FoldedConst { dst_tmp, val } => {
                emit_load_const_cloned(a, abi, val, RET0, RET1, lbl_stub_clone);
                a.stp_slot(RET0, RET1, MJ_SLOTS, *dst_tmp, MJ_SCR3);
                if !matches!(
                    val,
                    Zval::Null | Zval::Bool(_) | Zval::Long(_) | Zval::Double(_)
                ) {
                    pinned_consts.push(val.clone());
                }
            }
            VirtualInterOp::IntBinOp {
                code,
                op1,
                op2,
                dst_tmp,
            } => match *code {
                Opcode::Add | Opcode::Sub | Opcode::Mul | Opcode::Mod => {
                    emit_integer_argument(a, abi, literals, *code, *op1, *op2, lbl_abort);
                    a.mov_imm64(MJ_SCR0, abi.raw_long_tag_word);
                    a.stp_slot(MJ_SCR0, MJ_SCR2, MJ_SLOTS, *dst_tmp, MJ_SCR3);
                }
                Opcode::IsIdentical | Opcode::IsNotIdentical => {
                    emit_load_long_or_slow(a, abi, literals, *op1, MJ_SCR0, MJ_SCR3, lbl_abort);
                    emit_load_long_or_slow(a, abi, literals, *op2, MJ_SCR1, MJ_SCR3, lbl_abort);
                    a.cmp(MJ_SCR0, MJ_SCR1);
                    let cond = if *code == Opcode::IsIdentical {
                        Cond::Eq
                    } else {
                        Cond::Ne
                    };
                    let lbl_t = a.label();
                    let lbl_d = a.label();
                    a.b_cond(cond, lbl_t);
                    emit_store_bool_const(a, abi, MJ_SLOTS, *dst_tmp, false);
                    a.b(lbl_d);
                    a.bind(lbl_t);
                    emit_store_bool_const(a, abi, MJ_SLOTS, *dst_tmp, true);
                    a.bind(lbl_d);
                }
                _ => unreachable!(),
            },
            VirtualInterOp::BoolNot { op1, dst_tmp } => {
                let lbl_t = a.label();
                let lbl_f = a.label();
                let lbl_d = a.label();
                // `op1` is never `Operand::Tmp(_)` so `lbl_stub_drop` is never invoked here.
                emit_truth_branch(a, abi, literals, *op1, lbl_t, lbl_f, lbl_abort, lbl_abort);
                a.bind(lbl_t);
                emit_store_bool_const(a, abi, MJ_SLOTS, *dst_tmp, false);
                a.b(lbl_d);
                a.bind(lbl_f);
                emit_store_bool_const(a, abi, MJ_SLOTS, *dst_tmp, true);
                a.bind(lbl_d);
            }
            VirtualInterOp::TernarySelect {
                cond,
                true_val,
                false_val,
                dst_tmp,
            } => {
                let lbl_t = a.label();
                let lbl_f = a.label();
                let lbl_d = a.label();
                emit_truth_branch(a, abi, literals, *cond, lbl_t, lbl_f, lbl_abort, lbl_abort);
                a.bind(lbl_t);
                emit_guard_plain_value(a, abi, literals, *true_val, lbl_abort);
                emit_read_owned_value(a, abi, literals, *true_val, RET0, RET1, lbl_stub_clone);
                a.stp_slot(RET0, RET1, MJ_SLOTS, *dst_tmp, MJ_SCR3);
                a.b(lbl_d);
                a.bind(lbl_f);
                emit_guard_plain_value(a, abi, literals, *false_val, lbl_abort);
                emit_read_owned_value(a, abi, literals, *false_val, RET0, RET1, lbl_stub_clone);
                a.stp_slot(RET0, RET1, MJ_SLOTS, *dst_tmp, MJ_SCR3);
                a.bind(lbl_d);
            }
            VirtualInterOp::CloneThisProp { prop_slot, dst_tmp } => {
                a.cbz(MJ_THIS_PROPS, lbl_abort);
                a.ldr_w(MJ_SCR0, MJ_THIS, abi.zobj_flags_off);
                a.mov_imm64(MJ_SCR1, BLOCKED_OBJ_FLAGS as u64);
                a.tst_w(MJ_SCR0, MJ_SCR1);
                a.b_cond(Cond::Ne, lbl_abort);
                a.slot_addr(ARG0, MJ_THIS_PROPS, *prop_slot as u32);
                a.slot_addr(ARG1, MJ_SLOTS, *dst_tmp);
                a.call_abs(CALL_TMP, jit_clone_plain_obj::<false> as *const () as usize);
                a.cbz(RET0, lbl_abort);
            }
            VirtualInterOp::Concat { op1, op2, dst_tmp } => {
                emit_guard_plain_value(a, abi, literals, *op1, lbl_abort);
                emit_guard_plain_value(a, abi, literals, *op2, lbl_abort);
                emit_operand_ptr(a, *op1, ARG0);
                emit_operand_ptr(a, *op2, ARG1);
                a.slot_addr(ARG2, MJ_SLOTS, *dst_tmp);
                a.call_abs(
                    CALL_TMP,
                    jit_concat_zvals::<false, false, false> as *const () as usize,
                );
                a.cbz(RET0, lbl_abort);
            }
            VirtualInterOp::InitProps {
                plan,
                args,
                dst_tmp,
            } => {
                for &arg in args {
                    emit_guard_plain_value(a, abi, literals, arg, lbl_abort);
                }
                for (i, &arg) in args.iter().enumerate() {
                    emit_operand_ptr(a, arg, MJ_SCR0);
                    a.str(MJ_SCR0, SP, OFF_ARG_PTRS + 8 * i as u32);
                }
                let plan_ptr = pinned_tables.pin(*plan) as usize;
                a.mov(ARG0, MJ_VM);
                a.mov_imm64(ARG1, plan_ptr as u64);
                a.add_imm(ARG2, SP, OFF_ARG_PTRS as u16);
                a.slot_addr(ARG3, MJ_SLOTS, *dst_tmp);
                a.call_abs(CALL_TMP, jit_new_object::<true> as *const () as usize);
                a.cmp_imm(RET0, 1);
                a.b_cond(Cond::Ne, lbl_abort);
            }
            VirtualInterOp::FetchDimR {
                container,
                key,
                is_is,
                dst_tmp,
            } => {
                emit_operand_ptr(a, *container, ARG0);
                emit_operand_ptr(a, *key, ARG1);
                a.slot_addr(ARG2, MJ_SLOTS, *dst_tmp);
                a.call_abs(CALL_TMP, query::read(*is_is, false) as usize);
                a.cbz(RET0, lbl_abort);
            }
            VirtualInterOp::InitArray { key, val, dst_tmp } => {
                // Preserve every produced temporary until the call commits.
                super::array_literal::emit_build(
                    a,
                    abi,
                    key.unwrap_or(Operand::Unused),
                    val.unwrap_or(Operand::Unused),
                    false,
                    Some(*dst_tmp),
                );
                a.cmp_imm(RET0, 1);
                a.b_cond(Cond::Ne, lbl_abort);
            }
            VirtualInterOp::CoalesceThisPropDim {
                prop_slot,
                key,
                fallback,
                dst_tmp,
            } => {
                a.cbz(MJ_THIS_PROPS, lbl_abort);
                a.ldr_w(MJ_SCR0, MJ_THIS, abi.zobj_flags_off);
                a.mov_imm64(MJ_SCR1, BLOCKED_OBJ_FLAGS as u64);
                a.tst_w(MJ_SCR0, MJ_SCR1);
                a.b_cond(Cond::Ne, lbl_abort);
                a.slot_addr(ARG0, MJ_THIS_PROPS, *prop_slot as u32);
                emit_operand_ptr(a, *key, ARG1);
                emit_operand_ptr(a, *fallback, ARG2);
                a.slot_addr(ARG3, MJ_SLOTS, *dst_tmp);
                a.call_abs(CALL_TMP, jit_coalesce_dim as *const () as usize);
                a.cbz(RET0, lbl_abort);
            }
            VirtualInterOp::CoalesceThisProp { cv, slot, dst_tmp } => {
                let fetch = a.label();
                let selected = a.label();
                a.ldp_slot(RET0, RET1, MJ_SLOTS, *cv, MJ_SCR3);
                a.uxtb(MJ_SCR3, RET0);
                a.cmp_w_imm(MJ_SCR3, abi.tag_undef as u16);
                a.b_cond(Cond::Eq, fetch);
                a.cmp_w_imm(MJ_SCR3, abi.tag_null as u16);
                a.b_cond(Cond::Ne, selected);
                a.bind(fetch);
                a.cbz(MJ_THIS_PROPS, lbl_abort);
                a.ldr_w(MJ_SCR0, MJ_THIS, abi.zobj_flags_off);
                a.mov_imm64(MJ_SCR1, BLOCKED_OBJ_FLAGS as u64);
                a.tst_w(MJ_SCR0, MJ_SCR1);
                a.b_cond(Cond::Ne, lbl_abort);
                a.ldp_slot(RET0, RET1, MJ_THIS_PROPS, *slot as u32, MJ_SCR3);
                a.uxtb(MJ_SCR3, RET0);
                a.bind(selected);
                // A later send can still abort. Dropping a speculative array
                // or object could publish a possible GC root before replay.
                let plain = (abi.scalar_tag_mask | 0xffff) & !(1 << abi.tag_undef);
                a.branch_tag(MJ_SCR3, plain, MJ_SCR1, OutsideMask(lbl_abort));
                let store = a.label();
                a.branch_tag(MJ_SCR3, abi.scalar_tag_mask, MJ_SCR1, InMask(store));
                a.bl(lbl_stub_clone);
                a.bind(store);
                a.stp_slot(RET0, RET1, MJ_SLOTS, *dst_tmp, MJ_SCR3);
            }
            VirtualInterOp::Coalesce {
                val,
                fallback,
                dst_tmp,
            } => {
                let lbl_use_fb = a.label();
                let lbl_done = a.label();
                match *val {
                    Operand::Const(ci) => {
                        let c = literals.get(ci as usize).unwrap_or(&Zval::Null);
                        if matches!(c, Zval::Null | Zval::Undef) {
                            a.b(lbl_use_fb);
                        } else {
                            emit_load_const_cloned(a, abi, c, RET0, RET1, lbl_stub_clone);
                            a.stp_slot(RET0, RET1, MJ_SLOTS, *dst_tmp, MJ_SCR3);
                            a.b(lbl_done);
                        }
                    }
                    Operand::Cv(s) | Operand::Tmp(s) => {
                        a.ldp_slot(RET0, RET1, MJ_SLOTS, s, MJ_SCR3);
                        a.uxtb(MJ_SCR0, RET0);
                        a.cmp_w_imm(MJ_SCR0, abi.tag_undef as u16);
                        a.b_cond(Cond::Eq, lbl_use_fb);
                        a.cmp_w_imm(MJ_SCR0, abi.tag_null as u16);
                        a.b_cond(Cond::Eq, lbl_use_fb);
                        a.branch_tag(
                            MJ_SCR0,
                            plain_tag_mask(abi),
                            MJ_SCR1,
                            OutsideMask(lbl_abort),
                        );
                        let lbl_store = a.label();
                        a.branch_tag(MJ_SCR0, abi.scalar_tag_mask, MJ_SCR1, InMask(lbl_store));
                        a.bl(lbl_stub_clone);
                        a.bind(lbl_store);
                        a.stp_slot(RET0, RET1, MJ_SLOTS, *dst_tmp, MJ_SCR3);
                        a.b(lbl_done);
                    }
                    _ => a.b(lbl_abort),
                }
                a.bind(lbl_use_fb);
                emit_guard_plain_value(a, abi, literals, *fallback, lbl_abort);
                emit_read_owned_value(a, abi, literals, *fallback, RET0, RET1, lbl_stub_clone);
                a.stp_slot(RET0, RET1, MJ_SLOTS, *dst_tmp, MJ_SCR3);
                a.bind(lbl_done);
            }
            VirtualInterOp::NestedBuiltin {
                builtin,
                args,
                dst_tmp,
            } => {
                let uses_prop = args.iter().any(|x| x.uses_this());
                if uses_prop {
                    a.cbz(MJ_THIS_PROPS, lbl_abort);
                    a.ldr_w(MJ_SCR0, MJ_THIS, abi.zobj_flags_off);
                    a.mov_imm64(MJ_SCR1, BLOCKED_OBJ_FLAGS as u64);
                    a.tst_w(MJ_SCR0, MJ_SCR1);
                    a.b_cond(Cond::Ne, lbl_abort);
                }
                let replace = args.contains(&VirtualArg::Op(Operand::Tmp(*dst_tmp)));
                if replace {
                    // Only a scalar or string may retire before the outer
                    // call commits. No destructor can observe speculation.
                    a.ldrb_slot(MJ_SCR0, MJ_SLOTS, *dst_tmp, MJ_SCR3);
                    a.branch_tag(
                        MJ_SCR0,
                        abi.scalar_tag_mask | 0xffff,
                        MJ_SCR1,
                        OutsideMask(lbl_abort),
                    );
                }
                emit_final_arithmetic(a, abi, literals, args, lbl_abort);
                emit_fast_builtin(a, vm, literals, *builtin, args, lbl_abort);
                if replace {
                    emit_drop_slot_already_guarded(a, abi, MJ_SLOTS, *dst_tmp, lbl_stub_drop);
                }
                a.load_scratch(MJ_SCR0, MJ_SCR1);
                a.stp_slot(MJ_SCR0, MJ_SCR1, MJ_SLOTS, *dst_tmp, MJ_SCR3);
            }
        }
    }
}
