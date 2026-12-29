//! Object allocation, property access and class guards.

use super::{FramelessMeta, PackedView, SlowOpResult, ZvalAbi, with_array_mut};
use crate::array::ArrayHandle;
use crate::array_storage::ArraySlot;
use crate::class::ClassId;
use crate::object::{ZObj, ZObject, oflags};
use crate::opcode::{OpArray, Operand};
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

/// Resolve a loop-invariant declared property slot `*mut Zval` for reading or writing.
///
/// `write_mask`: `0` for read-only; non-zero requires `accepted.mask & write_mask != 0`
/// and `slot_flags[slot] == 0`.
pub(crate) unsafe extern "C" fn jit_resolve_declared_prop(
    vm: *const Vm<'_>,
    fi: usize,
    oa: *const OpArray,
    op_ip: usize,
    write_mask: u32,
) -> *mut Zval {
    let vm = unsafe { &*vm };
    let oa = unsafe { &*oa };
    let frame = &vm.frames[fi];
    let op = &oa.ops[op_ip];
    let scope_id = frame.scope.as_ref().map(|s| s.id);
    let obj = match op.op1 {
        Operand::Unused => frame.this.as_ref(),
        Operand::Cv(cv) => match frame.slots.get(cv as usize) {
            Some(Zval::Obj(o)) => Some(o),
            _ => None,
        },
        _ => None,
    };
    let Some(obj) = obj else {
        return std::ptr::null_mut();
    };
    const BLOCKED: u32 =
        oflags::LAZY_GHOST | oflags::LAZY_PROXY | oflags::LAZY_UNINIT | oflags::PROPS_FROZEN;
    if obj.flags() & BLOCKED != 0 {
        return std::ptr::null_mut();
    }
    let ce_id = obj.ce().id;
    let slot = if write_mask == 0 {
        if op.ext == 0 {
            return std::ptr::null_mut();
        }
        let Some(slot) = oa.property_cache.get(op.ext, ce_id, scope_id) else {
            return std::ptr::null_mut();
        };
        slot
    } else {
        let site = op.jmp & !crate::opcode::INTEGER_PROPERTY_UPDATE;
        if site == 0 {
            return std::ptr::null_mut();
        }
        let Some((slot, accepted)) = oa.property_cache.get_write(site, ce_id, scope_id) else {
            return std::ptr::null_mut();
        };
        if accepted.mask & write_mask == 0 {
            return std::ptr::null_mut();
        }
        if obj.slot_flag(slot) != 0 {
            return std::ptr::null_mut();
        }
        slot
    };
    let Ok(mut props) = obj.props.try_borrow_mut() else {
        return std::ptr::null_mut();
    };
    if slot >= props.len() {
        return std::ptr::null_mut();
    }
    unsafe { props.as_mut_ptr().add(slot) }
}

/// Resolve a loop-invariant dynamic property bucket `*mut ArraySlot<Zval>` for scalar writes.
pub(crate) unsafe extern "C" fn jit_resolve_dynamic_prop(
    vm: *const Vm<'_>,
    fi: usize,
    oa: *const OpArray,
    op_ip: usize,
) -> *mut ArraySlot<Zval> {
    let vm = unsafe { &*vm };
    let oa = unsafe { &*oa };
    let frame = &vm.frames[fi];
    let op = &oa.ops[op_ip];
    let obj = match op.op1 {
        Operand::Unused => frame.this.as_ref(),
        Operand::Cv(cv) => match frame.slots.get(cv as usize) {
            Some(Zval::Obj(o)) => Some(o),
            _ => None,
        },
        _ => None,
    };
    let Some(obj) = obj else {
        return std::ptr::null_mut();
    };
    const BLOCKED: u32 =
        oflags::LAZY_GHOST | oflags::LAZY_PROXY | oflags::LAZY_UNINIT | oflags::PROPS_FROZEN;
    if obj.flags() & BLOCKED != 0 {
        return std::ptr::null_mut();
    }
    let Operand::Const(ci) = op.op2 else {
        return std::ptr::null_mut();
    };
    let Zval::Str(name) = &oa.literals[ci as usize] else {
        return std::ptr::null_mut();
    };
    let ce = obj.ce();
    if !ce.plain_dynamic_properties
        || name.first() == Some(&0)
        || (!ce.props.is_empty() && ce.props.contains_key(name))
    {
        return std::ptr::null_mut();
    }
    let Ok(mut dyn_props) = obj.dyn_props.try_borrow_mut() else {
        return std::ptr::null_mut();
    };
    let Some(table) = dyn_props.as_mut() else {
        return std::ptr::null_mut();
    };
    table
        .jit_string_bucket_ptr(name)
        .unwrap_or(std::ptr::null_mut())
}

/// Resolve a loop-invariant declared property holding a packed array (`$obj->items[k] = v`).
pub(crate) unsafe extern "C" fn jit_resolve_prop_packed_write(
    vm: *const Vm<'_>,
    fi: usize,
    oa: *const OpArray,
    begin_ip: usize,
) -> PackedView {
    let vm = unsafe { &*vm };
    let oa = unsafe { &*oa };
    let frame = &vm.frames[fi];
    let begin = &oa.ops[begin_ip];
    let prop_op = &oa.ops[begin_ip + 1];
    let scope_id = frame.scope.as_ref().map(|s| s.id);
    let obj = match begin.op1 {
        Operand::Unused => frame.this.as_ref(),
        Operand::Cv(cv) => match frame.slots.get(cv as usize) {
            Some(Zval::Obj(o)) => Some(o),
            _ => None,
        },
        _ => None,
    };
    let Some(obj) = obj else {
        return PackedView {
            ptr: std::ptr::null_mut(),
            len: 0,
        };
    };
    const BLOCKED: u32 =
        oflags::LAZY_GHOST | oflags::LAZY_PROXY | oflags::LAZY_UNINIT | oflags::PROPS_FROZEN;
    if obj.flags() & BLOCKED != 0 || prop_op.jmp == 0 {
        return PackedView {
            ptr: std::ptr::null_mut(),
            len: 0,
        };
    }
    let Some(slot) = oa.property_cache.get(prop_op.jmp, obj.ce().id, scope_id) else {
        return PackedView {
            ptr: std::ptr::null_mut(),
            len: 0,
        };
    };
    if obj.slot_flag(slot) != 0 {
        return PackedView {
            ptr: std::ptr::null_mut(),
            len: 0,
        };
    }
    let Ok(mut props) = obj.props.try_borrow_mut() else {
        return PackedView {
            ptr: std::ptr::null_mut(),
            len: 0,
        };
    };
    let Some(Zval::Arr(arr)) = props.get_mut(slot) else {
        return PackedView {
            ptr: std::ptr::null_mut(),
            len: 0,
        };
    };
    match ArrayHandle::get_mut(arr).and_then(|a| a.jit_packed_slice_ptr()) {
        Some((ptr, len)) => PackedView { ptr, len },
        None => PackedView {
            ptr: std::ptr::null_mut(),
            len: 0,
        },
    }
}

/// Resolve a loop-invariant static property cell `*mut Zval` for scalar writes (`C::$v = $i`).
pub(crate) unsafe extern "C" fn jit_resolve_static_prop(
    vm: *const Vm<'_>,
    fi: usize,
    oa: *const OpArray,
    op_ip: usize,
    write_mask: u32,
) -> *mut Zval {
    let vm = unsafe { &*vm };
    let oa = unsafe { &*oa };
    let op = &oa.ops[op_ip];
    let Operand::Const(ci) = op.op1 else {
        return std::ptr::null_mut();
    };
    let Operand::Const(pi) = op.op2 else {
        return std::ptr::null_mut();
    };
    let (Zval::Str(cname), Zval::Str(pname)) =
        (&oa.literals[ci as usize], &oa.literals[pi as usize])
    else {
        return std::ptr::null_mut();
    };
    let cname = cname
        .as_bytes()
        .strip_prefix(b"\\")
        .unwrap_or(cname.as_bytes());
    let lc = cname.to_ascii_lowercase();
    if vm.linking.contains_key(lc.as_slice()) {
        return std::ptr::null_mut();
    }
    let Some(ce) = vm.classes.get(lc.as_slice()) else {
        return std::ptr::null_mut();
    };
    if !ce.statics_ready.get() {
        return std::ptr::null_mut();
    }
    let scope = vm.frames[fi].scope.as_deref();
    let Some(info) = ce.props.get(pname) else {
        return std::ptr::null_mut();
    };
    if !info.is_static() || info.is_readonly() || info.has_hooks() {
        return std::ptr::null_mut();
    }
    // Check visibility.
    let visible = if info.flags & crate::func::acc::PUBLIC != 0 {
        true
    } else if info.flags & crate::func::acc::PRIVATE != 0 {
        scope.is_some_and(|s| s.id == info.ce)
    } else {
        scope.is_some_and(|s| s.id == ce.id || s.id == info.ce)
    };
    if !visible {
        return std::ptr::null_mut();
    }
    if write_mask != 0
        && let Some(ty) = &info.ty
        && ty.mask & write_mask == 0
    {
        return std::ptr::null_mut();
    }
    let Some(cell) = ce.statics.get(info.slot as usize) else {
        return std::ptr::null_mut();
    };
    let Ok(mut val) = cell.try_borrow_mut() else {
        return std::ptr::null_mut();
    };
    if matches!(&*val, Zval::Ref(_)) {
        return std::ptr::null_mut();
    }
    &mut *val as *mut Zval
}

/// The emitter passes a borrowed CV and a distinct scalar result slot.
/// Leave both intact for the interpreter on an undefined or indirect read.
pub(crate) extern "C" fn jit_fetch_class_name(value: &Zval, out: &mut Zval) -> usize {
    let Zval::Obj(obj) = value else {
        return 0;
    };
    *out = Zval::Str(obj.class_name().clone());
    1
}

/// Check that a receiver slot holds an object of `expected_ce_id` with no blocked flags,
/// and return its `*const ZObject` (or null on miss).
pub(crate) unsafe extern "C" fn jit_check_obj_class(
    vm: *const Vm<'_>,
    fi: usize,
    receiver_op: u32,
    is_this: u32,
    expected_ce_id: u32,
) -> *const ZObject {
    let vm = unsafe { &*vm };
    let frame = &vm.frames[fi];
    let obj = if is_this != 0 {
        frame.this.as_ref()
    } else {
        match frame.slots.get(receiver_op as usize) {
            Some(Zval::Obj(o)) => Some(o),
            _ => None,
        }
    };
    let Some(obj) = obj else {
        return std::ptr::null();
    };
    const BLOCKED: u32 =
        oflags::LAZY_GHOST | oflags::LAZY_PROXY | oflags::LAZY_UNINIT | oflags::PROPS_FROZEN;
    if obj.ce().id != expected_ce_id || obj.flags() & BLOCKED != 0 {
        return std::ptr::null();
    }
    obj.as_ptr()
}

/// Resolve a property slot `*mut Zval` on a known `*const ZObject` at `slot_idx`.
pub(crate) unsafe extern "C" fn jit_obj_prop_ptr(
    obj: *const ZObject,
    slot_idx: usize,
) -> *mut Zval {
    let obj = unsafe { &*obj };
    let Ok(mut props) = obj.props.try_borrow_mut() else {
        return std::ptr::null_mut();
    };
    if slot_idx >= props.len() {
        return std::ptr::null_mut();
    }
    unsafe { props.as_mut_ptr().add(slot_idx) }
}

/// Allocate a plain 2-property object with two optional child `ZObj` handles
/// (`0` = `Zval::Null`, non-zero = owned `ZObj` transferred by raw bits),
/// preserving constructor GC root semantics. Returns owned `ZObj` raw bits.
/// Takes a direct `*const ClassEntry` (avoiding `class_by_id` TLS lookup).
pub(crate) unsafe extern "C" fn jit_new_obj_two_opt(
    ce_ptr: *const crate::class::ClassEntry,
    p0_raw: usize,
    p1_raw: usize,
) -> usize {
    const _: () = assert!(std::mem::size_of::<ZObj>() == std::mem::size_of::<usize>());
    let ce = unsafe {
        std::rc::Rc::increment_strong_count(ce_ptr);
        std::rc::Rc::from_raw(ce_ptr)
    };
    let v0 = if p0_raw == 0 {
        Zval::Null
    } else {
        Zval::Obj(unsafe { std::mem::transmute::<usize, ZObj>(p0_raw) })
    };
    let v1 = if p1_raw == 0 {
        Zval::Null
    } else {
        Zval::Obj(unsafe { std::mem::transmute::<usize, ZObj>(p1_raw) })
    };
    let obj = ZObj::new_two_plain_with_root(ce, v0, v1);
    unsafe { std::mem::transmute::<ZObj, usize>(obj) }
}

/// Drop a raw owned `ZObj` handle during a JIT factory deopt unwind.
pub(crate) unsafe extern "C" fn jit_drop_raw_obj(raw: usize) {
    if raw != 0 {
        drop(unsafe { std::mem::transmute::<usize, ZObj>(raw) });
    }
}

pub(in crate::jit) extern "C" fn jit_assign_property(
    vm: &mut Vm<'_>,
    fi: usize,
    ip: usize,
) -> SlowOpResult {
    let (next_ip, status) = vm.exec_single_op_for_jit(fi, ip, |vm, fi, cursor| {
        vm.op_assign_obj(fi, cursor.op, ip);
        true
    });
    SlowOpResult { next_ip, status }
}

/// Dynamic properties require the VM's table rebuild and reference separation.
#[inline]
fn plain_clone_allowed(o: &ZObject) -> bool {
    let ce = &o.ce;
    !ce.has_internal_handlers
        && !ce.is_enum()
        && ce.magic.clone.is_none()
        && !ce.builtin.is_some_and(|b| b.no_clone)
        && o.flags.get() & (oflags::LAZY_GHOST | oflags::LAZY_PROXY | oflags::LAZY_UNINIT) == 0
        && o.extra
            .try_borrow()
            .is_ok_and(|e| matches!(*e, crate::object::Extra::None))
        && o.dyn_props.try_borrow().is_ok_and(|props| props.is_none())
}

/// Fast `Clone` of a plain object directly from `*const ZObject` (`clone $this`).
pub(crate) unsafe extern "C" fn jit_clone_this_obj(
    this_ptr: *const ZObject,
    out_slot: *mut Zval,
) -> usize {
    let Some(o) = (unsafe { this_ptr.as_ref() }) else {
        return 0;
    };
    if !plain_clone_allowed(o) {
        return 0;
    }
    let Ok(props) = o.props.try_borrow() else {
        return 0;
    };
    let slots = (0..props.len()).map(move |i| Vm::separate_clone_prop(&props[i]));
    let n = ZObj::new_exact_iter(o.ce.clone(), slots, crate::object::Extra::None);
    if crate::safepoint::test(crate::safepoint::OVERFLOW) {
        return 0;
    }
    unsafe { *out_slot = Zval::Obj(n) };
    1
}

/// Fast plain object `clone` for `VirtualInterOp::CloneThisProp` (e.g., `clone $this->cursor`).
/// Returns `1` on hit (`*out` written), `0` on miss.
pub(crate) unsafe extern "C" fn jit_clone_plain_obj(
    src_slot: *const Zval,
    out_slot: *mut Zval,
) -> usize {
    let Zval::Obj(o) = (unsafe { &*src_slot }) else {
        return 0;
    };
    if !plain_clone_allowed(o) || o.props.try_borrow().is_err() {
        return 0;
    }
    // No callback can invalidate the borrow check. Copy and mark retained
    // references in the same pass as the VM's ordinary object clone.
    let n = o.clone_with_extra(crate::object::Extra::None);
    n.clone_slot_flags_from(o);
    n.set_flag(o.flags() & (oflags::HAS_UNSET_PROP | oflags::PROPS_FROZEN));
    if crate::safepoint::test(crate::safepoint::OVERFLOW) {
        drop(n);
        return 0;
    }
    unsafe { out_slot.write(Zval::Obj(n)) };
    1
}

/// The write ABI passes a literal instead of a pinned site. Share a bounded
/// table across the request. A literal address only selects a line, since
/// code from a later eval may reuse the address for a different name.
#[derive(Clone, Copy)]
struct WriteLine {
    scope_plus_1: usize,
    class: ClassId,
    slot: u32,
}

const WRITE_LINES: usize = 256;
pub(crate) struct PropertyWriteCache([WriteLine; WRITE_LINES]);

impl PropertyWriteCache {
    #[cold]
    fn allocate() -> Box<Self> {
        let _pause = crate::mem::pause();
        Box::new(Self(
            [WriteLine {
                scope_plus_1: usize::MAX,
                class: 0,
                slot: 0,
            }; WRITE_LINES],
        ))
    }
}

#[inline]
fn writable_property<'a>(
    vm: &mut Vm<'_>,
    ce: &'a std::rc::Rc<crate::class::ClassEntry>,
    name: &ZStr,
    scope_plus_1: usize,
) -> Option<&'a crate::class::PropInfo> {
    // Spread adjacent literals over separate groups of receiver classes.
    let literal = std::ptr::from_ref(name).addr() / size_of::<Zval>();
    let index = (literal.wrapping_mul(37) ^ ce.id as usize) % WRITE_LINES;
    if let Some(cache) = &vm.jit_property_writes {
        let line = cache.0[index];
        if line.class == ce.id
            && line.scope_plus_1 == scope_plus_1
            && let Some(info) = ce.slots.get(line.slot as usize)
            && info.name == *name
        {
            return Some(info);
        }
    }
    let scope = scope_plus_1
        .checked_sub(1)
        .map(|id| crate::class::class_by_id(id as ClassId));
    let crate::vm::objects::PropLookup::Slot(slot, info) =
        vm.prop_lookup_inner(ce, name.as_bytes(), scope.as_ref(), true)
    else {
        return None;
    };
    let declared = ce.slots.get(slot)?;
    if info.is_virtual()
        || info.is_readonly()
        || !Vm::has_set_access(&info, scope.as_ref())
        || !crate::class::PropInfoRef::ptr_eq(declared, &info)
    {
        return None;
    }
    let cache = vm
        .jit_property_writes
        .get_or_insert_with(PropertyWriteCache::allocate);
    cache.0[index] = WriteLine {
        scope_plus_1,
        class: ce.id,
        slot: info.slot,
    };
    Some(declared)
}

/// Polymorphic `AssignObj` for `$obj->prop = $rhs`.
/// `flags`: bit 0 = `is_rhs_tmp`, bit 1 = `is_frameless`.
/// Returns: `0` = miss, `1` = written cleanly, `2` = written + dtor/exc exit needed.
pub(crate) unsafe extern "C" fn jit_assign_obj_poly(
    vm: *mut Vm<'_>,
    obj_slot: *const Zval,
    name_ptr: *const ZStr,
    scope_id_plus_1: usize,
    rhs_slot: *mut Zval,
    flags: usize,
) -> usize {
    let Zval::Obj(o) = (unsafe { &*obj_slot }) else {
        return 0;
    };
    let ce = &o.ce;
    if ce.has_internal_property_handlers
        || o.flags()
            & (oflags::LAZY_GHOST | oflags::LAZY_PROXY | oflags::LAZY_UNINIT | oflags::PROPS_FROZEN)
            != 0
    {
        return 0;
    }
    if std::ptr::eq(obj_slot, rhs_slot.cast_const()) {
        return 0;
    }
    let name = unsafe { &*name_ptr };
    let vm = unsafe { &mut *vm };
    let Some(info) = writable_property(vm, ce, name, scope_id_plus_1) else {
        return 0;
    };
    let slot = info.slot as usize;
    if o.slot_flag(slot) != 0 {
        return 0;
    }
    let rhs_v = unsafe { &mut *rhs_slot };
    if matches!(rhs_v, Zval::Undef | Zval::Ref(_) | Zval::Indirect(_)) {
        return 0;
    }
    if let Some(ty) = info.ty.as_ref()
        && !crate::vm::calls::accepts_plain_value_cached(ty, rhs_v, None)
    {
        return 0;
    }
    let Ok(mut props) = o.props.try_borrow_mut() else {
        return 0;
    };
    if slot >= props.len() || matches!(props[slot], Zval::Ref(_) | Zval::Indirect(_)) {
        return 0;
    }
    let new_val = if flags & 1 != 0 {
        std::mem::take(rhs_v)
    } else {
        rhs_v.clone()
    };
    let old = std::mem::replace(&mut props[slot], new_val);
    drop(props);
    drop(old);
    if vm.safepoint.get() & crate::safepoint::DTORS != 0 {
        if flags & 2 != 0 {
            return 2;
        }
        vm.run_dtors_safe();
        if vm.exception.is_some()
            || vm.exiting
            || vm.bailout
            || vm.abandoning
            || vm.delayed_oom.is_some()
        {
            return 2;
        }
    }
    1
}

/// Fast `FetchStaticPropR` from a compile-time resolved `RefCell<Zval>` cell pointer.
/// Returns `1` on hit (`*out` written), `0` on slow path.
pub(crate) unsafe extern "C" fn jit_fetch_static_prop_r(
    cell_ptr: *const std::cell::RefCell<Zval>,
    out: *mut Zval,
) -> usize {
    let cell = unsafe { &*cell_ptr };
    let Ok(val) = cell.try_borrow() else {
        return 0;
    };
    if matches!(&*val, Zval::Undef | Zval::Ref(_)) {
        return 0;
    }
    unsafe { out.write(val.clone()) };
    1
}

/// Property compound assignment computes a separate result before the
/// write. Preserve the VM's sharing of either operand for an empty string.
pub(in crate::jit) extern "C" fn jit_concat_property(dst: &mut Zval, rhs: &Zval) -> usize {
    let (Zval::Str(current), Zval::Str(suffix)) = (dst, rhs) else {
        return 0;
    };
    if !crate::mem::has_string_result_headroom(current.len().saturating_add(suffix.len())) {
        return 0;
    }
    *current = ZStr::concat_exact(current, suffix);
    1
}

/// A forwarded constructor releases a temporary clone of $this at INIT.
/// The emitter has already checked ancestry and observed an unbuffered
/// receiver. A full buffer could queue an owning overflow entry twice if a
/// later argument guard replayed INIT, so leave that transition to the VM.
///
/// # Safety
/// The caller keeps the receiver alive through this call.
pub(in crate::jit) unsafe extern "C" fn jit_root_forwarded_ctor(obj: &ZObject) -> usize {
    if obj.flags.get() & oflags::FREE_CALLED != 0 {
        return 0;
    }
    let (_, _, threshold, roots) = crate::vm::gc::status();
    if roots >= threshold.saturating_sub(1) {
        return 0;
    }
    unsafe { jit_note_obj_possible_root(obj) };
    usize::from(obj.gc_idx.get() != 0)
}

/// Check `instanceof` for a `Zval::Obj` raw payload against a target `ClassId`.
pub(crate) unsafe extern "C" fn jit_instanceof_ce(obj_w1: u64, target_ce: u32) -> usize {
    let obj_raw = obj_w1 as usize;
    let obj = std::mem::ManuallyDrop::new(unsafe { std::mem::transmute::<usize, ZObj>(obj_raw) });
    usize::from(obj.ce().instance_of_id(target_ce))
}

/// Each resolved type guard has its own table, so the target is implicit.
/// Linked classes keep their ancestry for the request. Cache both answers,
/// including negative instanceof tests, without retaining any receiver.
#[repr(C)]
#[derive(Clone, Copy)]
pub(in crate::jit) struct SubtypeLine {
    class: usize,
    matches: usize,
}

impl Default for SubtypeLine {
    fn default() -> Self {
        Self {
            class: usize::MAX,
            matches: 0,
        }
    }
}

// Keep the two most recent distinct classes in each set. A hit in
// either way stays read-only, including for negative instanceof tests.
pub(in crate::jit) type SubtypeSet = [std::cell::Cell<SubtypeLine>; 2];
pub(in crate::jit) type SubtypeCache = [SubtypeSet; 8];

pub(in crate::jit) extern "C" fn jit_subtype<const INTERFACE: bool>(
    obj: &ZObject,
    target: ClassId,
    set: &SubtypeSet,
) -> usize {
    let matches = if INTERFACE {
        obj.ce.interfaces.iter().any(|ce| ce.id == target)
    } else {
        std::iter::successors(obj.ce.parent.as_deref(), |ce| ce.parent.as_deref())
            .any(|ce| ce.id == target)
    };
    set[1].set(set[0].replace(SubtypeLine {
        class: obj.ce.id as usize,
        matches: usize::from(matches),
    }));
    usize::from(matches)
}

/// A literal user class may be declared or aliased after compilation.
/// Mirror find_class_noload without autoloading or caching a negative result.
/// The emitter excludes lazy builtin definitions and aliases.
pub(in crate::jit) extern "C" fn jit_instanceof_literal<const TEMPORARY: bool>(
    vm: &Vm<'_>,
    slot: &Zval,
    name: &ZStr,
) -> usize {
    let Zval::Obj(obj) = slot else {
        return 2;
    };
    // A temporary is released immediately after the comparison. Leave
    // final releases and new GC roots to the full opcode handler.
    if TEMPORARY && !obj.is_buffered_and_shared() {
        return 2;
    }
    let key = name.as_bytes();
    usize::from(
        vm.classes
            .get(key)
            .is_some_and(|target| !vm.linking.contains_key(key) && obj.ce().instance_of(target)),
    )
}

/// Dynamic `$obj instanceof $rhs` when `$rhs` is a runtime string class name or object.
/// Returns `0` = false, `1` = true, `2` = slow path (undef/ref/relative/non-str-obj).
pub(crate) unsafe extern "C" fn jit_instanceof_dynamic(
    vm: *const Vm<'_>,
    obj_w1: u64,
    rhs_slot: *const Zval,
) -> usize {
    let obj_raw = obj_w1 as usize;
    let obj = std::mem::ManuallyDrop::new(unsafe { std::mem::transmute::<usize, ZObj>(obj_raw) });
    match unsafe { &*rhs_slot } {
        Zval::Obj(rhs_obj) => usize::from(obj.ce().instance_of(rhs_obj.ce())),
        Zval::Str(name) => {
            let b = name.as_bytes();
            let trimmed = b.strip_prefix(b"\\").unwrap_or(b);
            if trimmed.eq_ignore_ascii_case(b"self")
                || trimmed.eq_ignore_ascii_case(b"parent")
                || trimmed.eq_ignore_ascii_case(b"static")
            {
                return 2;
            }
            let vm = unsafe { &*vm };
            let mut stack_buf = [0u8; 128];
            let ce = if trimmed.len() <= stack_buf.len() {
                for (dst, &src) in stack_buf[..trimmed.len()].iter_mut().zip(trimmed) {
                    *dst = src.to_ascii_lowercase();
                }
                vm.classes.get(&stack_buf[..trimmed.len()])
            } else {
                let lc = trimmed.to_ascii_lowercase();
                vm.classes.get(lc.as_slice())
            };
            match ce {
                Some(target) => usize::from(obj.ce().instance_of(target)),
                None => 0,
            }
        }
        _ => 2,
    }
}

/// Compact plan for a simple property-initializing constructor (`__construct`)
/// that assigns `arity` scalar/string parameters directly into known object slots.
#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct InitPropsPlan {
    pub(crate) ce_ptr: usize,
    pub(crate) arity: u8,
    pub(crate) slots: [u8; 8],
    /// `0` = any non-ref scalar/str, `1` = Long, `2` = Bool, `3` = Double, `4` = Str.
    pub(crate) kinds: [u8; 8],
}

#[inline(always)]
fn initializer_accepts(arg: &Zval, expected: u8) -> bool {
    // The plan fixes the expected kind at this site. Test the argument
    // tag directly, including the full range of string flags.
    match expected {
        0 => crate::vm::execute::slot_is_safe_overwrite(arg) && !arg.is_undef(),
        1 => matches!(arg, Zval::Long(_)),
        2 => matches!(arg, Zval::Bool(_)),
        3 => matches!(arg, Zval::Double(_)),
        4 => matches!(arg, Zval::Str(_)),
        _ => false,
    }
}

/// Keep the argument extent constant through validation and tail allocation.
/// Only the live prefix of the plan describes property assignments.
#[inline(always)]
fn initialized_object(
    class: &crate::class::ClassEntry,
    plan: &InitPropsPlan,
    args: &[&Zval],
    acquire: impl FnOnce() -> std::rc::Rc<crate::class::ClassEntry>,
) -> Option<ZObj> {
    let count = class.slots.len();
    if args.len() == count {
        match &plan.slots[..count] {
            [0] => return ordered_object(plan, &args[..1], acquire),
            [0, 1] => return ordered_object(plan, &args[..2], acquire),
            [0, 1, 2] => return ordered_object(plan, &args[..3], acquire),
            [0, 1, 2, 3] => return ordered_object(plan, &args[..4], acquire),
            [0, 1, 2, 3, 4] => return ordered_object(plan, &args[..5], acquire),
            [0, 1, 2, 3, 4, 5] => return ordered_object(plan, &args[..6], acquire),
            [0, 1, 2, 3, 4, 5, 6] => return ordered_object(plan, &args[..7], acquire),
            [0, 1, 2, 3, 4, 5, 6, 7] => return ordered_object(plan, &args[..8], acquire),
            _ => {}
        }
    }
    mapped_object(class, plan, args, acquire)
}

#[inline(always)]
fn ordered_object(
    plan: &InitPropsPlan,
    args: &[&Zval],
    acquire: impl FnOnce() -> std::rc::Rc<crate::class::ClassEntry>,
) -> Option<ZObj> {
    if !args
        .iter()
        .zip(plan.kinds)
        .all(|(arg, kind)| initializer_accepts(arg, kind))
    {
        return None;
    }
    Some(ZObj::new_with_root_from_ptrs(acquire(), args))
}

/// The planner admits only scalar and string defaults. Compose a borrowed
/// property table so the tail copier sees the same inputs as an ordered call.
#[inline(never)]
fn mapped_object(
    class: &crate::class::ClassEntry,
    plan: &InitPropsPlan,
    args: &[&Zval],
    acquire: impl FnOnce() -> std::rc::Rc<crate::class::ClassEntry>,
) -> Option<ZObj> {
    use crate::class::DefaultKind;
    let count = class.slots.len();
    debug_assert!((1..=16).contains(&count) && (1..=count.min(8)).contains(&args.len()));
    let slots = &plan.slots[..args.len()];
    // Even an argument overwritten by a later assignment must type-check.
    if !args
        .iter()
        .zip(plan.kinds)
        .all(|(arg, kind)| initializer_accepts(arg, kind))
    {
        return None;
    }

    let start = slots[0] as usize;
    let end = start + args.len();
    let kind = if class.defaults_ready.get() {
        class.default_kind
    } else {
        DefaultKind::General
    };
    // Compare the active 1..=8 byte slot prefix in one register without
    // calling out to `memcmp` on short contiguous constructor layouts.
    let actual = u64::from_le_bytes(plan.slots);
    let expected = u64::from_le_bytes([0, 1, 2, 3, 4, 5, 6, 7])
        .wrapping_add((start as u64).wrapping_mul(0x0101_0101_0101_0101));
    let mask = u64::MAX >> (64 - 8 * args.len());
    let contiguous = end <= count && ((actual ^ expected) & mask) == 0;
    if contiguous && start == 1 && end == count {
        // One inherited slot is enough to shift the entire parameter list.
        // Preserve the constant extent through the same ordered tail copier.
        let defaults;
        let first = match kind {
            DefaultKind::Undef => &Zval::Undef,
            DefaultKind::Null => &Zval::Null,
            DefaultKind::General | DefaultKind::Scalar => {
                defaults = class.defaults.try_borrow().ok()?;
                &defaults[0]
            }
        };
        let ce = acquire();
        return Some(match *args {
            [a] => ZObj::new_with_root_from_ptrs(ce, &[first, a]),
            [a, b] => ZObj::new_with_root_from_ptrs(ce, &[first, a, b]),
            [a, b, c] => ZObj::new_with_root_from_ptrs(ce, &[first, a, b, c]),
            [a, b, c, d] => ZObj::new_with_root_from_ptrs(ce, &[first, a, b, c, d]),
            [a, b, c, d, e] => ZObj::new_with_root_from_ptrs(ce, &[first, a, b, c, d, e]),
            [a, b, c, d, e, f] => ZObj::new_with_root_from_ptrs(ce, &[first, a, b, c, d, e, f]),
            [a, b, c, d, e, f, g] => {
                ZObj::new_with_root_from_ptrs(ce, &[first, a, b, c, d, e, f, g])
            }
            [a, b, c, d, e, f, g, h] => {
                ZObj::new_with_root_from_ptrs(ce, &[first, a, b, c, d, e, f, g, h])
            }
            _ => unreachable!(),
        });
    }

    let implicit = if kind == DefaultKind::Null {
        &Zval::Null
    } else {
        &Zval::Undef
    };
    let mut props = [implicit; 16];
    let mut missing = (1u32 << count) - 1;
    if contiguous {
        // Inherited defaults before or after a contiguous argument run.
        props[start..end].copy_from_slice(args);
        missing ^= ((1 << args.len()) - 1) << start;
    } else {
        for (&slot, &arg) in slots.iter().zip(args) {
            props[slot as usize] = arg;
            missing &= !(1 << slot);
        }
    }
    // A full permutation needs no defaults borrow. Visit only unassigned
    // slots, regardless of how many parameters the constructor takes.
    let defaults;
    if missing != 0 && matches!(kind, DefaultKind::General | DefaultKind::Scalar) {
        defaults = class.defaults.try_borrow().ok()?;
        while missing != 0 {
            let i = missing.trailing_zeros() as usize;
            props[i] = &defaults[i];
            missing &= missing - 1;
        }
    }
    Some(ZObj::new_with_root_from_ptrs(acquire(), &props[..count]))
}

/// Build the final property table directly for a proven positional initializer.
/// A miss (0) leaves the destination and all inputs untouched. A hit (1)
/// commits the object. If GC scheduled work (2), resume after DO_FCALL.
///
/// # Safety
/// The caller passes a live request class verified by `initializer_plan`,
/// `arity` aligned shared argument pointers, and a separate scalar result slot.
pub(crate) unsafe extern "C" fn jit_new_initialized_obj(
    vm: *const Vm<'_>,
    plan_ptr: *const InitPropsPlan,
    argv: *const &Zval,
    out: *mut Zval,
) -> usize {
    let vm = unsafe { &*vm };
    if !vm.can_inline_initializer() {
        return 0;
    }
    let plan = unsafe { &*plan_ptr };
    let argc = plan.arity as usize;
    let args = unsafe { std::slice::from_raw_parts(argv, argc) };
    let ptr = plan.ce_ptr as *const crate::class::ClassEntry;
    let class = unsafe { &*ptr };
    let _infallible = crate::mem::infallible();
    // Acquire the object's class owner only after the last fallible guard.
    let Some(obj) = initialized_object(class, plan, args, || unsafe {
        std::rc::Rc::increment_strong_count(ptr);
        std::rc::Rc::from_raw(ptr)
    }) else {
        return 0;
    };
    let flags = vm.safepoint.get();
    if flags & crate::safepoint::OVERFLOW != 0 {
        return 0;
    }
    // The emitter guards the result as a non-owning scalar. Publishing
    // cannot run a destructor or change the safepoint word.
    debug_assert!(matches!(
        unsafe { &*out },
        Zval::Undef | Zval::Null | Zval::Bool(_) | Zval::Long(_) | Zval::Double(_)
    ));
    unsafe { out.write(Zval::Obj(obj)) };
    1 + usize::from(flags != 0)
}

/// Fast `New` for plain no-constructor classes. Returns `1` on hit (`*out` written), `0` on OOM.
pub(crate) unsafe extern "C" fn jit_new_plain_obj(
    ce_ptr: *const crate::class::ClassEntry,
    out: *mut Zval,
) -> usize {
    let ce = unsafe {
        std::rc::Rc::increment_strong_count(ce_ptr);
        std::rc::Rc::from_raw(ce_ptr)
    };
    let _infallible = crate::mem::infallible();
    let obj = ZObj::from_defaults_owned(ce);
    if crate::safepoint::test(crate::safepoint::OVERFLOW) {
        drop(obj);
        return 0;
    }
    unsafe { *out = Zval::Obj(obj) };
    1
}

/// Resolve both properties under the caller's scope before committing a
/// nested write. No callbacks or final releases may run with borrowed slots.
pub(crate) extern "C" fn jit_assign_nested_obj_prop(
    vm: &mut Vm<'_>,
    base: &ZObject,
    first: &Zval,
    second: &Zval,
    value: &Zval,
    scope_plus_1: usize,
) -> usize {
    use crate::vm::objects::PropLookup;
    const BLOCKED: u32 =
        oflags::LAZY_GHOST | oflags::LAZY_PROXY | oflags::LAZY_UNINIT | oflags::PROPS_FROZEN;
    let (Zval::Str(first), Zval::Str(second)) = (first, second) else {
        return 0;
    };
    if base.ce.has_internal_property_handlers
        || base.flags.get() & BLOCKED != 0
        || matches!(value, Zval::Undef | Zval::Ref(_) | Zval::Indirect(_))
    {
        return 0;
    }
    let scope = scope_plus_1
        .checked_sub(1)
        .map(|id| crate::class::class_by_id(id as ClassId));
    let PropLookup::Slot(index, info) = vm.prop_lookup_inner(&base.ce, first, scope.as_ref(), true)
    else {
        return 0;
    };
    if info.is_virtual() || base.slot_flag(index) != 0 {
        return 0;
    }
    let Ok(props) = base.props.try_borrow() else {
        return 0;
    };
    let Some(Zval::Obj(inner)) = props.get(index) else {
        return 0;
    };
    if inner.ce.has_internal_property_handlers || inner.flags() & BLOCKED != 0 {
        return 0;
    }
    let PropLookup::Slot(target, info) =
        vm.prop_lookup_inner(&inner.ce, second, scope.as_ref(), true)
    else {
        return 0;
    };
    if info.is_virtual()
        || info.is_readonly()
        || !Vm::has_set_access(&info, scope.as_ref())
        || inner.slot_flag(target) != 0
        || info
            .ty
            .as_ref()
            .is_some_and(|ty| !crate::vm::calls::accepts_plain_value_cached(ty, value, None))
    {
        return 0;
    }
    // A self-link conflicts with the outer borrow. The VM also handles
    // reference targets and displaced values that could invoke destructors.
    let Ok(mut slots) = inner.props.try_borrow_mut() else {
        return 0;
    };
    let Some(slot) = slots.get_mut(target) else {
        return 0;
    };
    if !crate::vm::execute::can_release_slot(slot) {
        return 0;
    }
    *slot = value.clone();
    1
}

/// Both operations return zero before mutation on a miss. Once the pointer
/// or array has changed, resume after the call even on pending overflow.
pub(crate) unsafe extern "C" fn jit_end_this_prop(
    container: *mut Zval,
    out_slot: *mut Zval,
) -> usize {
    let Some(val) = with_array_mut(unsafe { &mut *container }, |owner| {
        crate::builtins::array::pointer_element(ArrayHandle::make_mut(owner), b'e')
    }) else {
        return 0;
    };
    unsafe { *out_slot = val.unref() };
    1 + usize::from(crate::safepoint::test(crate::safepoint::OVERFLOW))
}

pub(crate) unsafe extern "C" fn jit_array_pop_this_prop(
    container: *mut Zval,
    out_slot: *mut Zval,
) -> usize {
    let Some(val) = with_array_mut(unsafe { &mut *container }, |owner| {
        if owner.is_empty() {
            return Zval::Null;
        }
        crate::builtins::array::pop_element(ArrayHandle::make_mut(owner))
    }) else {
        return 0;
    };
    unsafe { *out_slot = val.unref() };
    1 + usize::from(crate::safepoint::test(crate::safepoint::OVERFLOW))
}

/// Record a borrowed `ZObject` as a GC possible root when its `gc_idx == 0`
/// (preserves PHP's `gc_status()['roots']` parity on borrowed closure calls).
pub(crate) unsafe extern "C" fn jit_note_obj_possible_root(obj_ptr: *const ZObject) {
    let abi = ZvalAbi::get();
    let rc_ptr = (obj_ptr as usize) - (abi.zobj_rc_delta as usize);
    let borrowed =
        std::mem::ManuallyDrop::new(unsafe { std::mem::transmute::<usize, ZObj>(rc_ptr) });
    borrowed.note_possible_root();
}

/// The compiled site fixes the literal name and lexical scope. Cache only
/// declared offsets, never an object or a pointer into its property storage.
pub(in crate::jit) struct PropertyReadSite {
    pub(in crate::jit) name: ZStr,
    pub(in crate::jit) scope: Option<ClassId>,
    pub(in crate::jit) cache_site: u32,
    // Native readers load [class, slot] as a pair. usize::MAX is outside
    // the ClassId range, including when the first registered class is zero.
    pub(in crate::jit) entries: [std::cell::Cell<[usize; 2]>; PROPERTY_READ_LINES],
}

pub(in crate::jit) const PROPERTY_READ_LINES: usize = 32;

/// Only unresolved local receivers in frameless code need to sample
/// successful reads. The old activation and its pinned site stay live when
/// a replacement entry is published for subsequent calls.
pub(in crate::jit) extern "C" fn jit_fetch_obj_r_cold(
    vm: &mut Vm<'_>,
    receiver: &Zval,
    site: &PropertyReadSite,
    out: &mut std::mem::MaybeUninit<Zval>,
    meta: &FramelessMeta,
) -> usize {
    let hit = jit_fetch_obj_r_poly(vm, receiver, site, out, &meta.oa.property_cache);
    if hit != 0 {
        meta.oa.jit().note_frameless_property_hit(vm, meta);
    }
    hit
}

/// A temporary receiver has no interpreter property cache. It can share
/// the lookup used for receivers outside a compiled class guard.
pub(in crate::jit) extern "C" fn jit_fetch_obj_r_poly(
    vm: &mut Vm<'_>,
    receiver: &Zval,
    site: &PropertyReadSite,
    out: &mut std::mem::MaybeUninit<Zval>,
    cache: &crate::opcode::PropertyCache,
) -> usize {
    let Zval::Obj(o) = receiver else { return 0 };
    let ce = &o.ce;
    if ce.has_internal_property_handlers
        || ce.builtin.is_some()
        || o.flags() & crate::vm::objects::PROPERTY_CACHE_BLOCKED_FLAGS != 0
        // The caller releases a temporary immediately after the read.
        // Leave a possible last-owner destructor to the VM.
        || (site.cache_site == 0 && o.refcount() == 1)
    {
        return 0;
    }
    let entry = &site.entries[ce.id as usize % site.entries.len()];
    let [id, cached] = entry.get();
    let slot = if id == ce.id as usize {
        cached
    } else {
        let scope = site.scope.map(crate::class::class_by_id);
        // A speculative lookup must leave static-as-instance notices to
        // the opcode that replays the miss with a complete PHP frame.
        let crate::vm::objects::PropLookup::Slot(slot, info) =
            vm.prop_lookup_inner(ce, site.name.as_bytes(), scope.as_ref(), true)
        else {
            return 0;
        };
        if info.is_virtual() || info.has_hooks() {
            return 0;
        }
        // Feed cold-site recompilation for fixed receivers. Temporary
        // receivers have no corresponding slot in the bytecode cache.
        if site.cache_site != 0
            && cache
                .recent_for_scope(site.cache_site, site.scope)
                .is_none()
        {
            cache.insert(site.cache_site, ce.id, site.scope, info.slot);
        }
        entry.set([ce.id as usize, slot]);
        slot
    };
    let Ok(props) = o.props.try_borrow() else {
        return 0;
    };
    let Some(v) = props.get(slot) else {
        return 0;
    };
    if matches!(v, Zval::Undef | Zval::Ref(_) | Zval::Indirect(_)) {
        return 0;
    }
    out.write(crate::kernel::vec::clone_slot(v));
    1
}

/// Fast `AssignStaticProp` for resolved non-hooked static property cells.
/// Returns `1` on hit, `0` on slow path.
pub(crate) unsafe extern "C" fn jit_assign_static_prop(
    cell_ptr: *const std::cell::RefCell<Zval>,
    rhs_slot: *mut Zval,
    is_tmp: usize,
) -> usize {
    let cell = unsafe { &*cell_ptr };
    let Ok(mut slot) = cell.try_borrow_mut() else {
        return 0;
    };
    if !crate::vm::execute::can_release_slot(&slot) {
        return 0;
    }
    let val = if is_tmp != 0 {
        std::mem::replace(unsafe { &mut *rhs_slot }, Zval::Undef)
    } else {
        unsafe { (&*rhs_slot).clone() }
    };
    *slot = val;
    1
}

#[test]
fn initializer_kinds_reject_conversions_and_ignore_unused_plan_bytes() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    assert_eq!(
        vm.run_direct("class PairSlots { public $a; public $b; }"),
        0
    );
    let ce = vm.find_class(b"PairSlots").unwrap();
    vm.init_class_defaults(&ce);
    for (value, kind) in [
        (Zval::Null, 0),
        (Zval::Long(0), 1),
        (Zval::Bool(false), 2),
        (Zval::Double(0.0), 3),
        (Zval::str("0"), 4),
        (Zval::Str(ZStr::interned_empty()), 4),
    ] {
        for expected in 0..=4 {
            assert_eq!(
                initializer_accepts(&value, expected),
                expected == 0 || expected == kind
            );
        }
        for offset in [0, 1] {
            let mut plan = InitPropsPlan {
                ce_ptr: std::rc::Rc::as_ptr(&ce) as usize,
                arity: 2 - offset,
                slots: [u8::MAX; 8],
                kinds: [u8::MAX; 8],
            };
            plan.slots[..2].copy_from_slice(&[offset, 1]);
            plan.kinds[..2].copy_from_slice(&[kind, kind]);
            let args = [&value, &value];
            let obj = initialized_object(&ce, &plan, &args[..plan.arity as usize], || ce.clone())
                .unwrap();
            assert_eq!(obj.props.borrow()[1].ty(), value.ty());
        }
    }
    for value in [
        Zval::Undef,
        Zval::new_arr(),
        Zval::Ref(crate::zval::ZRef::new(Zval::Null)),
    ] {
        assert!(!initializer_accepts(&value, 0));
    }
}

#[test]
fn ordered_initializers_validate_before_acquiring_the_class() {
    let mut vm = Vm::new();
    let mut declarations = String::new();
    for count in 1..=8 {
        declarations.push_str(&format!("class Ordered{count} {{"));
        for i in 0..count {
            declarations.push_str(&format!("public $v{i};"));
        }
        declarations.push('}');
    }
    assert_eq!(vm.run_direct(&declarations), 0);
    let text = ZStr::from_slice(b"ordered");
    for count in 1..=8 {
        let name = format!("Ordered{count}");
        let ce = vm.find_class(name.as_bytes()).unwrap();
        let plan = InitPropsPlan {
            ce_ptr: std::rc::Rc::as_ptr(&ce) as usize,
            arity: count as u8,
            slots: [0, 1, 2, 3, 4, 5, 6, 7],
            kinds: [4; 8],
        };
        let value = Zval::Str(text.clone());
        let mut args = vec![&value; count];
        let object = initialized_object(&ce, &plan, &args, || ce.clone()).unwrap();
        assert_eq!(object.props.len(), count);
        assert!(
            object
                .props
                .borrow()
                .iter()
                .all(|slot| matches!(slot, Zval::Str(s) if ZStr::ptr_eq(s, &text)))
        );
        drop(object);
        args[count - 1] = &Zval::Null;
        assert!(initialized_object(&ce, &plan, &args, || panic!("invalid argument")).is_none());
        assert_eq!(text.rc_count(), 2);
    }
}

#[test]
fn shifted_initializers_copy_defaults_and_validate_before_acquiring_the_class() {
    let mut vm = Vm::new();
    let mut declarations = String::from("class BaseSlot { public $flag = false; }");
    for n in 1..=8 {
        declarations.push_str(&format!("class Shifted{n} extends BaseSlot {{"));
        for i in 0..n {
            declarations.push_str(&format!("public $p{i};"));
        }
        declarations.push('}');
    }
    assert_eq!(vm.run_direct(&declarations), 0);
    for n in 1..=8 {
        let ce = vm.find_class(format!("Shifted{n}").as_bytes()).unwrap();
        vm.init_class_defaults(&ce);
        let plan = InitPropsPlan {
            ce_ptr: std::rc::Rc::as_ptr(&ce) as usize,
            arity: n as u8,
            slots: [1, 2, 3, 4, 5, 6, 7, 8],
            kinds: [1; 8],
        };
        let values: Vec<_> = (1..=n).map(|i| Zval::Long(i as i64)).collect();
        let mut args: Vec<_> = values.iter().collect();
        let obj = initialized_object(&ce, &plan, &args, || ce.clone()).unwrap();
        let props = obj.props.borrow();
        assert_eq!(props.len(), n + 1);
        assert!(matches!(props[0], Zval::Bool(false)));
        for (i, value) in props.iter().enumerate().skip(1) {
            assert!(matches!(value, Zval::Long(v) if *v == i as i64));
        }
        let held = ce.defaults.borrow_mut();
        assert!(initialized_object(&ce, &plan, &args, || panic!("borrow conflict")).is_none());
        drop(held);
        args[n - 1] = &Zval::Null;
        assert!(initialized_object(&ce, &plan, &args, || panic!("invalid argument")).is_none());
    }
}

#[test]
fn mapped_initializers_preserve_holes_and_validate_overwritten_arguments() {
    let mut vm = Vm::new();
    assert_eq!(vm.run_direct("class MixedSlots { public $a; public int $b; public $c; public $d; public $e = 'tail'; }"), 0);
    let ce = vm.find_class(b"MixedSlots").unwrap();
    vm.init_class_defaults(&ce);
    let mut plan = InitPropsPlan {
        ce_ptr: std::rc::Rc::as_ptr(&ce) as usize,
        arity: 2,
        slots: [2, 3, 0, 0, 0, 0, 0, 0],
        kinds: [1; 8],
    };
    let args = [&Zval::Long(7), &Zval::Long(8)];
    let obj = initialized_object(&ce, &plan, &args, || ce.clone()).unwrap();
    assert!(
        matches!(&*obj.props.borrow(), [Zval::Null, Zval::Undef, Zval::Long(7), Zval::Long(8), Zval::Str(s)] if s.as_bytes() == b"tail")
    );
    plan.slots[0] = 3;
    let obj = initialized_object(&ce, &plan, &args, || ce.clone()).unwrap();
    assert!(matches!(obj.props.borrow()[3], Zval::Long(8)));
    assert!(matches!(obj.props.borrow()[2], Zval::Null));
    assert!(
        initialized_object(&ce, &plan, &[&Zval::Null, args[1]], || panic!(
            "overwritten"
        ))
        .is_none()
    );
}

#[test]
fn mapped_permutation_skips_defaults_and_publishes_only_after_validation() {
    let mut vm = Vm::new();
    assert_eq!(
        vm.run_direct("class Permuted { public $a; public $b; public $c; }"),
        0
    );
    let ce = vm.find_class(b"Permuted").unwrap();
    vm.init_class_defaults(&ce);
    let plan = InitPropsPlan {
        ce_ptr: std::rc::Rc::as_ptr(&ce) as usize,
        arity: 3,
        slots: [2, 0, 1, 0, 0, 0, 0, 0],
        kinds: [4, 2, 3, 0, 0, 0, 0, 0],
    };
    let text = ZStr::from_slice(b"value");
    let value = Zval::Str(text.clone());
    let mut args = [&value, &Zval::Bool(true), &Zval::Null];
    let mut out = Zval::Long(-1);
    let _held = ce.defaults.borrow_mut();
    let owners = std::rc::Rc::strong_count(&ce);
    // SAFETY: the class, validated slot map and arguments stay live,
    // and the independent result remains a scalar until success.
    unsafe {
        assert_eq!(
            jit_new_initialized_obj(&vm, &plan, args.as_ptr(), &mut out),
            0
        );
        assert!(matches!(out, Zval::Long(-1)));
        assert_eq!(std::rc::Rc::strong_count(&ce), owners);
        assert_eq!(text.rc_count(), 2);
        args[2] = &Zval::Double(1.5);
        assert_eq!(
            jit_new_initialized_obj(&vm, &plan, args.as_ptr(), &mut out),
            1
        );
    }
    let Zval::Obj(obj) = out else { unreachable!() };
    assert!(matches!(
        &*obj.props.borrow(),
        [Zval::Bool(true), Zval::Double(1.5), Zval::Str(s)] if ZStr::ptr_eq(s, &text)
    ));
    assert_eq!(text.rc_count(), 3);
    drop(obj);
    assert_eq!(text.rc_count(), 2);
    assert_eq!(std::rc::Rc::strong_count(&ce), owners);
}
