//! Array access, construction and object dimension caches.

use super::{PROPERTY_READ_LINES, SlowOpResult, jit_array_count, jit_positional_run};
use crate::array::{ArrayHandle, Key, ZArray};
use crate::array_storage::ArraySlot;
use crate::class::ClassId;
use crate::object::{ZObject, oflags};
use crate::opcode::{Op, OpArray, Operand};
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

/// View of a packed `ZArray` buffer returned to JIT loop pre-headers.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub(crate) struct PackedView {
    pub(crate) ptr: *mut ArraySlot<Zval>,
    pub(crate) len: usize,
}

impl PackedView {
    const MISS: Self = Self {
        ptr: std::ptr::null_mut(),
        len: 0,
    };
}

/// Bind a read-only row at the start of an iteration. The caller bounds
/// checks the source in a pinned packed view and supplies a distinct CV.
/// A miss leaves the old CV intact. On success the frame owns the row, so
/// every subsequent side exit already sees the correct array and COW count.
pub(crate) unsafe extern "C" fn jit_bind_packed_row(
    source: *const ArraySlot<Zval>,
    dst: *mut Zval,
) -> PackedView {
    let Zval::Arr(row) = (unsafe { &**source }) else {
        return PackedView::MISS;
    };
    let Some((ptr, len)) = row.jit_packed_slice_ptr() else {
        return PackedView::MISS;
    };
    if !bind_row(unsafe { &mut *dst }, row) {
        return PackedView::MISS;
    }
    PackedView { ptr, len }
}

/// Return the value in a separate word so every i64, including zero, is valid.
#[repr(C)]
pub(crate) struct RowColumn {
    hit: usize,
    value: i64,
}

#[inline]
pub(crate) fn integer_column(row: &ZArray, key: &Zval) -> Option<i64> {
    crate::vm::execute::query_plain_dimension(row, key, |v| match v {
        Zval::Long(n) => Some(*n),
        _ => None,
    })??
}

/// The caller bounds checks the outer packed view and supplies distinct
/// destination and key slots. Resolve the current key before committing the
/// assignment. A miss can therefore restart at the loop header.
pub(crate) unsafe extern "C" fn jit_bind_row_column(
    source: *const ArraySlot<Zval>,
    dst: *mut Zval,
    key: *const Zval,
) -> RowColumn {
    const MISS: RowColumn = RowColumn { hit: 0, value: 0 };
    let Zval::Arr(row) = (unsafe { &**source }) else {
        return MISS;
    };
    let Some(value) = integer_column(row, unsafe { &*key }) else {
        return MISS;
    };
    if !bind_row(unsafe { &mut *dst }, row) {
        return MISS;
    }
    RowColumn { hit: 1, value }
}

#[inline]
fn bind_row(dst: &mut Zval, row: &ArrayHandle) -> bool {
    // A cached loop may enter on the first iteration of a fresh frame.
    // Never release a last owner or write through a reference here.
    match dst {
        Zval::Arr(old) if ArrayHandle::strong_count(old) > 1 => {
            if !ArrayHandle::ptr_eq(old, row) {
                *old = row.clone();
            }
        }
        slot @ (Zval::Undef | Zval::Null | Zval::Long(_) | Zval::Bool(_) | Zval::Double(_)) => {
            *slot = Zval::Arr(row.clone());
        }
        _ => return false,
    }
    true
}

/// Resolve a loop-invariant array (or reference to array) for packed READS.
/// Returns `ptr == null` if the value is not a packed inline `ZArray`.
pub(crate) unsafe extern "C" fn jit_packed_read_view(slot: *const Zval) -> PackedView {
    let val = unsafe { &*slot };
    let view = match val {
        Zval::Arr(arr) => arr.jit_packed_slice_ptr(),
        Zval::Ref(r) => {
            if let Ok(inner) = r.0.val.try_borrow()
                && let Zval::Arr(arr) = &*inner
            {
                arr.jit_packed_slice_ptr()
            } else {
                None
            }
        }
        _ => None,
    };
    match view {
        Some((ptr, len)) => PackedView { ptr, len },
        None => PackedView::MISS,
    }
}

/// Resolve a loop-invariant array (or reference to array) for packed SCALAR WRITES.
/// Requires exclusive ownership (`strong == 1 && weak == 0`) so COW is preserved.
pub(crate) unsafe extern "C" fn jit_packed_write_view(slot: *mut Zval) -> PackedView {
    let val = unsafe { &mut *slot };
    let view = match val {
        Zval::Arr(arr) => ArrayHandle::get_mut(arr).and_then(|a| a.jit_packed_slice_ptr()),
        Zval::Ref(r) => {
            if let Ok(mut inner) = r.0.val.try_borrow_mut()
                && let Zval::Arr(arr) = &mut *inner
            {
                ArrayHandle::get_mut(arr).and_then(|a| a.jit_packed_slice_ptr())
            } else {
                None
            }
        }
        _ => None,
    };
    match view {
        Some((ptr, len)) => PackedView { ptr, len },
        None => PackedView::MISS,
    }
}

/// Fused `$arr[prefix . val] = ($arr[prefix . val] ?? default_val) + delta_val`
/// using a stack-allocated key buffer (zero heap allocation on hash hit!).
///
/// Returns:
/// - `1` on fast-path success
/// - `2` on success where `safepoint::OVERFLOW` became set (caller should advance
///   deferred key state and deopt right after the fused span)
/// - `0` on bailout with zero mutation to `arr_slot` (caller deopts to `Concat`)
pub(crate) unsafe extern "C" fn jit_hashmap_prefix_int_add(
    arr_slot: *mut Zval,
    literals: *const Zval,
    prefix_ci: usize,
    val: i64,
    default_val: i64,
    delta_val: i64,
) -> usize {
    let Zval::Str(prefix) = (unsafe { &*literals.add(prefix_ci) }) else {
        return 0;
    };
    let pbytes = prefix.as_bytes();
    let plen = pbytes.len();
    if plen > 40 {
        return 0;
    }
    let Zval::Arr(owner) = (unsafe { &mut *arr_slot }) else {
        return 0;
    };
    if ArrayHandle::strong_count(owner) != 1 {
        return 0;
    }
    let Some(arr) = ArrayHandle::get_mut(owner) else {
        return 0;
    };
    let mut kbuf = [0u8; 64];
    kbuf[..plen].copy_from_slice(pbytes);
    let total_len = if (0..10_000).contains(&val) {
        let v = val as usize;
        if v < 10 {
            kbuf[plen] = b'0' + v as u8;
            plen + 1
        } else if v < 100 {
            kbuf[plen] = b'0' + (v / 10) as u8;
            kbuf[plen + 1] = b'0' + (v % 10) as u8;
            plen + 2
        } else if v < 1000 {
            kbuf[plen] = b'0' + (v / 100) as u8;
            kbuf[plen + 1] = b'0' + ((v / 10) % 10) as u8;
            kbuf[plen + 2] = b'0' + (v % 10) as u8;
            plen + 3
        } else {
            kbuf[plen] = b'0' + (v / 1000) as u8;
            kbuf[plen + 1] = b'0' + ((v / 100) % 10) as u8;
            kbuf[plen + 2] = b'0' + ((v / 10) % 10) as u8;
            kbuf[plen + 3] = b'0' + (v % 10) as u8;
            plen + 4
        }
    } else {
        let mut ibuf = itoa::Buffer::new();
        let digits = ibuf.format(val).as_bytes();
        let dlen = digits.len();
        kbuf[plen..plen + dlen].copy_from_slice(digits);
        plen + dlen
    };
    match arr.update_or_insert_bytes_int(
        &kbuf[..total_len],
        prefix.is_valid_utf8(),
        default_val,
        delta_val,
    ) {
        0 => 0,
        1 => 1,
        _ => {
            if crate::safepoint::test(crate::safepoint::OVERFLOW) {
                2
            } else {
                1
            }
        }
    }
}

// ============================================================================
// General-Purpose Method JIT C-ABI Bridges
// ============================================================================

/// A local or implicit receiver and a literal property need no operand
/// evaluation. Build the path once, then let the normal dimension handler
/// resolve visibility, hooks, references and object offset callbacks.
pub(in crate::jit) extern "C" fn jit_property_dimension(
    vm: &mut Vm<'_>,
    fi: usize,
    ip: usize,
) -> SlowOpResult {
    use crate::opcode::Opcode;
    use crate::vm::{PathBase, Seg};

    let (next_ip, status) = vm.exec_single_op_for_jit(fi, ip, |vm, fi, cursor| {
        if vm.timer.armed()
            || crate::builtins::pcntl::asynchronous_interrupts_enabled()
            || vm.const_expr_loc.is_some()
            || vm.main_finished
            || vm.frames.len() != fi + 1
            || vm.jit_has_pending_events()
        {
            return false;
        }
        let base = match cursor.op.op1 {
            Operand::Unused => PathBase::This,
            Operand::Cv(i) => PathBase::Slot(i),
            _ => unreachable!(),
        };
        let path = &mut vm.frame_cold_mut(fi).path;
        path.base = base;
        path.segs.clear();
        // Allocating cold storage or releasing an old path can request a
        // safepoint. In that case only PATH_BEGIN has committed.
        if vm.jit_has_pending_events() {
            return true;
        }
        // One segment fits inline. Reading a literal cannot enter PHP.
        let name = vm.rd(fi, cursor.ops[ip + 1].op2);
        vm.frames[fi].cold_mut().path.segs.push(Seg::Obj(name));
        cursor.ip = ip + 2;
        cursor.op = &cursor.ops[cursor.ip];
        cursor.timeout_countdown -= 2;
        vm.frames[fi].ip = cursor.ip as u32 + 1;
        if cursor.op.code == Opcode::UnsetDim {
            vm.op_unset_dim(fi, cursor.op);
        } else {
            vm.op_assign_dim(fi, cursor.op, cursor.ip);
        }
        true
    });
    SlowOpResult { next_ip, status }
}

/// Return `1` if the `Zval::Arr` at `arr_ptr` is non-empty, `0` if empty.
pub(crate) unsafe extern "C" fn jit_arr_is_nonempty(arr_ptr: usize) -> usize {
    let borrowed =
        std::mem::ManuallyDrop::new(unsafe { std::mem::transmute::<usize, ArrayHandle>(arr_ptr) });
    usize::from(!borrowed.is_empty())
}

/// Compare flat arrays in insertion order. Even after a mismatch, check
/// every bucket before native cleanup can release the last temporary owner.
/// References, nested arrays and possible destructors need the VM.
pub(in crate::jit) extern "C" fn jit_array_identity(left: &Zval, right: &Zval) -> usize {
    let (Zval::Arr(a), Zval::Arr(b)) = (left, right) else {
        return 2;
    };
    // Bound speculative work on sparse arrays and early mismatches.
    if a.len() != b.len() || a.used() > 16 || b.used() > 16 {
        return 2;
    }
    let mut equal = true;
    for ((ka, va), (kb, vb)) in a.iter().zip(b.iter()) {
        equal &= *ka == *kb;
        equal &= match (&*va, &*vb) {
            (Zval::Null, Zval::Null) => true,
            (Zval::Long(x), Zval::Long(y)) => x == y,
            (Zval::Double(x), Zval::Double(y)) => x == y,
            (Zval::Bool(x), Zval::Bool(y)) => x == y,
            (Zval::Str(x), Zval::Str(y)) => x == y,
            _ => return 2,
        };
    }
    // An array is identical to itself even if a bucket contains NaN.
    usize::from(equal || ArrayHandle::ptr_eq(a, b))
}

/// A non-array or a final temporary needs the ordinary comparison path.
pub(in crate::jit) extern "C" fn jit_empty_array_identity(value: &Zval, temporary: usize) -> usize {
    if temporary != 0 && !matches!(value, Zval::Arr(array) if ArrayHandle::strong_count(array) > 1)
    {
        return 2;
    }
    match jit_array_count(value) {
        -1 => 2,
        len => usize::from(len == 0),
    }
}

/// Fast leaf `$container[$key] ?? $fallback` for `VirtualInterOp::CoalesceThisPropDim`.
/// Avoids cloning `$container`, returns in O(1) on empty arrays, and writes the
/// coalesced result into `*out`. Returns `1` on hit, `0` on bailout.
pub(crate) unsafe extern "C" fn jit_coalesce_dim(
    container: *const Zval,
    key: *const Zval,
    fallback: *const Zval,
    out: *mut Zval,
) -> usize {
    let c = unsafe { &*container };
    let fb = unsafe { &*fallback };
    if matches!(fb, Zval::Undef | Zval::Ref(_) | Zval::Indirect(_)) {
        return 0;
    }
    // Unlike FETCH_DIM_R, this destination may already own a value.
    // Finish the borrowed lookup before releasing that owner.
    let mut copy = std::mem::MaybeUninit::uninit();
    let found = match c {
        Zval::Arr(arr) => copy_dimension::<true, true>(arr, unsafe { &*key }, &mut copy),
        Zval::Null | Zval::Undef => DimensionCopy::Missing,
        _ => return 0,
    };
    let value = match found {
        // SAFETY: only Hit initializes the copy, including dereferenced hits.
        DimensionCopy::Hit => unsafe { copy.assume_init() },
        DimensionCopy::Missing => crate::kernel::vec::clone_slot(fb),
        DimensionCopy::Unsupported => return 0,
    };
    unsafe { *out = value };
    1
}

// Match the guarded-read ABI so it can return the lookup status directly.
enum DimensionCopy {
    Unsupported = 0,
    Hit = 1,
    Missing = 2,
}

/// Classify the key once and write directly into `out` without staging an
/// intermediate owned `Zval`. Keep reference dereferencing cold so the hot
/// non-reference lookup stays small and free of `ZRef` borrow glue.
#[inline(always)]
fn copy_slot<const ISSET: bool>(
    value: &Zval,
    out: &mut std::mem::MaybeUninit<Zval>,
) -> DimensionCopy {
    out.write(match value {
        Zval::Str(text) => Zval::Str(text.clone()),
        Zval::Null | Zval::Undef if ISSET => return DimensionCopy::Missing,
        Zval::Ref(reference) => return copy_ref::<ISSET>(reference, out),
        other => crate::kernel::vec::clone_slot(other),
    });
    DimensionCopy::Hit
}

#[cold]
#[inline(never)]
fn copy_ref<const ISSET: bool>(
    reference: &crate::zval::ZRef,
    out: &mut std::mem::MaybeUninit<Zval>,
) -> DimensionCopy {
    let inner = reference.borrow();
    if ISSET && inner.is_null() {
        return DimensionCopy::Missing;
    }
    out.write(crate::kernel::vec::clone_slot(&inner));
    DimensionCopy::Hit
}

#[inline(always)]
fn copy_dimension<const ISSET: bool, const ALLOW_BOOL: bool>(
    array: &ZArray,
    key: &Zval,
    out: &mut std::mem::MaybeUninit<Zval>,
) -> DimensionCopy {
    let index = match key {
        Zval::Str(name) => {
            return array
                .query_string_offset(
                    name,
                    #[inline(always)]
                    |value| copy_slot::<ISSET>(value, out),
                )
                .unwrap_or(DimensionCopy::Missing);
        }
        Zval::Long(index) => *index,
        // Coalescing also accepts bools. Null still needs the VM diagnostic.
        Zval::Bool(b) if ALLOW_BOOL => i64::from(*b),
        _ => return DimensionCopy::Unsupported,
    };
    array
        .query_int(
            index,
            #[inline(always)]
            |value| copy_slot::<ISSET>(value, out),
        )
        .unwrap_or(DimensionCopy::Missing)
}

/// Read a dimension without observable side effects. List reads require an array.
/// A miss leaves the operands and output untouched for the interpreter.
pub(crate) extern "C" fn jit_fetch_dim_r(
    container: &Zval,
    key: &Zval,
    out: &mut std::mem::MaybeUninit<Zval>,
    flags: usize,
) -> usize {
    if let Zval::Arr(array) = container {
        return match copy_dimension::<false, false>(array, key, out) {
            DimensionCopy::Hit => 1,
            DimensionCopy::Unsupported if key.is_ref() => {
                fetch_other_dimension(container, key, out, flags)
            }
            DimensionCopy::Missing if flags & 1 != 0 => {
                out.write(Zval::Null);
                1
            }
            DimensionCopy::Missing | DimensionCopy::Unsupported => 0,
        };
    }
    fetch_other_dimension(container, key, out, flags)
}

/// References, string offsets and scalar reads need the VM's query rules.
#[inline(never)]
fn fetch_other_dimension(
    container: &Zval,
    key: &Zval,
    out: &mut std::mem::MaybeUninit<Zval>,
    flags: usize,
) -> usize {
    if flags & 2 != 0 && !matches!(container, Zval::Arr(_)) {
        return 0;
    }
    let kind = if flags & 1 == 0 {
        crate::vm::execute::DimensionRead::Read
    } else {
        crate::vm::execute::DimensionRead::Silent
    };
    // A silent offset on a non-string scalar is absent. An undefined key
    // can still invoke an error handler that replaces the container.
    if flags == 1
        && matches!(
            container,
            Zval::Undef | Zval::Null | Zval::Bool(_) | Zval::Long(_) | Zval::Double(_)
        )
        && matches!(key, Zval::Long(_) | Zval::Str(_))
    {
        out.write(Zval::Null);
        return 1;
    }
    let Some(value) = kind.query(container, key) else {
        return 0;
    };
    out.write(value);
    1
}

/// Keep reference classification and borrow guards off the plain array path.
/// Reading an existing array preserves any typed property source on the cell;
/// only a busy borrow or non-array leaves the opcode for the VM.
#[cold]
#[inline(never)]
fn read_referenced_array<T: Default>(container: &Zval, read: impl FnOnce(&ZArray) -> T) -> T {
    if let Zval::Ref(r) = container
        && let Ok(inner) = r.0.val.try_borrow()
        && let Zval::Arr(array) = &*inner
    {
        return read(array);
    }
    T::default()
}

/// Like `jit_fetch_dim_r`, leave the output untouched on fallback. Test the
/// borrowed value so empty() needs no temporary owner or extra destructor.
pub(crate) unsafe extern "C" fn jit_isset_dim<const EMPTY: bool>(
    container: *const Zval,
    key: *const Zval,
    out: *mut Zval,
) -> usize {
    // SAFETY: the emitter keeps both operands live through the query.
    let (container, key) = unsafe { (&*container, &*key) };
    let query =
        |array: &ZArray| crate::vm::execute::query_plain_dimension_predicate(array, key, EMPTY);
    let result = match container {
        Zval::Arr(array) => query(array),
        other => read_referenced_array(other, query),
    };
    let Some(value) = result else {
        return 0;
    };
    unsafe { out.write(Zval::Bool(value)) };
    1
}

/// A guarded read returns 1 with an owned value, 2 for the missing
/// branch, or 0 to retry the original test. Only a hit writes the output.
pub(crate) extern "C" fn jit_guarded_dim<const ISSET: bool>(
    container: &Zval,
    key: &Zval,
    out: &mut std::mem::MaybeUninit<Zval>,
) -> usize {
    let Zval::Arr(array) = container else {
        return read_referenced_array(container, |array| {
            copy_dimension::<ISSET, false>(array, key, out) as usize
        });
    };
    copy_dimension::<ISSET, false>(array, key, out) as usize
}

/// Missing keys produce false and null-valued entries produce true.
/// Only unsupported operands defer to the interpreter without writing a result.
pub(crate) unsafe extern "C" fn jit_array_key_exists(
    container: *const Zval,
    key: *const Zval,
    out: *mut Zval,
) -> usize {
    let array = unsafe { &*container };
    let key = unsafe { &*key };
    let Some(value) = crate::vm::execute::array_key_exists_fast(array, key) else {
        return 0;
    };
    unsafe { out.write(Zval::Bool(value)) };
    1
}

/// The compiled dimension site fixes the property name and lexical scope.
#[derive(Default)]
pub(crate) struct ObjDimPic {
    entries: [Option<(ClassId, u32)>; PROPERTY_READ_LINES],
}

#[inline(always)]
fn resolve_obj_dim_slot(
    o: &ZObject,
    name_ptr: *const ZStr,
    scope_plus_1: usize,
    pic: &mut ObjDimPic,
) -> Option<usize> {
    if o.ce.has_internal_property_handlers
        || o.flags.get()
            & (oflags::LAZY_GHOST | oflags::LAZY_PROXY | oflags::LAZY_UNINIT | oflags::PROPS_FROZEN)
            != 0
    {
        return None;
    }
    let entry = &mut pic.entries[o.ce.id as usize % PROPERTY_READ_LINES];
    let slot = if let Some((id, slot)) = *entry
        && id == o.ce.id
    {
        slot as usize
    } else {
        let name = unsafe { &*name_ptr };
        let scope = scope_plus_1.checked_sub(1).map(|id| id as ClassId);
        let info = o.ce.props.get(name)?;
        if info.is_static()
            || info.is_readonly()
            || info.has_hooks()
            || info.is_virtual()
            || info.flags & (crate::func::acc::PRIVATE_SET | crate::func::acc::PROTECTED_SET) != 0
        {
            return None;
        }
        let accessible = info.visibility() == crate::func::acc::PUBLIC
            || scope == Some(info.ce)
            || (info.visibility() == crate::func::acc::PROTECTED
                && scope.is_some_and(|s| {
                    let sc = crate::class::class_by_id(s);
                    let decl = crate::class::class_by_id(info.ce);
                    sc.is_subclass_of_name(&decl.lcname) || decl.is_subclass_of_name(&sc.lcname)
                }));
        if !accessible {
            return None;
        }
        if let Some(ty) = &info.ty
            && ty.mask & crate::types::mask::ARRAY == 0
        {
            return None;
        }
        *entry = Some((o.ce.id, info.slot));
        info.slot as usize
    };
    if slot < 8 {
        if (o.slot_flags_inline.get() >> (slot * 4)) & 0xF != 0 {
            return None;
        }
    } else if o.flags.get() & oflags::HAS_OVERFLOW_SLOT_FLAGS != 0 {
        return None;
    }
    Some(slot)
}

/// Fast `$obj->prop[$k] = $v` / `$obj->prop[] = $v` with cached declared slots.
/// `tagged_pic` packs `move_rhs` in bit 63 and `*mut ObjDimPic` in bits `0..63`.
/// Returns `1` = ok, `0` = miss (run slow path), `2` = mutated + overflow pending.
pub(crate) unsafe extern "C" fn jit_assign_obj_dim_pic(
    obj_slot: *const Zval,
    name_ptr: *const ZStr,
    scope_plus_1: usize,
    key_or_null: *const Zval,
    rhs_slot: *mut Zval,
    tagged_pic: usize,
) -> usize {
    let Zval::Obj(o) = (unsafe { &*obj_slot }) else {
        return 0;
    };
    let move_rhs = tagged_pic >> 63;
    let pic = unsafe { &mut *((tagged_pic & !(1usize << 63)) as *mut ObjDimPic) };
    let Some(slot) = resolve_obj_dim_slot(o, name_ptr, scope_plus_1, pic) else {
        return 0;
    };
    let Ok(mut props) = o.props.try_borrow_mut() else {
        return 0;
    };
    let container = &mut props[slot] as *mut Zval;
    unsafe { jit_assign_dim(container, key_or_null, rhs_slot, move_rhs) }
}

/// Fast `unset($obj->prop[$k])` with cached declared slots.
/// Returns `1` = ok, `0` = miss (run slow path), `2` = mutated + overflow pending.
pub(crate) unsafe extern "C" fn jit_unset_obj_dim_pic(
    obj_slot: *const Zval,
    name_ptr: *const ZStr,
    scope_plus_1: usize,
    key: *const Zval,
    pic_ptr: *mut ObjDimPic,
) -> usize {
    let Zval::Obj(o) = (unsafe { &*obj_slot }) else {
        return 0;
    };
    let pic = unsafe { &mut *pic_ptr };
    let Some(slot) = resolve_obj_dim_slot(o, name_ptr, scope_plus_1, pic) else {
        return 0;
    };
    let Ok(mut props) = o.props.try_borrow_mut() else {
        return 0;
    };
    let container = &mut props[slot] as *mut Zval;
    unsafe { jit_unset_dim(container, key) }
}

/// Replacing a one-element list of scalars cannot trigger a PHP destructor,
/// even if the bucket owns its last handle. Keep the check local to writes
/// that retire the displaced value after releasing the table borrow.
#[inline(always)]
fn can_replace_dimension(value: &Zval) -> bool {
    crate::vm::execute::can_release_slot(value)
        || matches!(value, Zval::Arr(a) if scalar_singleton(a))
}

// Keep the final-owner probe out of both keyed write paths.
#[inline(never)]
fn scalar_singleton(array: &ZArray) -> bool {
    array.is_packed()
        && array.used() == 1
        && array.query_int(0, crate::vm::execute::slot_is_safe_overwrite) == Some(true)
}

/// A by-reference builtin can leave an ordinary array property wrapped.
/// A value read copies the array handle, never the reference itself.
pub(crate) extern "C" fn jit_read_array_reference(slot: &Zval, dst: &mut Zval) -> usize {
    let Zval::Ref(r) = slot else { return 0 };
    let Ok(value) = r.0.val.try_borrow() else {
        return 0;
    };
    let Zval::Arr(array) = &*value else { return 0 };
    *dst = Zval::Arr(array.clone());
    1
}

// Locals and properties can remain wrapped after a by-reference send.
// Mutate only an existing array, preserving aliases and type sources.
// Return owned results so a self-reference is read after the borrow ends.
pub(super) fn with_array_mut<T>(
    value: &mut Zval,
    op: impl FnOnce(&mut ArrayHandle) -> T,
) -> Option<T> {
    let mut inner;
    let value = if let Zval::Ref(r) = value {
        inner = r.0.val.try_borrow_mut().ok()?;
        &mut *inner
    } else {
        value
    };
    let Zval::Arr(owner) = value else {
        return None;
    };
    Some(op(owner))
}

#[cfg(test)]
thread_local! {
    static TEST_REFERENCE_WRITES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(crate) fn test_reference_writes() -> usize {
    TEST_REFERENCE_WRITES.get()
}

/// The key and RHS are distinct from the container but may share a CV.
/// Neither writer dereferences a key or RHS that aliases this reference.
/// Mutating elements of an existing array preserves its `array` type and any
/// typed property sources attached to the reference cell.
#[cold]
#[inline(never)]
fn write_referenced_array(
    container: &Zval,
    write: impl FnOnce(&mut ArrayHandle) -> usize,
) -> usize {
    if let Zval::Ref(r) = container
        && let Ok(mut inner) = r.0.val.try_borrow_mut()
        && let Zval::Arr(owner) = &mut *inner
    {
        let status = write(owner);
        #[cfg(test)]
        if status != 0 {
            TEST_REFERENCE_WRITES.set(TEST_REFERENCE_WRITES.get() + 1);
        }
        return status;
    }
    0
}

/// Assign a dimension of an array or an array held by a reference.
/// Return 0 before mutation on a miss, 1 on success or 2 for pending overflow.
pub(crate) unsafe extern "C" fn jit_assign_dim(
    container: *mut Zval,
    key_or_null: *const Zval,
    rhs_slot: *mut Zval,
    move_rhs: usize,
) -> usize {
    if std::ptr::eq(container, rhs_slot) || std::ptr::eq(container, key_or_null) {
        return 0;
    }
    // SAFETY: the emitter keeps the key and RHS live until a successful
    // write. The checks above exclude overlap with the writable container.
    let assign = |owner: &mut ArrayHandle| unsafe {
        assign_array_dim(owner, key_or_null, rhs_slot, move_rhs)
    };
    match unsafe { &mut *container } {
        Zval::Arr(owner) => assign(owner),
        other => write_referenced_array(other, assign),
    }
}

unsafe fn assign_array_dim(
    owner: &mut ArrayHandle,
    key_or_null: *const Zval,
    rhs_slot: *mut Zval,
    move_rhs: usize,
) -> usize {
    if matches!(
        unsafe { &*rhs_slot },
        Zval::Undef | Zval::Ref(_) | Zval::Indirect(_)
    ) {
        return 0;
    }
    // The emitter may reuse a CV for the key and value, but a moved TMP
    // must stay distinct from the borrowed key until insertion completes.
    if move_rhs != 0 && std::ptr::eq(rhs_slot, key_or_null) {
        return 0;
    }
    let key = unsafe { key_or_null.as_ref() };
    let produce = move || {
        if move_rhs != 0 {
            unsafe { std::mem::take(&mut *rhs_slot) }
        } else {
            crate::kernel::vec::clone_slot(unsafe { &*rhs_slot })
        }
    };
    let ok = if let Some(array) = ArrayHandle::get_mut(owner) {
        match key {
            None => {
                // A reserved packed append has no displaced owner. The
                // producer runs only after the next index and capacity fit.
                array.push_reserved(produce) || {
                    let next = array.next_index();
                    next != i64::MAX && array.try_set_int_releasable(next, produce, |_| false)
                }
            }
            Some(key) => {
                // Keep numeric strings on the same integer writer as longs.
                let offset = match key {
                    Zval::Long(i) => Ok(*i),
                    Zval::Str(s) => crate::array::numeric_key(s).ok_or(s),
                    _ => return 0,
                };
                match offset {
                    Ok(i) => array.try_set_int_releasable(i, produce, can_replace_dimension),
                    Err(s) => array.try_set_zstr_releasable(s, produce, can_replace_dimension),
                }
            }
        }
    } else {
        assign_shared_dim(owner, key, produce)
    };
    if !ok {
        return 0;
    }
    1 + usize::from(crate::safepoint::test(crate::safepoint::OVERFLOW))
}

/// Keep the separating copy off the unique writer's stack. An append can
/// reserve its new hash bucket during the copy just like a keyed insertion,
/// but must never displace a live bucket or consume its RHS on a miss.
#[inline(never)]
fn assign_shared_dim(
    owner: &mut ArrayHandle,
    key: Option<&Zval>,
    produce: impl FnOnce() -> Zval,
) -> bool {
    let append = key.is_none();
    let key = match key {
        None => {
            let next = owner.next_index();
            if next == i64::MAX {
                return false;
            }
            Key::Int(next)
        }
        Some(Zval::Long(i)) => Key::Int(*i),
        Some(Zval::Str(s)) => Key::from_zstr(s),
        _ => return false,
    };
    // A separating copy retains the original bucket in the source table.
    // Replacing its array copy cannot release the last child owner, even
    // when that child was unique before the copy. Weak-only detachment
    // moves the table and still needs the ordinary release check.
    let copies_table = ArrayHandle::strong_count(owner) > 1;
    owner.try_set_shared_releasable(key, produce, |old| {
        !append && ((copies_table && matches!(old, Zval::Arr(_))) || can_replace_dimension(old))
    })
}

pub(crate) unsafe extern "C" fn jit_unset_dim(container: *mut Zval, key: *const Zval) -> usize {
    if std::ptr::eq(container, key) {
        return 0;
    }
    // SAFETY: the live key is disjoint from the writable container.
    let (container, key) = unsafe { (&mut *container, &*key) };
    match container {
        Zval::Arr(owner) => unset_array_dim(owner, key),
        other => write_referenced_array(other, |owner| unset_array_dim(owner, key)),
    }
}

#[inline(always)]
fn unset_array_dim(owner: &mut ArrayHandle, key: &Zval) -> usize {
    match key {
        Zval::Str(name) => {
            // numeric_key inlines the prefix check and keeps decimal parsing
            // out of the ordinary string path.
            if let Some(index) = crate::array::numeric_key(name) {
                return unset_integer(owner, index);
            }
            // Reuse the string probe for both in-place and separating removal.
            if !owner.try_remove_zstr_releasable(name, crate::vm::execute::can_release_slot) {
                return 0;
            }
            1 + usize::from(crate::safepoint::test(crate::safepoint::OVERFLOW))
        }
        Zval::Long(index) => unset_integer(owner, *index),
        _ => 0,
    }
}

// Keep the packed singleton and general integer COW paths off the string probe.
#[inline(never)]
fn unset_integer(owner: &mut ArrayHandle, index: i64) -> usize {
    if let Some(arr) = ArrayHandle::get_mut(owner) {
        if !arr.try_remove_int_releasable(index, crate::vm::execute::can_release_slot) {
            return 0;
        }
    } else if index != 0 || !owner.try_unset_shared_singleton() {
        match owner.query_int(index, crate::vm::execute::can_release_slot) {
            Some(false) => return 0,
            None => return 1,
            Some(true) => {}
        }
        ArrayHandle::make_mut(owner).remove(&Key::Int(index));
    }
    if crate::safepoint::test(crate::safepoint::OVERFLOW) {
        return 2;
    }
    1
}

/// Fill fresh buckets directly from a verified literal prefix. All fallible
/// reads precede the first move so an undefined CV can still warn at its own
/// opcode with the preceding elements already visible to the VM.
///
/// # Safety
/// The caller supplies the active frame's slots and its immutable op array.
/// array_prefix proved that keys are absent or distinct nonnumeric strings,
/// each temporary moves once, and the guarded destination is separate.
pub(in crate::jit) unsafe extern "C" fn jit_array_prefix<const KEYED: bool>(
    slots: *mut Zval,
    oa: &OpArray,
    start: usize,
    end: usize,
) -> usize {
    let slots = unsafe { std::slice::from_raw_parts_mut(slots, oa.num_slots as usize) };
    build_array_prefix::<KEYED>(slots, oa, start, end)
}

#[inline(always)]
fn build_array_prefix<const KEYED: bool>(
    slots: &mut [Zval],
    oa: &OpArray,
    start: usize,
    end: usize,
) -> usize {
    let ops = &oa.ops[start..end];
    if !crate::mem::has_reference_headroom()
        || crate::builtins::pcntl::asynchronous_interrupts_enabled()
        || ops.iter().any(|op| {
            matches!(op.op1, Operand::Cv(i) | Operand::Tmp(i)
            if matches!(slots[i as usize], Zval::Undef | Zval::Ref(_) | Zval::Indirect(_)))
        })
    {
        return 0;
    }
    let mut value = |op: &Op| match op.op1 {
        Operand::Const(i) => crate::kernel::vec::clone_slot(&oa.literals[i as usize]),
        Operand::Cv(i) => crate::kernel::vec::clone_slot(&slots[i as usize]),
        Operand::Tmp(i) => std::mem::take(&mut slots[i as usize]),
        _ => unreachable!(),
    };
    let array = if KEYED {
        let capacity = ((ops[0].ext >> 1) as usize).max(ops.len());
        ZArray::from_unique_str_keys(
            capacity,
            ops.iter().map(|op| {
                let Operand::Const(i) = op.op2 else {
                    unreachable!()
                };
                let Zval::Str(key) = &oa.literals[i as usize] else {
                    unreachable!()
                };
                (key.clone(), value(op))
            }),
        )
    } else {
        ZArray::from_exact_values(ops.iter().map(value))
    };
    let Operand::Tmp(dst) = ops[0].result else {
        unreachable!()
    };
    slots[dst as usize] = Zval::arr(array);
    #[cfg(test)]
    crate::jit::TEST_ARRAY_PREFIXES.set(crate::jit::TEST_ARRAY_PREFIXES.get() + 1);
    1 + usize::from(crate::safepoint::test(crate::safepoint::OVERFLOW))
}

/// Build a literal and send its entire positional tail in one bridge.
/// On a miss the first array opcode still owns every input. After a
/// successful build, even a by-reference fallback resumes at SEND.
pub(in crate::jit) extern "C" fn jit_send_array<const KEYED: bool>(
    vm: &mut Vm<'_>,
    fi: usize,
    start: usize,
    send: usize,
    next: usize,
    call: &Op,
) -> SlowOpResult {
    let frame = &mut vm.frames[fi];
    let oa = frame.oa.as_ref().unwrap();
    match build_array_prefix::<KEYED>(&mut frame.slots, oa, start, send) {
        0 => {
            let (next_ip, status) = vm.exec_single_op_for_jit(fi, start, Vm::try_jit_dispatch);
            SlowOpResult { next_ip, status }
        }
        1 => {
            #[cfg(test)]
            crate::jit::TEST_ARRAY_SENDS.set(crate::jit::TEST_ARRAY_SENDS.get() + 1);
            jit_positional_run::<false>(vm, fi, send, next, Some(call))
        }
        _ => SlowOpResult {
            next_ip: send,
            status: 1,
        },
    }
}

/// Build a packed positional argument. Validate every element before
/// moving temporary owners so a miss can replay the full expression.
///
/// # Safety
/// The emitter supplies count readable pointers and a disjoint scalar TMP.
/// Each set bit denotes a unique writable temporary produced by this plan.
pub(in crate::jit) unsafe extern "C" fn jit_packed_argument(
    args: *const *mut Zval,
    count: usize,
    out: *mut Zval,
    moves: usize,
) -> usize {
    let inputs = unsafe { std::slice::from_raw_parts(args, count) };
    if !crate::mem::has_reference_headroom()
        || crate::builtins::pcntl::asynchronous_interrupts_enabled()
        || inputs.iter().any(|&ptr| {
            !matches!(
                unsafe { &*ptr },
                Zval::Null | Zval::Long(_) | Zval::Bool(_) | Zval::Double(_) | Zval::Str(_)
            )
        })
    {
        return 0;
    }
    let list = ZArray::from_exact_values(inputs.iter().enumerate().map(|(index, &ptr)| {
        if moves & (1 << index) != 0 {
            std::mem::take(unsafe { &mut *ptr })
        } else {
            crate::kernel::vec::clone_slot(unsafe { &*ptr })
        }
    }));
    unsafe { out.write(Zval::arr(list)) };
    usize::from(!crate::mem::overflow_pending())
}

/// Fast `InitArray` (empty or 1 plain element).
/// Returns `1` = ok, `0` = slow path, `2` = allocated + overflow pending.
pub(crate) unsafe extern "C" fn jit_init_array(
    key_or_null: *const Zval,
    val_or_null: *mut Zval,
    move_val: usize,
    out: *mut Zval,
) -> usize {
    let body = if val_or_null.is_null() {
        crate::array::ZArray::new()
    } else {
        let vref = unsafe { &*val_or_null };
        if matches!(vref, Zval::Undef | Zval::Ref(_) | Zval::Indirect(_)) {
            return 0;
        }
        let key = if key_or_null.is_null() {
            None
        } else {
            match unsafe { &*key_or_null } {
                Zval::Long(i) => Some(Key::Int(*i)),
                Zval::Str(s) => Some(Key::from_zstr(s)),
                _ => return 0,
            }
        };
        let val = if move_val != 0 {
            unsafe { std::mem::take(&mut *val_or_null) }
        } else {
            vref.clone()
        };
        // Explicit zero (including "0") is the same dense list as [v].
        // Keep the compact singleton hash allocation for string keys.
        match key {
            None | Some(Key::Int(0)) => ZArray::from_exact_values(std::iter::once(val)),
            Some(k) => {
                let mut body = ZArray::new();
                body.set(k, val);
                body
            }
        }
    };
    // INIT_ARRAY supplies Undef scratch. Virtual calls guard all produced
    // temporaries as non-owning scalars before evaluating their operands.
    debug_assert!(matches!(
        unsafe { &*out },
        Zval::Undef | Zval::Null | Zval::Bool(_) | Zval::Long(_) | Zval::Double(_)
    ));
    unsafe { out.write(Zval::arr(body)) };
    1 + usize::from(crate::safepoint::test(crate::safepoint::OVERFLOW))
}

/// Fast `AddArrayElement` onto a freshly-built `Zval::Arr` temporary.
/// Returns `1` = ok, `0` = slow path, `2` = mutated + overflow pending.
pub(crate) unsafe extern "C" fn jit_add_array_elem(
    arr_slot: *mut Zval,
    key_or_null: *const Zval,
    val_slot: *mut Zval,
    move_val: usize,
) -> usize {
    let Zval::Arr(owner) = (unsafe { &mut *arr_slot }) else {
        return 0;
    };
    // The literal owns its table. Use the same single-probe replacement
    // and deferred operand transfer as a dimension assignment.
    unsafe { assign_array_dim(owner, key_or_null, val_slot, move_val) }
}

#[test]
fn dimension_copies_retain_promoted_owners_and_limit_boolean_offsets_to_coalesce() {
    use std::mem::MaybeUninit;

    let _request = crate::RequestGuard::begin();
    let text = ZStr::from_slice(b"payload");
    let child = ArrayHandle::new(ZArray::new());
    let rows = ArrayHandle::new(ZArray::from_list(vec![
        Zval::Str(text.clone()),
        Zval::Arr(child.clone()),
    ]));
    let container = Zval::Arr(rows.clone());
    let _read = rows.get_int(0).unwrap();
    let mut out = MaybeUninit::new(Zval::Long(-1));
    let key = Zval::Bool(true);
    assert_eq!(jit_fetch_dim_r(&container, &key, &mut out, 1), 0);
    assert_eq!(jit_guarded_dim::<true>(&container, &key, &mut out), 0);
    // SAFETY: the misses preserve the sentinel. Each later hit initializes
    // one owner, consumed before the next lookup.
    unsafe {
        assert!(matches!(out.assume_init_ref(), Zval::Long(-1)));
        assert_eq!(jit_fetch_dim_r(&container, &Zval::str("0"), &mut out, 0), 1);
        assert_eq!(text.rc_count(), 3);
        assert!(matches!(out.assume_init(), Zval::Str(s) if ZStr::ptr_eq(&s, &text)));
        assert_eq!(text.rc_count(), 2);
        let mut out = MaybeUninit::uninit();
        assert_eq!(
            jit_guarded_dim::<true>(&container, &Zval::Long(1), &mut out),
            1
        );
        assert!(matches!(out.assume_init(), Zval::Arr(a) if ArrayHandle::ptr_eq(&a, &child)));
        let mut dst = Zval::Long(0);
        assert_eq!(jit_coalesce_dim(&container, &key, &Zval::Null, &mut dst), 1);
        assert!(matches!(dst, Zval::Arr(a) if ArrayHandle::ptr_eq(&a, &child)));
    }
    assert_eq!(ArrayHandle::strong_count(&child), 2);
}

#[test]
fn separating_writes_keep_nested_owners_and_decline_weak_only_replacement() {
    let _request = crate::RequestGuard::begin();
    let child = Zval::arr(ZArray::from_list(vec![Zval::Long(1), Zval::Long(2)]));
    let mut owner = ArrayHandle::new(ZArray::from_list(vec![child]));
    let weak = ArrayHandle::downgrade(&owner);
    let mut rhs = Zval::str("moved");
    let key = Zval::str("0");
    // SAFETY: both input slots are distinct from the writable owner.
    unsafe {
        assert_eq!(assign_array_dim(&mut owner, &key, &mut rhs, 1), 0);
        assert!(matches!(&rhs, Zval::Str(_)));
        let original = weak.upgrade().unwrap();
        assert_eq!(assign_array_dim(&mut owner, &key, &mut rhs, 1), 1);
        assert!(rhs.is_undef());
        assert_eq!(
            original.query_int(0, |v| matches!(v, Zval::Arr(a) if a.len() == 2)),
            Some(true)
        );
        assert_eq!(
            owner.query_int(0, |v| matches!(v, Zval::Str(s) if s.as_bytes() == b"moved")),
            Some(true)
        );
        for (key, expected) in [
            (Zval::str("01"), 4),
            (Zval::str("0"), 5),
            (Zval::Long(1), 6),
        ] {
            rhs = Zval::Long(expected);
            assert_eq!(assign_array_dim(&mut owner, &key, &mut rhs, 0), 1);
            assert!(matches!(rhs, Zval::Long(n) if n == expected));
        }
        assert_eq!(
            owner.query_str(b"01", |v| matches!(v, Zval::Long(4))),
            Some(true)
        );
        assert_eq!(
            owner.query_int(0, |v| matches!(v, Zval::Long(5))),
            Some(true)
        );
        assert_eq!(
            owner.query_int(1, |v| matches!(v, Zval::Long(6))),
            Some(true)
        );
    }
}

#[test]
fn dimension_queries_write_only_on_hit_and_separate_only_on_removal() {
    use crate::zval::ZRef;
    use std::mem::MaybeUninit;

    let _request = crate::RequestGuard::begin();
    let array = ArrayHandle::new(ZArray::from_list(vec![
        Zval::Ref(ZRef::new(Zval::Null)),
        Zval::Long(42),
    ]));
    let mut container = Zval::Arr(array.clone());
    let mut out = MaybeUninit::new(Zval::Long(-1));
    assert_eq!(
        jit_guarded_dim::<true>(&container, &Zval::Long(0), &mut out),
        2
    );
    assert_eq!(
        jit_guarded_dim::<false>(&container, &Zval::Long(2), &mut out),
        2
    );
    assert_eq!(
        jit_fetch_dim_r(&container, &Zval::Bool(false), &mut out, 0),
        0
    );
    // The scratch slot was initialized before all three misses.
    assert!(matches!(unsafe { out.assume_init_ref() }, Zval::Long(-1)));
    assert_eq!(
        jit_guarded_dim::<false>(&container, &Zval::Long(0), &mut out),
        1
    );
    assert!(matches!(unsafe { out.assume_init_ref() }, Zval::Null));
    let key = Zval::Str(ZStr::from("1"));
    assert_eq!(jit_fetch_dim_r(&container, &key, &mut out, 0), 1);
    assert!(matches!(unsafe { out.assume_init() }, Zval::Long(42)));

    assert_eq!(unsafe { jit_unset_dim(&mut container, &Zval::Long(99)) }, 1);
    assert_eq!(ArrayHandle::strong_count(&array), 2);
    assert_eq!(unsafe { jit_unset_dim(&mut container, &key) }, 1);
    assert_eq!(ArrayHandle::strong_count(&array), 1);
    assert!(array.contains_int(1));
    assert!(matches!(container, Zval::Arr(a) if !a.contains_int(1)));
}

#[test]
fn dimension_offsets_keep_exact_strings_distinct_from_decimal_keys() {
    use crate::zval::ZRef;
    use std::mem::MaybeUninit;

    let _request = crate::RequestGuard::begin();
    let mut table = ZArray::new();
    table.set(Key::from("field"), Zval::Long(11));
    table.set(Key::from("01"), Zval::Long(12));
    table.set(Key::Int(1), Zval::Long(13));
    table.set(Key::Int(-5), Zval::Long(14));
    table.set(Key::from("x\0y"), Zval::Ref(ZRef::new(Zval::Long(15))));
    let original = Zval::arr(table);
    let mut container = original.clone();
    let mut out = MaybeUninit::uninit();
    for (key, expected) in [
        (Zval::Str(ZStr::from("field")), 11),
        (Zval::Long(1), 13),
        (Zval::Str(ZStr::from("01")), 12),
        (Zval::Str(ZStr::from("-5")), 14),
    ] {
        assert_eq!(jit_fetch_dim_r(&container, &key, &mut out, 0), 1);
        assert!(matches!(unsafe { out.assume_init_ref() }, Zval::Long(n) if *n == expected));
        assert_eq!(unsafe { jit_unset_dim(&mut container, &key) }, 1);
        assert_eq!(jit_fetch_dim_r(&container, &key, &mut out, 0), 0);
        assert_eq!(jit_guarded_dim::<false>(&container, &key, &mut out), 2);
        assert!(matches!(unsafe { out.assume_init_ref() }, Zval::Long(n) if *n == expected));
        assert_eq!(jit_fetch_dim_r(&container, &key, &mut out, 1), 1);
        assert!(matches!(unsafe { out.assume_init_ref() }, Zval::Null));
        assert_eq!(jit_guarded_dim::<true>(&original, &key, &mut out), 1);
        assert!(matches!(unsafe { out.assume_init_ref() }, Zval::Long(n) if *n == expected));
    }
    let key = Zval::Str(ZStr::from("x\0y"));
    assert_eq!(jit_guarded_dim::<true>(&container, &key, &mut out), 1);
    assert!(matches!(unsafe { out.assume_init_ref() }, Zval::Long(15)));
    let indirect = Zval::Ref(ZRef::new(key));
    assert_eq!(jit_guarded_dim::<false>(&container, &indirect, &mut out), 0);
    assert_eq!(jit_fetch_dim_r(&container, &indirect, &mut out, 0), 1);
    assert!(matches!(unsafe { out.assume_init() }, Zval::Long(15)));
    let missing = Zval::Ref(ZRef::new(Zval::Long(99)));
    let mut out = MaybeUninit::new(Zval::Long(-1));
    assert_eq!(jit_fetch_dim_r(&container, &missing, &mut out, 2), 0);
    assert!(matches!(unsafe { out.assume_init_ref() }, Zval::Long(-1)));
    assert_eq!(jit_fetch_dim_r(&container, &missing, &mut out, 1), 1);
    assert!(matches!(unsafe { out.assume_init() }, Zval::Null));
}

#[test]
fn coalescing_dimensions_preserves_owners_and_only_defaults_on_absence() {
    use crate::zval::ZRef;

    let _request = crate::RequestGuard::begin();
    let field = ZStr::from_slice(b"field");
    let fallback = Zval::new_arr();
    let array = Zval::arr(ZArray::from_list(vec![
        Zval::Ref(ZRef::new(Zval::Null)),
        Zval::Str(field.clone()),
        Zval::Bool(false),
    ]));
    let mut out = Zval::Undef;
    for key in [Zval::Bool(true), Zval::Long(1), Zval::str("1")] {
        // SAFETY: all inputs are live and the initialized output is distinct.
        assert_eq!(
            unsafe { jit_coalesce_dim(&array, &key, &fallback, &mut out) },
            1
        );
        assert!(matches!(&out, Zval::Str(s) if ZStr::ptr_eq(s, &field)));
        assert_eq!(field.rc_count(), 3);
    }
    for key in [Zval::Bool(false), Zval::Long(3)] {
        // SAFETY: as above, including replacement of an owning output.
        assert_eq!(
            unsafe { jit_coalesce_dim(&array, &key, &fallback, &mut out) },
            1
        );
        assert!(
            matches!((&out, &fallback), (Zval::Arr(a), Zval::Arr(b)) if ArrayHandle::ptr_eq(a, b))
        );
        assert_eq!(field.rc_count(), 2);
    }
    // SAFETY: all arguments remain live and the output is writable.
    unsafe {
        assert_eq!(
            jit_coalesce_dim(&array, &Zval::Long(2), &fallback, &mut out),
            1
        );
        assert_eq!(
            jit_coalesce_dim(&array, &Zval::Null, &fallback, &mut out),
            0
        );
    }
    assert!(matches!(out, Zval::Bool(false)));
}

#[test]
fn coalescing_copies_referenced_values_and_preserves_output_on_misses() {
    use crate::zval::ZRef;

    let _request = crate::RequestGuard::begin();
    let text = ZStr::from_slice(b"stored");
    let key = Zval::str("01");
    let mut table = ZArray::new();
    table.set(
        Key::from("01"),
        Zval::Ref(ZRef::new(Zval::Str(text.clone()))),
    );
    let array = Zval::arr(table);
    let mut out = Zval::Undef;
    let fallback = Zval::Long(42);
    // SAFETY: all slots are live and the output is distinct from the inputs.
    unsafe {
        assert_eq!(jit_coalesce_dim(&array, &key, &fallback, &mut out), 1);
        assert_eq!(text.rc_count(), 3);
        for invalid in [Zval::Ref(ZRef::new(key.clone())), Zval::Null] {
            assert_eq!(jit_coalesce_dim(&array, &invalid, &fallback, &mut out), 0);
        }
        assert_eq!(jit_coalesce_dim(&array, &key, &Zval::Undef, &mut out), 0);
        assert!(matches!(&out, Zval::Str(s) if ZStr::ptr_eq(s, &text)));
        assert_eq!(jit_coalesce_dim(&Zval::Null, &key, &fallback, &mut out), 1);
        assert!(matches!(out, Zval::Long(42)));
        assert_eq!(text.rc_count(), 2);
    }
}

#[test]
fn borrowed_writes_keep_rhs_and_unset_separates_only_on_a_releasable_hit() {
    use crate::zval::ZRef;

    let _request = crate::RequestGuard::begin();
    let key = Zval::str("item");
    let mut table = ZArray::new();
    table.set(Key::from("held"), Zval::Ref(ZRef::new(Zval::Long(1))));
    let mut container = Zval::arr(table);
    let text = ZStr::from_slice(b"payload");
    for mut rhs in [
        Zval::Long(-7),
        Zval::Bool(false),
        Zval::Double(2.5),
        Zval::Null,
        Zval::Str(text.clone()),
    ] {
        // SAFETY: the key, container and borrowed source are separate slots.
        assert_eq!(
            unsafe { jit_assign_dim(&mut container, &key, &mut rhs, 0) },
            1
        );
        let Zval::Arr(array) = &container else {
            unreachable!()
        };
        assert_eq!(
            array.query_str(b"item", |v| match (v, &rhs) {
                (Zval::Long(a), Zval::Long(b)) => a == b,
                (Zval::Double(a), Zval::Double(b)) => a == b,
                (Zval::Bool(a), Zval::Bool(b)) => a == b,
                (Zval::Null, Zval::Null) => true,
                (Zval::Str(a), Zval::Str(b)) => ZStr::ptr_eq(a, b),
                _ => false,
            }),
            Some(true)
        );
    }
    let snapshot = container.clone();
    let Zval::Arr(original) = &snapshot else {
        unreachable!()
    };
    // SAFETY: the distinct key slots are live for each removal.
    unsafe {
        assert_eq!(jit_unset_dim(&mut container, &Zval::str("absent")), 1);
        assert_eq!(jit_unset_dim(&mut container, &Zval::str("held")), 0);
        assert_eq!(ArrayHandle::strong_count(original), 2);
        assert_eq!(jit_unset_dim(&mut container, &key), 1);
        assert_eq!(ArrayHandle::strong_count(original), 1);
    }
    assert_eq!(text.rc_count(), 2);
    drop(snapshot);
    assert_eq!(text.rc_count(), 1);
}

#[test]
fn referenced_array_dimensions_preserve_aliases_and_separate_shared_tables() {
    use crate::zval::ZRef;
    use std::mem::MaybeUninit;

    let _request = crate::RequestGuard::begin();
    let original = Zval::arr(ZArray::from_list(vec![Zval::Null, Zval::Long(7)]));
    let reference = ZRef::new(original.clone());
    let mut container = Zval::Ref(reference.clone());
    let alias = container.clone();
    let key = Zval::str("field");
    let mut rhs = Zval::Long(11);
    let mut out = MaybeUninit::new(Zval::Long(-1));
    // SAFETY: all operands live in separate slots. The initialized scratch
    // receives only scalars, so overwriting a previous hit releases no owner.
    unsafe {
        assert_eq!(
            jit_isset_dim::<false>(&alias, &Zval::Long(0), out.as_mut_ptr()),
            1
        );
        assert!(matches!(out.assume_init_ref(), Zval::Bool(false)));
        assert_eq!(
            jit_isset_dim::<true>(&alias, &Zval::Long(1), out.as_mut_ptr()),
            1
        );
        assert!(matches!(out.assume_init_ref(), Zval::Bool(false)));
        assert_eq!(
            jit_isset_dim::<false>(&alias, &Zval::Long(1), out.as_mut_ptr()),
            1
        );
        assert!(matches!(out.assume_init_ref(), Zval::Bool(true)));
        assert_eq!(jit_isset_dim::<true>(&alias, &key, out.as_mut_ptr()), 1);
        assert!(matches!(out.assume_init_ref(), Zval::Bool(true)));
        assert_eq!(jit_guarded_dim::<true>(&alias, &Zval::Long(0), &mut out), 2);
        assert_eq!(
            jit_guarded_dim::<false>(&alias, &Zval::Long(0), &mut out),
            1
        );
        assert!(matches!(out.assume_init_ref(), Zval::Null));

        assert_eq!(jit_assign_dim(&mut container, &key, &mut rhs, 0), 1);
        assert_eq!(jit_guarded_dim::<true>(&alias, &key, &mut out), 1);
        assert!(matches!(out.assume_init_ref(), Zval::Long(11)));
        assert_eq!(jit_guarded_dim::<false>(&original, &key, &mut out), 2);
        let before_append = reference.get();
        assert_eq!(
            jit_assign_dim(&mut container, std::ptr::null(), &mut rhs, 1),
            1
        );
        assert!(rhs.is_undef());
        assert_eq!(jit_guarded_dim::<true>(&alias, &Zval::Long(2), &mut out), 1);
        assert!(matches!(out.assume_init_ref(), Zval::Long(11)));
        assert_eq!(
            jit_guarded_dim::<true>(&before_append, &Zval::Long(2), &mut out),
            2
        );
        let before_unset = reference.get();
        assert_eq!(jit_unset_dim(&mut container, &key), 1);
        assert_eq!(jit_guarded_dim::<true>(&alias, &key, &mut out), 2);
        assert_eq!(jit_guarded_dim::<true>(&before_unset, &key, &mut out), 1);
        assert_eq!(jit_unset_dim(&mut container, &Zval::Long(1)), 1);
        assert_eq!(jit_guarded_dim::<true>(&alias, &Zval::Long(1), &mut out), 2);
    }
}

#[test]
fn referenced_dimension_misses_leave_slots_and_owners_intact() {
    use crate::zval::ZRef;
    use std::mem::MaybeUninit;

    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    assert_eq!(vm.run_direct("class Source { public array $items; }"), 0);
    let class = vm.find_class(b"Source").unwrap();
    let typed = ZRef::new(Zval::arr(ZArray::from_list(vec![Zval::Long(5)])));
    typed.bind_property_source(class.props.get(&ZStr::from("items")).unwrap());
    let plain = ZRef::new(typed.get());
    let key = Zval::Long(0);
    let mut rhs = Zval::Long(12);
    let mut out = MaybeUninit::new(Zval::Long(-1));
    // SAFETY: all pointers address live slots. Same-slot inputs below use
    // a single raw pointer and must be rejected before forming any borrow.
    unsafe {
        let busy = plain.borrow_mut();
        for mut container in [Zval::Ref(ZRef::new(Zval::Null)), Zval::Ref(plain.clone())] {
            assert_eq!(
                jit_isset_dim::<false>(&container, &key, out.as_mut_ptr()),
                0
            );
            assert_eq!(jit_guarded_dim::<true>(&container, &key, &mut out), 0);
            assert_eq!(jit_assign_dim(&mut container, &key, &mut rhs, 1), 0);
            assert_eq!(
                jit_assign_dim(&mut container, std::ptr::null(), &mut rhs, 1),
                0
            );
            assert_eq!(jit_unset_dim(&mut container, &key), 0);
        }
        drop(busy);
        let mut container = Zval::Ref(plain.clone());
        let mut alias = container.clone();
        let ptr = &raw mut container;
        assert_eq!(jit_assign_dim(ptr, std::ptr::null(), ptr, 0), 0);
        assert_eq!(jit_assign_dim(ptr, &key, &mut alias, 1), 0);
        assert_eq!(jit_assign_dim(ptr, &alias, &mut rhs, 1), 0);
        assert_eq!(jit_unset_dim(ptr, &alias), 0);
        assert!(matches!(alias, Zval::Ref(ref r) if ZRef::ptr_eq(r, &plain)));
        assert!(matches!(out.assume_init_ref(), Zval::Long(-1)));

        // Mutating elements of a typed `array` property reference preserves
        // its type and sources while separating from shared snapshots.
        let mut typed_slot = Zval::Ref(typed.clone());
        assert_eq!(
            jit_isset_dim::<false>(&typed_slot, &key, out.as_mut_ptr()),
            1
        );
        assert!(matches!(out.assume_init_ref(), Zval::Bool(true)));
        assert_eq!(jit_guarded_dim::<true>(&typed_slot, &key, &mut out), 1);
        assert!(matches!(out.assume_init_ref(), Zval::Long(5)));
        assert_eq!(jit_assign_dim(&mut typed_slot, &key, &mut rhs, 0), 1);
        assert_eq!(
            jit_assign_dim(&mut typed_slot, std::ptr::null(), &mut rhs, 0),
            1
        );
        assert_eq!(jit_unset_dim(&mut typed_slot, &key), 1);
        assert!(typed.has_sources());
    }
    assert!(matches!(rhs, Zval::Long(12)));
    assert!(
        matches!((&*plain.borrow(), &*typed.borrow()), (Zval::Arr(a), Zval::Arr(b)) if !ArrayHandle::ptr_eq(a, b) && a.len() == 1 && b.len() == 1)
    );
}
