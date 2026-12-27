//! Borrow a declared array property for an immediately following dimension
//! operation. The normal opcodes remain available at every resume point.

use super::{
    ARG0, ARG1, ARG2, ARG3, Assembler, CALL_TMP, Cond, Label, MJ_SCR0, MJ_SCR1, MJ_SCR3, MJ_SLOTS,
    MJ_THIS, MJ_THIS_PROPS, RET0, ZvalAbi, emit_guard_obj_slot_writable, emit_guard_scalar_slot,
    emit_operand_ptr, emit_store_bool_const, emit_store_undef, jit_fetch_dim_r, jit_isset_dim,
};
use crate::array::{ArrayHandle, numeric_key};
use crate::jit::abi::jit_guarded_dim;
use crate::opcode::{Op, OpArray, Opcode, Operand, path_base};
use crate::zval::Zval;

fn literal_name(oa: &OpArray, operand: Operand) -> Option<&crate::zval::ZStr> {
    let Operand::Const(i) = operand else {
        return None;
    };
    let Zval::Str(name) = oa.literals.get(i as usize)? else {
        return None;
    };
    Some(name)
}

/// An isset() followed by a short-circuit branch may test the same
/// property and key that the next expression reads. Only cross boolean
/// copies, never an operation that can change the array or the key.
fn guarded_fetch(oa: &OpArray, ip: usize) -> Option<usize> {
    let ops = &oa.ops;
    let name = literal_name(oa, ops[ip].op2)?;
    let test = &ops[ip + 1];
    if test.code != Opcode::IssetIsEmptyDimObj || test.ext & 1 != 0 {
        return None;
    }
    let mut condition = test.result;
    let mut at = ip + 2;
    while let Some(copy) = ops.get(at)
        && matches!(copy.code, Opcode::QmAssign | Opcode::Bool)
        && copy.op1 == condition
        && matches!(copy.result, Operand::Tmp(_))
    {
        condition = copy.result;
        at += 1;
    }
    let [branch, prop, fetch, _, ..] = ops.get(at..)? else {
        return None;
    };
    if branch.op1 != condition
        || branch.jmp as usize <= at + 2
        || !matches!(
            (branch.code, branch.result),
            (Opcode::JmpZ, Operand::Unused) | (Opcode::JmpZEx, Operand::Tmp(_))
        )
        || prop.code != Opcode::FetchObjR
        || !prop.op1.is_unused()
        || !matches!(prop.result, Operand::Tmp(_))
        || literal_name(oa, prop.op2)? != name
        || fetch.code != Opcode::FetchDimR
        || fetch.op1 != prop.result
        || fetch.op2 != test.op2
        || !matches!(fetch.result, Operand::Tmp(_))
        || branch.result == fetch.result
    {
        return None;
    }
    Some(at + 2)
}

/// Recognize `$v = $this->a[$k]; unset($this->a[$k]); $this->a[$k] = $v;`.
/// Require a declared writable property and distinct local variables. In
/// particular, assigning to the key itself would change the unset operand.
fn reinsert(oa: &OpArray, ip: usize, scope: crate::class::ClassId) -> Option<u32> {
    let [
        read,
        dim,
        save,
        begin1,
        prop1,
        unset,
        begin2,
        prop2,
        assign,
        data,
        ..,
    ] = &oa.ops[ip..]
    else {
        return None;
    };
    let (Operand::Cv(key), Operand::Cv(value)) = (dim.op2, save.op1) else {
        return None;
    };
    let name = literal_name(oa, read.op2)?;
    let same_path = |begin: &Op, prop: &Op| {
        begin.code == Opcode::PathBegin
            && begin.ext == path_base::THIS
            && begin.op1.is_unused()
            && prop.code == Opcode::PathObj
            && prop.op1 == Operand::Path
            && literal_name(oa, prop.op2) == Some(name)
    };
    if read.code != Opcode::FetchObjR
        || dim.code != Opcode::FetchDimR
        || key == value
        || save.code != Opcode::Assign
        || save.op2 != dim.result
        || !save.result.is_unused()
        || !same_path(begin1, prop1)
        || !same_path(begin2, prop2)
        || unset.code != Opcode::UnsetDim
        || unset.op1 != Operand::Path
        || unset.op2 != dim.op2
        || !unset.result.is_unused()
        || assign.code != Opcode::AssignDim
        || assign.op1 != Operand::Path
        || assign.op2 != dim.op2
        || assign.ext != 0
        || !assign.result.is_unused()
        || data.code != Opcode::OpData
        || data.op1 != save.op1
    {
        return None;
    }
    crate::class::query_class_by_id(scope, |ce| {
        let info = ce.props.get(name)?;
        (info.ce == ce.id
            && !info.has_hooks()
            && !info.is_readonly()
            && !info.is_static()
            && !info.is_virtual())
        .then_some(value)
    })?
}

/// The emitter passes a writable property slot and two distinct locals.
/// Nothing that can invoke PHP is released or acquired during the move.
extern "C" fn read_reinsert(container: &mut Zval, key: &Zval, dst: &mut Zval) -> usize {
    let (Zval::Arr(owner), Zval::Str(key)) = (container, key) else {
        return 0;
    };
    if numeric_key(key).is_some() || !crate::vm::execute::slot_is_safe_overwrite(dst) {
        return 0;
    }
    let Some(value) = ArrayHandle::get_mut(owner).and_then(|a| a.try_reinsert_zstr(key)) else {
        return 0;
    };
    *dst = value;
    1
}

pub(super) fn emit(
    a: &mut Assembler,
    abi: &ZvalAbi,
    oa: &OpArray,
    scope: Option<crate::class::ClassId>,
    ip: usize,
    slot: usize,
    labels: &[Label],
) {
    let [read, dim, ..] = &oa.ops[ip..] else {
        return;
    };
    let (Operand::Tmp(tmp), Operand::Tmp(dst)) = (read.result, dim.result) else {
        return;
    };
    if dim.op1 != read.result
        || !matches!(dim.op2, Operand::Cv(_) | Operand::Const(_))
        || ip + 2 >= labels.len()
    {
        return;
    }
    let helper = match dim.code {
        Opcode::FetchDimR | Opcode::FetchDimIs => jit_fetch_dim_r as *const (),
        Opcode::IssetIsEmptyDimObj if dim.ext & 1 == 0 => jit_isset_dim::<false> as *const (),
        Opcode::IssetIsEmptyDimObj => jit_isset_dim::<true> as *const (),
        _ => return,
    };
    let fallback = a.label();
    // The caller has checked the receiver, property table and first TMP.
    // Undefined properties and references still need the normal fetch.
    a.ldrb_slot(MJ_SCR0, MJ_THIS_PROPS, slot as u32, MJ_SCR3);
    a.cmp_w_imm(MJ_SCR0, abi.tag_arr as u16);
    a.b_cond(Cond::Ne, fallback);
    if tmp != dst {
        emit_guard_scalar_slot(a, abi, MJ_SLOTS, dst, fallback);
    }
    if let Some(fetch) = guarded_fetch(oa, ip) {
        // The first two slots were guarded above. A short-circuit
        // expression can reuse a boolean TMP from an earlier condition.
        let mut checked = vec![tmp, dst];
        for op in &oa.ops[ip + 2..=fetch] {
            if let Operand::Tmp(t) = op.result
                && !checked.contains(&t)
            {
                checked.push(t);
                emit_guard_scalar_slot(a, abi, MJ_SLOTS, t, fallback);
            }
        }
        a.slot_addr(ARG0, MJ_THIS_PROPS, slot as u32);
        emit_operand_ptr(a, dim.op2, ARG1);
        emit_operand_ptr(a, oa.ops[fetch].result, ARG2);
        a.call_abs(CALL_TMP, jit_guarded_dim::<true> as *const () as usize);
        a.cbz(RET0, fallback);
        let missing = a.label();
        a.cmp_imm(RET0, 1);
        a.b_cond(Cond::Ne, missing);
        let branch_result = oa.ops[fetch - 2].result;
        for t in checked {
            if Operand::Tmp(t) != branch_result && Operand::Tmp(t) != oa.ops[fetch].result {
                emit_store_undef(a, abi, MJ_SLOTS, t);
            }
        }
        if let Operand::Tmp(t) = branch_result {
            emit_store_bool_const(a, abi, MJ_SLOTS, t, true);
        }
        a.b(labels[fetch + 1]);
        a.bind(missing);
        if tmp != dst {
            emit_store_undef(a, abi, MJ_SLOTS, tmp);
        }
        emit_store_bool_const(a, abi, MJ_SLOTS, dst, false);
        a.b(labels[ip + 2]);
    } else if let Some(scope) = scope
        && let Some(local) = reinsert(oa, ip, scope)
        && let Some(&done) = labels.get(ip + 10)
    {
        // A subclass can change the write visibility or install a setter.
        a.ldr(MJ_SCR0, MJ_THIS, abi.zobj_ce_off);
        a.ldr_w(MJ_SCR0, MJ_SCR0, abi.ce_rc_id_off);
        a.mov_imm64(MJ_SCR1, scope as u64);
        a.cmp_w(MJ_SCR0, MJ_SCR1);
        a.b_cond(Cond::Ne, fallback);
        emit_guard_obj_slot_writable(a, abi, MJ_THIS, slot, fallback);
        a.slot_addr(ARG0, MJ_THIS_PROPS, slot as u32);
        emit_operand_ptr(a, dim.op2, ARG1);
        a.slot_addr(ARG2, MJ_SLOTS, local);
        a.call_abs(CALL_TMP, read_reinsert as *const () as usize);
        a.cbz(RET0, fallback);
        emit_store_undef(a, abi, MJ_SLOTS, dst);
        if tmp != dst {
            emit_store_undef(a, abi, MJ_SLOTS, tmp);
        }
        a.b(done);
    } else {
        a.slot_addr(ARG0, MJ_THIS_PROPS, slot as u32);
        emit_operand_ptr(a, dim.op2, ARG1);
        a.slot_addr(ARG2, MJ_SLOTS, dst);
        if dim.code != Opcode::IssetIsEmptyDimObj {
            a.mov_imm64(ARG3, u64::from(dim.code == Opcode::FetchDimIs));
        }
        a.call_abs(CALL_TMP, helper as usize);
        a.cbz(RET0, fallback);
        if tmp != dst {
            emit_store_undef(a, abi, MJ_SLOTS, tmp);
        }
        a.b(labels[ip + 2]);
    }
    a.bind(fallback);
}
