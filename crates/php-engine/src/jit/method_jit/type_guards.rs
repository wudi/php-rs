//! Lower type declarations, subtype tests and tag masks on both native backends.

use super::{
    ARG0, ARG1, ARG2, Assembler, CALL_TMP, ClassEntry, ClassId, Cond, EmitMode, Label, MJ_SCR0,
    MJ_SCR1, MJ_SCR2, MJ_SCR3, MJ_SCR4, MJ_SCR5, MJ_SLOTS, MJ_THIS, MJ_VM, Operand, PinnedTables,
    RET0, Reg, TypeDecl, Vm, Zval, ZvalAbi, load_fi_or_depth, mask,
};

use crate::jit::abi::{jit_frame_info, jit_is_callable_obj};

pub(super) fn type_decl_fast_tag_mask(abi: &ZvalAbi, ty: &TypeDecl) -> u32 {
    let mut bits = ty.mask;
    if bits & mask::ITERABLE != 0 {
        bits |= mask::ARRAY;
    }
    type_mask_to_tag_mask(abi, bits)
}

pub(super) fn resolve_single_type_class_id(
    vm: &Vm<'_>,
    scope_id: Option<ClassId>,
    ty: &TypeDecl,
) -> Option<ClassId> {
    if ty.classes.is_empty() && ty.mask & mask::ITERABLE != 0 {
        return vm.classes.get(b"traversable".as_slice()).map(|c| c.id);
    }
    if ty.classes.len() != 1 {
        return None;
    }
    match &ty.classes[0] {
        crate::types::TypeClass::Name(cname) => {
            let b = cname.as_bytes();
            if b.eq_ignore_ascii_case(b"self") {
                scope_id
            } else if b.eq_ignore_ascii_case(b"static") {
                None
            } else {
                let trimmed = b.strip_prefix(b"\\").unwrap_or(b);
                vm.classes
                    .get(trimmed.to_ascii_lowercase().as_slice())
                    .map(|c| c.id)
            }
        }
        _ => None,
    }
}

/// The exact-class comparison has already loaded the receiver's class ID.
/// Both ways must miss before we walk the ancestry and replace the older line.
pub(super) fn emit_subtype_check(
    a: &mut Assembler,
    abi: &ZvalAbi,
    payload: Reg,
    class: Reg,
    target: ClassId,
    pinned_tables: &mut PinnedTables,
) {
    use crate::jit::abi::{SubtypeCache, SubtypeLine, SubtypeSet};
    let Some(interface) = crate::class::query_class_by_id(target, ClassEntry::is_interface) else {
        a.add_imm(ARG0, payload, abi.zobj_rc_delta as u16);
        a.mov_imm64(ARG1, target as u64);
        a.mov_imm64(ARG2, 0);
        a.call_abs(
            CALL_TMP,
            crate::jit::abi::jit_subtype::<false> as *const () as usize,
        );
        return;
    };
    let cache = SubtypeCache::default();
    let mask = cache.len() - 1;
    debug_assert!(cache.len().is_power_of_two());
    const { assert!(size_of::<SubtypeLine>() == 16 && size_of::<SubtypeSet>() == 32) };
    let table = pinned_tables.pin(cache);
    let done = a.label();
    a.and_mask(MJ_SCR3, class, mask as u64, MJ_SCR5);
    a.mov_imm64(RET0, table as u64);
    a.add_lsl(MJ_SCR5, RET0, MJ_SCR3, 5);
    for way in 0..2 {
        a.ldp_slot(MJ_SCR3, RET0, MJ_SCR5, way, MJ_SCR0);
        a.cmp(MJ_SCR3, class);
        a.b_cond(Cond::Eq, done);
    }
    // RET1 can alias ARG2. Capture the payload before passing the cache line.
    a.add_imm(ARG0, payload, abi.zobj_rc_delta as u16);
    a.mov_imm64(ARG1, target as u64);
    a.mov(ARG2, MJ_SCR5);
    let check = if interface {
        crate::jit::abi::jit_subtype::<true> as *const ()
    } else {
        crate::jit::abi::jit_subtype::<false> as *const ()
    };
    a.call_abs(CALL_TMP, check as usize);
    a.bind(done);
}

/// MJ_SCR0 holds the tag of MJ_SLOTS[slot_idx]. Both the fast mask
/// and the object path reject Undef and Ref, including missing arguments.
pub(super) fn emit_guard_loaded_type(
    a: &mut Assembler,
    abi: &ZvalAbi,
    slot_idx: u32,
    ty: &TypeDecl,
    (cached_ce, decl_ce): (u32, Option<ClassId>),
    slow: Label,
    pinned_tables: &mut PinnedTables,
) {
    #[cfg(feature = "jit-profile")]
    let start = a.byte_offset();
    let tag_mask = type_decl_fast_tag_mask(abi, ty);
    let check_callable = ty.mask & mask::CALLABLE != 0;
    if cached_ce == 0 && decl_ce.is_none() && !check_callable {
        a.branch_tag(MJ_SCR0, tag_mask, MJ_SCR1, OutsideMask(slow));
    } else {
        let lbl_ok = a.label();
        if tag_mask != 0 {
            a.branch_tag(MJ_SCR0, tag_mask, MJ_SCR1, InMask(lbl_ok));
        }
        a.cmp_w_imm(MJ_SCR0, abi.tag_obj as u16);
        a.b_cond(Cond::Ne, slow);
        a.ldr_slot_payload(MJ_SCR1, MJ_SLOTS, slot_idx, MJ_SCR3);
        if cached_ce != 0 || decl_ce.is_some() {
            a.ldr(MJ_SCR2, MJ_SCR1, abi.zobj_rc_delta + abi.zobj_ce_off);
            a.ldr_w(MJ_SCR2, MJ_SCR2, abi.ce_rc_id_off);
            if cached_ce != 0 {
                a.cmp_u32(MJ_SCR2, cached_ce, MJ_SCR3);
                a.b_cond(Cond::Eq, lbl_ok);
            }
            if let Some(dce) = decl_ce {
                if cached_ce == 0 || dce != cached_ce {
                    a.cmp_u32(MJ_SCR2, dce, MJ_SCR3);
                    a.b_cond(Cond::Eq, lbl_ok);
                }
                emit_subtype_check(a, abi, MJ_SCR1, MJ_SCR2, dce, pinned_tables);
                a.cbnz(RET0, lbl_ok);
            }
        }
        if check_callable {
            a.ldr_slot_payload(ARG0, MJ_SLOTS, slot_idx, MJ_SCR3);
            a.add_imm(ARG0, ARG0, abi.zobj_rc_delta as u16);
            a.call_abs(CALL_TMP, jit_is_callable_obj as *const () as usize);
            a.cbnz(RET0, lbl_ok);
        }
        a.b(slow);
        a.bind(lbl_ok);
    }
    #[cfg(feature = "jit-profile")]
    a.span(start, "guard");
}

pub(super) fn emit_guard_static_return(
    a: &mut Assembler,
    abi: &ZvalAbi,
    mode: EmitMode,
    slot: u32,
    ty: &TypeDecl,
    slow: Label,
) {
    #[cfg(feature = "jit-profile")]
    let start = a.byte_offset();
    let ok = a.label();
    let plain = type_decl_fast_tag_mask(abi, ty);
    if plain != 0 || mode.is_frameless() {
        a.ldrb_slot(MJ_SCR0, MJ_SLOTS, slot, MJ_SCR3);
        if plain != 0 {
            a.branch_tag(MJ_SCR0, plain, MJ_SCR1, InMask(ok));
        }
    }
    if mode.is_frameless() {
        // An ordinary instance activation materializes with the receiver's
        // runtime class. Exact equality proves the return type. A different
        // class may still be a subclass, so leave that decision to the VM.
        a.cmp_w_imm(MJ_SCR0, abi.tag_obj as u16);
        a.b_cond(Cond::Ne, slow);
        a.cbz(MJ_THIS, slow);
        a.ldr_slot_payload(MJ_SCR1, MJ_SLOTS, slot, MJ_SCR3);
        a.ldr(MJ_SCR2, MJ_SCR1, abi.zobj_rc_delta + abi.zobj_ce_off);
        a.ldr(MJ_SCR1, MJ_THIS, abi.zobj_ce_off);
        a.cmp(MJ_SCR2, MJ_SCR1);
        a.b_cond(Cond::Ne, slow);
    } else {
        a.mov(ARG0, MJ_VM);
        load_fi_or_depth(a, ARG1);
        a.mov_imm64(ARG2, slot as u64);
        a.call_abs(
            CALL_TMP,
            jit_frame_info::<{ crate::jit::abi::STATIC_RETURN }> as *const () as usize,
        );
        a.cbz(RET0, slow);
    }
    a.bind(ok);
    #[cfg(feature = "jit-profile")]
    a.span(start, "guard");
}

#[allow(clippy::too_many_arguments)]
pub(super) fn emit_guard_typed_operand(
    a: &mut Assembler,
    abi: &ZvalAbi,
    literals: &[Zval],
    op: Operand,
    ty: &TypeDecl,
    (cached_ce, decl_ce): (u32, Option<ClassId>),
    slow: Label,
    pinned_tables: &mut PinnedTables,
) {
    match op {
        Operand::Cv(i) | Operand::Tmp(i) => {
            a.ldrb_slot(MJ_SCR0, MJ_SLOTS, i, MJ_SCR3);
            emit_guard_loaded_type(a, abi, i, ty, (cached_ce, decl_ce), slow, pinned_tables);
        }
        Operand::Const(ci) => {
            let v = &literals[ci as usize];
            let ok = match v {
                Zval::Null => ty.mask & mask::NULL != 0,
                Zval::Bool(false) => ty.mask & mask::FALSE != 0,
                Zval::Bool(true) => ty.mask & mask::TRUE != 0,
                Zval::Long(_) => ty.mask & mask::LONG != 0,
                Zval::Double(_) => ty.mask & mask::DOUBLE != 0,
                Zval::Str(_) => ty.mask & mask::STRING != 0,
                Zval::Arr(_) => ty.mask & mask::ARRAY != 0,
                _ => false,
            };
            if !ok {
                a.b(slow);
            }
        }
        _ => a.b(slow),
    }
}

pub(super) enum TagBranch {
    InMask(Label),
    OutsideMask(Label),
}
use TagBranch::{InMask, OutsideMask};

impl Assembler {
    /// Test a Zval tag against a compile-time mask. Preserve the tag for
    /// subsequent class and ownership checks. Only scratch may be overwritten.
    pub(super) fn branch_tag(&mut self, tag: Reg, mask: u32, scratch: Reg, branch: TagBranch) {
        debug_assert!(tag != scratch);
        let first = mask.trailing_zeros();
        let width = mask.count_ones();
        // Plain values commonly fill a prefix of the tag space except for
        // Undef. Compare both bounds without loading and shifting a bitmap.
        if width > 1 && first == 0 && width + 1 == 32 - mask.leading_zeros() {
            let (inside, target) = match branch {
                InMask(target) => (true, target),
                OutsideMask(target) => (false, target),
            };
            self.branch_tag_except(
                tag,
                (width + 1) as u16,
                mask.trailing_ones(),
                inside,
                target,
            );
            return;
        }
        let cond = if width == 1 {
            self.cmp_w_imm(tag, first as u16);
            Cond::Eq
        } else if width > 0 && first + width == 32 - mask.leading_zeros() {
            // For a contiguous run, unsigned (tag - first) < width also
            // rejects tags below first by underflow. Derive bounds from
            // the probed ABI rather than assuming any particular tag order.
            let offset = if first == 0 {
                tag
            } else {
                self.sub_imm(scratch, tag, first as u16);
                scratch
            };
            self.cmp_w_imm(offset, width as u16);
            Cond::Lo
        } else {
            self.mov_imm64(scratch, mask as u64);
            match branch {
                InMask(target) => self.test_bit_nonzero(scratch, tag, target),
                OutsideMask(target) => self.test_bit_zero(scratch, tag, target),
            }
            return;
        };
        match branch {
            InMask(target) => self.b_cond(cond, target),
            OutsideMask(target) => self.b_cond(cond.invert(), target),
        }
    }
}

// A declared return mask only contains defined, non-reference tags.
pub(super) fn emit_guard_return_tag(
    a: &mut Assembler,
    abi: &ZvalAbi,
    required: Option<u32>,
    slow: Label,
) {
    if let Some(mask) = required {
        a.branch_tag(MJ_SCR3, mask, MJ_SCR4, OutsideMask(slow));
    } else {
        a.cmp_w_imm(MJ_SCR3, abi.tag_undef as u16);
        a.b_cond(Cond::Eq, slow);
        a.cmp_w_imm(MJ_SCR3, abi.tag_ref as u16);
        a.b_cond(Cond::Eq, slow);
    }
}

pub(super) fn typecheck_fast_tag_mask(abi: &ZvalAbi, ext: u32) -> Option<u32> {
    let bool_bits = ext & (mask::FALSE | mask::TRUE);
    if bool_bits != 0 && bool_bits != (mask::FALSE | mask::TRUE) {
        return None;
    }
    Some(type_mask_to_tag_mask(abi, ext))
}

pub(super) fn type_mask_to_tag_mask(abi: &ZvalAbi, ty_mask: u32) -> u32 {
    if ty_mask == 0 {
        return 0;
    }
    let mut m = 0u32;
    if ty_mask & mask::NULL != 0 {
        m |= 1u32 << abi.tag_null;
    }
    if ty_mask & (mask::FALSE | mask::TRUE) == (mask::FALSE | mask::TRUE) {
        m |= 1u32 << abi.tag_bool;
    }
    if ty_mask & mask::LONG != 0 {
        m |= 1u32 << abi.tag_long;
    }
    if ty_mask & mask::DOUBLE != 0 {
        m |= 1u32 << abi.tag_double;
    }
    if ty_mask & mask::STRING != 0 {
        m |= 0xFFFFu32;
    }
    if ty_mask & mask::ARRAY != 0 {
        m |= 1u32 << abi.tag_arr;
    }
    if ty_mask & mask::OBJECT != 0 {
        m |= 1u32 << abi.tag_obj;
    }
    m
}
