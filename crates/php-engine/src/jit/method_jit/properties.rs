//! Resolve declared properties and guard access to their live backing slots.

use super::{
    ARG0, ARG1, Assembler, BLOCKED_OBJ_FLAGS, CALL_TMP, ClassId, Cond, FUSE_NEXT_BRANCH, InMask,
    Label, MJ_SCR0, MJ_SCR1, MJ_SCR2, MJ_SCR3, MJ_SCR4, MJ_SCR5, MJ_SLOTS, MJ_THIS, MJ_THIS_PROPS,
    OFF_CV_OBJ, OFF_CV_PROPS, OFF_SCRATCH_ZVAL, Op, OpArray, Opcode, Operand, OutsideMask,
    PinnedTables, RET0, RET1, Rc, Reg, SP, Vm, Zval, ZvalAbi, acc, emit_load_operand_tag,
    emit_retain_plain, emit_subtype_check, fetch_class, mask, oflags, plain_tag_mask,
    type_decl_fast_tag_mask, type_mask_to_tag_mask,
};
use crate::opcode::PropertyWrite;

/// Resolve a static property's `RefCell<Zval>` cell pointer at compile time for
/// `self::$prop` or `ClassName::$prop` when `ce.statics_ready` is already true.
pub(super) fn resolve_static_prop_cell(
    vm: &Vm<'_>,
    scope_id: Option<ClassId>,
    op: &Op,
    literals: &[Zval],
) -> Option<usize> {
    let Operand::Const(pi) = op.op2 else {
        return None;
    };
    let Zval::Str(pname) = literals.get(pi as usize)? else {
        return None;
    };
    let ce = if op.op1.is_unused() {
        let mode = op.ext & 0xFF;
        if mode == fetch_class::SELF {
            crate::class::class_by_id(scope_id?)
        } else {
            return None;
        }
    } else if let Operand::Const(ci) = op.op1
        && let Some(Zval::Str(cname)) = literals.get(ci as usize)
    {
        let b = cname.as_bytes();
        let trimmed = b.strip_prefix(b"\\").unwrap_or(b);
        vm.classes
            .get(trimmed.to_ascii_lowercase().as_slice())?
            .clone()
    } else {
        return None;
    };
    if !ce.statics_ready.get() {
        return None;
    }
    let info = ce.props.get(pname)?;
    if !info.is_static() || info.has_hooks() {
        return None;
    }
    let visible = if info.flags & acc::PUBLIC != 0 {
        true
    } else if info.flags & acc::PRIVATE != 0 {
        scope_id == Some(info.ce)
    } else {
        scope_id.is_some_and(|sid| sid == ce.id || sid == info.ce)
    };
    if !visible {
        return None;
    }
    let cell = ce.statics.get(info.slot as usize)?;
    Some(Rc::as_ptr(cell) as usize)
}

pub(super) fn resolve_static_prop_write(
    vm: &Vm<'_>,
    scope_id: Option<ClassId>,
    abi: &ZvalAbi,
    op: &Op,
    literals: &[Zval],
) -> Option<(usize, u32, Option<ClassId>)> {
    let Operand::Const(pi) = op.op2 else {
        return None;
    };
    let Zval::Str(pname) = literals.get(pi as usize)? else {
        return None;
    };
    let ce = if op.op1.is_unused() {
        let mode = op.ext & 0xFF;
        if mode == fetch_class::SELF {
            crate::class::class_by_id(scope_id?)
        } else {
            return None;
        }
    } else if let Operand::Const(ci) = op.op1
        && let Some(Zval::Str(cname)) = literals.get(ci as usize)
    {
        let b = cname.as_bytes();
        let trimmed = b.strip_prefix(b"\\").unwrap_or(b);
        vm.classes
            .get(trimmed.to_ascii_lowercase().as_slice())?
            .clone()
    } else {
        return None;
    };
    if !ce.statics_ready.get() {
        return None;
    }
    let info = ce.props.get(pname)?;
    if !info.is_static() || info.has_hooks() || info.is_readonly() {
        return None;
    }
    let visible = if info.flags & acc::PUBLIC != 0 {
        true
    } else if info.flags & acc::PRIVATE != 0 {
        scope_id == Some(info.ce)
    } else {
        scope_id.is_some_and(|sid| sid == ce.id || sid == info.ce)
    };
    if !visible {
        return None;
    }
    if info.flags & (acc::PRIVATE_SET | acc::PROTECTED_SET) != 0 && scope_id != Some(info.ce) {
        return None;
    }
    let cell = ce.statics.get(info.slot as usize)?;
    let cell_ptr = Rc::as_ptr(cell) as usize;
    if let Some(ty) = &info.ty {
        let tag_mask = type_decl_fast_tag_mask(abi, ty);
        let target_ce = if ty.classes.is_empty() {
            None
        } else if ty.classes.len() == 1 {
            match &ty.classes[0] {
                crate::types::TypeClass::Name(cname) => {
                    let b = cname.as_bytes();
                    if b.eq_ignore_ascii_case(b"self") || b.eq_ignore_ascii_case(b"static") {
                        Some(ce.id)
                    } else {
                        let trimmed = b.strip_prefix(b"\\").unwrap_or(b);
                        vm.classes
                            .get(trimmed.to_ascii_lowercase().as_slice())
                            .map(|c| c.id)
                    }
                }
                _ => None,
            }
        } else {
            None
        };
        if tag_mask != 0 || target_ce.is_some() {
            return Some((cell_ptr, tag_mask, target_ce));
        }
        None
    } else {
        let all_plain =
            abi.scalar_tag_mask | 0xFFFFu32 | (1u32 << abi.tag_arr) | (1u32 << abi.tag_obj);
        Some((cell_ptr, all_plain, None))
    }
}

/// Require a writable string slot declared by the exact calling class.
/// The helper also checks the live slot, including reference wrappers.
pub(super) fn concat_property_slot(
    scope: ClassId,
    operand: Operand,
    literals: &[Zval],
) -> Option<usize> {
    let Operand::Const(index) = operand else {
        return None;
    };
    let Zval::Str(name) = literals.get(index as usize)? else {
        return None;
    };
    crate::class::query_class_by_id(scope, |ce| {
        let prop = ce.props.get(name)?;
        (!ce.has_internal_property_handlers
            && prop.ce == scope
            && prop.flags & acc::DEPRECATED == 0
            && !prop.is_static()
            && !prop.is_readonly()
            && !prop.is_virtual()
            && !prop.has_hooks()
            && prop
                .ty
                .as_ref()
                .is_none_or(|ty| ty.mask & mask::STRING != 0))
        .then_some(prop.slot as usize)
    })?
}

/// Declared slots keep their offsets in plain subclasses. The method
/// prologue checks this invariant before setting MJ_THIS_PROPS.
pub(super) fn declared_this_prop_slot(
    scope: Option<ClassId>,
    operand: Operand,
    literals: &[Zval],
) -> Option<usize> {
    let Operand::Const(index) = operand else {
        return None;
    };
    let Zval::Str(name) = literals.get(index as usize)? else {
        return None;
    };
    crate::class::query_class_by_id(scope?, |ce| {
        let info = ce.props.get(name)?;
        (!info.is_static() && info.hooks[0].is_none() && !info.is_virtual())
            .then_some(info.slot as usize)
    })?
}

pub(super) fn resolve_this_prop_slot(
    oa: &OpArray,
    scope_id: Option<ClassId>,
    expected_this_ce: Option<ClassId>,
    cache_site: u32,
    prop_name_op: Operand,
    literals: &[Zval],
) -> Option<usize> {
    if let Some(slot) = declared_this_prop_slot(scope_id, prop_name_op, literals) {
        return Some(slot);
    }
    if cache_site != 0
        && let Some(ce_id) = expected_this_ce
        && scope_id.is_none_or(|sid| sid == ce_id)
    {
        return oa.property_cache.get(cache_site, ce_id, scope_id);
    }
    None
}

/// Resolve a `$this->prop` write target `(slot, rhs_tag_mask, optional_single_class_id)`
/// directly from `scope_ce.props` (invariant across ALL plain subclasses!) with
/// `property_cache` fallback.
#[allow(clippy::too_many_arguments)]
pub(super) fn resolve_this_prop_write(
    vm: &Vm<'_>,
    oa: &OpArray,
    abi: &ZvalAbi,
    scope_id: Option<ClassId>,
    expected_this_ce: Option<ClassId>,
    cache_site: u32,
    prop_name_op: Operand,
    literals: &[Zval],
    backing_write: bool,
) -> Option<(usize, u32, Option<ClassId>)> {
    if let Some(sid) = scope_id
        && let Operand::Const(ci) = prop_name_op
        && let Some(Zval::Str(name)) = literals.get(ci as usize)
        && let Some(info) = crate::class::query_class_by_id(sid, |ce| {
            let info = ce.props.get(name)?;
            if !info.is_static()
                && (!info.has_hooks() || (backing_write && info.ce == sid))
                && !info.is_virtual()
                && !info.is_readonly()
                && (info.flags & (acc::PRIVATE_SET | acc::PROTECTED_SET) == 0 || info.ce == sid)
            {
                Some((info.slot as usize, info.ty.clone()))
            } else {
                None
            }
        })
        .flatten()
    {
        let (slot, ty_opt) = info;
        if let Some(ty) = ty_opt {
            let tag_mask = type_decl_fast_tag_mask(abi, &ty);
            let target_ce = if ty.classes.is_empty() {
                None
            } else if ty.classes.len() == 1 {
                match &ty.classes[0] {
                    crate::types::TypeClass::Name(cname) => {
                        let b = cname.as_bytes();
                        if b.eq_ignore_ascii_case(b"self") || b.eq_ignore_ascii_case(b"static") {
                            Some(sid)
                        } else {
                            let trimmed = b.strip_prefix(b"\\").unwrap_or(b);
                            vm.classes
                                .get(trimmed.to_ascii_lowercase().as_slice())
                                .map(|c| c.id)
                        }
                    }
                    _ => None,
                }
            } else {
                None
            };
            if tag_mask != 0 || target_ce.is_some() {
                return Some((slot, tag_mask, target_ce));
            }
        } else {
            let all_plain =
                abi.scalar_tag_mask | 0xFFFFu32 | (1u32 << abi.tag_arr) | (1u32 << abi.tag_obj);
            return Some((slot, all_plain, None));
        }
    }
    if cache_site != 0
        && let Some(ce_id) = expected_this_ce
        && scope_id.is_none_or(|sid| sid == ce_id)
        && let Some((slot, accepted)) = oa.property_cache.get_write(cache_site, ce_id, scope_id)
        && let Some((tag_mask, target_ce)) = property_write_type_guard(abi, accepted, None)
    {
        return Some((slot, tag_mask, target_ce));
    }
    None
}

pub(super) fn property_write_type_guard(
    abi: &ZvalAbi,
    accepted: PropertyWrite,
    target_ce: Option<ClassId>,
) -> Option<(u32, Option<ClassId>)> {
    let target_ce = target_ce.or_else(|| accepted.classes.map(|c| c[0]));
    let tag_mask = type_mask_to_tag_mask(abi, accepted.mask);
    if tag_mask != 0 || target_ce.is_some() {
        Some((tag_mask, target_ce))
    } else {
        None
    }
}

pub(super) fn emit_guard_prop_write_type(
    a: &mut Assembler,
    abi: &ZvalAbi,
    literals: &[Zval],
    rhs_op: Operand,
    (tag_mask, target_ce): (u32, Option<ClassId>),
    slow: Label,
    pinned_tables: &mut PinnedTables,
) {
    let lbl_ok = a.label();
    emit_load_operand_tag(a, literals, rhs_op, MJ_SCR0, MJ_SCR3);
    a.cmp_w_imm(MJ_SCR0, abi.tag_undef as u16);
    a.b_cond(Cond::Eq, slow);
    a.cmp_w_imm(MJ_SCR0, abi.tag_ref as u16);
    a.b_cond(Cond::Eq, slow);
    if tag_mask != 0 {
        a.branch_tag(MJ_SCR0, tag_mask, MJ_SCR1, InMask(lbl_ok));
    }
    if let Some(ce_id) = target_ce
        && matches!(rhs_op, Operand::Cv(_) | Operand::Tmp(_))
    {
        let idx = match rhs_op {
            Operand::Cv(i) | Operand::Tmp(i) => i,
            _ => unreachable!(),
        };
        a.cmp_w_imm(MJ_SCR0, abi.tag_obj as u16);
        a.b_cond(Cond::Ne, slow);
        a.ldr_slot_payload(MJ_SCR1, MJ_SLOTS, idx, MJ_SCR3);
        a.ldr(MJ_SCR2, MJ_SCR1, abi.zobj_rc_delta + abi.zobj_ce_off);
        a.ldr_w(MJ_SCR2, MJ_SCR2, abi.ce_rc_id_off);
        a.cmp_u32(MJ_SCR2, ce_id, MJ_SCR3);
        a.b_cond(Cond::Eq, lbl_ok);
        emit_subtype_check(a, abi, MJ_SCR1, MJ_SCR2, ce_id, pinned_tables);
        a.cbnz(RET0, lbl_ok);
    }
    a.b(slow);
    a.bind(lbl_ok);
}

/// Forward two plain integer property reads to a branch. No slot has been
/// modified at a miss, so the ordinary fetches can still run in source order
/// (including hooks, references, type coercion and temporary destruction).
pub(super) fn emit_property_comparison(
    a: &mut Assembler,
    abi: &ZvalAbi,
    oa: &OpArray,
    scope: Option<ClassId>,
    ip: usize,
    labels: &[Label],
) {
    let [first, second, cmp, branch, ..] = &oa.ops[ip..] else {
        return;
    };
    if second.code != Opcode::FetchObjR
        || cmp.ext != FUSE_NEXT_BRANCH
        || !matches!(cmp.result, Operand::Tmp(_))
        || !matches!(branch.code, Opcode::JmpZ | Opcode::JmpNz)
        || branch.op1 != cmp.result
        || branch.jmp as usize <= ip + 3
        || branch.jmp as usize >= oa.ops.len()
        || first.result == second.result
    {
        return;
    }
    let cond = match cmp.code {
        Opcode::IsSmaller => Cond::Lt,
        Opcode::IsSmallerOrEqual => Cond::Le,
        Opcode::IsEqual => Cond::Eq,
        Opcode::IsNotEqual => Cond::Ne,
        _ => return,
    };
    let (left, right) = if (cmp.op1, cmp.op2) == (first.result, second.result) {
        (MJ_SCR5, MJ_SCR4)
    } else if (cmp.op2, cmp.op1) == (first.result, second.result) {
        (MJ_SCR4, MJ_SCR5)
    } else {
        return;
    };
    let resolve = |fetch: &Op| {
        let (Operand::Tmp(dst), Operand::Const(_)) = (fetch.result, fetch.op2) else {
            return None;
        };
        if fetch.ext == 0 {
            return None;
        }
        match fetch.op1 {
            Operand::Cv(cv) => {
                let (ce, slot) = oa.property_cache.recent_for_scope(fetch.ext, scope)?;
                Some((dst, Some((cv, ce)), slot))
            }
            // The prologue validates MJ_THIS_PROPS against the declaring scope.
            // A declared slot may never have populated a runtime cache entry.
            Operand::Unused => {
                let slot = declared_this_prop_slot(scope, fetch.op2, &oa.literals)?;
                Some((dst, None, slot))
            }
            _ => None,
        }
    };
    let (Some(x), Some(y)) = (resolve(first), resolve(second)) else {
        return;
    };
    let fallback = a.label();
    for ((dst, receiver, slot), payload) in [(x, MJ_SCR5), (y, MJ_SCR4)] {
        // The ordinary comparison consumes both temporaries, leaving them undefined.
        a.ldrb_slot(MJ_SCR0, MJ_SLOTS, dst, MJ_SCR3);
        a.cmp_w_imm(MJ_SCR0, abi.tag_undef as u16);
        a.b_cond(Cond::Ne, fallback);
        let base = if let Some((cv, ce)) = receiver {
            emit_resolve_cv_obj_props(a, abi, cv, ce, fallback);
            a.ldr(MJ_SCR2, SP, OFF_CV_PROPS);
            MJ_SCR2
        } else {
            a.cbz(MJ_THIS_PROPS, fallback);
            a.ldr_w(MJ_SCR0, MJ_THIS, abi.zobj_flags_off);
            a.mov_imm64(MJ_SCR1, BLOCKED_OBJ_FLAGS as u64);
            a.tst_w(MJ_SCR0, MJ_SCR1);
            a.b_cond(Cond::Ne, fallback);
            MJ_THIS_PROPS
        };
        a.ldp_slot(MJ_SCR3, payload, base, slot as u32, MJ_SCR1);
        a.uxtb(MJ_SCR3, MJ_SCR3);
        a.cmp_w_imm(MJ_SCR3, abi.tag_long as u16);
        a.b_cond(Cond::Ne, fallback);
    }
    a.cmp(left, right);
    let taken = if branch.code == Opcode::JmpZ {
        cond.invert()
    } else {
        cond
    };
    a.b_cond(taken, labels[branch.jmp as usize]);
    a.b(labels[ip + 4]);
    a.bind(fallback);
}

/// The resolver populates a line only after a declared, visible, unhooked
/// lookup. An exact class hit can reuse the offset, but the object, backing
/// store, borrow state and value must all be checked on every read.
pub(super) fn emit_cached_property_read(
    a: &mut Assembler,
    abi: &ZvalAbi,
    receiver: u32,
    temporary: bool,
    site: *const crate::jit::abi::PropertyReadSite,
    loaded: Label,
) {
    use crate::jit::abi::{PROPERTY_READ_LINES, PropertyReadSite};
    const { assert!(PROPERTY_READ_LINES.is_power_of_two() && size_of::<[usize; 2]>() == 16) };
    let miss = a.label();
    let heap = a.label();
    let bounds = a.label();
    a.ldrb_slot(MJ_SCR0, MJ_SLOTS, receiver, MJ_SCR3);
    a.cmp_w_imm(MJ_SCR0, abi.tag_obj as u16);
    a.b_cond(Cond::Ne, miss);
    a.ldr_slot_payload(MJ_SCR0, MJ_SLOTS, receiver, MJ_SCR3);
    if temporary {
        a.ldr(MJ_SCR1, MJ_SCR0, 0);
        a.cmp_imm(MJ_SCR1, 1);
        a.b_cond(Cond::Ls, miss);
    }
    a.add_imm(MJ_SCR0, MJ_SCR0, abi.zobj_rc_delta as u16);
    a.ldr(MJ_SCR1, MJ_SCR0, abi.zobj_ce_off);
    a.ldr_w(MJ_SCR1, MJ_SCR1, abi.ce_rc_id_off);
    a.and_mask(MJ_SCR2, MJ_SCR1, (PROPERTY_READ_LINES - 1) as u64, MJ_SCR3);
    let lines = site as usize + std::mem::offset_of!(PropertyReadSite, entries);
    a.mov_imm64(MJ_SCR5, lines as u64);
    a.add_lsl(MJ_SCR5, MJ_SCR5, MJ_SCR2, 4);
    a.ldp_slot(MJ_SCR2, MJ_SCR3, MJ_SCR5, 0, MJ_SCR4);
    a.cmp(MJ_SCR1, MJ_SCR2);
    a.b_cond(Cond::Ne, miss);
    a.ldr_w(MJ_SCR1, MJ_SCR0, abi.zobj_flags_off);
    a.mov_imm64(MJ_SCR2, BLOCKED_OBJ_FLAGS as u64);
    a.tst_w(MJ_SCR1, MJ_SCR2);
    a.b_cond(Cond::Ne, miss);
    a.ldr(MJ_SCR1, MJ_SCR0, abi.zobj_props_borrow_off);
    a.cbnz(MJ_SCR1, miss);
    a.ldrb(MJ_SCR1, MJ_SCR0, abi.zobj_props_tag_off);
    a.cmp_w_imm(MJ_SCR1, 5);
    a.b_cond(Cond::Eq, heap);
    a.add_imm(MJ_SCR5, MJ_SCR0, abi.zobj_props_inline_off as u16);
    a.b(bounds);
    a.bind(heap);
    a.ldr(MJ_SCR1, MJ_SCR0, abi.zobj_props_len_off);
    a.ldr(MJ_SCR5, MJ_SCR0, abi.zobj_props_ptr_off);
    a.bind(bounds);
    a.cmp(MJ_SCR3, MJ_SCR1);
    a.b_cond(Cond::Hs, miss);
    a.add_lsl(MJ_SCR5, MJ_SCR5, MJ_SCR3, 4);
    a.ldp_slot(RET0, RET1, MJ_SCR5, 0, MJ_SCR4);
    a.uxtb(MJ_SCR3, RET0);
    a.branch_tag(MJ_SCR3, plain_tag_mask(abi), MJ_SCR4, OutsideMask(miss));
    emit_retain_plain(a, abi, plain_tag_mask(abi));
    a.str(RET0, SP, OFF_SCRATCH_ZVAL);
    a.str(RET1, SP, OFF_SCRATCH_ZVAL + 8);
    a.b(loaded);
    a.bind(miss);
}

pub(super) fn emit_resolve_cv_obj_props(
    a: &mut Assembler,
    abi: &ZvalAbi,
    obj_cv: u32,
    cached_ce: ClassId,
    slow: Label,
) {
    a.ldrb_slot(MJ_SCR0, MJ_SLOTS, obj_cv, MJ_SCR3);
    a.cmp_w_imm(MJ_SCR0, abi.tag_obj as u16);
    a.b_cond(Cond::Ne, slow);
    a.ldr_slot_payload(MJ_SCR0, MJ_SLOTS, obj_cv, MJ_SCR3);
    a.add_imm(MJ_SCR0, MJ_SCR0, abi.zobj_rc_delta as u16);
    a.ldr(MJ_SCR1, MJ_SCR0, abi.zobj_ce_off);
    a.ldr_w(MJ_SCR1, MJ_SCR1, abi.ce_rc_id_off);
    a.cmp_u32(MJ_SCR1, cached_ce, MJ_SCR2);
    a.b_cond(Cond::Ne, slow);
    a.ldr_w(MJ_SCR1, MJ_SCR0, abi.zobj_flags_off);
    a.mov_imm64(MJ_SCR2, BLOCKED_OBJ_FLAGS as u64);
    a.tst_w(MJ_SCR1, MJ_SCR2);
    a.b_cond(Cond::Ne, slow);
    a.ldr(MJ_SCR1, MJ_SCR0, abi.zobj_props_borrow_off);
    a.cbnz(MJ_SCR1, slow);
    a.str(MJ_SCR0, SP, OFF_CV_OBJ);
    a.ldrb(MJ_SCR1, MJ_SCR0, abi.zobj_props_tag_off);
    let lbl_heap = a.label();
    let lbl_done = a.label();
    a.cmp_w_imm(MJ_SCR1, 5);
    a.b_cond(Cond::Eq, lbl_heap);
    a.cbz_w(MJ_SCR1, slow);
    a.add_imm(MJ_SCR2, MJ_SCR0, abi.zobj_props_inline_off as u16);
    a.b(lbl_done);
    a.bind(lbl_heap);
    a.ldr(MJ_SCR2, MJ_SCR0, abi.zobj_props_ptr_off);
    a.bind(lbl_done);
    a.str(MJ_SCR2, SP, OFF_CV_PROPS);
}

/// An inherited setter can write its backing slot only when the observed
/// subclass shares the declaration, including its type and hook table.
/// Keep the exact class comparison at runtime for later polymorphic calls.
pub(super) fn guard_backing_write(
    a: &mut Assembler,
    abi: &ZvalAbi,
    scope: ClassId,
    observed: Option<ClassId>,
    slot: usize,
    slow: Label,
) {
    a.ldr(MJ_SCR0, MJ_THIS, abi.zobj_ce_off);
    a.ldr_w(MJ_SCR0, MJ_SCR0, abi.ce_rc_id_off);
    if let Some(child) = observed.filter(|&id| id != scope)
        && inherits_backing_slot(scope, child, slot)
    {
        let ready = a.label();
        a.cmp_u32(MJ_SCR0, child, MJ_SCR1);
        a.b_cond(Cond::Eq, ready);
        a.cmp_u32(MJ_SCR0, scope, MJ_SCR1);
        a.b_cond(Cond::Ne, slow);
        a.bind(ready);
    } else {
        a.cmp_u32(MJ_SCR0, scope, MJ_SCR1);
        a.b_cond(Cond::Ne, slow);
    }
}

fn inherits_backing_slot(scope: ClassId, child: ClassId, slot: usize) -> bool {
    let parent = crate::class::class_by_id(scope);
    let receiver = crate::class::class_by_id(child);
    !receiver.has_internal_property_handlers
        && parent
            .slots
            .get(slot)
            .zip(receiver.slots.get(slot))
            .is_some_and(|(decl, actual)| {
                decl.ce == scope
                    && decl.hooks[1].is_some()
                    && crate::class::PropInfoRef::ptr_eq(decl, actual)
                    && receiver
                        .props
                        .get(&decl.name)
                        .is_some_and(|p| crate::class::PropInfoRef::ptr_eq(decl, p))
            })
}

pub(super) fn emit_guard_obj_slot_writable(
    a: &mut Assembler,
    abi: &ZvalAbi,
    obj_reg: Reg,
    prop_slot: usize,
    slow: Label,
) {
    a.ldr_w(MJ_SCR0, obj_reg, abi.zobj_flags_off);
    let flag_mask = if prop_slot < 8 {
        BLOCKED_OBJ_FLAGS
    } else {
        BLOCKED_OBJ_FLAGS | oflags::HAS_OVERFLOW_SLOT_FLAGS
    };
    a.mov_imm64(MJ_SCR1, flag_mask as u64);
    a.tst_w(MJ_SCR0, MJ_SCR1);
    a.b_cond(Cond::Ne, slow);
    if prop_slot < 8 {
        a.ldr_w(MJ_SCR0, obj_reg, abi.zobj_slot_flags_off);
        a.mov_imm64(MJ_SCR1, 0xFu64 << (prop_slot * 4));
        a.tst_w(MJ_SCR0, MJ_SCR1);
        a.b_cond(Cond::Ne, slow);
    }
}

pub(super) fn emit_clone_defined_prop_to_slot(
    a: &mut Assembler,
    abi: &ZvalAbi,
    dst: u32,
    slow: Label,
    lbl_stub_clone: Label,
    this_prop: Option<usize>,
) {
    a.uxtb(MJ_SCR3, RET0);
    a.cmp_w_imm(MJ_SCR3, abi.tag_undef as u16);
    a.b_cond(Cond::Eq, slow);
    a.cmp_w_imm(MJ_SCR3, abi.tag_ref as u16);
    let done = a.label();
    if let Some(slot) = this_prop {
        let plain = a.label();
        a.b_cond(Cond::Ne, plain);
        a.slot_addr(ARG0, MJ_THIS_PROPS, slot as u32);
        a.slot_addr(ARG1, MJ_SLOTS, dst);
        a.call_abs(
            CALL_TMP,
            crate::jit::abi::jit_read_array_reference as *const () as usize,
        );
        a.cbz(RET0, slow);
        a.b(done);
        a.bind(plain);
    } else {
        a.b_cond(Cond::Eq, slow);
    }
    let lbl_store = a.label();
    a.branch_tag(MJ_SCR3, abi.scalar_tag_mask, MJ_SCR4, InMask(lbl_store));
    a.bl(lbl_stub_clone);
    a.bind(lbl_store);
    a.stp_slot(RET0, RET1, MJ_SLOTS, dst, MJ_SCR3);
    a.bind(done);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_unchanged_inherited_setter_shares_the_backing_slot() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        vm.capture_output();
        assert_eq!(
            vm.run_direct(
                r#"
            class ParentBox {
                public int $value { set { $this->value = $value + 1; } }
            }
            class ChildBox extends ParentBox {}
            class ChangedBox extends ParentBox {
                public int $value { set { $this->value = $value + 2; } }
            }
            $c = new ChildBox;
            for ($i=0; $i<160; ++$i) $c->value = $i;
            $d = new ChangedBox;
            $d->value = 8;
            echo $c->value, ':', $d->value;
        "#
            ),
            0
        );
        assert_eq!(vm.take_output(), b"160:10");
        let parent = vm.classes[b"parentbox".as_slice()].id;
        let child = vm.classes[b"childbox".as_slice()].id;
        let changed = vm.classes[b"changedbox".as_slice()].id;
        assert!(inherits_backing_slot(parent, child, 0));
        assert!(!inherits_backing_slot(parent, changed, 0));
    }
}
