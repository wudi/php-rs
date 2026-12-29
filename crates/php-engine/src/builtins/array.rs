//! ext/standard/array.c.

#![forbid(unsafe_code)]

use crate::args::Arguments as CallArgs;
use crate::array::ArrayHandle;
use smallvec::SmallVec;
use std::collections::HashSet;
use std::rc::Rc;

use super::{arg, has_arg};
use crate::array::{ArrayEntries, ArraySnapshot, CursorPositions, Key, ZArray};
use crate::owned_vec::{OwnedRows, OwnedVec};
use crate::vm::Vm;
use crate::vm::calls::{CallbackInvoker, FixedCallback};
use crate::vm::ops::{to_long, truthy};
use crate::zval::{ZRef, ZStr, Zval};

fn arr(args: &CallArgs, i: usize) -> ArrayHandle {
    match args.deref_value(i) {
        Some(Zval::Arr(a)) => a,
        _ => ArrayHandle::new(ZArray::new()),
    }
}

/// The array behind a by-reference parameter.
fn ref_arr(args: &CallArgs, i: usize) -> Option<ZRef> {
    args.reference_at(i)
}

fn with_ref_array<R>(r: &ZRef, f: impl FnOnce(&mut ZArray) -> R) -> Option<R> {
    let mut v = r.borrow_mut();
    match &mut *v {
        Zval::Arr(a) => Some(f(ArrayHandle::make_mut(a))),
        _ => None,
    }
}

fn l(args: &CallArgs, i: usize, def: i64) -> i64 {
    if has_arg(args, i) {
        to_long(&arg(args, i))
    } else {
        def
    }
}

fn key_zval(k: &Key) -> Zval {
    k.to_zval()
}

/// `php_count_recursive` (array.c:609). `seen` holds the tables currently
/// being counted, standing in for GC_PROTECT_RECURSION.
fn count_rec(vm: &mut Vm, a: &ZArray, seen: &mut Vec<usize>) -> i64 {
    if vm.stack_overflow() {
        return -1;
    }
    let me = a as *const ZArray as usize;
    if seen.contains(&me) {
        vm.warn("count(): Recursion detected");
        return if vm.exception.is_some() { -1 } else { 0 };
    }
    seen.push(me);
    let mut n = a.len() as i64;
    for v in a.values() {
        if let Zval::Arr(x) = v.deref() {
            let sub = count_rec(vm, &x, seen);
            if sub < 0 {
                n = -1;
                break;
            }
            n += sub;
        }
    }
    seen.pop();
    n
}

fn count(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let v = arg(args, 0);
    let mode = l(args, 1, 0);
    if mode != 0 && mode != 1 {
        vm.arg_value_error(2, "must be either COUNT_NORMAL or COUNT_RECURSIVE");
        return Zval::Null;
    }
    match &v {
        Zval::Arr(a) => {
            return if mode == 1 {
                let mut seen = Vec::new();
                let n = count_rec(vm, a, &mut seen);
                if n < 0 {
                    return Zval::Null;
                }
                Zval::Long(n)
            } else {
                Zval::Long(a.len() as i64)
            };
        }
        Zval::Obj(o) => {
            #[cfg(not(target_os = "wasi"))]
            if let Some(value) = super::ffi::count(vm, o) {
                return value.map_or(Zval::Null, Zval::Long);
            }
            if o.ce().is_subclass_of_name(b"countable") {
                let r = vm.call_method_by_name(&v, b"count", vec![]);
                return match r {
                    Some(r) => Zval::Long(vm.to_long_cast(&r)),
                    None => Zval::Null,
                };
            }
        }
        _ => {}
    }
    vm.arg_type_error(
        1,
        &format!("must be of type Countable|array, {} given", v.value_name()),
    );
    Zval::Null
}

/// Project each live bucket directly into its final packed slot. Neither
/// projection can invoke PHP while the input table is borrowed.
fn packed_projection(a: &ZArray, mut out: ZArray, project: impl Fn(&Key, &Zval) -> Zval) -> Zval {
    a.for_each_entry(|key, value| {
        assert!(out.push_reserved(|| project(key, value)));
    });
    Zval::arr(out)
}

fn array_keys(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let a = arr(args, 0);
    if has_arg(args, 1) {
        let needle = arg(args, 1);
        let strict = has_arg(args, 2) && truthy(&arg(args, 2));
        let mut out = ZArray::new();
        let mut matches = |value: &Zval| {
            if strict {
                crate::vm::ops::is_identical(vm, value, &needle)
            } else {
                vm.is_equal(value, &needle)
            }
        };
        // Scalar comparisons cannot reenter PHP. Keep the live slots
        // borrowed and copy just the matching keys into the result.
        if a.has_only_scalars() && crate::vm::execute::slot_is_safe_overwrite(&needle) {
            a.for_each_entry(|key, value| {
                if matches(value) {
                    out.push(key_zval(key));
                }
            });
        } else {
            for (k, v) in a.iter() {
                let value = v.deref();
                if matches(&value) {
                    out.push(key_zval(&k));
                }
            }
        }
        return Zval::arr(out);
    }
    // A dense packed table has implicit keys. Fill the output directly
    // without reading values or constructing intermediate Keys.
    let len = a.len();
    if a.is_packed() && len == a.used() {
        return Zval::arr(ZArray::from_exact_values(
            (0..len).map(|i| Zval::Long(i as i64)),
        ));
    }
    packed_projection(&a, ZArray::with_capacity(len), |key, _| key_zval(key))
}

fn array_values(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    array_values_from(arr(args, 0))
}

// array.c:4625 shares the entire dense table, including its cursor and
// reference wrappers. A removed tail can leave a larger append index.
#[inline]
pub(crate) fn array_values_from(a: ArrayHandle) -> Zval {
    let len = a.len();
    if len != 0 && a.is_packed() && a.used() == len && a.next_index() == len as i64 {
        return Zval::Arr(a);
    }
    reindex_values(&a, len)
}

#[inline(never)]
fn reindex_values(a: &ZArray, len: usize) -> Zval {
    if len == 0 {
        return Zval::new_arr();
    }
    // Unpacking skips holes and updates the destination metadata once.
    let mut out = ZArray::with_capacity(len);
    if out.unpack_packed(a) {
        return Zval::arr(out);
    }
    packed_projection(a, out, |_, value| crate::array::unref_copy(value))
}

fn array_merge(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    // Keep the two inputs across the size check, empty-side shortcut and
    // copy. Reading each argument again would reacquire both array owners.
    let argc = args.len();
    if argc == 2
        && let [Zval::Arr(left), Zval::Arr(right)] = args.deref_prefix()
    {
        let left_len = left.len();
        let right_len = right.len();
        let count = left_len as u64 + right_len as u64;
        if count >= HT_MAX_SIZE {
            return merge_size_error(vm);
        }
        if left_len == 0 && merge_preserves_keys(&right) {
            return Zval::Arr(right);
        }
        if right_len == 0 && merge_preserves_keys(&left) {
            return Zval::Arr(left);
        }
        let mut out = merge_destination(&left, count as usize);
        merge_counted(&mut out, &left, left_len);
        merge_counted(&mut out, &right, right_len);
        return Zval::arr(out);
    }
    // Check the total before copying (array.c:4346). Plain positional
    // operands can be counted under one borrow without acquiring owners.
    let mut count = 0u64;
    let plain = args.matching_prefix(argc, |value| {
        let Zval::Arr(a) = value else { return false };
        count += a.len() as u64;
        true
    });
    for i in plain..argc {
        if let Some(Zval::Arr(a)) = args.deref_value(i) {
            count += a.len() as u64;
        }
    }
    if count >= HT_MAX_SIZE {
        return merge_size_error(vm);
    }
    let Some(Zval::Arr(first)) = args.deref_value(0) else {
        return Zval::new_arr();
    };
    let mut out = merge_destination(&first, count as usize);
    merge_input(&mut out, &first);
    for i in 1..argc {
        if let Some(Zval::Arr(a)) = args.deref_value(i) {
            merge_input(&mut out, &a);
        }
    }
    Zval::arr(out)
}

// array.c:4418 initializes a mixed destination for a mixed first table,
// even when renumbering its integer keys would produce a list.
fn merge_destination(first: &ZArray, count: usize) -> ZArray {
    if first.is_packed() {
        ZArray::with_capacity(count)
    } else {
        ZArray::from_unique_str_keys(count, [])
    }
}

#[cold]
fn merge_size_error(vm: &mut Vm) -> Zval {
    vm.plain_error(format!(
        "The total number of elements must be lower than {HT_MAX_SIZE}"
    ));
    Zval::Null
}

/// With an empty peer, PHP keeps the original references, cursor and
/// append index only for a packed list or a table of string keys.
fn merge_preserves_keys(a: &ZArray) -> bool {
    if a.is_packed() {
        return a.is_list();
    }
    a.try_for_each_entry(|key, _| match key {
        Key::Str(_) => Ok(()),
        Key::Int(_) => Err(()),
    })
    .is_ok()
}

/// The VM reserves a packed result and only calls this for nonempty
/// operands, so an empty destination identifies the first operand.
#[inline]
pub(crate) fn merge_into(out: &mut ZArray, input: &ZArray) {
    if out.is_empty() && !input.is_packed() {
        out.make_hash();
    }
    merge_input(out, input);
}

/// Numeric keys are renumbered, including across holes. Packed unpacking
/// already implements array.c:4165's rule for lone and shared references.
#[inline]
fn merge_input(out: &mut ZArray, input: &ZArray) {
    merge_counted(out, input, input.len());
}

/// The size check already counted both inputs in the two-array case.
/// A singleton with a hole at bucket zero falls through to the full scan.
#[inline]
fn merge_counted(out: &mut ZArray, input: &ZArray, count: usize) {
    if count == 0 {
        return;
    }
    // Both callers reserve the combined size. Handle a singleton under
    // one source borrow, including a string key that replaces an entry.
    if count == 1
        && input.query_entry_at(0, |key, value| match key {
            Key::Int(_) => out.push_reserved(|| crate::kernel::vec::clone_separated_slot(value)),
            Key::Str(name) => {
                overlay_string(out, name, value);
                true
            }
        }) == Some(true)
    {
        return;
    }
    merge_entries(out, input);
}

fn merge_entries(out: &mut ZArray, input: &ZArray) {
    if out.unpack_packed(input) {
        return;
    }
    input.for_each_entry(|k, v| match k {
        Key::Int(_) => {
            out.push(crate::kernel::vec::clone_separated_slot(v));
        }
        Key::Str(name) => overlay_string(out, name, v),
    });
}

/// On replacement the existing bucket keeps its key. Only a new bucket
/// needs another string owner. The inputs still own displaced values.
#[inline]
fn overlay_string(out: &mut ZArray, name: &ZStr, value: &Zval) {
    let copy = || crate::kernel::vec::clone_separated_slot(value);
    #[cfg(all(
        not(target_os = "wasi"),
        any(target_arch = "aarch64", target_arch = "x86_64")
    ))]
    if out.try_set_zstr_releasable(name, copy, |_| true) {
        return;
    }
    out.set(Key::Str(name.clone()), copy());
}

fn merge_recursive(vm: &mut Vm, dst: &mut ZArray, src: &ZArray, seen: &mut Vec<usize>) -> bool {
    for (k, v) in src.iter() {
        // zval_add_ref unwraps a reference the source table alone holds
        let copy = crate::array::unref_copy(&v);
        match &*k {
            Key::Int(_) => {
                if dst.push(copy).is_none() {
                    vm.plain_error(
                        "Cannot add element to the array as the next element is already occupied",
                    );
                    return false;
                }
            }
            k => {
                if let Some(existing) = dst.query(k, Zval::clone) {
                    // array.c:4096: the destination array being merged into
                    // is recursion-protected while the nested merge runs
                    let id = match existing.deref() {
                        Zval::Arr(a) => Some(ArrayHandle::as_ptr(&a) as usize),
                        _ => None,
                    };
                    if id.is_some_and(|i| seen.contains(&i)) {
                        vm.plain_error("Recursion detected");
                        return false;
                    }
                    let mut target = match existing.deref() {
                        Zval::Arr(a) => (*a).clone(),
                        // convert_to_array: NULL seeds a leading null, an
                        // object contributes its properties, a scalar itself
                        Zval::Null | Zval::Undef => {
                            let mut t = ZArray::new();
                            t.push(Zval::Null);
                            t
                        }
                        Zval::Obj(o) => vm.object_to_array(&o, false),
                        other => ZArray::from_list(vec![other.clone()]),
                    };
                    // array.c:4113: an object source is converted first
                    let src_arr = match v.deref() {
                        Zval::Arr(sa) => Some(sa),
                        Zval::Obj(o) => Some(ArrayHandle::new(vm.object_to_array(&o, false))),
                        _ => None,
                    };
                    match src_arr {
                        Some(sa) => {
                            seen.extend(id);
                            let ok = merge_recursive(vm, &mut target, &sa, seen);
                            if id.is_some() {
                                seen.pop();
                            }
                            if !ok {
                                return false;
                            }
                        }
                        None => {
                            // array.c:4142: a full 64-bit key space cannot
                            // take another auto index
                            if target.push(v.deref()).is_none() {
                                vm.plain_error(
                                    "Cannot add element to the array as the next element is already occupied",
                                );
                                return false;
                            }
                        }
                    }
                    dst.set(k.clone(), Zval::arr(target));
                } else {
                    dst.set(k.clone(), copy);
                }
            }
        }
    }
    true
}

fn array_merge_recursive(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let mut out = ZArray::new();
    let mut seen = Vec::new();
    for a in args.iter() {
        if let Zval::Arr(a) = a.deref()
            && !merge_recursive(vm, &mut out, &a, &mut seen)
        {
            return Zval::Null;
        }
    }
    Zval::arr(out)
}

/// A pending call still owns both tables. Only a mutable temporary can
/// receive replacements in place (array.c:4300).
pub(crate) fn replace_pair(first: &ArrayHandle, second: &ZArray) -> Zval {
    replace_two(first, second, ArrayHandle::strong_count(first) == 1)
}

#[inline]
pub(crate) fn replace_two(first: &ArrayHandle, second: &ZArray, private: bool) -> Zval {
    let len = second.len();
    let reuse = private && !first.is_immutable();
    // Even with an empty overlay, array_dup separates lone references
    // and can rewind an exhausted internal pointer.
    if len == 0 {
        return if reuse {
            Zval::Arr(first.clone())
        } else {
            Zval::arr((**first).clone())
        };
    }
    replace_nonempty(first, second, len, reuse)
}

// Keep the update probe and result builder off the empty-overlay path.
#[inline(never)]
fn replace_nonempty(first: &ArrayHandle, second: &ZArray, len: usize, reuse: bool) -> Zval {
    // No external bucket locations or displaced destructors can
    // observe a partially updated table.
    if reuse
        && first.has_only_scalars()
        && ArrayHandle::weak_count(first) == 0
        && !std::ptr::eq(&**first, second)
    {
        second.for_each_entry(|key, value| {
            drop(
                first.native_replace(key.clone(), crate::kernel::vec::clone_separated_slot(value)),
            );
        });
        return Zval::Arr(first.clone());
    }
    // Probe a single update while separating, so a new string key has
    // room in the copied buckets and does not detach the index again.
    // The original table still owns every displaced value.
    #[cfg(all(
        not(target_os = "wasi"),
        any(target_arch = "aarch64", target_arch = "x86_64")
    ))]
    if len == 1
        && let Some(out) = second
            .query_entry_at(0, |key, value| {
                let mut out = first.clone();
                out.try_set_shared_releasable(key.clone(), || dup_value(value), |_| true)
                    .then_some(out)
            })
            .flatten()
    {
        return Zval::Arr(out);
    }
    // Inserting 0..n into an empty table sets the append index to n.
    // The packed copier also applies zval_add_ref to lone references.
    if second.is_packed() && first.is_empty() && second.used() == len {
        return reindex_values(second, len);
    }
    let mut out = (**first).clone();
    replace_entries(&mut out, second);
    Zval::arr(out)
}

fn replace_entries(out: &mut ZArray, source: &ZArray) {
    // hash_merge calls zval_add_ref, which unwraps a lone reference.
    source.for_each_entry(|k, v| match k {
        Key::Str(name) => overlay_string(out, name, v),
        Key::Int(i) => out.set(Key::Int(*i), crate::kernel::vec::clone_separated_slot(v)),
    });
}

pub(crate) fn array_replace(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let mut out = match args.copy_value(0) {
        Some(Zval::Arr(first)) => {
            // The frame and this local own a temporary between them.
            if args.len() == 2
                && let Some(Zval::Arr(second)) = args.deref_value(1)
            {
                return replace_two(&first, &second, ArrayHandle::strong_count(&first) == 2);
            }
            if ArrayHandle::strong_count(&first) == 2
                && !first.is_immutable()
                && (1..args.len())
                    .all(|i| matches!(args.deref_value(i), Some(Zval::Arr(a)) if a.is_empty()))
            {
                return Zval::Arr(first);
            }
            (*first).clone()
        }
        _ => (*arr(args, 0)).clone(),
    };
    // Only the destination changes. Read each source under one borrow and
    // preserve numeric keys and shared references when copying values.
    for i in 1..args.len() {
        if let Some(Zval::Arr(a)) = args.deref_value(i) {
            replace_entries(&mut out, &a);
        }
    }
    Zval::arr(out)
}

/// `php_array_replace_recursive` (array.c:4192). Returns false once it threw.
fn replace_recursive(vm: &mut Vm, dst: &mut ZArray, src: &ZArray, seen: &mut Vec<usize>) -> bool {
    if vm.stack_overflow() {
        return false;
    }
    // Z_PROTECT_RECURSION on the source being merged (array.c:4234)
    let me = src as *const ZArray as usize;
    if seen.contains(&me) {
        vm.plain_error("Recursion detected");
        return false;
    }
    seen.push(me);
    let mut ok = true;
    for (k, v) in src.iter() {
        // array.c:4214: zval_add_ref on the source entry, so a lone reference
        // is shared rather than unwrapped... unless it is not an array
        let v = match (dst.get(&k).map(|x| x.deref()), v.deref()) {
            (_, Zval::Arr(_)) => v.clone(),
            _ => crate::array::unref_copy(&v),
        };
        match (dst.get(&k).map(|x| x.deref()), v.deref()) {
            (Some(Zval::Arr(d)), Zval::Arr(s)) => {
                let mut d = (*d).clone();
                if !replace_recursive(vm, &mut d, &s, seen) {
                    ok = false;
                    break;
                }
                dst.set(k.clone(), Zval::arr(d));
            }
            _ => {
                dst.set(k.clone(), v.clone());
            }
        }
    }
    seen.pop();
    ok
}

fn array_replace_recursive(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let mut out = (*arr(args, 0)).clone();
    let mut seen = Vec::new();
    for a in args.slice(1..).iter() {
        if let Zval::Arr(a) = a.deref()
            && !replace_recursive(vm, &mut out, &a, &mut seen)
        {
            return Zval::Null;
        }
    }
    Zval::arr(out)
}

fn array_combine(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let k = arr(args, 0);
    let v = arr(args, 1);
    if k.len() != v.len() {
        vm.value_error("array_combine(): Argument #1 ($keys) and argument #2 ($values) must have the same number of elements");
        return Zval::Null;
    }
    let mut out = ZArray::new();
    for (kk, vv) in k.values().zip(v.values()) {
        // only IS_LONG keys skip the string conversion (array.c:7197); every
        // other zval is stringified without a deprecation, then re-keyed
        let key = match kk.deref() {
            Zval::Long(i) => Key::Int(i),
            v => match vm.to_zstr(&v) {
                Some(s) => Key::from_zstr(&s),
                None => return Zval::Null,
            },
        };
        out.set(key, vv.clone());
    }
    Zval::arr(out)
}

fn array_change_key_case(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let a = arr(args, 0);
    let upper = l(args, 1, 0) != 0;
    let len = a.len();
    // Only a dense packed input can be copied without examining the keys.
    // The copier also separates lone references like zval_add_ref.
    if a.is_packed() && a.used() == len {
        return reindex_values(&a, len);
    }
    // A leading string forces mixed storage. Reserve its buckets and
    // index together when the initial four-bucket allocation would grow.
    let mut out = if len > 4 && a.query_entry_at(0, |key, _| !key.is_int()) == Some(true) {
        ZArray::from_unique_str_keys(len, [])
    } else {
        ZArray::for_literal(len)
    };
    // ASCII case conversion cannot turn a string key into an integer.
    // Collisions overwrite the value at the first key's original position.
    a.for_each_entry(|k, v| {
        let key = match k {
            Key::Int(i) => Key::Int(*i),
            Key::Str(s) if upper => Key::Str(s.ascii_uppercase()),
            Key::Str(s) => Key::Str(s.to_ascii_lowercase()),
        };
        out.set(key, crate::kernel::vec::clone_separated_slot(v));
    });
    Zval::arr(out)
}

fn array_flip(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let a = arr(args, 0);
    let mut out = ZArray::new();
    for (k, v) in a.iter() {
        match v.deref() {
            Zval::Long(i) => {
                out.set(Key::Int(i), key_zval(&k));
            }
            Zval::Str(s) => {
                out.set(Key::from_zstr(&s), key_zval(&k));
            }
            _ => vm.warn("array_flip(): Can only flip string and integer values, entry skipped"),
        }
    }
    Zval::arr(out)
}

fn array_slice(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let a = arr(args, 0);
    let n = a.len() as i64;
    let mut off = l(args, 1, 0);
    let len = if has_arg(args, 2) && !arg(args, 2).is_null() {
        Some(l(args, 2, 0))
    } else {
        None
    };
    let preserve = has_arg(args, 3) && truthy(&arg(args, 3));
    if off > n {
        return Zval::new_arr();
    }
    if off < 0 {
        off = (n + off).max(0);
    }
    let end = match len {
        None => n,
        Some(l) if l < 0 => (n.saturating_add(l)).max(off),
        // array.c:3990 compares offset+length as unsigned, so a huge length
        // clamps to the end instead of overflowing
        Some(l) => {
            if (off as u64).wrapping_add(l as u64) > n as u64 {
                n
            } else {
                off + l
            }
        }
    };
    if off == end {
        return Zval::new_arr();
    }
    // Dense packed offsets are physical positions. Project only the
    // requested range, without promoting skipped buckets to read versions.
    if a.is_packed() {
        let dense = a.used() == n as usize;
        if off == 0 && end == n && (!preserve || dense) {
            return reindex_values(&a, n as usize);
        }
        if dense {
            return dense_slice(&a, off as usize..end as usize, preserve);
        }
    }
    let mut out = ZArray::with_capacity((end - off) as usize);
    // Count live entries across holes. No comparison or callback runs
    // while the source is borrowed.
    let mut ordinal = 0;
    let _ = a.try_for_each_entry(|k, v| {
        ordinal += 1;
        if ordinal <= off {
            return Ok(());
        }
        match k {
            Key::Int(_) if !preserve => {
                out.push(slice_elem(v));
            }
            k => {
                out.set(k.clone(), slice_elem(v));
            }
        }
        if ordinal == end { Err(()) } else { Ok(()) }
    });
    Zval::arr(out)
}

/// Packed, hole-free arrays have identical ordinals and integer keys.
/// Read a prefix under one borrow, or jump directly to a later range.
fn dense_slice(a: &ZArray, range: std::ops::Range<usize>, preserve: bool) -> Zval {
    if range.is_empty() {
        return Zval::new_arr();
    }
    if range.start == 0 {
        let mut out = ZArray::with_capacity(range.len());
        let mut remaining = range.len();
        let _ = a.try_for_each_entry(|_, value| {
            assert!(out.push_reserved(|| crate::kernel::vec::clone_separated_slot(value)));
            remaining -= 1;
            if remaining == 0 { Err(()) } else { Ok(()) }
        });
        return Zval::arr(out);
    }
    let value_at = |pos| {
        a.query_nth_value(pos, crate::kernel::vec::clone_separated_slot)
            .expect("dense range within the input")
    };
    if !preserve {
        return Zval::arr(ZArray::from_exact_values(range.map(value_at)));
    }
    let mut out = ZArray::with_capacity(range.len());
    for pos in range {
        out.set(Key::Int(pos as i64), value_at(pos));
    }
    Zval::arr(out)
}

/// `array_slice`'s element copy: `Z_ISREF_P(entry) && Z_REFCOUNT_P(entry) == 1`
/// unwraps the reference, anything else is copied as it stands
/// (ext/standard/array.c:4036).
fn slice_elem(v: &Zval) -> Zval {
    match v {
        Zval::Ref(r) if r.refcount() == 1 => r.get(),
        v => v.clone(),
    }
}

fn array_splice(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(r) = ref_arr(args, 0) else {
        return Zval::new_arr();
    };
    let repl: ArraySnapshot<Zval> = match args.get(3).map(|v| v.deref()) {
        Some(Zval::Arr(a)) => a.map_entries_owned(|_, value| value.clone()),
        Some(Zval::Null) | None => ArraySnapshot::default(),
        // `convert_to_array(repl_array)`: a Closure becomes element 0
        Some(v) => vm
            .convert_to_array(&v)
            .map_entries_owned(|_, value| value.clone()),
    };
    let ret_used = vm.frame().flags & crate::vm::fflags::RESULT_UNUSED == 0;
    let off_arg = l(args, 1, 0);
    let len_arg = if has_arg(args, 2) && !arg(args, 2).is_null() {
        Some(l(args, 2, 0))
    } else {
        None
    };
    // php_splice copies the kept entries into a new table and destroys the old
    // one in place (array.c:3378). The removed elements' destructors therefore
    // run with the caller's variable already pointing at the spliced result,
    // and when the caller's variable was the only holder php_splice's own
    // reference is the last one left: the array it then writes into was
    // replaced under it (GH-16649).
    let arr_rc = match &*r.borrow() {
        Zval::Arr(a) => ArrayHandle::strong_count(a),
        _ => return Zval::Null,
    };
    let _alone = arr_rc == 1;
    let (entries, cursor_map): (ArrayEntries, CursorPositions) = {
        let cur = r.borrow();
        let Zval::Arr(a) = &*cur else {
            return Zval::Null;
        };
        let n = a.len() as i64;
        let mut off = off_arg;
        if off < 0 {
            off = (n + off).max(0);
        }
        off = off.min(n);
        let end = match len_arg {
            None => n,
            Some(l) if l < 0 => (n + l).max(off),
            Some(l) => (off + l).min(n),
        };
        let has_iter = r.refcount() > 3
            || vm.frames.iter().any(|frame| {
                frame.iters().iter().any(|(_, iter)| {
                    matches!(iter, crate::vm::iter::FeIter::ArrRef { r: iter_r, .. } if ZRef::ptr_eq(iter_r, &r))
                })
            });
        let map = if has_iter {
            a.splice_cursor_map(off, end - off, repl.len(), ret_used)
        } else {
            CursorPositions::new()
        };
        let mut tmp = (**a).clone();
        (tmp.take_entries(), map)
    };
    let n = entries.len() as i64;
    let mut off = off_arg;
    if off < 0 {
        off = (n + off).max(0);
    }
    off = off.min(n);
    let end = match len_arg {
        None => n,
        Some(l) if l < 0 => (n + l).max(off),
        Some(l) => (off + l).min(n),
    };
    let mut removed = ZArray::new();
    let mut out = ZArray::new();
    for (i, (k, v)) in entries.into_iter().enumerate() {
        let i = i as i64;
        if i == off {
            for x in repl.iter() {
                out.push(x.clone());
            }
        }
        if i >= off && i < end {
            match k {
                Key::Int(_) => {
                    removed.push(v);
                }
                k => {
                    removed.set(k, v);
                }
            }
            continue;
        }
        match k {
            Key::Int(_) => {
                out.push(v);
            }
            k => {
                out.set(k, v);
            }
        }
    }
    if off >= n {
        for x in repl.iter() {
            out.push(x.clone());
        }
    }
    // php_splice keeps its own reference on the table it is writing into, so
    // the removed elements' destructors see refcount 2+: a destructor that
    // writes to the caller's variable copies the array and leaves php_splice's
    // table orphaned, and one that reassigns the variable drops the last other
    // reference. Either way GC_DELREF(in_hash) reaches 0 and PHP reports it
    // (array.c:3550, GH-16649). A destructor that leaves the variable alone
    // keeps the table reachable and the splice stands.
    let hold;
    // install the spliced contents; a table somebody else still shares is
    // separated first, as hash_splice's caller does
    {
        let mut slot = r.borrow_mut();
        // php_splice rewrites the same HashTable and updates each foreach
        // cursor in place. A table somebody else still shares is separated,
        // and that new id makes the cursor re-seed (hash_iterator_pos_ex).
        match &mut *slot {
            Zval::Arr(a) if ArrayHandle::strong_count(a) == 1 => {
                let t = ArrayHandle::get_mut(a).unwrap();
                // same HashTable: cursors keep their identity and land on the
                // bucket php_splice's iterator update computed
                out.note_splice(t, cursor_map);
                *t = out;
                hold = a.clone();
            }
            _ => {
                let mut fresh = out;
                fresh.bump_iter_id();
                let fresh = ArrayHandle::new(fresh);
                hold = fresh.clone();
                *slot = Zval::Arr(fresh);
            }
        }
    }
    // USED_RET(): the removed elements go into the return value, so their
    // destructors do not run here at all
    if vm.frame().flags & crate::vm::fflags::RESULT_UNUSED != 0 {
        drop(removed);
        removed = ZArray::new();
    }
    vm.run_dtors();
    let orphaned = ArrayHandle::strong_count(&hold) == 1;
    drop(hold);
    if orphaned {
        vm.plain_error("Array was modified during array_splice operation");
        return Zval::Null;
    }
    Zval::arr(removed)
}

pub(crate) fn array_map(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    if args.len() != 2 {
        return array_map_multiple(vm, args);
    }
    map_single(vm, args.deref_prefix())
}

pub(crate) fn map_single(vm: &mut Vm, [cb, input]: [Zval; 2]) -> Zval {
    let a = match input {
        Zval::Arr(a) => a,
        _ => ArrayHandle::new(ZArray::new()),
    };
    if cb.is_null() {
        return Zval::Arr(a);
    }
    if !matches!(cb, Zval::Obj(_)) {
        return map_call(vm, &cb, a);
    }
    // Binding a closure cannot reenter PHP. Reuse the live count for the
    // bulk transform check and dispatch, but recount after general resolution.
    let n = a.len();
    if let Some(callback) = vm.closure_callback(&cb, |body| {
        n > 1
            && matches!(
                body.leaf_plan(),
                crate::opcode::LeafPlan::StringUnaryTransform { key: None, .. }
            )
            && a.is_packed()
            && a.used() == n
    }) {
        // Direct closures have by-value parameters. A single bucket at
        // key zero needs neither a result builder nor a general Call.
        if n == 1
            && a.is_packed()
            && let Some(value) = packed_argument(&a, 0)
        {
            return map_one(vm, &callback, a, value);
        }
        return map_bound(vm, a, &callback, n);
    }
    map_call(vm, &cb, a)
}

// Keep full Call storage off the stack of closures with a direct binding.
#[inline(never)]
fn map_call(vm: &mut Vm, cb: &Zval, a: ArrayHandle) -> Zval {
    let Some(call) = prepare_cb(vm, cb) else {
        return Zval::Null;
    };
    let n = a.len();
    map_bound(vm, a, &vm.fixed_callback(&call), n)
}

/// The dimension reader copies strings and integers directly and dereferences
/// aliases under the same borrow. Only use this when the integer key is known.
#[cfg(not(target_os = "wasi"))]
#[inline(always)]
fn indexed_argument(a: &ZArray, index: usize) -> Option<Zval> {
    a.read_dimension(&Zval::Long(index as i64)).flatten()
}

// Copy only the argument at this physical position. End the bucket
// borrow before invoking PHP, which can change the next input.
#[inline]
fn packed_argument(a: &ZArray, position: usize) -> Option<Zval> {
    a.query_entry_at(position, |_, value| value.deref())
}

// Keep the general result builder and builtin evaluator off the stack
// when a directly bound closure maps a single value.
#[inline(never)]
fn map_bound(vm: &mut Vm, a: ArrayHandle, callback: &FixedCallback<'_, 1>, n: usize) -> Zval {
    if n == 0 {
        // PHP returns the input, including its next free integer key.
        return Zval::Arr(a);
    }
    // array.c:6915 passes the bucket itself. A by-reference parameter must
    // see an existing alias, while an ordinary value still warns on SEND.
    let by_ref = callback
        .resolved_call()
        .is_some_and(|call| call.magic_name.is_none() && call.func.arg_by_ref(0));
    if by_ref || !a.is_packed() || a.used() != n {
        return map_keyed(vm, &a, callback, by_ref, n);
    }
    if n != 1 {
        return map_packed(vm, &a, callback, n);
    }
    // The same scalar evaluator as the bulk path can consume a borrowed
    // bucket. Coercions and interrupts still need ordinary callback dispatch.
    if let Some(call) = callback.resolved_call()
        && let Some(builtin) = vm.unary_callback_builtin(call)
        && let Some(Some(result)) =
            a.query_entry_at(0, |_, value| vm.eval_unary_scalar(builtin, value))
    {
        return Zval::arr(ZArray::from_exact_values(std::iter::once(result)));
    }
    let Some(value) = packed_argument(&a, 0) else {
        return Zval::arr(ZArray::with_capacity(1));
    };
    map_one(vm, callback, a, value)
}

/// After the last callback, an unobserved scalar temporary can supply the
/// output buckets. A backtrace may have retained the original argument.
/// Retire only the matching frame slot and require exclusive access before
/// editing. No argument borrow or displaced PHP destructor spans a callback.
#[inline]
fn take_list_argument<'a>(vm: &Vm, index: usize, a: &'a mut ArrayHandle) -> Option<&'a mut ZArray> {
    let args = vm.frame().args()?;
    if a.is_immutable() || !a.has_only_scalars() {
        return None;
    }
    drop(args.take_matching_array(index, a)?);
    ArrayHandle::get_mut(a)
}

#[inline]
fn map_one(vm: &mut Vm, callback: &FixedCallback<'_, 1>, mut a: ArrayHandle, value: Zval) -> Zval {
    let Some(result) = callback.invoker().invoke(vm, [value]) else {
        return Zval::Null;
    };
    // Recheck the layout after reentry. A singleton hash or a removed
    // tail need not have the cursor and append index of a fresh list.
    if ArrayHandle::strong_count(&a) == 2
        && a.is_packed()
        && a.used() == 1
        && a.next_index() == 1
        && a.can_replay_literal()
        && let Some(out) = take_list_argument(vm, 1, &mut a)
    {
        drop(out.replace_at(0, result));
        return Zval::Arr(a);
    }
    Zval::arr(ZArray::from_exact_values(std::iter::once(result)))
}

fn unary_mapper<'a>(
    vm: &'a Vm,
    builtin: crate::func::FastBuiltin,
) -> impl Fn(&Zval) -> Option<Zval> + 'a {
    #[cfg(not(target_os = "wasi"))]
    return vm.unary_scalar_prefix(builtin);
    #[cfg(target_os = "wasi")]
    move |value| vm.eval_unary_scalar(builtin, value)
}

fn map_keyed(
    vm: &mut Vm,
    a: &ZArray,
    callback: &FixedCallback<'_, 1>,
    by_ref: bool,
    n: usize,
) -> Zval {
    // Packed maps reserve nNumUsed, including holes. Reserving only the
    // live count can turn a high first integer key into a mixed table.
    let used = a.used();
    let mut out = if a.is_packed() {
        ZArray::with_capacity(used)
    } else {
        ZArray::from_unique_str_keys(n, [])
    };
    // A dense mixed table has the same correspondence between live rows
    // and physical positions as a list. Evaluate plain builtin arguments
    // without promoting string keys to snapshots. Resume at the first
    // coercion, reference or interrupt after releasing the table borrow.
    let mut start = 0;
    if !by_ref
        && used == n
        && let Some(call) = callback.resolved_call()
        && let Some(builtin) = vm.unary_callback_builtin(call)
    {
        let evaluate = unary_mapper(vm, builtin);
        let _ = a.try_for_each_entry(|key, value| -> Result<(), ()> {
            let result = evaluate(value).ok_or(())?;
            out.set(key.clone(), result);
            start += 1;
            Ok(())
        });
        if start == used {
            return Zval::arr(out);
        }
    }
    let invoker = callback.invoker();
    for position in start..used {
        let input = if by_ref {
            a.entry_at(position)
                .map(|(key, value)| (key, (*value).clone()))
        } else {
            a.map_input_at(position)
        };
        let Some((key, value)) = input else {
            continue;
        };
        let Some(r) = invoker.invoke(vm, [value]) else {
            return Zval::Null;
        };
        out.set(key.clone(), r);
    }
    Zval::arr(out)
}

/// The output is private, packed and reserved for the entire input range.
/// Evaluate the callback before borrowing the destination buckets.
#[inline]
fn append_map_result(out: &mut ZArray, value: Zval) {
    assert!(out.push_reserved(|| value));
}

fn map_packed(vm: &mut Vm, a: &ZArray, callback: &FixedCallback<'_, 1>, n: usize) -> Zval {
    let mut out = ZArray::with_capacity(n);
    if let Some(call) = callback.resolved_call() {
        if let Some(builtin) = vm.unary_callback_builtin(call) {
            // No PHP callbacks under the table borrow. A coercion or
            // interrupt resumes at the first element still unprocessed.
            let evaluate = unary_mapper(vm, builtin);
            let _ = a.try_for_each_entry(|_, value| -> Result<(), ()> {
                let result = evaluate(value).ok_or(())?;
                append_map_result(&mut out, result);
                Ok(())
            });
        } else {
            vm.map_string_prefix(call, a, &mut out);
        }
    }
    let start = out.len();
    if start == n {
        return Zval::arr(out);
    }
    // A pending write during suspension can leave holes in the original
    // range. Read each argument immediately before its callback.
    let invoker = callback.invoker();
    for position in start..n {
        let Some(value) = packed_argument(a, position) else {
            continue;
        };
        let Some(r) = invoker.invoke(vm, [value]) else {
            return Zval::Null;
        };
        append_map_result(&mut out, r);
    }
    Zval::arr(out)
}

// Keep the row cursors, variadic argument buffers and their unwind paths
// off the native stack of a callback mapping a single input.
#[inline(never)]
fn array_map_multiple(vm: &mut Vm, args: &CallArgs) -> Zval {
    let cb = arg(args, 0);
    let arrays: ArrayInputs = (1..args.len())
        .map(|i| match arg(args, i) {
            Zval::Arr(a) => a,
            _ => ArrayHandle::new(ZArray::new()),
        })
        .collect();
    let n = arrays.iter().map(|a| a.len()).max().unwrap_or(0);
    let call = if cb.is_null() {
        None
    } else {
        let fi = vm.caller_frame_idx();
        match vm.callable_to_call(fi, &cb, false) {
            Some(c) => Some(c),
            None => return Zval::Null,
        }
    };
    if n != 0 && crate::mem::demand_raw(table_request(n as u64, true)) {
        return Zval::Null;
    }
    // The row width never changes, even after a shorter input runs out.
    // Resolve the scope and invocation mode once for fixed-width callbacks.
    enum Mapper<'a> {
        Zip,
        Pair(CallbackInvoker<'a, 2>),
        Triple(CallbackInvoker<'a, 3>),
        Wide(&'a crate::vm::Call),
    }
    let (pair, triple);
    let mapper = match (&call, arrays.len()) {
        (None, _) => Mapper::Zip,
        (Some(c), 2) => {
            pair = vm.fixed_callback(c);
            Mapper::Pair(pair.invoker())
        }
        (Some(c), 3) => {
            triple = vm.fixed_callback(c);
            Mapper::Triple(triple.invoker())
        }
        (Some(c), _) => Mapper::Wide(c),
    };
    let mut out = ZArray::with_capacity(n);
    let mut positions: SmallVec<[usize; 4]> = smallvec::smallvec![0usize; arrays.len()];
    for _ in 0..n {
        if crate::mem::overflow_pending() {
            return Zval::Null;
        }
        // The input handles keep the tables alive across callbacks. Read the
        // next live value in each table, retaining PHP references in the row.
        let mut row = arrays.iter().zip(&mut positions).map(|(array, position)| {
            let current = array.valid_pos(*position);
            array
                .query_entry_at(current, |_, value| {
                    *position = current + 1;
                    value.clone()
                })
                .unwrap_or_else(|| {
                    *position = current;
                    Zval::Null
                })
        });
        let value = match &mapper {
            Mapper::Zip => Some(Zval::arr(ZArray::from_exact_values(row))),
            Mapper::Pair(cb) => cb.invoke(vm, std::array::from_fn(|_| row.next().unwrap())),
            Mapper::Triple(cb) => cb.invoke(vm, std::array::from_fn(|_| row.next().unwrap())),
            Mapper::Wide(c) => vm.invoke_call_row(c, row),
        };
        let Some(value) = value else {
            return Zval::Null;
        };
        append_map_result(&mut out, value);
    }
    Zval::arr(out)
}

pub(crate) fn clone_call(c: &crate::vm::Call) -> crate::vm::Call {
    crate::vm::Call {
        func: c.func.clone(),
        this: c.this.clone(),
        called_scope: c.called_scope,
        closure: c.closure.clone(),
        args: crate::value_buffer::ValueBuffer::new(),
        named: None,
        has_named: false,
        magic_name: c.magic_name.clone(),
        is_ctor: false,
        dynamic: c.dynamic,
        extra_named: c.extra_named,
        implicit_this: false,
    }
}

pub(crate) fn prepare_cb(vm: &mut Vm, cb: &Zval) -> Option<crate::vm::Call> {
    let fi = vm.caller_frame_idx();
    vm.callable_to_call(fi, cb, false)
}

/// A filter tests a reference's live value. Do not carry a RefCell
/// borrow across a diagnostic, which can replace the referenced value.
#[inline(always)]
fn filter_truth(value: &Zval) -> Option<bool> {
    let guard;
    let value = if let Zval::Ref(r) = value {
        guard = r.borrow();
        &*guard
    } else {
        value
    };
    match value {
        Zval::Double(d) if d.is_nan() => None,
        Zval::Arr(a) => Some(!a.is_empty()),
        _ => Some(truthy(value)),
    }
}

#[inline(always)]
fn filter_result(vm: &mut Vm, value: &Zval) -> Option<bool> {
    match value {
        Zval::Bool(keep) => Some(*keep),
        Zval::Ref(_) | Zval::Double(_) => filter_checked_result(vm, value),
        _ => Some(truthy(value)),
    }
}

fn filter_checked_result(vm: &mut Vm, value: &Zval) -> Option<bool> {
    if let Some(keep) = filter_truth(value) {
        return Some(keep);
    }
    vm.is_true(&value.deref());
    (vm.exception.is_none() && !vm.is_exiting()).then(|| truthy(value))
}

// The array tracks whether any bucket can hold a reference. Plain arrays
// need no pre-scan before callback iteration.
#[cfg(not(target_os = "wasi"))]
fn has_direct_references(a: &ZArray) -> bool {
    let mut found = false;
    a.for_each_direct_ref(|_| found = true);
    found
}

enum FilterCallback<'a> {
    Value(CallbackInvoker<'a, 1>),
    Key(CallbackInvoker<'a, 1>),
    Both(CallbackInvoker<'a, 2>),
}

/// The caller excluded complex values and bounded the table size. NAN
/// diagnostics still need the original frame and a live bucket cursor.
pub(crate) fn filter_scalars(input: &ArrayHandle) -> Option<Zval> {
    // The direct call owns its temporary until the result is installed.
    // A shared input needs a separate table even when every value passes.
    if ArrayHandle::strong_count(input) == 1
        && !input.is_empty()
        && input.is_packed()
        && input.used() == input.len()
        && input.next_index() == input.len() as i64
        && input.can_replay_literal()
        && input
            .try_for_each_entry(|_, v| (filter_truth(v) == Some(true)).then_some(()).ok_or(()))
            .is_ok()
    {
        return Some(Zval::Arr(input.clone()));
    }
    let mut out = ZArray::new();
    if input.filter_prefix(&mut out, filter_truth).is_some() {
        return None;
    }
    Some(Zval::arr(out))
}

pub(crate) fn array_filter(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let [input, cb, mode] = args.deref_prefix();
    filter_values(vm, [input, cb], to_long(&mode))
}

pub(crate) fn filter_values(vm: &mut Vm, [input, cb]: [Zval; 2], mode: i64) -> Zval {
    let Zval::Arr(a) = input else {
        return Zval::new_arr();
    };
    #[cfg(not(target_os = "wasi"))]
    if mode != 1
        && mode != 2
        && matches!(cb, Zval::Obj(_))
        && vm.fiber_yielder().is_none()
        && a.has_only_scalars()
        && let Some(callback) = vm.closure_callback(&cb, |_| false)
    {
        let len = a.len();
        if len == 0 {
            return Zval::new_arr();
        }
        let mut out = ZArray::new();
        let Some(pos) = vm.filter_value_prefix(&callback, &a, &mut out) else {
            return Zval::arr(out);
        };
        let invoker = callback.invoker();
        if !a.is_packed() {
            return filter_keyed(vm, &a, pos, out, |vm, _, value| invoker.invoke(vm, [value]));
        }
        if pos != 0 {
            return filter_packed(vm, &a, &invoker, pos, out);
        }
        // With just the frame and our local owning this scalar list, no
        // native container or reference can change its buckets in place.
        if ArrayHandle::strong_count(&a) == 2
            && a.used() == len
            && vm
                .frame()
                .args()
                .is_some_and(|args| args.matches_array(0, &a))
        {
            if len <= 2 {
                let Some(rejected) = filter_short_list(vm, &a, &invoker, len) else {
                    return Zval::Null;
                };
                return finish_filter_list(vm, a, len, rejected);
            }
            return filter_list(vm, a, &invoker, len);
        }
        return filter_packed(vm, &a, &invoker, 0, out);
    }
    filter_general(vm, &a, &cb, mode, ZArray::new())
}

#[cfg(not(target_os = "wasi"))]
#[inline]
fn filter_list_value(a: &ZArray, pos: usize) -> Zval {
    a.query_entry_at(pos, |_, value| crate::kernel::vec::clone_slot(value))
        .expect("dense temporary list")
}

#[cfg(not(target_os = "wasi"))]
#[inline]
fn filter_test(vm: &mut Vm, invoker: &CallbackInvoker<'_, 1>, value: Zval) -> Option<bool> {
    match invoker.invoke(vm, [value])? {
        Zval::Bool(keep) => Some(keep),
        result => filter_result(vm, &result),
    }
}

/// At most one accepted string needs an extra owner across the next call.
/// Bit zero always describes the final position.
#[cfg(not(target_os = "wasi"))]
#[inline]
fn filter_short_list(
    vm: &mut Vm,
    a: &ZArray,
    invoker: &CallbackInvoker<'_, 1>,
    len: usize,
) -> Option<u64> {
    let first = filter_list_value(a, 0);
    let counted = matches!(&first, Zval::Str(s) if s.counted().is_some());
    let keep = filter_test(vm, invoker, first)?;
    if len == 1 {
        return Some(u64::from(!keep));
    }
    let _owner = (keep && counted).then(|| filter_list_value(a, 0));
    let last = filter_test(vm, invoker, filter_list_value(a, 1))?;
    Some((u64::from(!keep) << 1) | u64::from(!last))
}

/// The frame must still expose the complete list during every callback.
/// Record rejections in the last word of positions, regardless of prefix
/// length. An earlier rejection switches to the streaming path.
#[cfg(not(target_os = "wasi"))]
fn filter_list(vm: &mut Vm, a: ArrayHandle, invoker: &CallbackInvoker<'_, 1>, len: usize) -> Zval {
    let mut rejected = 0u64;
    let mut strings = smallvec::SmallVec::<[ZStr; 4]>::new();
    for pos in 0..len {
        let value = filter_list_value(&a, pos);
        let counted = matches!(&value, Zval::Str(s) if s.counted().is_some());
        let Some(keep) = filter_test(vm, invoker, value) else {
            return Zval::Null;
        };
        if keep {
            // A later callback can inspect the result's extra string owner
            // through another bucket or a backtrace of the builtin frame.
            if counted && pos + 1 < len {
                // Stream a long string prefix instead of accumulating an
                // unbounded second set of owners. After a rejection at
                // most one word of positions remains.
                if rejected == 0 && strings.len() == strings.inline_size() {
                    drop(strings);
                    return filter_list_suffix(vm, &a, invoker, pos + 1, pos + 1);
                }
                a.query_entry_at(pos, |_, value| {
                    if let Zval::Str(s) = value {
                        strings.push(s.clone());
                    }
                });
            }
            continue;
        }
        let bit = len - 1 - pos;
        // A fresh sparse result can become a hash when its next key
        // skips a packed growth boundary. Only reuse larger tables once
        // the accepted prefix already needs their final capacity.
        if bit >= u64::BITS as usize || (len > 8 && pos <= len.next_power_of_two() / 2) {
            drop(strings);
            return filter_list_suffix(vm, &a, invoker, pos, pos + 1);
        }
        rejected |= 1 << bit;
    }
    drop(strings);
    finish_filter_list(vm, a, len, rejected)
}

#[cfg(not(target_os = "wasi"))]
fn finish_filter_list(vm: &Vm, mut a: ArrayHandle, len: usize, mut rejected: u64) -> Zval {
    if rejected == 0 {
        return if ArrayHandle::strong_count(&a) == 2
            && a.next_index() == len as i64
            && a.can_replay_literal()
        {
            Zval::Arr(a)
        } else {
            reindex_values(&a, len)
        };
    }
    let next = len - rejected.trailing_ones() as usize;
    if next == 0 {
        return Zval::new_arr();
    }
    // A backtrace can retain the input even on the last call. Only edit
    // after detaching the matching slot and obtaining exclusive access.
    if ArrayHandle::strong_count(&a) == 2
        && a.can_replay_literal()
        && let Some(out) = take_list_argument(vm, 0, &mut a)
    {
        while rejected != 0 {
            drop(out.remove_at(len - 1 - rejected.trailing_zeros() as usize));
            rejected &= rejected - 1;
        }
        out.set_next_free(next as i64);
        out.set_ip(0);
        return Zval::Arr(a);
    }
    filter_list_copy(&a, len, next, rejected)
}

// Keep the result builder off the callback stack for reusable lists.
#[cfg(not(target_os = "wasi"))]
#[inline(never)]
fn filter_list_suffix(
    vm: &mut Vm,
    a: &ZArray,
    invoker: &CallbackInvoker<'_, 1>,
    count: usize,
    resume: usize,
) -> Zval {
    filter_packed(vm, a, invoker, resume, filter_list_prefix(a, count))
}

#[cfg(not(target_os = "wasi"))]
#[inline(never)]
fn filter_list_copy(a: &ZArray, len: usize, next: usize, rejected: u64) -> Zval {
    if rejected.count_ones() as usize == len - next {
        return Zval::arr(filter_list_prefix(a, next));
    }
    let mut out = ZArray::new();
    let mut remaining = len;
    // The private packed source has unique keys and the mask is complete.
    let missed = a.filter_prefix(&mut out, |_| {
        remaining -= 1;
        Some(remaining >= u64::BITS as usize || rejected & (1 << remaining) == 0)
    });
    debug_assert!(missed.is_none());
    Zval::arr(out)
}

/// The predicate has finished with this prefix. Copy it under one source
/// borrow without repeating integer lookups or invoking PHP.
#[cfg(not(target_os = "wasi"))]
fn filter_list_prefix(a: &ZArray, count: usize) -> ZArray {
    if count == 0 {
        return ZArray::new();
    }
    if count == 1 {
        let value = indexed_argument(a, 0).expect("dense temporary list");
        return ZArray::from_exact_values(std::iter::once(value));
    }
    let mut out = ZArray::with_capacity(count);
    let mut remaining = count;
    let _ = a.try_for_each_entry(|_, value| {
        assert!(out.push_reserved(|| crate::kernel::vec::clone_slot(value)));
        remaining -= 1;
        if remaining == 0 { Err(()) } else { Ok(()) }
    });
    out
}

#[cfg(not(target_os = "wasi"))]
fn filter_packed(
    vm: &mut Vm,
    a: &ZArray,
    invoker: &CallbackInvoker<'_, 1>,
    start: usize,
    mut out: ZArray,
) -> Zval {
    // Foreach fixes nNumUsed before the first call. A native store can
    // replace the accepted operand or append beyond the original range.
    for pos in start..a.used() {
        let Some(value) = packed_argument(a, pos) else {
            continue;
        };
        let Some(r) = invoker.invoke(vm, [value]) else {
            return Zval::Null;
        };
        let Some(keep) = filter_result(vm, &r) else {
            return Zval::Null;
        };
        if keep && let Some(mut value) = a.query_entry_at(pos, |_, v| dup_value(v)) {
            // Build the first kept bucket directly. Later dense results
            // can use spare packed capacity, but holes retain their keys.
            if pos == 0 {
                out = ZArray::from_exact_values(std::iter::once(value));
            } else if pos as i64 != out.next_index()
                || !out.push_reserved(|| std::mem::take(&mut value))
            {
                out.set(Key::Int(pos as i64), value);
            }
        }
    }
    Zval::arr(out)
}

/// Snapshot only the callback argument and a stable key read. A rejected
/// bucket never needs a PHP key owner. As in array.c, copy the accepted
/// operand after the callback, with no table borrow spanning the call.
#[cfg(not(target_os = "wasi"))]
fn filter_keyed(
    vm: &mut Vm,
    a: &ZArray,
    start: usize,
    mut out: ZArray,
    invoke: impl Fn(&mut Vm, &Key, Zval) -> Option<Zval>,
) -> Zval {
    for pos in start..a.used() {
        let Some((key, value)) = a.map_input_at(pos) else {
            continue;
        };
        let Some(result) = invoke(vm, &key, value) else {
            return Zval::Null;
        };
        let Some(keep) = filter_result(vm, &result) else {
            return Zval::Null;
        };
        if keep && let Some(value) = a.query_entry_at(pos, |_, v| dup_value(v)) {
            out.set(key.clone(), value);
        }
    }
    Zval::arr(out)
}

// Keep key/both dispatch, callback fallback storage and versioned bucket
// cursors off the stack while an ordinary packed predicate runs.
#[inline(never)]
fn filter_general(vm: &mut Vm, a: &ZArray, cb: &Zval, mode: i64, mut out: ZArray) -> Zval {
    if cb.is_null() {
        // A NAN conversion can invoke an error handler. Finish the plain
        // prefix under one borrow, then release it before any diagnostics.
        // The bulk copier retains wrappers. zval_add_ref instead unwraps
        // a reference owned solely by this bucket, leaving the source intact.
        if let Some(processed) = a.filter_prefix(&mut out, |value| match value {
            Zval::Ref(r) if r.refcount() == 1 => None,
            _ => filter_truth(value),
        }) {
            for (entry, key, value) in a.filter_inputs(true).skip(processed) {
                if !vm.is_true(&value) {
                    continue;
                }
                if vm.exception.is_some() || vm.is_exiting() {
                    return Zval::Null;
                }
                // The handler can change a referenced NAN before the test.
                let warned = matches!(value, Zval::Double(d) if d.is_nan());
                if let Some(Some(value)) =
                    entry.query(|_, v| (!warned || truthy(v)).then(|| dup_value(v)))
                {
                    out.set(key.clone(), value);
                }
            }
        }
        return Zval::arr(out);
    }
    let mut fallback = None;
    let (unary, both);
    let callback = if mode == 1 {
        let Some(cb) = vm.resolve_fixed_callback(cb, &mut fallback, |_| true) else {
            return Zval::Null;
        };
        both = cb;
        FilterCallback::Both(both.invoker())
    } else {
        let Some(cb) = vm.resolve_fixed_callback(cb, &mut fallback, |_| mode != 2) else {
            return Zval::Null;
        };
        unary = cb;
        if mode == 2 {
            FilterCallback::Key(unary.invoker())
        } else {
            FilterCallback::Value(unary.invoker())
        }
    };
    #[cfg(not(target_os = "wasi"))]
    if mode != 2 && vm.fiber_yielder().is_none() && !has_direct_references(a) {
        let resolved = match &callback {
            FilterCallback::Value(cb) | FilterCallback::Key(cb) => cb.callback().resolved_call(),
            FilterCallback::Both(cb) => cb.callback().resolved_call(),
        };
        let resume = if let Some(call) = resolved {
            if mode != 1
                && a.len() == a.used()
                && let Some(builtin) = vm.unary_callback_builtin(call)
            {
                let evaluate = vm.unary_scalar_prefix(builtin);
                a.filter_prefix(&mut out, |value| {
                    let result = evaluate(value)?;
                    filter_truth(&result)
                })
            } else {
                vm.filter_row_prefix(call, a, mode, &mut out)
            }
        } else if let FilterCallback::Value(cb) = &callback {
            if a.is_empty() {
                return Zval::arr(out);
            }
            vm.filter_value_prefix(cb.callback(), a, &mut out)
        } else {
            Some(0)
        };
        let Some(pos) = resume else {
            return Zval::arr(out);
        };
        return match &callback {
            FilterCallback::Value(cb) if a.is_packed() => filter_packed(vm, a, cb, pos, out),
            FilterCallback::Value(cb) => {
                filter_keyed(vm, a, pos, out, |vm, _, v| cb.invoke(vm, [v]))
            }
            FilterCallback::Both(cb) => {
                filter_keyed(vm, a, pos, out, |vm, k, v| cb.invoke(vm, [v, key_zval(k)]))
            }
            FilterCallback::Key(_) => unreachable!(),
        };
    }
    for (entry, key, value) in a.filter_inputs(mode != 2) {
        let result = match &callback {
            FilterCallback::Key(cb) => cb.invoke(vm, [key_zval(&key)]),
            FilterCallback::Both(cb) => cb.invoke(vm, [value, key_zval(&key)]),
            FilterCallback::Value(cb) => cb.invoke(vm, [value]),
        };
        let Some(r) = result else { return Zval::Null };
        let Some(keep) = filter_result(vm, &r) else {
            return Zval::Null;
        };
        if keep {
            // array.c copies operand after the callback, while the foreach
            // key was cached before it. A pending Fiber write can change it.
            let Some(value) = entry.query(|_, value| dup_value(value)) else {
                continue;
            };
            out.set(key.clone(), value);
        }
    }
    Zval::arr(out)
}

fn array_reduce(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let a = arr(args, 0);
    let mut acc = if has_arg(args, 2) {
        arg(args, 2)
    } else {
        Zval::Null
    };
    let Some(call) = prepare_cb(vm, &arg(args, 1)) else {
        return Zval::Null;
    };
    let callback = vm.fixed_callback(&call);
    let invoker = callback.invoker();
    for position in 0..a.used() {
        let Some(value) = a.query_entry_at(position, |_, value| value.deref()) else {
            continue;
        };
        let Some(r) = invoker.invoke(vm, [acc, value]) else {
            return Zval::Null;
        };
        acc = r;
    }
    acc
}

fn array_walk_impl(vm: &mut Vm, args: &mut CallArgs, recursive: bool) -> Zval {
    // HASH_OF(): an object argument goes through its `get_properties`
    // handler, so a lazy object initializes first (and a proxy walks its
    // real instance's table)
    if let Zval::Obj(o) = arg(args, 0)
        && crate::builtins::lazy::must_init(&o)
    {
        let Some(inst) = crate::builtins::lazy::init_lazy(vm, &o) else {
            return Zval::Bool(true);
        };
        drop(args.replace(0, Zval::Ref(ZRef::new(Zval::Obj(inst)))));
    }
    let Some(r) = ref_arr(args, 0) else {
        return Zval::Bool(true);
    };
    let extra = if has_arg(args, 2) {
        Some(arg(args, 2))
    } else {
        None
    };
    let Some(call) = prepare_cb(vm, &arg(args, 1)) else {
        return Zval::Null;
    };
    walk(vm, &r, &call, &extra, recursive, &mut Vec::new());
    Zval::Bool(true)
}

/// The element's own slot as a reference (`ZVAL_MAKE_REF`, array.c:1546).
/// Object keys are the mangled property names, like the property hash.
fn elem_ref(r: &ZRef, k: &Key) -> Option<ZRef> {
    let obj = match &*r.borrow() {
        Zval::Obj(o) => Some(o.clone()),
        _ => None,
    };
    if let Some(o) = obj {
        let ce = o.ce().clone();
        if let Key::Str(kn) = k {
            #[cfg(all(unix, feature = "ext-ev"))]
            if let Some(Zval::Ref(reference)) =
                super::ev::cached_iteration_value(&o, kn, true, None)
            {
                return Some(reference);
            }
            let slot = ce
                .slots
                .iter()
                .position(|p| crate::vm::objects::mangle_prop_name(p).as_bytes() == kn.as_bytes());
            if let Some(i) = slot {
                let mut props = o.props.borrow_mut();
                if props[i].is_undef() {
                    return None;
                }
                let r = crate::vm::make_ref(&mut props[i]);
                // a typed property reference carries its type source
                // (array.c:1533)
                if ce.slots[i].ty.is_some() {
                    r.0.sources.borrow_mut().push(ce.slots[i].clone());
                }
                return Some(r);
            }
        }
        let mut d = o.dyn_props.borrow_mut();
        let d = d.as_mut()?;
        return d.update(k, crate::vm::make_ref);
    }
    let mut v = r.borrow_mut();
    let Zval::Arr(a) = &mut *v else { return None };
    let a = ArrayHandle::make_mut(a);
    a.update(k, crate::vm::make_ref)
}

#[derive(Default)]
struct WalkProperties {
    #[cfg(all(unix, feature = "ext-ev"))]
    object: Option<crate::object::WeakZObj>,
    #[cfg(all(unix, feature = "ext-ev"))]
    slots: Option<super::ev::PropertyWalk>,
}

impl WalkProperties {
    #[cfg(all(unix, feature = "ext-ev"))]
    fn ev_slot(
        &mut self,
        object: &crate::object::ZObj,
        properties: &ZArray,
        mut pos: usize,
    ) -> Option<(Key, usize)> {
        let weak = object.downgrade();
        if self
            .object
            .as_ref()
            .is_none_or(|old| !crate::object::WeakZObj::ptr_eq(old, &weak))
        {
            self.slots = super::ev::observe_property_walk(object);
            self.object = Some(weak);
            pos = 0;
        }
        self.slots.as_ref()?.borrow_mut().next_slot(properties, pos)
    }
}

/// Live slot at or after `p` in the table behind `r` (a hash iterator's `pos`).
fn slot_at(_vm: &mut Vm, r: &ZRef, p: usize, _walk: &mut WalkProperties) -> Option<(Key, usize)> {
    let object = match &*r.borrow() {
        Zval::Arr(a) => {
            let p = a.valid_pos(p);
            return a.entry_at(p).map(|(k, _)| (k.clone(), p));
        }
        Zval::Obj(o) => o.clone(),
        _ => return None,
    };
    #[cfg(all(unix, feature = "ext-ev"))]
    if let Some(properties) = super::ev::properties(_vm, &object, false) {
        return _walk.ev_slot(&object, &properties, p);
    }

    let ce = object.ce();
    let mut out = ZArray::with_capacity(ce.slots.len());
    for info in &ce.slots {
        if object.props.borrow()[info.slot as usize].is_undef() {
            continue;
        }
        out.set(
            Key::Str(crate::vm::objects::mangle_prop_name(info)),
            Zval::Null,
        );
    }
    if let Some(d) = object.dyn_props.borrow().as_ref() {
        for (k, _) in d.iter() {
            out.set(k.clone(), Zval::Null);
        }
    }
    let p = out.valid_pos(p);
    out.entry_at(p).map(|(k, _)| (k.clone(), p))
}

#[cfg(all(unix, feature = "ext-ev"))]
fn refresh_ev_walk_properties(r: &ZRef, vm: &mut Vm) {
    if let Zval::Obj(object) = r.get() {
        // PHP reloads the object's properties after a callback throws.
        super::ev::computed_properties(vm, &object);
    }
}

fn walk(
    vm: &mut Vm,
    r: &ZRef,
    call: &crate::vm::Call,
    extra: &Option<Zval>,
    recursive: bool,
    stack: &mut Vec<usize>,
) {
    // array.c:1470: the recursive walk stops at the stack limit
    if vm.stack_overflow() {
        return;
    }
    // array.c:1610: `pos` is a hash iterator slot, so a callback that
    // replaces or shrinks the table resumes from the same slot
    if !matches!(&*r.borrow(), Zval::Arr(_) | Zval::Obj(_)) {
        return;
    }
    let mut pos = 0usize;
    let mut properties = WalkProperties::default();
    // the table the iterator position belongs to; a replaced table gets a
    // fresh iterator positioned at its internal pointer
    let mut table = match &*r.borrow() {
        Zval::Arr(a) => ArrayHandle::as_ptr(a) as usize,
        _ => 0,
    };
    loop {
        let Some((k, p)) = slot_at(vm, r, pos, &mut properties) else {
            break;
        };
        pos = p + 1;
        let Some(er) = elem_ref(r, &k) else { continue };
        // elem_ref may have split the table (copy-on-write), so take the
        // identity we are iterating after it
        if let Zval::Arr(a) = &*r.borrow() {
            table = ArrayHandle::as_ptr(a) as usize;
        }
        if recursive && matches!(&*er.borrow(), Zval::Arr(_)) {
            // PHP protects the reference chain (array.c:1567), not the
            // table pointer: by-ref self-references can have a separated
            // table after copy-on-write. Only ancestors count; siblings
            // may share the same table and must not look like recursion.
            let id = er.id();
            if stack.contains(&id) {
                vm.throw_error("Error", "Recursion detected");
                break;
            }
            stack.push(id);
            walk(vm, &er, call, extra, true, stack);
            stack.pop();
            if vm.exception.is_some() {
                #[cfg(all(unix, feature = "ext-ev"))]
                refresh_ev_walk_properties(r, vm);
                break;
            }
            continue;
        }
        let value = Zval::Ref(er);
        let key = k.to_zval();
        let failed = match extra {
            Some(e) => vm.invoke_call_fixed(call, [value, key, e.clone()]),
            None => vm.invoke_call_fixed(call, [value, key]),
        }
        .is_none();
        if failed && vm.exception.is_some() {
            #[cfg(all(unix, feature = "ext-ev"))]
            refresh_ev_walk_properties(r, vm);
            break;
        }
        // a non-array/object is an error (array.c:1621)
        match &*r.borrow() {
            Zval::Arr(a) => {
                let p = ArrayHandle::as_ptr(a) as usize;
                if p != table {
                    table = p;
                    // a fresh table hands the iterator its internal pointer
                    // (hash_iterator_pos_ex, hash.c:626)
                    pos = a.ip();
                }
            }
            Zval::Obj(_) => {}
            _ => {
                vm.type_error("Iterated value is no longer an array or object");
                break;
            }
        }
    }
}

fn array_walk(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    array_walk_impl(vm, args, false)
}
fn array_walk_recursive(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    array_walk_impl(vm, args, true)
}

fn in_array(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    search_array(vm, args, crate::func::FastBuiltin::InArray)
}

fn array_search(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    search_array(vm, args, crate::func::FastBuiltin::ArraySearch)
}

#[inline]
fn search_array(vm: &mut Vm, args: &CallArgs, builtin: crate::func::FastBuiltin) -> Zval {
    let [needle, haystack, mode] = args.deref_prefix();
    let Zval::Arr(a) = &haystack else {
        return Zval::Bool(false);
    };
    let strict = truthy(&mode);
    let return_key = builtin == crate::func::FastBuiltin::ArraySearch;
    if strict {
        // Share the strict scalar and object identity scans with direct calls.
        if let Some(found) = vm.eval_fast_fused_builtin(builtin, &[&needle, &haystack, &mode]) {
            return found;
        }
    } else if crate::vm::execute::slot_is_safe_overwrite(&needle) && a.has_only_scalars() {
        // Scalar comparisons cannot reenter PHP. Scan under one borrow,
        // without promoting each bucket to an escaping read.
        return a
            .try_for_each_entry(|key, value| {
                if vm.is_equal(value, &needle) {
                    Err(if return_key {
                        key.to_zval()
                    } else {
                        Zval::Bool(true)
                    })
                } else {
                    Ok(())
                }
            })
            .err()
            .unwrap_or(Zval::Bool(false));
    }
    // Complex comparisons can run user code or recursively visit the table.
    let mut matches = |value: &Zval| {
        if strict {
            crate::vm::ops::is_identical(vm, value, &needle)
        } else {
            vm.is_equal(&value.deref(), &needle)
        }
    };
    if return_key {
        for (key, value) in a.iter() {
            if matches(&value) {
                return key_zval(&key);
            }
        }
        Zval::Bool(false)
    } else {
        Zval::Bool(a.values().any(|value| matches(&value)))
    }
}

fn array_key_exists(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let k = arg(args, 0);
    match arg(args, 1) {
        Zval::Arr(a) => {
            let key = match &k {
                Zval::Null => {
                    vm.deprecated("Using null as the key parameter for array_key_exists() is deprecated, use an empty string instead");
                    Key::Str(ZStr::empty())
                }
                Zval::Resource(r) => {
                    vm.warn(format!(
                        "Resource ID#{} used as offset, casting to integer ({})",
                        r.id, r.id
                    ));
                    Key::Int(r.id)
                }
                Zval::Arr(_) | Zval::Obj(_) => {
                    vm.arg_type_error(1, "must be a valid array offset type");
                    return Zval::Null;
                }
                _other => match vm.dim_key_guarded(&a, &k, crate::vm::execute::DimCtx::Read) {
                    Some(k) => k,
                    // the key conversion destroyed the array: nothing is in it
                    None => return Zval::Bool(false),
                },
            };
            Zval::Bool(a.contains_key(&key))
        }
        _ => Zval::Bool(false),
    }
}

fn array_key_first(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    arr(args, 0)
        .first()
        .map(|(k, _)| key_zval(&k))
        .unwrap_or(Zval::Null)
}
fn array_key_last(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    arr(args, 0)
        .last()
        .map(|(k, _)| key_zval(&k))
        .unwrap_or(Zval::Null)
}

fn array_push(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(r) = ref_arr(args, 0) else {
        return Zval::Null;
    };
    let vals: Vec<Zval> = args.slice(1..).iter().map(|v| v.deref()).collect();
    let res = with_ref_array(&r, |a| {
        for v in vals {
            if a.push(v).is_none() {
                return Err(());
            }
        }
        Ok(a.len() as i64)
    });
    match res {
        Some(Ok(n)) => Zval::Long(n),
        Some(Err(())) => {
            vm.plain_error(
                "Cannot add element to the array as the next element is already occupied",
            );
            Zval::Null
        }
        None => Zval::Null,
    }
}

fn array_pop(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(r) = ref_arr(args, 0) else {
        return Zval::Null;
    };
    with_ref_array(&r, pop_element)
        .unwrap_or(Zval::Null)
        .unref()
}

/// prev_pos clamps its starting point to the physical end under the
/// same borrow that skips any trailing holes.
#[inline]
fn last_position(a: &ZArray) -> Option<usize> {
    a.prev_pos(usize::MAX)
}

// Keep the element wrapped until the caller releases the array borrow.
// The last element can be a reference to the array itself.
pub(crate) fn pop_element(a: &mut ZArray) -> Zval {
    let Some(pos) = last_position(a) else {
        return Zval::Null;
    };
    // array.c:3616 deletes the located bucket directly. Only a numeric
    // tail can affect the next append, so never retain a string key.
    let index = if a.is_packed() {
        Some(pos as i64)
    } else {
        a.query_entry_at(pos, |key, _| match key {
            Key::Int(i) => Some(*i),
            Key::Str(_) => None,
        })
        .flatten()
    };
    let v = a.remove_at(pos);
    if let Some(i) = index
        && i.checked_add(1) == Some(a.next_index())
    {
        a.set_next_free(i);
    }
    a.reset_ip();
    v
}

fn array_shift(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(r) = ref_arr(args, 0) else {
        return Zval::Null;
    };
    let first = with_ref_array(&r, ZArray::shift).unwrap_or(Zval::Null);
    // outside the borrow: the element may reference the array itself
    first.unref()
}

fn array_unshift(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(r) = ref_arr(args, 0) else {
        return Zval::Null;
    };
    let vals: Vec<Zval> = args.slice(1..).iter().map(|v| v.deref()).collect();
    with_ref_array(&r, |a| {
        let count = vals.len() as i64;
        let entries = a.take_entries();
        let mut out = ZArray::new();
        for v in vals {
            out.push(v);
        }
        for (k, v) in entries {
            match k {
                Key::Int(_) => {
                    out.push(v);
                }
                k => {
                    out.set(k, v);
                }
            }
        }
        *a = a.rebuilt_with_foreach_offset(out, count);
        Zval::Long(a.len() as i64)
    })
    .unwrap_or(Zval::Null)
}

fn array_reverse(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let a = arr(args, 0);
    let preserve = has_arg(args, 1) && truthy(&arg(args, 1));
    // array.c:4823: a packed reverse copies through a reference only when
    // something else still holds it. A leftover foreach reference (refcount 1)
    // is the value itself.
    let unwrap = a.is_packed() && !preserve;
    let mut out = ZArray::new();
    for (k, v) in a.iter().rev() {
        let v = if unwrap {
            crate::array::unref_copy(&v)
        } else {
            v.clone()
        };
        match &*k {
            Key::Int(_) if !preserve => {
                out.push(v);
            }
            k => {
                out.set(k.clone(), v);
            }
        }
    }
    Zval::arr(out)
}

fn sum_product(vm: &mut Vm, args: &CallArgs, product: bool) -> Zval {
    let a = arr(args, 0);
    let mut acc = Zval::Long(if product { 1 } else { 0 });
    let fname = if product {
        "array_product"
    } else {
        "array_sum"
    };
    let op = if product {
        crate::opcode::Opcode::Mul
    } else {
        crate::opcode::Opcode::Add
    };
    let op_name = if product {
        "Multiplication"
    } else {
        "Addition"
    };
    for v in a.values() {
        let v = v.deref();
        // objects are cast to a number; anything the operator rejects backs
        // out to 0 (strings, resources) with a warning, for BC (array.c:6510)
        let v = match &v {
            Zval::Obj(o) => {
                // Z_OBJ_HT cast_object(_IS_NUMBER), not the operator hook
                match crate::builtins::classes::object_cast_number(
                    vm,
                    o,
                    crate::builtins::classes::NumWant::Number,
                ) {
                    Some(Zval::Long(n)) => Zval::Long(n),
                    Some(Zval::Double(n)) => Zval::Double(n),
                    _ => {
                        // the cast raised a TypeError, which array_sum drops
                        vm.exception = None;
                        vm.warn(format!(
                            "{fname}(): {op_name} is not supported on type {}",
                            v.value_name()
                        ));
                        continue;
                    }
                }
            }
            v => v.clone(),
        };
        let r = vm.binary_op(op, &acc, &v);
        if vm.exception.is_some() {
            // the operator raised: clear it, warn, and back out with 0, which
            // is what a non-numeric string or resource used to contribute
            vm.exception = None;
            vm.warn(format!(
                "{fname}(): {op_name} is not supported on type {}",
                v.value_name()
            ));
            // BC: a string used to cast to 0, a resource to its id (array.c:6531)
            let fallback = match &v {
                Zval::Str(_) => Some(Zval::Long(0)),
                Zval::Resource(r) => Some(Zval::Long(r.id)),
                _ => None,
            };
            if let Some(f) = fallback {
                acc = vm.binary_op(op, &acc, &f);
            }
            continue;
        }
        acc = r;
    }
    acc
}

fn array_sum(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    sum_product(vm, args, false)
}
fn array_product(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    sum_product(vm, args, true)
}

/// Use byte equality, including embedded NULs. Avoid hashing short lists
/// and highly repetitive inputs. Own the bytes so a later __toString
/// callback sees no extra PHP references.
enum StringSet {
    Small(Vec<Vec<u8>>),
    Indexed(HashSet<Vec<u8>>),
}

impl StringSet {
    fn new() -> Self {
        Self::Small(Vec::new())
    }

    fn contains(&self, key: &[u8]) -> bool {
        match self {
            Self::Small(keys) => keys.iter().any(|s| s == key),
            Self::Indexed(index) => index.contains(key),
        }
    }

    fn insert(&mut self, key: &[u8], total_probes: usize) -> bool {
        if self.contains(key) {
            return false;
        }
        match self {
            Self::Small(keys) => {
                keys.push(key.to_vec());
                // Amortize the transition over the remaining probes.
                if keys.len() == 8 && total_probes > 32 {
                    *self = Self::Indexed(std::mem::take(keys).into_iter().collect());
                }
            }
            Self::Indexed(index) => {
                index.insert(key.to_vec());
            }
        }
        true
    }
}

fn array_unique(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let a = arr(args, 0);
    let flags = l(args, 1, 2);
    if a.len() <= 1 {
        return Zval::Arr(a);
    }
    let n = a.len();
    if flags == 2 {
        let mut out = ZArray::new();
        let mut seen = StringSet::new();
        for (k, v) in a.iter() {
            let Some(s) = vm.to_zstr(&v.deref()) else {
                return Zval::Null;
            };
            if seen.insert(s.as_bytes(), n) {
                out.set(k.clone(), dup_value(&v));
            }
        }
        return Zval::arr(out);
    }
    // Other modes remove duplicates from a copy, preserving the next
    // integer key even when a trailing duplicate is deleted.
    let mut out = (*a).clone();
    // Regular comparison is exact for plain integers. Check the entire
    // input before using that rule. Mixed types and references must still
    // go through the comparator, which can run PHP.
    if flags == 0 && a.values().all(|v| matches!(*v, Zval::Long(_))) {
        let mut seen = HashSet::new();
        a.for_each_entry(|k, v| {
            if let Zval::Long(n) = v
                && !seen.insert(*n)
            {
                out.remove(k);
            }
        });
        return Zval::arr(out);
    }
    // Mixed comparisons need not be transitive. Match array.c's unstable
    // sort and compare each element with the last retained original index.
    let entries = a.map_entries_owned(|k, v| (k.clone(), v.clone()));
    let mut order = OwnedVec::from_exact_iter(0..n);
    let mut cmp = |vm: &mut Vm, a: &Entry, b: &Entry| sort_compare(vm, &a.1, &b.1, flags);
    sort_indices(vm, &entries, &mut order, 0, n, &mut cmp, false);
    let mut kept = order[0];
    for &i in &order[1..] {
        if vm.exception.is_some() {
            return Zval::Null;
        }
        if cmp(vm, &entries[kept], &entries[i]) == 0 {
            out.remove(&entries[kept.max(i)].0);
            kept = kept.min(i);
        } else {
            kept = i;
        }
    }
    Zval::arr(out)
}

fn array_fill(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let start = l(args, 0, 0);
    let n = l(args, 1, 0);
    if n == 0 {
        return Zval::new_arr();
    }
    if n < 0 {
        vm.arg_value_error(2, "must be greater than or equal to 0");
        return Zval::Null;
    }
    // array.c:2809: a count past INT_MAX is refused before anything is built
    if n > i32::MAX as i64 {
        vm.arg_value_error(2, "is too large");
        return Zval::Null;
    }
    // `start_key > LONG_MAX - num + 1`, without overflowing the check
    if start > i64::MAX - n + 1 {
        vm.plain_error("Cannot add element to the array as the next element is already occupied");
        return Zval::Null;
    }
    // `hash_init(hash_check_size)`: a table over HT_MAX_SIZE aborts
    // before a single bucket is allocated (hash.c:123)
    let packed = start >= 0 && start < n;
    let size = if packed { start + n } else { n };
    if size as u64 > HT_MAX_SIZE {
        vm.error(
            crate::vm::E::ERROR,
            format!("Possible integer overflow in memory allocation ({size} * 32 + 32)"),
        );
        return Zval::Null;
    }
    // `array_finit_size_packed`/`_mixed` request the whole bucket array before
    // storing anything (hash.c:152/179), so a limit smaller than that one
    // request aborts on entry instead of after millions of inserts.
    if crate::mem::demand_raw(table_request(size as u64, packed)) {
        return Zval::Null;
    }
    let v = arg(args, 2);
    if packed {
        return Zval::arr(ZArray::filled_packed(start as usize, n as usize, v));
    }
    let mut out = ZArray::new();
    for i in 0..n {
        out.set(Key::Int(start + i), v.clone());
    }
    Zval::arr(out)
}

fn array_fill_keys(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let k = arr(args, 0);
    let v = arg(args, 1);
    let mut out = ZArray::new();
    for kk in k.values() {
        let key = match kk.deref() {
            Zval::Long(i) => Key::Int(i),
            other => Key::from_zstr(&vm.to_zstr(&other).unwrap_or_default()),
        };
        out.set(key, v.clone());
    }
    Zval::arr(out)
}

fn array_pad(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let a = arr(args, 0);
    let size = l(args, 1, 0);
    let v = arg(args, 2);
    let n = a.len() as i64;
    // array.c:4857: HT_MAX_SIZE is INT32_MAX
    if size < -(i32::MAX as i64) || size > i32::MAX as i64 {
        vm.arg_value_error(2, "must not exceed the maximum allowed array size");
        return Zval::Null;
    }
    if size.abs() <= n {
        return Zval::Arr(a);
    }
    let pad = (size.abs() - n) as usize;
    // array.c:4895 `array_init_size(return_value, pad_size_abs)`. A negative
    // size pads first, and a next-index insert turns the fresh table packed;
    // a positive one copies the input first, so a mixed input stays mixed.
    if crate::mem::demand(table_request(
        size.unsigned_abs(),
        size < 0 || a.is_packed(),
    )) {
        return Zval::Null;
    }
    let mut out = ZArray::new();
    if size < 0 {
        for _ in 0..pad {
            out.push(v.clone());
        }
    }
    for (k, x) in a.iter() {
        match &*k {
            Key::Int(_) => {
                out.push(x.clone());
            }
            k => {
                out.set(k.clone(), x.clone());
            }
        }
    }
    if size > 0 {
        for _ in 0..pad {
            out.push(v.clone());
        }
    }
    Zval::arr(out)
}

fn array_chunk(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let a = arr(args, 0);
    let size = l(args, 1, 0);
    if size < 1 {
        vm.arg_value_error(2, "must be greater than 0");
        return Zval::Null;
    }
    let preserve = has_arg(args, 2) && truthy(&arg(args, 2));
    if a.is_empty() {
        return Zval::new_arr();
    }
    let size = (size as usize).min(a.len());
    let count = a.len().div_ceil(size);
    if crate::mem::demand_raw(table_request(count as u64, true)) {
        return Zval::Null;
    }
    let mut out = ZArray::with_capacity(count);
    let mut cur = ZArray::new();
    for (k, v) in a.iter() {
        if cur.is_empty() {
            if crate::mem::overflow_pending() {
                return Zval::Null;
            }
            cur = ZArray::with_capacity(size);
        }
        if preserve {
            cur.set(k.clone(), v.clone());
        } else {
            cur.push(v.clone());
        }
        if cur.len() == size {
            out.push(Zval::arr(std::mem::take(&mut cur)));
        }
    }
    if !cur.is_empty() {
        out.push(Zval::arr(cur));
    }
    Zval::arr(out)
}

fn array_column(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let a = arr(args, 0);
    let col = arg(args, 1);
    let idx = if has_arg(args, 2) {
        arg(args, 2)
    } else {
        Zval::Null
    };
    let mut out = ZArray::new();
    let fetch = |vm: &mut Vm, row: &Zval, key: &Zval| -> Option<Zval> {
        match row {
            Zval::Arr(r) => {
                let k = crate::vm::ops::zval_to_key_silent(key)?;
                r.get(&k).map(|v| v.deref())
            }
            Zval::Obj(o) => {
                let name = vm.to_zstr(key)?;
                let fi = vm.caller_frame_idx();
                // array.c:4700: EXISTS first (a null property still counts)
                let scope = vm.scope_of(fi);
                if vm.property_exists_scoped(o, &name, scope.as_ref())
                    || vm.isset_property(fi, o, &name, false)
                {
                    Some(vm.read_property(o, &name, None, true))
                } else {
                    None
                }
            }
            _ => None,
        }
    };
    for row in a.values() {
        // ArrayRead pins the row across property callbacks without making
        // its object a GC candidate. Only references need a separate value
        // so that no reference borrow survives a callback.
        let referent;
        let row = match &*row {
            Zval::Ref(r) => {
                referent = r.get();
                &referent
            }
            value => value,
        };
        let v = if col.is_null() {
            Some(row.clone())
        } else {
            fetch(vm, row, &col)
        };
        let Some(v) = v else { continue };
        if idx.is_null() {
            out.push(v);
        } else {
            match fetch(vm, row, &idx) {
                Some(k) => {
                    // array_set_zval_key: resource/null/float keys diagnose
                    let Some(key) = vm.dim_to_key(&k, crate::vm::execute::DimCtx::Write) else {
                        return Zval::Null;
                    };
                    out.set(key, v);
                }
                None => {
                    out.push(v);
                }
            }
        }
    }
    Zval::arr(out)
}

fn array_count_values(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let a = arr(args, 0);
    let mut out = ZArray::new();
    for v in a.values() {
        let k = match v.deref() {
            Zval::Long(i) => Key::Int(i),
            Zval::Str(s) => Key::from_zstr(&s),
            _ => {
                vm.warn(
                    "array_count_values(): Can only count string and integer values, entry skipped",
                );
                continue;
            }
        };
        let c = out.query(&k, to_long).unwrap_or(0);
        out.set(k, Zval::Long(c + 1));
    }
    Zval::arr(out)
}

fn array_is_list(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    Zval::Bool(arr(args, 0).is_list())
}

fn find_impl(vm: &mut Vm, args: &CallArgs, want: u8) -> Zval {
    let a = arr(args, 0);
    let Some(call) = prepare_cb(vm, &arg(args, 1)) else {
        return Zval::Null;
    };
    let callback = vm.fixed_callback(&call);
    let invoker = callback.invoker();
    for entry in a.entry_cursors() {
        let Some(k) = entry.key_read() else { continue };
        let Some(cargs) = entry.query(|_, v| [v.deref(), key_zval(&k)]) else {
            continue;
        };
        let Some(r) = invoker.invoke(vm, cargs) else {
            return Zval::Null;
        };
        let t = truthy(&r);
        match want {
            // Preserve the engine's existing observation point. The pinned
            // PHP pre-call argument-snapshot difference has a separate probe;
            // retaining an old bucket version would hide extra PHP ownership.
            0 if t => return entry.query(|_, v| v.deref()).unwrap_or(Zval::Null),
            1 if t => return key_zval(&k),
            2 if t => return Zval::Bool(true),
            3 if !t => return Zval::Bool(false),
            _ => {}
        }
    }
    match want {
        2 => Zval::Bool(false),
        3 => Zval::Bool(true),
        _ => Zval::Null,
    }
}

fn array_find(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    find_impl(vm, args, 0)
}
fn array_find_key(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    find_impl(vm, args, 1)
}
fn array_any(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    find_impl(vm, args, 2)
}
fn array_all(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    find_impl(vm, args, 3)
}

fn array_first(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    arr(args, 0)
        .first()
        .map(|(_, v)| v.deref())
        .unwrap_or(Zval::Null)
}
fn array_last(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    arr(args, 0)
        .last()
        .map(|(_, v)| v.deref())
        .unwrap_or(Zval::Null)
}

// ---- sorting ----------------------------------------------------------------------------------------

/// Compare two values according to sort flags.
pub fn sort_compare(vm: &mut Vm, a: &Zval, b: &Zval, flags: i64) -> i32 {
    let base = flags & !8;
    let fold = flags & 8 != 0;
    match base {
        1 => {
            // SORT_NUMERIC: zval_get_double, which warns for objects
            let x = vm.to_double_cast(a);
            let y = vm.to_double_cast(b);
            if x < y {
                -1
            } else if x > y {
                1
            } else {
                0
            }
        }
        2 => {
            // zval_get_tmp_string: arrays warn, objects run __toString
            let (Some(mut x), Some(mut y)) = (vm.to_zstr(a), vm.to_zstr(b)) else {
                return 0;
            };
            if fold {
                x = x.to_ascii_lowercase();
                y = y.to_ascii_lowercase();
            }
            crate::vm::ops::strcmp_norm(&x, &y)
        }
        5 => {
            // SORT_LOCALE_STRING: string_locale_compare_function (strcoll)
            let (Some(x), Some(y)) = (vm.to_zstr(a), vm.to_zstr(b)) else {
                return 0;
            };
            super::locale::strcoll_bytes(&x, &y)
        }
        6 => {
            let (Some(x), Some(y)) = (vm.to_zstr(a), vm.to_zstr(b)) else {
                return 0;
            };
            super::string::strnatcmp_ex(&x, &y, fold)
        }
        _ => vm.compare(a, b),
    }
}

pub(crate) fn key_compare(vm: &mut Vm, a: &Key, b: &Key, flags: i64) -> i32 {
    match (a, b, flags & !8) {
        (Key::Int(x), Key::Int(y), 0 | 1) => x.cmp(y) as i32,
        _ => sort_compare(vm, &a.to_zval(), &b.to_zval(), flags),
    }
}

type Cmp<'a> = dyn FnMut(&mut Vm, &(Key, Zval), &(Key, Zval)) -> i32 + 'a;

/// Sort the entries the way PHP does: `sort` (sort.c) with the
/// `RETURN_STABLE_SORT` tiebreak on the original bucket index. The comparator
/// over mixed types is not transitive, so the exact algorithm is observable.
fn sort_entries(vm: &mut Vm, entries: &mut ArrayEntries, cmp: &mut Cmp) {
    sort_entries_ex(vm, entries, cmp, true)
}

/// `sort_entries` with PHP's `RETURN_STABLE_SORT` tiebreak switchable: the
/// `*_unstable` comparators used by array_diff/array_intersect have none.
fn sort_entries_ex(vm: &mut Vm, entries: &mut ArrayEntries, cmp: &mut Cmp, stable: bool) {
    let n = entries.len();
    if n < 2 {
        return;
    }
    let mut idx = OwnedVec::from_exact_iter(0..n);
    sort_indices(vm, entries, &mut idx, 0, n, cmp, stable);
    // Sorting only swaps indices. Move each entry once, retaining the
    // original vector's capacity until the permutation is complete.
    let mut slots = std::mem::take(entries);
    for i in idx {
        entries.push(std::mem::replace(&mut slots[i], (Key::Int(0), Zval::Undef)));
    }
}

fn zcmp(
    vm: &mut Vm,
    e: &[(Key, Zval)],
    a: &[usize],
    i: usize,
    j: usize,
    cmp: &mut Cmp,
    s_table: bool,
) -> i32 {
    if vm.exception.is_some() {
        return 0;
    }
    let r = cmp(vm, &e[a[i]], &e[a[j]]);
    if r != 0 || !s_table {
        r
    } else {
        a[i].cmp(&a[j]) as i32
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "The fixed-size sort passes each value and its comparator explicitly"
)]
fn zsort3(
    vm: &mut Vm,
    e: &[(Key, Zval)],
    a: &mut [usize],
    i: usize,
    j: usize,
    k: usize,
    cmp: &mut Cmp,
    st: bool,
) {
    if zcmp(vm, e, a, i, j, cmp, st) <= 0 {
        if zcmp(vm, e, a, j, k, cmp, st) <= 0 {
            return;
        }
        a.swap(j, k);
        if zcmp(vm, e, a, i, j, cmp, st) > 0 {
            a.swap(i, j);
        }
        return;
    }
    if zcmp(vm, e, a, k, j, cmp, st) <= 0 {
        a.swap(i, k);
        return;
    }
    a.swap(i, j);
    if zcmp(vm, e, a, j, k, cmp, st) > 0 {
        a.swap(j, k);
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "The fixed-size sort passes each value and its comparator explicitly"
)]
fn zsort4(
    vm: &mut Vm,
    e: &[(Key, Zval)],
    a: &mut [usize],
    i: usize,
    j: usize,
    k: usize,
    l: usize,
    cmp: &mut Cmp,
    st: bool,
) {
    zsort3(vm, e, a, i, j, k, cmp, st);
    if zcmp(vm, e, a, k, l, cmp, st) > 0 {
        a.swap(k, l);
        if zcmp(vm, e, a, j, k, cmp, st) > 0 {
            a.swap(j, k);
            if zcmp(vm, e, a, i, j, cmp, st) > 0 {
                a.swap(i, j);
            }
        }
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "The fixed-size sort passes each value and its comparator explicitly"
)]
fn zsort5(
    vm: &mut Vm,
    e: &[(Key, Zval)],
    a: &mut [usize],
    i: usize,
    j: usize,
    k: usize,
    l: usize,
    m: usize,
    cmp: &mut Cmp,
    st: bool,
) {
    zsort4(vm, e, a, i, j, k, l, cmp, st);
    if zcmp(vm, e, a, l, m, cmp, st) > 0 {
        a.swap(l, m);
        if zcmp(vm, e, a, k, l, cmp, st) > 0 {
            a.swap(k, l);
            if zcmp(vm, e, a, j, k, cmp, st) > 0 {
                a.swap(j, k);
                if zcmp(vm, e, a, i, j, cmp, st) > 0 {
                    a.swap(i, j);
                }
            }
        }
    }
}

fn zinsert_sort(
    vm: &mut Vm,
    e: &[(Key, Zval)],
    a: &mut [usize],
    start: usize,
    n: usize,
    cmp: &mut Cmp,
    st: bool,
) {
    let start = start as isize;
    match n {
        0 | 1 => {}
        2 => {
            let (i, j) = (start as usize, start as usize + 1);
            if zcmp(vm, e, a, i, j, cmp, st) > 0 {
                a.swap(i, j);
            }
        }
        3 => zsort3(
            vm,
            e,
            a,
            start as usize,
            start as usize + 1,
            start as usize + 2,
            cmp,
            st,
        ),
        4 => zsort4(
            vm,
            e,
            a,
            start as usize,
            start as usize + 1,
            start as usize + 2,
            start as usize + 3,
            cmp,
            st,
        ),
        5 => zsort5(
            vm,
            e,
            a,
            start as usize,
            start as usize + 1,
            start as usize + 2,
            start as usize + 3,
            start as usize + 4,
            cmp,
            st,
        ),
        _ => {
            let end = start + n as isize;
            let sentry = start + 6;
            let mut i = start + 1;
            while i < sentry {
                let mut j = i - 1;
                if zcmp(vm, e, a, j as usize, i as usize, cmp, st) <= 0 {
                    i += 1;
                    continue;
                }
                while j != start {
                    j -= 1;
                    if zcmp(vm, e, a, j as usize, i as usize, cmp, st) <= 0 {
                        j += 1;
                        break;
                    }
                }
                let mut k = i;
                while k > j {
                    a.swap(k as usize, (k - 1) as usize);
                    k -= 1;
                }
                i += 1;
            }
            let mut i = sentry;
            while i < end {
                let mut j = i - 1;
                if zcmp(vm, e, a, j as usize, i as usize, cmp, st) <= 0 {
                    i += 1;
                    continue;
                }
                loop {
                    j -= 2;
                    if zcmp(vm, e, a, j as usize, i as usize, cmp, st) <= 0 {
                        j += 1;
                        if zcmp(vm, e, a, j as usize, i as usize, cmp, st) <= 0 {
                            j += 1;
                        }
                        break;
                    }
                    if j == start {
                        break;
                    }
                    if j == start + 1 {
                        j -= 1;
                        if zcmp(vm, e, a, i as usize, j as usize, cmp, st) > 0 {
                            j += 1;
                        }
                        break;
                    }
                }
                let mut k = i;
                while k > j {
                    a.swap(k as usize, (k - 1) as usize);
                    k -= 1;
                }
                i += 1;
            }
        }
    }
}

fn sort_indices(
    vm: &mut Vm,
    e: &[(Key, Zval)],
    a: &mut [usize],
    mut start: usize,
    mut n: usize,
    cmp: &mut Cmp,
    st: bool,
) {
    // sort.c recurses into the shorter side first (right on ties).
    // This bounds stack usage and fixes the observable order of callbacks.
    while n > 16 {
        let i = partition_indices(vm, e, a, start, n, cmp, st);
        let left = i - start - 1;
        let right = start + n - i;
        if left < right {
            sort_indices(vm, e, a, start, left, cmp, st);
            start = i;
            n = right;
        } else {
            sort_indices(vm, e, a, i, right, cmp, st);
            n = left;
        }
    }
    zinsert_sort(vm, e, a, start, n, cmp, st);
}

/// Partition the range and return the first index after the pivot.
fn partition_indices(
    vm: &mut Vm,
    e: &[(Key, Zval)],
    a: &mut [usize],
    start: usize,
    n: usize,
    cmp: &mut Cmp,
    st: bool,
) -> usize {
    let end = start + n;
    let offset = n >> 1;
    let pivot = start + offset;
    if n >> 10 != 0 {
        let delta = offset >> 1;
        zsort5(
            vm,
            e,
            a,
            start,
            start + delta,
            pivot,
            pivot + delta,
            end - 1,
            cmp,
            st,
        );
    } else {
        zsort3(vm, e, a, start, pivot, end - 1, cmp, st);
    }
    a.swap(start + 1, pivot);
    let pivot = start + 1;
    let mut i = pivot + 1;
    let mut j = end - 1;
    loop {
        while zcmp(vm, e, a, pivot, i, cmp, st) > 0 {
            i += 1;
            if i == j {
                break;
            }
        }
        if i == j {
            break;
        }
        j -= 1;
        if j == i {
            break;
        }
        while zcmp(vm, e, a, j, pivot, cmp, st) > 0 {
            j -= 1;
            if j == i {
                break;
            }
        }
        if j == i {
            break;
        }
        a.swap(i, j);
        i += 1;
        if i == j {
            break;
        }
    }
    a.swap(pivot, i - 1);
    i
}

#[derive(Clone, Copy, PartialEq)]
enum SortBy {
    Value,
    Key,
}

fn same_sort_value(a: &Zval, b: &Zval) -> bool {
    match (a, b) {
        (Zval::Undef, Zval::Undef) | (Zval::Null, Zval::Null) => true,
        (Zval::Bool(a), Zval::Bool(b)) => a == b,
        (Zval::Long(a), Zval::Long(b)) => a == b,
        (Zval::Double(a), Zval::Double(b)) => a.to_bits() == b.to_bits(),
        (Zval::Str(a), Zval::Str(b)) => a == b,
        (Zval::Arr(a), Zval::Arr(b)) => ArrayHandle::ptr_eq(a, b),
        (Zval::Obj(a), Zval::Obj(b)) => crate::object::ZObj::ptr_eq(a, b),
        (Zval::Ref(a), Zval::Ref(b)) => crate::zval::ZRef::ptr_eq(a, b),
        (Zval::Resource(a), Zval::Resource(b)) => Rc::ptr_eq(a, b),
        _ => false,
    }
}

fn sort_source_unchanged(a: &ZArray, source: &[(Key, Zval)]) -> bool {
    a.len() == source.len()
        && a.iter()
            .zip(source)
            .all(|((ak, av), (bk, bv))| *ak == *bk && same_sort_value(&av, bv))
}

/// Integer keys have a total order in both regular and numeric mode.
/// No comparison can enter PHP, so the table stays exclusively borrowed.
fn sort_integer_keys(a: &mut ZArray, len: usize, reverse: bool) -> bool {
    // For short dense tables the live ordinal is the physical position.
    // Sort just this permutation and transfer each value once, in order.
    let mut order = [(0i64, 0usize); 16];
    let dense = len == a.used();
    let short = dense && len <= order.len();
    // Complement reverses signed order without overflowing at MIN.
    let rank = |i: i64| if reverse { !i } else { i };
    let mut count = 0;
    let mut previous = None;
    let mut ordered = true;
    let integers = a.try_for_each_entry(|key, value| {
        let Key::Int(key) = key else { return Err(()) };
        if matches!(value, Zval::Indirect(_)) {
            return Err(());
        }
        if short {
            // Insert into the small permutation during validation. Equal
            // ranks stay in bucket order, including on a reverse sort.
            let mut at = count;
            while at > 0 && rank(order[at - 1].0) > rank(*key) {
                order[at] = order[at - 1];
                at -= 1;
            }
            ordered &= at == count && (at == 0 || order[at - 1].0 != *key);
            order[at] = (*key, count);
            count += 1;
        } else {
            let current = rank(*key);
            ordered &= previous.is_none_or(|prev| prev < current);
            previous = Some(current);
        }
        Ok(())
    });
    if integers.is_err() {
        return false;
    }
    if ordered {
        // do_sort already unpacked the table. Only holes need removal.
        if !dense {
            a.compact();
        }
    } else {
        // Capture the original mixed buffer identity before taking its
        // entries. Integer comparisons cannot reenter PHP, so we can move
        // the values through the sort without retaining a second owner.
        let mut out = ZArray::from_unique_str_keys(len, []);
        let next = a.next_index();
        out.inherit_rebuilt_identity(a, true);
        if short {
            for &(key, pos) in &order[..count] {
                let value = a.replace_at(pos, Zval::Null).into_value();
                out.set(Key::Int(key), value);
            }
        } else {
            // take_entries reserves by physical size. Avoid a temporary
            // allocation for every deleted bucket in a sparse table.
            let mut entries = if dense {
                a.take_entries()
            } else {
                a.map_entries_owned(|key, value| (key.clone(), value.clone()))
            };
            entries.sort_by_key(|(key, _)| {
                let Key::Int(i) = key else { unreachable!() };
                rank(*i)
            });
            for (key, value) in entries {
                out.set(key, value);
            }
        }
        // A deleted high key may still determine the append index.
        out.set_next_free(next);
        *a = out;
    }
    a.set_ip(0);
    true
}

fn do_sort(
    vm: &mut Vm,
    args: &mut CallArgs,
    by: SortBy,
    reverse: bool,
    keep_keys: bool,
    user: bool,
) -> Zval {
    let Some(r) = ref_arr(args, 0) else {
        return Zval::Bool(true);
    };
    // Missing flags and SORT_REGULAR both convert to zero.
    let flags = if user { 0 } else { to_long(&arg(args, 1)) };
    let call = if user {
        match prepare_cb(vm, &arg(args, 1)) {
            Some(c) => Some(c),
            None => return Zval::Null,
        }
    } else {
        None
    };
    // Sorting keeps the original table alive while comparisons run. Even a
    // built-in comparison can call userland through __toString().
    let mut entries: ArrayEntries = match with_ref_array(&r, |a| {
        let len = a.len();
        if user {
            if len == 0 {
                return None;
            }
        } else if by == SortBy::Key {
            // hash_sort_ex leaves trivial tables and their pointers alone.
            if len <= 1 {
                return None;
            }
            // Conversion also compacts holes in ascending integer order.
            let packed = a.is_packed();
            if packed {
                a.make_hash();
            }
            if matches!(flags & !8, 0 | 1) {
                if packed && !reverse {
                    a.set_ip(0);
                    return None;
                }
                if sort_integer_keys(a, len, reverse) {
                    return None;
                }
            }
        } else {
            // array_sort_ex retires an initialized packed buffer even for
            // a trivial keep-key value sort.
            if a.is_packed() && a.has_bucket_allocation() {
                a.make_hash();
            }
            if len == 0 || (keep_keys && len == 1) {
                return None;
            }
        }
        Some(a.map_entries_owned(|k, v| (k.clone(), v.clone())))
    }) {
        Some(Some(entries)) => entries,
        _ => return Zval::Bool(true),
    };
    let source = entries.copy_entries();
    // ARRAYG(compare_deprecation_thrown): one deprecation per sort call
    let mut deprecation_thrown = false;
    let mut cmp = |vm: &mut Vm, a: &(Key, Zval), b: &(Key, Zval)| -> i32 {
        let c = match &call {
            Some(call) => {
                let pair = |x: &(Key, Zval), y: &(Key, Zval)| match by {
                    SortBy::Value => (x.1.deref(), y.1.deref()),
                    SortBy::Key => (x.0.to_zval(), y.0.to_zval()),
                };
                let (x, y) = pair(a, b);
                match vm.invoke_call_fixed(call, [x, y]) {
                    Some(Zval::Bool(false)) => {
                        // array.c:849: retry with swapped operands, negate
                        if !deprecation_thrown {
                            deprecation_thrown = true;
                            let name = vm.current_function_name();
                            vm.deprecated(format!(
                                "{name}(): Returning bool from comparison function is deprecated, \
                                 return an integer less than, equal to, or greater than zero"
                            ));
                        }
                        let (y, x) = pair(a, b);
                        match vm.invoke_call_fixed(call, [x, y]) {
                            Some(r) => -(vm.to_long_cast(&r).signum() as i32),
                            None => 0,
                        }
                    }
                    Some(Zval::Bool(true)) => {
                        if !deprecation_thrown {
                            deprecation_thrown = true;
                            let name = vm.current_function_name();
                            vm.deprecated(format!(
                                "{name}(): Returning bool from comparison function is deprecated, \
                                 return an integer less than, equal to, or greater than zero"
                            ));
                        }
                        1
                    }
                    Some(r) => vm.to_long_cast(&r).signum() as i32,
                    None => 0,
                }
            }
            None => match by {
                SortBy::Value => sort_compare(vm, &a.1.deref(), &b.1.deref(), flags),
                SortBy::Key => key_compare(vm, &a.0, &b.0, flags),
            },
        };
        if reverse { -c } else { c }
    };
    // PHP sorts a built-in sort in place and resets its hash first, so a
    // comparison that reaches this array through a recursive reference misses
    // every key lookup (bug63882_2). php_usort() instead sorts a duplicate
    // (`array_dup`), so a callback still sees the original's keys
    // (bug71334). The Rc is dropped before installing the result, which would
    // otherwise copy-on-write instead of updating in place.
    let sorted = match &*r.borrow() {
        Zval::Arr(a) => a.clone(),
        _ => return Zval::Bool(true),
    };
    // Non-renumbering sorts retain the append index even when the highest
    // key was deleted. A user comparison can change the original table.
    let next = keep_keys.then(|| sorted.next_index());
    if !user {
        sorted.set_hash_reset(true);
    }
    sort_entries(vm, &mut entries, &mut cmp);
    if !user {
        sorted.set_hash_reset(false);
    }
    drop(sorted);
    with_ref_array(&r, |a| {
        // A comparison callback may resize or overwrite the array being
        // sorted. PHP leaves that mutation in place instead of installing
        // the now-stale sorted bucket snapshot (GH-16648). The user sorts
        // differ: php_usort() sorts a duplicate and installs it regardless.
        if !user && !sort_source_unchanged(a, &source) {
            return;
        }
        let mut out = ZArray::new();
        for (k, v) in entries {
            if keep_keys {
                out.set(k, v);
            } else {
                out.push(v);
            }
        }
        // the table object survives a sort: only bucket positions move, so a
        // foreach cursor relocates by its last key instead of restarting
        if let Some(next) = next {
            out.make_hash();
            if next != out.next_index() {
                out.set_next_free(next);
            }
        }
        // Only non-renumbering built-in sorts reuse their mixed buffer.
        // User sorts install a duplicate; renumbering allocates packed data.
        out.inherit_rebuilt_identity(a, !user && keep_keys);
        *a = out;
        a.set_ip(0); // hash_sort_internal: nInternalPointer = 0
    });
    if vm.exception.is_some() {
        return Zval::Null;
    }
    Zval::Bool(true)
}

fn sort(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    do_sort(vm, a, SortBy::Value, false, false, false)
}
fn rsort(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    do_sort(vm, a, SortBy::Value, true, false, false)
}
fn usort(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    do_sort(vm, a, SortBy::Value, false, false, true)
}
fn asort(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    do_sort(vm, a, SortBy::Value, false, true, false)
}
fn arsort(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    do_sort(vm, a, SortBy::Value, true, true, false)
}
fn uasort(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    do_sort(vm, a, SortBy::Value, false, true, true)
}
fn ksort(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    do_sort(vm, a, SortBy::Key, false, true, false)
}
fn krsort(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    do_sort(vm, a, SortBy::Key, true, true, false)
}
fn uksort(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    do_sort(vm, a, SortBy::Key, false, true, true)
}
fn natsort(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let mut a = CallArgs::from(vec![(*args.at(0)).clone(), Zval::Long(6)]);
    do_sort(vm, &mut a, SortBy::Value, false, true, false)
}
fn natcasesort(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let mut a = CallArgs::from(vec![(*args.at(0)).clone(), Zval::Long(6 | 8)]);
    do_sort(vm, &mut a, SortBy::Value, false, true, false)
}

fn shuffle(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(r) = ref_arr(args, 0) else {
        return Zval::Bool(true);
    };
    let mut vals = match with_ref_array(&r, |a| a.take_entries()) {
        Some(e) => e.map_in_place(|(_, v)| v),
        None => return Zval::Bool(true),
    };
    let mut src = super::random::GlobalEngine;
    if !super::random::shuffle_values(vm, &mut src, &mut vals) {
        return Zval::Null;
    }
    with_ref_array(&r, |a| *a = ZArray::from_owned_list(vals));
    Zval::Bool(true)
}

fn array_rand(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let a = arr(args, 0);
    let n = l(args, 1, 1);
    let mut src = super::random::GlobalEngine;
    match super::random::pick_keys(vm, &mut src, &a, n) {
        Some(v) => v,
        None => Zval::Null,
    }
}

// ---- set operations ----------------------------------------------------------------------------------
//
// array.c:5200-6100. `array_diff*` and `array_intersect*` are merge walks over
// per-argument bucket lists sorted by the comparator in use (data comparator
// for DIFF_NORMAL/INTERSECT_NORMAL, key comparator otherwise). Which entries
// the comparator sees, and how often, is observable through string conversion
// warnings and user callbacks, so the walk follows the C code rather than a
// lookup table.

#[derive(Clone, Copy, PartialEq)]
enum CmpKind {
    Value,
    Key,
}

/// One bucket handed to a comparator. A packed table's integer key and a hash
/// table's integer key both surface as `Key::Int`; the C side keeps `key`
/// NULL for the first, which the stable-sort tiebreak depends on.
type Entry = (Key, Zval);

#[cfg(target_pointer_width = "64")]
const _: () = {
    assert!(size_of::<Entry>() == size_of::<Option<Entry>>());
    assert!(align_of::<Entry>() == align_of::<Option<Entry>>());
    assert!(size_of::<Vec<Entry>>() == 24);
};

fn cmp_data_string(vm: &mut Vm, x: &Zval, y: &Zval) -> i32 {
    // string_compare_function: zval_get_tmp_string on both, then strcmp
    let a = vm.to_zstr(x);
    let b = vm.to_zstr(y);
    match (a, b) {
        (Some(a), Some(b)) => crate::vm::ops::strcmp_norm(a.as_bytes(), b.as_bytes()),
        // a failed conversion left an exception behind
        _ => 0,
    }
}

fn key_bytes(k: &Key) -> ZStr {
    match k {
        Key::Str(s) => s.clone(),
        Key::Int(i) => ZStr::from_buffer(crate::vm::ops::long_to_buffer(*i)),
    }
}

fn cmp_key_string(_vm: &mut Vm, x: &Key, y: &Key) -> i32 {
    // php_array_key_compare_string_unstable: the key as text, strcmp
    if x == y {
        return 0;
    }
    let a = key_bytes(x);
    let b = key_bytes(y);
    crate::vm::ops::strcmp_norm(a.as_bytes(), b.as_bytes())
}

fn cmp_user(vm: &mut Vm, call: &crate::vm::Call, x: Zval, y: Zval) -> i32 {
    // php_array_user_compare_unstable / _user_key_compare_unstable. The
    // "bool returned" deprecation is emitted by the callback path itself.
    let r = vm.invoke_call_fixed(call, [x.clone(), y.clone()]);
    if vm.exception.is_some() {
        return 0;
    }
    let r = r.unwrap_or(Zval::Null);
    match &r {
        Zval::Bool(false) => {
            let r2 = vm.invoke_call_fixed(call, [y, x]);
            if vm.exception.is_some() {
                return 0;
            }
            -(vm.to_long_cast(&r2.unwrap_or(Zval::Null)).signum() as i32)
        }
        Zval::Bool(true) => 1,
        _ => vm.to_long_cast(&r).signum() as i32,
    }
}

/// The comparison callback a diff/intersect behaviour uses.
struct SetCmp {
    kind: CmpKind,
    user: Option<crate::vm::Call>,
}

impl SetCmp {
    fn call(&self, vm: &mut Vm, a: &Entry, b: &Entry) -> i32 {
        match &self.user {
            Some(c) => match self.kind {
                CmpKind::Value => cmp_user(vm, c, a.1.deref(), b.1.deref()),
                CmpKind::Key => cmp_user(vm, c, key_zval(&a.0), key_zval(&b.0)),
            },
            None => match self.kind {
                CmpKind::Value => cmp_data_string(vm, &a.1, &b.1),
                CmpKind::Key => cmp_key_string(vm, &a.0, &b.0),
            },
        }
    }
}

type ArrayInputs = SmallVec<[ArrayHandle; 4]>;

fn set_arrays(vm: &mut Vm, args: &CallArgs, n: usize) -> Option<ArrayInputs> {
    let mut out = ArrayInputs::with_capacity(n);
    for (i, a) in args.slice(..n).iter().enumerate() {
        match a.deref() {
            Zval::Arr(x) => out.push(x),
            other => {
                vm.type_error(format!(
                    "{}(): Argument #{} must be of type array, {} given",
                    vm.current_function_name(),
                    i + 1,
                    other.value_name()
                ));
                return None;
            }
        }
    }
    Some(out)
}

/// Validate the user callback at `idx`; ZPP does this before the arrays, so its
/// diagnostic names the argument position rather than the array.
fn set_user_cb(vm: &mut Vm, args: &CallArgs, idx: usize) -> Option<Option<crate::vm::Call>> {
    let cb = arg(args, idx);
    match prepare_cb(vm, &cb) {
        Some(c) => Some(Some(c)),
        None => {
            vm.exception = None;
            super::funcs::callback_type_error(vm, &cb, idx + 1, false);
            None
        }
    }
}

fn set_lists(
    vm: &mut Vm,
    arrays: &[ArrayHandle],
    kind: CmpKind,
    user: Option<crate::vm::Call>,
) -> Option<OwnedRows<Entry>> {
    let mut lists = OwnedRows::from_exact_iter(
        arrays
            .iter()
            .map(|a| a.map_entries_owned(|k, v| (k.clone(), v.clone()))),
    );
    let cmp = SetCmp { kind, user };
    let mut c = |vm: &mut Vm, a: &Entry, b: &Entry| -> i32 { cmp.call(vm, a, b) };
    for index in 0..lists.len() {
        lists.with_row_mut(index, |entries| {
            if entries.len() > 1 {
                // the *_unstable comparators have no stable-sort tiebreak
                sort_entries_ex(vm, entries, &mut c, false);
            }
        });
    }
    if vm.exception.is_some() {
        return None;
    }
    Some(lists)
}

/// The value a new table receives: `array_dup_value` unwraps a reference
/// only the source table holds (hash.c:2529).
pub(crate) fn dup_value(v: &Zval) -> Zval {
    match v {
        Zval::Ref(r) if r.refcount() == 1 => r.get(),
        v => v.clone(),
    }
}

/// `RETVAL_ARR(array_dup(...))` for a diff/intersect result.
fn dup_for_result(a: &ZArray) -> ZArray {
    let mut out = ZArray::with_capacity(a.len());
    for (k, v) in a.iter() {
        out.set(k.clone(), dup_value(&v));
    }
    out
}

/// `php_array_diff` (array.c:5676). `behavior` is 1 (DIFF_NORMAL), 2
/// (DIFF_KEY) or 6 (DIFF_ASSOC); `data_user` / `key_user` index the callback
/// arguments.
fn php_array_diff(
    vm: &mut Vm,
    args: &CallArgs,
    nargs: usize,
    behavior: u8,
    data_user: Option<usize>,
    key_user: Option<usize>,
) -> Zval {
    let normal = behavior == 1;
    let sort_user = if normal { data_user } else { key_user };
    let sort_cmp = match sort_user {
        Some(i) => match set_user_cb(vm, args, i) {
            Some(c) => c,
            None => return Zval::Null,
        },
        None => None,
    };
    let Some(arrays) = set_arrays(vm, args, nargs) else {
        return Zval::Null;
    };
    // `RETVAL_ARR(array_dup(...))`: a reference only the source table
    // holds is unwrapped by the duplicate (hash.c:2529). Take it before
    // the bucket lists below clone values, which would raise the refcount.
    let out_dup = dup_for_result(&arrays[0]);
    let Some(lists) = set_lists(
        vm,
        &arrays,
        if normal { CmpKind::Value } else { CmpKind::Key },
        sort_cmp,
    ) else {
        return Zval::Null;
    };
    let sort = SetCmp {
        kind: if normal { CmpKind::Value } else { CmpKind::Key },
        user: match sort_user {
            Some(i) => match set_user_cb(vm, args, i) {
                Some(c) => c,
                None => return Zval::Null,
            },
            None => None,
        },
    };
    let data = SetCmp {
        kind: CmpKind::Value,
        user: match data_user {
            Some(i) => match set_user_cb(vm, args, i) {
                Some(c) => c,
                None => return Zval::Null,
            },
            None => None,
        },
    };
    let mut out = out_dup;
    let mut ptrs = OwnedVec::from_exact_iter(std::iter::repeat_n(0usize, lists.len()));
    while ptrs[0] < lists[0].len() {
        let mut c = 1;
        for i in 1..lists.len() {
            if normal {
                while ptrs[i] < lists[i].len() {
                    c = sort.call(vm, &lists[0][ptrs[0]], &lists[i][ptrs[i]]);
                    if vm.exception.is_some() {
                        return Zval::Null;
                    }
                    if c <= 0 {
                        break;
                    }
                    ptrs[i] += 1;
                }
                if c == 0 {
                    if ptrs[i] < lists[i].len() {
                        ptrs[i] += 1;
                    }
                    break;
                }
            } else {
                // DIFF_ASSOC / DIFF_KEY walk a local cursor: array.c never
                // writes it back, so each later argument starts where it did
                let mut ptr = ptrs[i];
                while ptr < lists[i].len() {
                    c = sort.call(vm, &lists[0][ptrs[0]], &lists[i][ptr]);
                    if vm.exception.is_some() {
                        return Zval::Null;
                    }
                    if c == 0 {
                        break;
                    }
                    ptr += 1;
                }
                if c == 0 {
                    if behavior == 6 && ptr < lists[i].len() {
                        // the keys match; the data must too
                        let dc = data.call(vm, &lists[0][ptrs[0]], &lists[i][ptr]);
                        if vm.exception.is_some() {
                            return Zval::Null;
                        }
                        if dc != 0 {
                            c = -1;
                        } else {
                            break;
                        }
                    } else {
                        break;
                    }
                }
            }
        }
        if c == 0 {
            // in one of the other arguments: drop the matching run
            loop {
                out.remove(&lists[0][ptrs[0]].0);
                ptrs[0] += 1;
                if ptrs[0] >= lists[0].len() {
                    return Zval::arr(out);
                }
                if normal {
                    let r = sort.call(vm, &lists[0][ptrs[0] - 1], &lists[0][ptrs[0]]);
                    if vm.exception.is_some() {
                        return Zval::Null;
                    }
                    if r != 0 {
                        break;
                    }
                } else {
                    break;
                }
            }
        } else {
            loop {
                ptrs[0] += 1;
                if ptrs[0] >= lists[0].len() {
                    return Zval::arr(out);
                }
                if normal {
                    let r = sort.call(vm, &lists[0][ptrs[0] - 1], &lists[0][ptrs[0]]);
                    if vm.exception.is_some() {
                        return Zval::Null;
                    }
                    if r != 0 {
                        break;
                    }
                } else {
                    break;
                }
            }
        }
    }
    Zval::arr(out)
}

/// `php_array_intersect` (array.c:5280).
fn php_array_intersect(
    vm: &mut Vm,
    args: &CallArgs,
    nargs: usize,
    behavior: u8,
    data_user: Option<usize>,
    key_user: Option<usize>,
) -> Zval {
    let normal = behavior == 1;
    let sort_user = if normal { data_user } else { key_user };
    let sort_cmp = match sort_user {
        Some(i) => match set_user_cb(vm, args, i) {
            Some(c) => c,
            None => return Zval::Null,
        },
        None => None,
    };
    let Some(arrays) = set_arrays(vm, args, nargs) else {
        return Zval::Null;
    };
    // `RETVAL_ARR(array_dup(...))`: a reference only the source table
    // holds is unwrapped by the duplicate (hash.c:2529). Take it before
    // the bucket lists below clone values, which would raise the refcount.
    let out_dup = dup_for_result(&arrays[0]);
    let Some(lists) = set_lists(
        vm,
        &arrays,
        if normal { CmpKind::Value } else { CmpKind::Key },
        sort_cmp,
    ) else {
        return Zval::Null;
    };
    let sort = SetCmp {
        kind: if normal { CmpKind::Value } else { CmpKind::Key },
        user: match sort_user {
            Some(i) => match set_user_cb(vm, args, i) {
                Some(c) => c,
                None => return Zval::Null,
            },
            None => None,
        },
    };
    let data = SetCmp {
        kind: CmpKind::Value,
        user: match data_user {
            Some(i) => match set_user_cb(vm, args, i) {
                Some(c) => c,
                None => return Zval::Null,
            },
            None => None,
        },
    };
    let mut out = out_dup;
    let mut ptrs = OwnedVec::from_exact_iter(std::iter::repeat_n(0usize, lists.len()));
    while ptrs[0] < lists[0].len() {
        let mut c = 0;
        for i in 1..lists.len() {
            if normal {
                while ptrs[i] < lists[i].len() {
                    c = sort.call(vm, &lists[0][ptrs[0]], &lists[i][ptrs[i]]);
                    if vm.exception.is_some() {
                        return Zval::Null;
                    }
                    if c <= 0 {
                        break;
                    }
                    ptrs[i] += 1;
                }
            } else if ptrs[i] < lists[i].len() {
                // advance only while ptrs[0]'s key sorts after ptrs[i]'s
                loop {
                    c = sort.call(vm, &lists[0][ptrs[0]], &lists[i][ptrs[i]]);
                    if vm.exception.is_some() {
                        return Zval::Null;
                    }
                    if c <= 0 || ptrs[i] + 1 >= lists[i].len() {
                        break;
                    }
                    ptrs[i] += 1;
                }
                if c == 0 && behavior == 6 {
                    let dc = data.call(vm, &lists[0][ptrs[0]], &lists[i][ptrs[i]]);
                    if vm.exception.is_some() {
                        return Zval::Null;
                    }
                    if dc != 0 {
                        c = 1;
                    }
                }
            }
            if ptrs[i] >= lists[i].len() {
                // not present in this argument: drop the remainder of the run
                loop {
                    out.remove(&lists[0][ptrs[0]].0);
                    ptrs[0] += 1;
                    if ptrs[0] >= lists[0].len() {
                        return Zval::arr(out);
                    }
                }
            }
            if c != 0 {
                break;
            }
            ptrs[i] += 1;
        }
        if c != 0 {
            loop {
                out.remove(&lists[0][ptrs[0]].0);
                ptrs[0] += 1;
                if ptrs[0] >= lists[0].len() {
                    return Zval::arr(out);
                }
                if normal {
                    let r = sort.call(vm, &lists[0][ptrs[0]], &lists[0][ptrs[0] - 1]);
                    if vm.exception.is_some() {
                        return Zval::Null;
                    }
                    if r >= 0 {
                        break;
                    }
                } else {
                    break;
                }
            }
        } else {
            loop {
                ptrs[0] += 1;
                if ptrs[0] >= lists[0].len() {
                    return Zval::arr(out);
                }
                if normal {
                    let r = sort.call(vm, &lists[0][ptrs[0] - 1], &lists[0][ptrs[0]]);
                    if vm.exception.is_some() {
                        return Zval::Null;
                    }
                    if r != 0 {
                        break;
                    }
                } else {
                    break;
                }
            }
        }
    }
    Zval::arr(out)
}

/// Key-only comparisons never enter PHP. Probe each peer without
/// promoting its buckets and copy only values that survive the selection.
fn select_keys(vm: &mut Vm, args: &CallArgs, intersect: bool) -> Zval {
    if args.len() == 2
        && let [Zval::Arr(a), Zval::Arr(b)] = args.deref_prefix()
    {
        let len = a.len();
        let peer_len = b.len();
        if len == 0 || (intersect && peer_len == 0) {
            return Zval::new_arr();
        }
        if dense_keys(&b, peer_len) && a.is_packed() && len == a.used() {
            return select_dense(&a, len, peer_len, intersect);
        }
        return select_entries(&a, |key| b.contains_key(key) == intersect);
    }
    let Some(arrays) = set_arrays(vm, args, args.len()) else {
        return Zval::Null;
    };
    if arrays.iter().all(|a| dense_keys(a, a.len())) {
        // Intersection ends at the shortest peer, difference starts
        // after the longest. Each peer covers an initial integer range.
        let lengths = arrays[1..].iter().map(|a| a.len());
        let bound = if intersect {
            lengths.min()
        } else {
            lengths.max()
        };
        if let Some(bound) = bound {
            return select_dense(&arrays[0], arrays[0].len(), bound, intersect);
        }
    }
    select_entries(&arrays[0], |key| {
        arrays[1..].iter().all(|a| a.contains_key(key) == intersect)
    })
}

fn dense_keys(a: &ZArray, len: usize) -> bool {
    // Sorting can temporarily reset lookup even with a dense layout.
    a.is_packed() && a.used() == len && (len == 0 || a.contains_int(0))
}

fn select_dense(a: &ZArray, len: usize, peer_len: usize, intersect: bool) -> Zval {
    let end = len.min(peer_len);
    let range = if intersect { 0..end } else { end..len };
    if range.len() == len {
        reindex_values(a, len)
    } else {
        dense_slice(a, range, true)
    }
}

fn select_entries(first: &ZArray, keep: impl Fn(&Key) -> bool) -> Zval {
    let mut out = ZArray::new();
    first.for_each_entry(|key, value| {
        if keep(key) {
            out.set(key.clone(), crate::kernel::vec::clone_separated_slot(value));
        }
    });
    Zval::arr(out)
}

fn diff_key_lookup(vm: &mut Vm, args: &CallArgs, nargs: usize, data: KeyDataCmp) -> Zval {
    let data_call = match &data {
        KeyDataCmp::User(i) => match set_user_cb(vm, args, *i) {
            Some(c) => c,
            None => return Zval::Null,
        },
        _ => None,
    };
    let Some(arrays) = set_arrays(vm, args, nargs) else {
        return Zval::Null;
    };
    let mut out = ZArray::new();
    for (k, v) in arrays[0].iter() {
        let v = dup_value(&v);
        let mut ok = true;
        for other in &arrays[1..] {
            let Some(ov) = other.get(&k) else { continue };
            let eq = match (&data_call, &data) {
                (Some(c), _) => {
                    let r = cmp_user(vm, c, v.deref(), ov.deref());
                    if vm.exception.is_some() {
                        return Zval::Null;
                    }
                    r == 0
                }
                (None, KeyDataCmp::Internal) => cmp_data_string(vm, &v, &ov) == 0,
                (None, KeyDataCmp::User(_)) => unreachable!(),
            };
            if eq {
                ok = false;
                break;
            }
        }
        if ok {
            out.set(k.clone(), v);
        }
    }
    Zval::arr(out)
}

/// The data comparison `php_array_intersect_key` / `php_array_diff_key` do.
enum KeyDataCmp {
    /// `*_COMP_DATA_INTERNAL`: `zval_compare` (the string compare).
    Internal,
    /// `*_COMP_DATA_USER`: the callback at this argument position.
    User(usize),
}

fn intersect_key_lookup(vm: &mut Vm, args: &CallArgs, nargs: usize, data: KeyDataCmp) -> Zval {
    let data_call = match &data {
        KeyDataCmp::User(i) => match set_user_cb(vm, args, *i) {
            Some(c) => c,
            None => return Zval::Null,
        },
        _ => None,
    };
    let Some(arrays) = set_arrays(vm, args, nargs) else {
        return Zval::Null;
    };
    let mut out = ZArray::new();
    for (k, v) in arrays[0].iter() {
        let v = dup_value(&v);
        let mut ok = true;
        for other in &arrays[1..] {
            let Some(ov) = other.get(&k) else {
                ok = false;
                break;
            };
            let same = match (&data_call, &data) {
                (Some(c), _) => {
                    let r = cmp_user(vm, c, v.deref(), ov.deref());
                    if vm.exception.is_some() {
                        return Zval::Null;
                    }
                    r == 0
                }
                (None, KeyDataCmp::Internal) => {
                    let r = cmp_data_string(vm, &v, &ov);
                    if vm.exception.is_some() {
                        return Zval::Null;
                    }
                    r == 0
                }
                (None, KeyDataCmp::User(_)) => unreachable!(),
            };
            if !same {
                ok = false;
                break;
            }
        }
        if ok {
            out.set(k.clone(), v);
        }
    }
    Zval::arr(out)
}

/// `PHP_FUNCTION(array_diff)` (array.c:5944): a hand-written exclude map keyed
/// by the values' string conversions, not the `php_array_diff` merge walk.
fn array_diff(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(n) = diff_arrays(vm, a) else {
        return Zval::Null;
    };
    let first = n[0].clone();
    let num = first.len();
    if num == 0 {
        return Zval::new_arr();
    }
    if num == 1 {
        let value = first
            .query_entry_at(first.valid_pos(0), |_, value| value.clone())
            .unwrap_or(Zval::Undef);
        let search = match vm.to_zstr(&value) {
            Some(s) => s,
            None => return Zval::Null,
        };
        let mut found = false;
        for other in &n[1..] {
            if found {
                continue;
            }
            for v in other.values() {
                let Some(s) = vm.to_zstr(&v) else {
                    return Zval::Null;
                };
                if s.as_bytes() == search.as_bytes() {
                    found = true;
                    break;
                }
            }
        }
        if found {
            return Zval::new_arr();
        }
        return Zval::Arr(ArrayHandle::new((*first).clone()));
    }
    // the exclusion set is the string conversions of every later argument
    let mut exclude = StringSet::new();
    let total: usize = n[1..].iter().map(|a| a.len()).sum();
    for other in &n[1..] {
        for v in other.values() {
            let Some(s) = vm.to_zstr(&v) else {
                return Zval::Null;
            };
            exclude.insert(s.as_bytes(), total + num);
        }
    }
    if total == 0 {
        return Zval::Arr(ArrayHandle::new((*first).clone()));
    }
    let mut out = ZArray::new();
    for (k, v) in first.iter() {
        let Some(s) = vm.to_zstr(&v) else {
            return Zval::Null;
        };
        if !exclude.contains(s.as_bytes()) {
            if let Zval::Ref(r) = &*v
                && r.refcount() == 1
            {
                out.set(k.clone(), r.get());
                continue;
            }
            out.set(k.clone(), v.clone());
        }
    }
    Zval::arr(out)
}

/// ZPP for the variadic array arguments of `array_diff`.
fn diff_arrays(vm: &mut Vm, args: &CallArgs) -> Option<ArrayInputs> {
    set_arrays(vm, args, args.len())
}
fn array_diff_key(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    select_keys(vm, a, false)
}
fn array_diff_assoc(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    diff_key_lookup(vm, a, a.len(), KeyDataCmp::Internal)
}
fn array_udiff(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    php_array_diff(vm, a, a.len() - 1, 1, Some(a.len() - 1), None)
}
fn array_diff_ukey(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    php_array_diff(vm, a, a.len() - 1, 2, None, Some(a.len() - 1))
}
fn array_diff_uassoc(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    php_array_diff(vm, a, a.len() - 1, 6, None, Some(a.len() - 1))
}
fn array_udiff_assoc(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    diff_key_lookup(vm, a, a.len() - 1, KeyDataCmp::User(a.len() - 1))
}
fn array_udiff_uassoc(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let n = a.len();
    php_array_diff(vm, a, n - 2, 6, Some(n - 2), Some(n - 1))
}
fn array_intersect(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    php_array_intersect(vm, a, a.len(), 1, None, None)
}
fn array_intersect_key(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    select_keys(vm, a, true)
}
fn array_intersect_assoc(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    // INTERSECT_COMP_DATA_INTERNAL through php_array_intersect_key: the data
    // comparator is the fixed string compare, not a callback argument
    intersect_key_lookup(vm, a, a.len(), KeyDataCmp::Internal)
}
fn array_uintersect(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    php_array_intersect(vm, a, a.len() - 1, 1, Some(a.len() - 1), None)
}
fn array_intersect_ukey(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    php_array_intersect(vm, a, a.len() - 1, 2, None, Some(a.len() - 1))
}
fn array_intersect_uassoc(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    php_array_intersect(vm, a, a.len() - 1, 6, None, Some(a.len() - 1))
}
fn array_uintersect_assoc(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    intersect_key_lookup(vm, a, a.len() - 1, KeyDataCmp::User(a.len() - 1))
}
fn array_uintersect_uassoc(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let n = a.len();
    php_array_intersect(vm, a, n - 2, 6, Some(n - 2), Some(n - 1))
}

// ---- range -------------------------------------------------------------------------------------------

// php_range_process_input's return codes, which are ordered so that
// `>= IS_STRING` means "string-ish" (array.c:2933)
/// `HT_MAX_SIZE` on a 64-bit build (types.h:470).
pub(crate) const HT_MAX_SIZE: u64 = 0x4000_0000;

/// `HT_MIN_SIZE` (types.h:453).
const HT_MIN_SIZE: u64 = 8;

/// The byte request `hash_real_finit_packed/_mixed` makes for a table of
/// `n` elements: the size is rounded up to a power of two, then packed tables
/// take `nTableSize` zvals plus a 8-byte `HT_MIN_MASK` hash slot array, mixed
/// ones take `nTableSize` 32-byte `Bucket`s plus `nTableSize` hash slots.
fn table_request(n: u64, packed: bool) -> usize {
    let entries = n.max(HT_MIN_SIZE).next_power_of_two();
    if packed {
        (entries * 16 + 8) as usize
    } else {
        (entries * 40) as usize
    }
}

const RANGE_LONG: u8 = 4;
const RANGE_DOUBLE: u8 = 5;
const RANGE_STRING: u8 = 6;
// a single-byte numeric string: could be a character or a number
const RANGE_AMBIGUOUS: u8 = 7;

fn range_arg_name(n: usize) -> &'static str {
    match n {
        1 => "start",
        2 => "end",
        _ => "step",
    }
}

/// `php_range_process_input` (array.c:2933): classify one boundary.
fn range_input(vm: &mut Vm, v: &Zval, argno: usize, lval: &mut i64, dval: &mut f64) -> Option<u8> {
    let finite = |vm: &mut Vm, d: f64, argno: usize| -> bool {
        if d.is_infinite() {
            vm.arg_value_error(argno, "must be a finite number, INF provided");
            false
        } else if d.is_nan() {
            vm.arg_value_error(argno, "must be a finite number, NAN provided");
            false
        } else {
            true
        }
    };
    match v {
        Zval::Long(l) => {
            *lval = *l;
            *dval = *l as f64;
            Some(RANGE_LONG)
        }
        Zval::Double(d) => {
            *dval = *d;
            finite(vm, *d, argno).then_some(RANGE_DOUBLE)
        }
        Zval::Str(s) if s.is_empty() => {
            vm.warn(format!(
                "range(): Argument #{argno} (${}) must not be empty, casted to 0",
                range_arg_name(argno)
            ));
            *lval = 0;
            *dval = 0.0;
            Some(RANGE_LONG)
        }
        Zval::Str(s) => match crate::vm::ops::is_numeric_str(s, false).map(|n| n.num) {
            Some(crate::vm::ops::Num::Double(d)) => {
                *dval = d;
                finite(vm, d, argno).then_some(RANGE_DOUBLE)
            }
            Some(crate::vm::ops::Num::Long(l)) => {
                *lval = l;
                *dval = l as f64;
                Some(if s.len() == 1 {
                    RANGE_AMBIGUOUS
                } else {
                    RANGE_LONG
                })
            }
            None => {
                if s.len() != 1 {
                    vm.warn(format!(
                        "range(): Argument #{argno} (${}) must be a single byte, subsequent bytes are ignored",
                        range_arg_name(argno)
                    ));
                }
                *lval = 0;
                *dval = 0.0;
                Some(RANGE_STRING)
            }
        },
        _ => {
            *lval = 0;
            *dval = 0.0;
            Some(RANGE_LONG)
        }
    }
}

fn range(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let start_v = arg(args, 0);
    let end_v = arg(args, 1);

    let mut is_step_double = false;
    let mut is_step_negative = false;
    let mut step_double = 1.0f64;
    let mut step = 1i64;
    if has_arg(args, 2) {
        match arg(args, 2) {
            Zval::Double(d) => {
                if d.is_infinite() {
                    vm.arg_value_error(3, "must be a finite number, INF provided");
                    return Zval::Null;
                }
                if d.is_nan() {
                    vm.arg_value_error(3, "must be a finite number, NAN provided");
                    return Zval::Null;
                }
                step_double = d;
                if step_double < 0.0 {
                    is_step_negative = true;
                    step_double = -step_double;
                }
                step = crate::vm::ops::dval_to_lval_silent(step_double);
                is_step_double = step as f64 != step_double;
            }
            v => {
                step = to_long(&v);
                if step < 0 {
                    if step == i64::MIN {
                        vm.arg_value_error(3, &format!("must be greater than {step}"));
                        return Zval::Null;
                    }
                    is_step_negative = true;
                    step = -step;
                }
                step_double = step as f64;
            }
        }
        if step_double == 0.0 {
            vm.arg_value_error(3, "cannot be 0");
            return Zval::Null;
        }
    }

    let (mut start_long, mut start_double) = (0i64, 0.0f64);
    let (mut end_long, mut end_double) = (0i64, 0.0f64);
    let Some(mut start_type) = range_input(vm, &start_v, 1, &mut start_long, &mut start_double)
    else {
        return Zval::Null;
    };
    let Some(mut end_type) = range_input(vm, &end_v, 2, &mut end_long, &mut end_double) else {
        return Zval::Null;
    };

    let negative_step_error = |vm: &mut Vm| {
        vm.arg_value_error(3, "must be greater than 0 for increasing ranges");
    };
    let boundary_error = |vm: &mut Vm| {
        vm.arg_value_error(
            3,
            "must be less than the range spanned by argument #1 ($start) and argument #2 ($end)",
        );
    };

    // character ranges
    if start_type >= RANGE_STRING || end_type >= RANGE_STRING {
        if start_type < RANGE_STRING || end_type < RANGE_STRING {
            // one side is a character string, the other a number: the number
            // side is dropped to 0 with a warning naming the string side
            if start_type < RANGE_STRING {
                if end_type != RANGE_AMBIGUOUS {
                    vm.warn("range(): Argument #1 ($start) must be a single byte string if argument #2 ($end) is a single byte string, argument #2 ($end) converted to 0");
                }
                end_type = RANGE_LONG;
            } else {
                if start_type != RANGE_AMBIGUOUS {
                    vm.warn("range(): Argument #2 ($end) must be a single byte string if argument #1 ($start) is a single byte string, argument #1 ($start) converted to 0");
                }
                start_type = RANGE_LONG;
            }
        } else if is_step_double {
            if start_type == RANGE_STRING || end_type == RANGE_STRING {
                vm.warn("range(): Argument #3 ($step) must be of type int when generating an array of characters, inputs converted to 0");
            }
            start_type = RANGE_LONG;
            end_type = RANGE_LONG;
        } else {
            let (Zval::Str(sa), Zval::Str(sb)) = (&start_v, &end_v) else {
                unreachable!()
            };
            let (low, high) = (sa[0], sb[0]);
            let mut out = ZArray::new();
            if low > high {
                if (low as i64 - high as i64) < step {
                    boundary_error(vm);
                    return Zval::Null;
                }
                let mut c = low;
                loop {
                    out.push(Zval::Str(ZStr::new(vec![c])));
                    if c as i64 - step < 0 {
                        break;
                    }
                    // the C loop stores back into an unsigned char (array.c:3119)
                    c = c.wrapping_sub(step as u8);
                    if c < high {
                        break;
                    }
                }
            } else if high > low {
                if is_step_negative {
                    negative_step_error(vm);
                    return Zval::Null;
                }
                if (high as i64 - low as i64) < step {
                    boundary_error(vm);
                    return Zval::Null;
                }
                let mut c = low;
                loop {
                    out.push(Zval::Str(ZStr::new(vec![c])));
                    if c as i64 + step > 255 {
                        break;
                    }
                    c = c.wrapping_add(step as u8);
                    if c > high {
                        break;
                    }
                }
            } else {
                out.push(Zval::Str(ZStr::new(vec![low])));
            }
            return Zval::arr(out);
        }
    }

    if start_type == RANGE_DOUBLE || end_type == RANGE_DOUBLE || is_step_double {
        let (a, b) = (start_double, end_double);
        let mut out = ZArray::new();
        let slower = a > b;
        if slower {
            if a - b < step_double {
                boundary_error(vm);
                return Zval::Null;
            }
        } else if b > a {
            if is_step_negative {
                negative_step_error(vm);
                return Zval::Null;
            }
            if b - a < step_double {
                boundary_error(vm);
                return Zval::Null;
            }
        } else {
            out.push(Zval::Double(a));
            return Zval::arr(out);
        }
        let calc = (a - b).abs() / step_double + 1.0;
        if calc >= HT_MAX_SIZE as f64 {
            let exceed = calc - HT_MAX_SIZE as f64;
            // the message prints the macro's `end` as "start" and its `start`
            // as "end", so the sequence's target comes first (array.c:2893)
            let (lo, hi) = if slower { (b, a) } else { (a, b) };
            vm.value_error(format!(
                "The supplied range exceeds the maximum array size by {exceed:.1} elements: start={lo:.1}, end={hi:.1}, step={step_double:.1}. Max size: {:.0}",
                HT_MAX_SIZE as f64
            ));
            return Zval::Null;
        }
        let size = (calc + 0.5).floor() as i64;
        // `array_init_size` + `hash_real_finit_packed` pre-size the table
        if crate::mem::demand(table_request(size as u64, true)) {
            return Zval::Null;
        }
        for i in 0..size {
            let element = if slower {
                a - i as f64 * step_double
            } else {
                a + i as f64 * step_double
            };
            if (slower && element < b) || (!slower && element > b) {
                break;
            }
            out.push(Zval::Double(element));
        }
        Zval::arr(out)
    } else {
        let (a, b) = (start_long, end_long);
        let ust = step as u64;
        let mut out = ZArray::new();
        let slower = a > b;
        // the macro is always invoked with the high bound first, so the span
        // is (uint64_t)high - low (array.c:2904)
        let span = if slower {
            (a as u64).wrapping_sub(b as u64)
        } else {
            (b as u64).wrapping_sub(a as u64)
        };
        if slower {
            if span < ust {
                boundary_error(vm);
                return Zval::Null;
            }
        } else if b > a {
            if is_step_negative {
                negative_step_error(vm);
                return Zval::Null;
            }
            if span < ust {
                boundary_error(vm);
                return Zval::Null;
            }
        } else {
            out.push(Zval::Long(a));
            return Zval::arr(out);
        }
        // the size check compares an unsigned count against HT_MAX_SIZE-1
        // (array.c:2904)
        let calc = span / ust;
        if calc >= HT_MAX_SIZE - 1 {
            let excess = calc - (HT_MAX_SIZE - 1);
            let (lo, hi) = if slower { (b, a) } else { (a, b) };
            vm.value_error(format!(
                "The supplied range exceeds the maximum array size by {excess} elements: start={lo}, end={hi}, step={step}. Calculated size: {calc}. Maximum size: {HT_MAX_SIZE}."
            ));
            return Zval::Null;
        }
        // `array_init_size` + `hash_real_finit_packed` pre-size the table
        if crate::mem::demand(table_request(calc + 1, true)) {
            return Zval::Null;
        }
        for i in 0..=calc {
            let off = (i * ust) as i64;
            out.push(Zval::Long(if slower { a - off } else { a + off }));
        }
        Zval::arr(out)
    }
}

// ---- compact / extract --------------------------------------------------------------------------------

fn compact_add(
    vm: &mut Vm,
    fi: usize,
    out: &mut ZArray,
    v: &Zval,
    pos: usize,
    seen: &mut Vec<usize>,
) {
    match v.deref() {
        Zval::Str(name) => match vm.var_get(fi, &name) {
            Some(val) => {
                out.set(Key::Str(name.clone()), val.deref());
            }
            // "this" is not in the symbol table; it comes from the frame
            // chain only while a user function or method frame is in scope
            // (get_this_object, execute_API.c:1329)
            None if name.as_bytes() == b"this" => {
                if let Some(o) = vm.this_object() {
                    out.set(Key::Str(name.clone()), Zval::Obj(o));
                }
            }
            None => {
                let mut m = b"compact(): Undefined variable $".to_vec();
                m.extend_from_slice(&name);
                let (f, l) = vm.current_location();
                vm.error_at_bytes(crate::vm::E::WARNING, &m, f, l);
            }
        },
        Zval::Arr(a) => {
            // array.c:2728
            if vm.stack_overflow() {
                return;
            }
            // Z_PROTECT_RECURSION on the array being walked (array.c:2735)
            let me = ArrayHandle::as_ptr(&a) as usize;
            if seen.contains(&me) {
                vm.plain_error("Recursion detected");
                return;
            }
            seen.push(me);
            // nested arrays report the top-level argument number (array.c:2752)
            let vals: ArraySnapshot<Zval> = a.map_entries_owned(|_, value| value.clone());
            for x in vals.iter() {
                compact_add(vm, fi, out, x, pos, seen);
                if vm.exception.is_some() {
                    break;
                }
            }
            seen.pop();
        }
        other => {
            vm.warn(format!(
                "compact(): Argument #{pos} must be string or array of strings, {} given",
                other.value_name()
            ));
        }
    }
}

fn compact(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    // array.c:2772: checked before the arguments are looked at
    if vm.forbid_dynamic_call() {
        return Zval::Null;
    }
    let fi = vm.caller_frame_idx();
    let mut out = ZArray::new();
    // take the args out first: the handler may re-enter the caller's frame
    let args = args.to_values();
    let mut seen = Vec::new();
    for (i, a) in args.iter().enumerate() {
        compact_add(vm, fi, &mut out, a, i + 1, &mut seen);
        // array.c:2790: RETURN_THROWS on the first failing argument
        if vm.exception.is_some() {
            return Zval::Null;
        }
    }
    Zval::arr(out)
}

/// `php_valid_var_name` (array.c:1788): `[a-zA-Z_\x7f-\xff][a-zA-Z0-9_\x7f-\xff]*`.
fn valid_var_name(n: &[u8]) -> bool {
    !n.is_empty()
        && (n[0] == b'_' || n[0].is_ascii_alphabetic() || n[0] >= 0x7f)
        && n[1..]
            .iter()
            .all(|c| *c == b'_' || c.is_ascii_alphanumeric() || *c >= 0x7f)
}

/// `php_prefix_varname` with the underscore extract always asks for.
fn prefixed(prefix: &[u8], name: &[u8]) -> Vec<u8> {
    let mut p = prefix.to_vec();
    p.push(b'_');
    p.extend_from_slice(name);
    p
}

fn extract(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let fi = vm.caller_frame_idx();
    let by_ref_arr = ref_arr(args, 0);
    let a = match &by_ref_arr {
        Some(r) => match r.get() {
            Zval::Arr(a) => a,
            _ => return Zval::Long(0),
        },
        None => arr(args, 0),
    };
    let flags = l(args, 1, 0);
    // the C code checks its own NUM_ARGS() < 3 (array.c:2626); num_args
    // is snapshotted before defaults fill in, so it is that count
    let own = vm.frames.len();
    let n = vm
        .frames
        .get(own - 1)
        .map(|f| f.num_args as usize)
        .unwrap_or(0);
    let has_prefix = n > 2 && has_arg(args, 2);
    let prefix = if has_prefix {
        vm.zval_to_bytes_silent(&arg(args, 2))
    } else {
        Vec::new()
    };
    let mode = flags & 0xff;
    if !(0..=6).contains(&mode) {
        vm.arg_value_error(2, "must be a valid extract type");
        return Zval::Null;
    }
    // PHP_EXTR_SKIP itself needs no prefix; the modes above it do
    if (2..=5).contains(&mode) && !has_prefix {
        vm.arg_value_error(3, "is required when using this extract type");
        return Zval::Null;
    }
    if has_prefix && !prefix.is_empty() && !valid_var_name(&prefix) {
        vm.arg_value_error(3, "must be a valid identifier");
        return Zval::Null;
    }
    if vm.forbid_dynamic_call() {
        return Zval::Null;
    }
    let refs = flags & 0x100 != 0;
    // EXTR_IF_EXISTS and friends walk the hash map, so a list yields nothing
    let map_only = matches!(mode, 0 | 1 | 5 | 6);
    if map_only && a.is_packed() {
        return Zval::Long(0);
    }
    let entries: ArraySnapshot<(Key, Zval)> = a.map_entries_owned(|k, v| (k.clone(), v.clone()));
    let mut n: i64 = 0;
    for (k, v) in entries {
        // key name, if the mode considers string keys at all
        let name: Option<Vec<u8>> = match &k {
            Key::Str(s) => Some(s.to_vec()),
            Key::Int(i) => match mode {
                3 | 4 => Some(i.to_string().into_bytes()),
                _ => None,
            },
        };
        // $this is a live variable but never a symbol-table entry, so the
        // modes that look the name up find nothing (array.c:2106, 1907)
        let in_table = match &name {
            Some(nm) => vm.var_get(fi, nm).is_some(),
            None => false,
        };
        let exists = in_table || (name.as_deref() == Some(b"this") && vm.this_object().is_some());
        let target: Option<Vec<u8>> = match mode {
            // EXTR_OVERWRITE: the bare name
            0 => name.clone(),
            // EXTR_SKIP: only names that do not exist yet ("this" is skipped
            // outright, array.c:1998)
            1 => match &name {
                Some(nm) if exists || nm == b"this" => None,
                _ => name.clone(),
            },
            // EXTR_PREFIX_SAME: prefixed when the bare name exists, else bare
            2 => match &name {
                Some(nm) if exists => Some(prefixed(&prefix, nm)),
                _ => name.clone(),
            },
            // EXTR_PREFIX_ALL (a numeric key only counts with a string key's
            // "no prefix" rules: an empty name yields an invalid `p_`)
            3 => match &name {
                Some(nm) if nm.is_empty() => None,
                Some(nm) => Some(prefixed(&prefix, nm)),
                None => None,
            },
            // EXTR_PREFIX_INVALID: prefixed only for names that are not valid
            4 => match &name {
                Some(nm) if !valid_var_name(nm) || nm == b"this" => {
                    let p = prefixed(&prefix, nm);
                    valid_var_name(&p).then_some(p)
                }
                _ => name.clone(),
            },
            // EXTR_PREFIX_IF_EXISTS
            5 => match &name {
                Some(nm) if in_table => {
                    let p = prefixed(&prefix, nm);
                    valid_var_name(&p).then_some(p)
                }
                _ => None,
            },
            // EXTR_IF_EXISTS
            _ => match &name {
                Some(_) if in_table => name.clone(),
                _ => None,
            },
        };
        let Some(t) = target else { continue };
        // EXTR_SKIP and EXTR_IF_EXISTS re-check the target; the others checked
        // the source key (prefix modes may still produce an invalid name)
        if !valid_var_name(&t) {
            continue;
        }
        if mode == 0 && t == b"this" {
            vm.plain_error("Cannot re-assign $this");
            return Zval::Null;
        }
        if t == b"GLOBALS" {
            // array.c:2030: an existing $GLOBALS is skipped without counting;
            // a missing one is added like any other variable, and counts
            if vm.var_get(fi, &t).is_none() {
                let slot = vm.variable_location(fi, &t);
                vm.assign_to_slot(slot, v.deref());
                n += 1;
            }
            continue;
        }
        if refs {
            // array.c:1961: a by-value source still becomes a reference the
            // symbol table alone holds
            let Some(r) = &by_ref_arr else {
                let slot = vm.variable_location(fi, &t);
                vm.assign_to_slot(slot, Zval::Ref(ZRef::new(v.deref())));
                n += 1;
                continue;
            };
            {
                let er = {
                    let mut inner = r.borrow_mut();
                    let Zval::Arr(arr) = &mut *inner else {
                        continue;
                    };
                    let arr = ArrayHandle::make_mut(arr);
                    let Some(reference) = arr.update(&k, crate::vm::make_ref) else {
                        continue;
                    };
                    reference
                };
                drop(vm.var_replace(fi, &t, Zval::Ref(er)));
            }
        } else {
            let slot = vm.variable_location(fi, &t);
            vm.assign_to_slot(slot, v.deref());
            // array.c:2033: php_extract_overwrite stops on the assignment's
            // exception, so the later keys are never assigned
            if vm.exception.is_some() {
                return Zval::Null;
            }
        }
        n += 1;
    }
    Zval::Long(n)
}

// ---- internal pointer -----------------------------------------------------------------------------------

/// Read-only operations never separate the input or promote its buckets.
fn read_pointer(vm: &mut Vm, args: &CallArgs, op: u8) -> Zval {
    match arg(args, 0) {
        Zval::Arr(a) if op == b'k' => pointer_key(&a),
        Zval::Arr(a) => a
            .query_entry_at(a.ip(), |_, value| value.deref())
            .unwrap_or(Zval::Bool(false)),
        Zval::Obj(o) => obj_ptr_op(vm, &o, op),
        _ => Zval::Bool(false),
    }
}

#[inline]
fn pointer_key(a: &ZArray) -> Zval {
    a.query_entry_at(a.ip(), |key, _| key.to_zval())
        .unwrap_or(Zval::Null)
}

fn move_pointer(vm: &mut Vm, args: &CallArgs, op: u8) -> Zval {
    let object = match args.copy_value(0) {
        Some(Zval::Ref(r)) => {
            let mut inner = r.borrow_mut();
            match &mut *inner {
                Zval::Arr(a) => {
                    let value = pointer_element(ArrayHandle::make_mut(a), op);
                    // The selected bucket may reference the array itself.
                    drop(inner);
                    return value.unref();
                }
                Zval::Obj(o) => o.clone(),
                _ => return Zval::Bool(false),
            }
        }
        Some(Zval::Obj(o)) => o,
        _ => return Zval::Bool(false),
    };
    obj_ptr_op(vm, &object, op)
}

#[inline(always)]
pub(crate) fn pointer_element(a: &mut ZArray, op: u8) -> Zval {
    // Reuse the selected bucket for the return value. Reading ip() again
    // would normalize the same position a second time.
    let position = match op {
        b'c' => a.ip(),
        b'k' => return pointer_key(a),
        b'n' | b'p' => {
            // hash.c:2998,3037: neither direction leaves an exhausted cursor.
            let current = a.ip();
            let used = a.used();
            if current >= used {
                return Zval::Bool(false);
            }
            if op == b'n' {
                a.valid_pos(current + 1)
            } else {
                a.prev_pos(current).unwrap_or(used)
            }
        }
        b'r' => a.valid_pos(0),
        b'e' => last_position(a).unwrap_or(0),
        _ => return Zval::Null,
    };
    if op != b'c' {
        a.set_ip(position);
    }
    a.query_entry_at(position, |_, value| crate::kernel::vec::clone_slot(value))
        .unwrap_or(Zval::Bool(false))
}

/// The internal-iterator builtins on an object: `get_ht_for_iap` deprecates
/// and walks the property table (array.c:1012).
fn obj_ptr_op(vm: &mut Vm, o: &crate::object::ZObj, op: u8) -> Zval {
    let name = match op {
        b'c' => "current",
        b'k' => "key",
        b'n' => "next",
        b'p' => "prev",
        b'r' => "reset",
        _ => "end",
    };
    vm.deprecated(format!(
        "{name}(): Calling {name}() on an object is deprecated"
    ));
    let a = vm.object_std_props(o, false);
    let present: ArraySnapshot<(Key, Zval)> = a.map_entries_owned(|k, v| (k.clone(), v.deref()));
    // uninitialized typed properties stay in the object's property table as
    // holes: they hold a position but the seek steps over them
    let ce = o.ce().clone();
    let props = o.props.borrow();
    let mut entries: ArraySnapshot<(Key, Option<Zval>)> =
        ArraySnapshot::with_capacity(ce.slots.len() + present.len());
    for info in &ce.slots {
        let k = Key::Str(crate::vm::objects::mangle_prop_name(info));
        match present.iter().find(|(pk, _)| *pk == k) {
            Some((_, v)) => entries.push((k, Some(v.clone()))),
            None => entries.push((k, None)),
        }
    }
    drop(props);
    for (k, v) in present {
        if !entries.iter().any(|(ek, _)| *ek == k) {
            entries.push((k, Some(v)));
        }
    }
    let n = entries.len();
    let mut p = (o.pos() as usize).min(n);
    match op {
        b'r' => p = 0,
        b'e' => p = n.saturating_sub(1),
        b'n' => p += 1,
        b'p' => {
            p = if p == 0 { n } else { p - 1 };
        }
        _ => {}
    }
    // php_array_iter_seek_current: move past uninitialized properties,
    // backwards for end()/prev() (forward_direction is false there)
    if n > 0 {
        let step: isize = if op == b'p' || op == b'e' { -1 } else { 1 };
        while p < n && entries[p].1.is_none() {
            let np = p as isize + step;
            if np < 0 || np as usize >= n {
                p = n;
                break;
            }
            p = np as usize;
        }
    }
    o.set_pos(p as u32);
    let entry = entries.get(p);
    match op {
        b'k' => entry
            .and_then(|(k, v)| v.as_ref().map(|_| k.to_zval()))
            .unwrap_or(Zval::Null),
        _ => entry
            .and_then(|(_, v)| v.clone())
            .unwrap_or(Zval::Bool(false)),
    }
}

fn current(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    read_pointer(vm, a, b'c')
}
fn key(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    read_pointer(vm, a, b'k')
}
fn next(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    move_pointer(vm, a, b'n')
}
fn prev(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    move_pointer(vm, a, b'p')
}
fn reset(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    move_pointer(vm, a, b'r')
}
fn end(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    move_pointer(vm, a, b'e')
}

fn array_multisort(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    // array_multisort(&$a1, [order], [flags], &$a2, ...): sort by columns
    // (array, order, flags); parse_state per php-src
    let mut cols: Vec<(ZRef, i64, i64)> = Vec::new();
    let (mut order_ok, mut type_ok) = (false, false);
    for (i, a) in args.iter().enumerate() {
        let v = a.deref();
        match v {
            Zval::Arr(_) => {
                let r = match &*a {
                    Zval::Ref(r) => r.clone(),
                    v => ZRef::new(v.clone()),
                };
                cols.push((r, 4, 0));
                order_ok = true;
                type_ok = true;
            }
            Zval::Long(n) => match n & !8 {
                3 | 4 => {
                    if order_ok {
                        cols.last_mut().unwrap().1 = if n == 3 { 3 } else { 4 };
                        order_ok = false;
                    } else {
                        vm.arg_type_error(
                            i + 1,
                            "must be an array or a sort flag that has not already been specified",
                        );
                        return Zval::Null;
                    }
                }
                0 | 1 | 2 | 5 | 6 => {
                    if type_ok {
                        cols.last_mut().unwrap().2 = n;
                        type_ok = false;
                    } else {
                        vm.arg_type_error(
                            i + 1,
                            "must be an array or a sort flag that has not already been specified",
                        );
                        return Zval::Null;
                    }
                }
                _ => {
                    vm.arg_value_error(i + 1, "must be a valid sort flag");
                    return Zval::Null;
                }
            },
            _ => {
                vm.arg_type_error(i + 1, "must be an array or a sort flag");
                return Zval::Null;
            }
        }
    }
    if cols.is_empty() {
        return Zval::Bool(false);
    }
    let data = OwnedRows::from_exact_iter(cols.iter().map(|(r, _, _)| match r.get() {
        Zval::Arr(a) => a.map_entries_owned(|k, v| (k.clone(), v.clone())),
        _ => ArrayEntries::default(),
    }));
    let n = data[0].len();
    if data.iter().any(|d| d.len() != n) {
        vm.value_error("Array sizes are inconsistent");
        return Zval::Null;
    }
    let mut idx = OwnedVec::from_exact_iter(0..n);
    let mut keyed = ArrayEntries::from_exact_iter(
        idx.iter()
            .map(|&i| (Key::Int(i as i64), Zval::Long(i as i64))),
    );
    let mut cmp = |vm: &mut Vm, a: &(Key, Zval), b: &(Key, Zval)| -> i32 {
        let (Key::Int(x), Key::Int(y)) = (&a.0, &b.0) else {
            return 0;
        };
        for (c, (_, order, flags)) in cols.iter().enumerate() {
            let r = sort_compare(
                vm,
                &data[c][*x as usize].1.deref(),
                &data[c][*y as usize].1.deref(),
                *flags,
            );
            if r != 0 {
                return if *order == 3 { -r } else { r };
            }
        }
        0
    };
    sort_entries(vm, &mut keyed, &mut cmp);
    idx = OwnedVec::from_exact_iter(
        keyed
            .iter()
            .map(|(k, _)| if let Key::Int(i) = k { *i as usize } else { 0 }),
    );
    for (c, (r, _, _)) in cols.iter().enumerate() {
        let mut out = ZArray::new();
        for &i in idx.iter() {
            let (k, v) = &data[c][i];
            match k {
                Key::Int(_) => {
                    out.push(v.clone());
                }
                k => {
                    out.set(k.clone(), v.clone());
                }
            }
        }
        r.set(Zval::arr(out));
    }
    Zval::Bool(true)
}

pub(super) static RUST_FUNCTIONS: &[super::signatures::Function] = &[
    php_function!("standard", sort(php_param!(&array: array), php_param!(flags: int = php_constant_default!(SORT_REGULAR))) -> true),
    php_function!("standard", array_multisort(php_param!(prefer &array: none), php_param!(&...rest: none)) -> true),
];

pub static FUNCS: &[crate::builtins::signatures::Function] = &[
    php_function!("standard", count(
        php_param!(value: [crate::types::TypeDecl { mask: 64, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Countable"))] }]),
        php_param!(mode: int = php_constant_default!(COUNT_NORMAL))
    ) -> int),
    php_function!("standard", "sizeof" => count(
        php_param!(value: [crate::types::TypeDecl { mask: 64, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Countable"))] }]),
        php_param!(mode: int = php_constant_default!(COUNT_NORMAL))
    ) -> int),
    php_function!("standard", array_keys(
        php_param!(array: array),
        php_param!(filter_value: mixed = php_constant_default!(UNKNOWN)),
        php_param!(strict: bool = php_default!(false))
    ) -> array),
    php_function!("standard", array_values(php_param!(array: array)) -> array),
    php_function!("standard", array_change_key_case(
        php_param!(array: array),
        php_param!(case: int = php_constant_default!(CASE_LOWER))
    ) -> array),
    php_function!("standard", array_merge(php_param!(...arrays: array)) -> array),
    php_function!("standard", array_merge_recursive(php_param!(...arrays: array)) -> array),
    php_function!("standard", array_replace(php_param!(array: array), php_param!(...replacements: array)) -> array),
    php_function!("standard", array_replace_recursive(
        php_param!(array: array),
        php_param!(...replacements: array)
    ) -> array),
    php_function!("standard", array_combine(php_param!(keys: array), php_param!(values: array)) -> array),
    php_function!("standard", array_flip(php_param!(array: array)) -> array),
    php_function!("standard", array_slice(
        php_param!(array: array),
        php_param!(offset: int),
        php_param!(length: (null|int) = php_default!(null)),
        php_param!(preserve_keys: bool = php_default!(false))
    ) -> array),
    php_function!("standard", array_splice(
        php_param!(&array: array),
        php_param!(offset: int),
        php_param!(length: (null|int) = php_default!(null)),
        php_param!(replacement: mixed = ("[]", crate::constexpr::CExpr::Lit(crate::builtins::signatures::empty_array_default())))
    ) -> array),
    php_function!("standard", array_map(
        php_param!(callback: (null|callable)),
        php_param!(array: array),
        php_param!(...arrays: array)
    ) -> array),
    php_function!("standard", array_filter(
        php_param!(array: array),
        php_param!(callback: (null|callable) = php_default!(null)),
        php_param!(mode: int = php_default!(0))
    ) -> array),
    php_function!("standard", array_reduce(
        php_param!(array: array),
        php_param!(callback: callable),
        php_param!(initial: mixed = php_default!(null))
    ) -> mixed),
    php_function!("standard", array_walk(
        php_param!(&array: (array|object)),
        php_param!(callback: callable),
        php_param!(arg: mixed = php_constant_default!(UNKNOWN))
    ) -> true),
    php_function!("standard", array_walk_recursive(
        php_param!(&array: (array|object)),
        php_param!(callback: callable),
        php_param!(arg: mixed = php_constant_default!(UNKNOWN))
    ) -> true),
    php_function!("standard", in_array(
        php_param!(needle: mixed),
        php_param!(haystack: array),
        php_param!(strict: bool = php_default!(false))
    ) -> bool),
    php_function!("standard", array_search(
        php_param!(needle: mixed),
        php_param!(haystack: array),
        php_param!(strict: bool = php_default!(false))
    ) -> (false|int|string)),
    php_function!("standard", array_key_exists(php_param!(key: none), php_param!(array: array)) -> bool),
    php_function!("standard", "key_exists" => array_key_exists(php_param!(key: none), php_param!(array: array)) -> bool),
    php_function!("standard", array_key_first(php_param!(array: array)) -> (null|int|string)),
    php_function!("standard", array_key_last(php_param!(array: array)) -> (null|int|string)),
    php_function!("standard", array_push(
        php_param!(&array: array),
        php_param!(...values: mixed)
    ) -> int),
    php_function!("standard", array_pop(php_param!(&array: array)) -> mixed),
    php_function!("standard", array_shift(php_param!(&array: array)) -> mixed),
    php_function!("standard", array_unshift(
        php_param!(&array: array),
        php_param!(...values: mixed)
    ) -> int),
    php_function!("standard", array_reverse(
        php_param!(array: array),
        php_param!(preserve_keys: bool = php_default!(false))
    ) -> array),
    php_function!("standard", array_sum(php_param!(array: array)) -> (int|float)),
    php_function!("standard", array_product(php_param!(array: array)) -> (int|float)),
    php_function!("standard", array_unique(
        php_param!(array: array),
        php_param!(flags: int = php_constant_default!(SORT_STRING))
    ) -> array),
    php_function!("standard", array_fill(
        php_param!(start_index: int),
        php_param!(count: int),
        php_param!(value: mixed)
    ) -> array),
    php_function!("standard", array_fill_keys(
        php_param!(keys: array),
        php_param!(value: mixed)
    ) -> array),
    php_function!("standard", array_pad(
        php_param!(array: array),
        php_param!(length: int),
        php_param!(value: mixed)
    ) -> array),
    php_function!("standard", array_chunk(
        php_param!(array: array),
        php_param!(length: int),
        php_param!(preserve_keys: bool = php_default!(false))
    ) -> array),
    php_function!("standard", array_column(
        php_param!(array: array),
        php_param!(column_key: (null|int|string)),
        php_param!(index_key: (null|int|string) = php_default!(null))
    ) -> array),
    php_function!("standard", array_count_values(php_param!(array: array)) -> array),
    php_function!("standard", array_is_list(php_param!(array: array)) -> bool),
    php_function!("standard", array_find(
        php_param!(array: array),
        php_param!(callback: callable)
    ) -> mixed),
    php_function!("standard", array_find_key(
        php_param!(array: array),
        php_param!(callback: callable)
    ) -> mixed),
    php_function!("standard", array_any(php_param!(array: array), php_param!(callback: callable)) -> bool),
    php_function!("standard", array_all(php_param!(array: array), php_param!(callback: callable)) -> bool),
    php_function!("standard", array_first(php_param!(array: array)) -> mixed),
    php_function!("standard", array_last(php_param!(array: array)) -> mixed),
    php_function!("standard", rsort(
        php_param!(&array: array),
        php_param!(flags: int = php_constant_default!(SORT_REGULAR))
    ) -> true),
    php_function!("standard", usort(php_param!(&array: array), php_param!(callback: callable)) -> true),
    php_function!("standard", asort(
        php_param!(&array: array),
        php_param!(flags: int = php_constant_default!(SORT_REGULAR))
    ) -> true),
    php_function!("standard", arsort(
        php_param!(&array: array),
        php_param!(flags: int = php_constant_default!(SORT_REGULAR))
    ) -> true),
    php_function!("standard", uasort(php_param!(&array: array), php_param!(callback: callable)) -> true),
    php_function!("standard", ksort(
        php_param!(&array: array),
        php_param!(flags: int = php_constant_default!(SORT_REGULAR))
    ) -> true),
    php_function!("standard", krsort(
        php_param!(&array: array),
        php_param!(flags: int = php_constant_default!(SORT_REGULAR))
    ) -> true),
    php_function!("standard", uksort(php_param!(&array: array), php_param!(callback: callable)) -> true),
    php_function!("standard", natsort(php_param!(&array: array)) -> true),
    php_function!("standard", natcasesort(php_param!(&array: array)) -> true),
    php_function!("standard", shuffle(php_param!(&array: array)) -> true),
    php_function!("standard", array_rand(
        php_param!(array: array),
        php_param!(num: int = php_default!(1))
    ) -> (int|string|array)),
    php_function!("standard", array_diff(php_param!(array: array), php_param!(...arrays: array)) -> array),
    php_function!("standard", array_diff_key(php_param!(array: array), php_param!(...arrays: array)) -> array),
    php_function!("standard", array_diff_assoc(php_param!(array: array), php_param!(...arrays: array)) -> array),
    php_function!("standard", array_udiff(php_param!(array: array), php_param!(...rest: none)) -> array),
    php_function!("standard", array_diff_ukey(php_param!(array: array), php_param!(...rest: none)) -> array),
    php_function!("standard", array_diff_uassoc(php_param!(array: array), php_param!(...rest: none)) -> array),
    php_function!("standard", array_udiff_assoc(php_param!(array: array), php_param!(...rest: none)) -> array),
    php_function!("standard", array_udiff_uassoc(php_param!(array: array), php_param!(...rest: none)) -> array),
    php_function!("standard", array_intersect(php_param!(array: array), php_param!(...arrays: array)) -> array),
    php_function!("standard", array_intersect_key(php_param!(array: array), php_param!(...arrays: array)) -> array),
    php_function!("standard", array_intersect_assoc(php_param!(array: array), php_param!(...arrays: array)) -> array),
    php_function!("standard", array_uintersect(php_param!(array: array), php_param!(...rest: none)) -> array),
    php_function!("standard", array_intersect_ukey(php_param!(array: array), php_param!(...rest: none)) -> array),
    php_function!("standard", array_intersect_uassoc(php_param!(array: array), php_param!(...rest: none)) -> array),
    php_function!("standard", array_uintersect_assoc(php_param!(array: array), php_param!(...rest: none)) -> array),
    php_function!("standard", array_uintersect_uassoc(php_param!(array: array), php_param!(...rest: none)) -> array),
    php_function!("standard", range(
        php_param!(start: (int|float|string)),
        php_param!(end: (int|float|string)),
        php_param!(step: (int|float) = php_default!(1))
    ) -> array),
    php_function!("standard", compact(php_param!(var_name: none), php_param!(...var_names: none)) -> array),
    crate::builtins::signatures::Function {
        name: "extract",
        module: "standard",
        handler: extract,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"array"),
                    ty: Some(crate::types::TypeDecl::simple(64)),
                    by_ref: true,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: true,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"flags"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Const {
                        name: crate::zval::ZStr::from_slice(b"EXTR_OVERWRITE"),
                        fallback: None,
                        line: 1,
                    }),
                    default_text: Some("EXTR_OVERWRITE".to_owned()),
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: true,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"prefix"),
                    ty: Some(crate::types::TypeDecl::simple(32)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(
                        crate::zval::ZStr::from_slice(b""),
                    ))),
                    default_text: Some("''".to_owned()),
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: true,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(8)),
            flags: 4096,
            required: Some(1),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    php_function!("standard", current(
        php_param!(array: (array|object))
    ) -> mixed),
    php_function!("standard", "pos" => current(
        php_param!(array: (array|object))
    ) -> mixed),
    php_function!("standard", key(php_param!(array: (array|object))) -> (null|int|string)),
    php_function!("standard", next(
        php_param!(&array: (array|object))
    ) -> mixed),
    php_function!("standard", prev(
        php_param!(&array: (array|object))
    ) -> mixed),
    php_function!("standard", reset(
        php_param!(&array: (array|object))
    ) -> mixed),
    php_function!("standard", end(
        php_param!(&array: (array|object))
    ) -> mixed),
];

#[test]
fn borrowed_replace_separates_the_source_even_with_one_owner() {
    let _request = crate::RequestGuard::begin();
    let first = ArrayHandle::new(ZArray::from_list(vec![Zval::Long(1)]));
    for overlay in [
        ZArray::new(),
        ZArray::from_list(vec![Zval::Long(2)]),
        ZArray::from_list(vec![Zval::Long(3), Zval::Long(4)]),
    ] {
        let Zval::Arr(result) = replace_two(&first, &overlay, false) else {
            panic!("expected replacement array");
        };
        assert!(!ArrayHandle::ptr_eq(&result, &first));
        assert_eq!(result.len(), overlay.len().max(1));
        assert!(matches!(&*first.get_int(0).unwrap(), Zval::Long(1)));
        assert!(
            matches!(&*result.get_int(0).unwrap(), Zval::Long(n) if *n == overlay.len() as i64 + 1)
        );
    }
    let Zval::Arr(result) = replace_pair(&first, &ZArray::new()) else {
        panic!("expected temporary array");
    };
    assert!(ArrayHandle::ptr_eq(&result, &first));
}

#[test]
fn temporary_callbacks_preserve_snapshots_keys_and_exceptions() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    vm.capture_output();
    let status = vm.run_direct(
        r#"
        $map = static fn($v) => $v . '!';
        echo array_map($map, explode(',', 'a'))[0], '/';
        $keep = static function ($v) { return (bool) strlen($v); };
        $out = array_filter(explode(',', ',b'), $keep);
        $out[] = 'c';
        echo implode('', array_keys($out)), '/', implode('', $out), '/';
        $seen = [];
        $out = array_map(static function ($v) use (&$seen) {
            $seen = debug_backtrace()[1]['args'][1];
            return $v . '!';
        }, explode(',', 'before'));
        echo $seen[0], '/', $out[0], '/';
        try {
            array_filter(explode(',', 'a,b'), static function ($v) {
                if ($v === 'b') throw new Exception($v);
                return true;
            });
        } catch (Exception $e) { echo $e->getMessage(); }
        "#,
    );
    assert_eq!(status, 0);
    assert_eq!(vm.take_output(), b"a!/12/bc/before/before!/b");
}

#[test]
fn filter_fallback_releases_borrows_and_preserves_original_buckets() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    vm.capture_output();
    let status = vm.run_stdin_source(
        br#"<?php
        $set = ['x'];
        $keep = fn(string $v) => in_array($v, $set, true);
        $obj = new class {
            function __toString() {
                global $keep;
                echo count(array_filter(['x','y'], $keep));
                return 'x';
            }
        };
        $out = array_filter(['a'=>'x', 'b'=>$obj, 'c'=>'y', 'd'=>'x'], $keep);
        echo implode('', array_keys($out)), (int)($out['b'] === $obj);
        $ref = 'x';
        $out = array_filter([&$ref, 'y'], $keep);
        $ref = 'changed';
        echo $out[0];
    "#,
    );
    let output = String::from_utf8(vm.take_output()).unwrap();
    assert_eq!(status, 0, "{output}");
    assert_eq!(output, "1abd1changed");
}

#[cfg(all(test, feature = "heap-accounting-shadow"))]
mod sort_snapshot_tests {
    use super::*;
    use crate::mem::{self, AccountingState};

    fn record(trace: &mut Vec<AccountingState>) {
        let (owned, observed) = mem::accounting_comparison();
        assert_eq!(owned, observed);
        let _metadata = mem::pause();
        trace.push(owned);
    }

    // The real pre-migration Vec pipelines are the independent allocation
    // baseline; PHP's comparison algorithm itself is unchanged.
    fn legacy_sort(vm: &mut Vm, entries: &mut Vec<Entry>, cmp: &mut Cmp, stable: bool) {
        let n = entries.len();
        if n < 2 {
            return;
        }
        let mut idx: Vec<usize> = (0..n).collect();
        sort_indices(vm, entries, &mut idx, 0, n, cmp, stable);
        let old = std::mem::take(entries);
        let mut slots: Vec<Option<Entry>> = old.into_iter().map(Some).collect();
        for i in idx {
            entries.push(slots[i].take().unwrap());
        }
    }

    fn trace(
        count: usize,
        raw: bool,
        stable: bool,
        owned: bool,
    ) -> (Vec<AccountingState>, Vec<i64>, usize) {
        let (mut vm, source) = {
            let _compiler = mem::pause();
            let vm = Vm::new();
            let mut source = ZArray::new();
            for i in 0..count {
                source.set(Key::Int(i as i64), Zval::Long(((count - i) % 7) as i64));
            }
            drop(source.remove(&Key::Int(1)));
            (vm, source)
        };
        mem::reset_request();
        mem::calibrate();
        let mut trace = Vec::new();
        if raw {
            mem::raw_next();
        }
        let values;
        let capacity;
        if owned {
            let mut entries = source.map_entries_owned(|key, value| (key.clone(), value.clone()));
            let copy = entries.copy_entries();
            record(&mut trace);
            let mut cmp = |_: &mut Vm, a: &Entry, b: &Entry| {
                let (Zval::Long(a), Zval::Long(b)) = (&a.1, &b.1) else {
                    unreachable!()
                };
                record(&mut trace);
                let temporary = ZStr::from_slice(
                    &[b'x'; 4096][..[0, 1, 17, 4096][(*a as usize + *b as usize) % 4]],
                );
                record(&mut trace);
                drop(temporary);
                record(&mut trace);
                a.cmp(b) as i32
            };
            sort_entries_ex(&mut vm, &mut entries, &mut cmp, stable);
            record(&mut trace);
            capacity = entries.capacity();
            values = {
                let _metadata = mem::pause();
                entries
                    .iter()
                    .map(|(key, _)| {
                        if let Key::Int(i) = key {
                            *i
                        } else {
                            unreachable!()
                        }
                    })
                    .collect()
            };
            drop(entries);
            record(&mut trace);
            drop(copy);
        } else {
            let mut entries = source.map_entries(|key, value| (key.clone(), value.clone()));
            let copy = entries.clone();
            record(&mut trace);
            let mut cmp = |_: &mut Vm, a: &Entry, b: &Entry| {
                let (Zval::Long(a), Zval::Long(b)) = (&a.1, &b.1) else {
                    unreachable!()
                };
                record(&mut trace);
                let temporary = ZStr::from_slice(
                    &[b'x'; 4096][..[0, 1, 17, 4096][(*a as usize + *b as usize) % 4]],
                );
                record(&mut trace);
                drop(temporary);
                record(&mut trace);
                a.cmp(b) as i32
            };
            legacy_sort(&mut vm, &mut entries, &mut cmp, stable);
            record(&mut trace);
            capacity = entries.capacity();
            values = {
                let _metadata = mem::pause();
                entries
                    .iter()
                    .map(|(key, _)| {
                        if let Key::Int(i) = key {
                            *i
                        } else {
                            unreachable!()
                        }
                    })
                    .collect()
            };
            drop(entries);
            record(&mut trace);
            drop(copy);
        }
        record(&mut trace);
        if mem::next_is_raw() {
            drop(OwnedVec::<u8>::with_capacity(1));
        }
        (trace, values, capacity)
    }

    #[test]
    fn owned_sort_and_reorder_match_std_lifetimes_and_allocating_comparison_traces() {
        for count in [0, 1, 2, 3, 5, 17, 65, 129] {
            for raw in [false, true] {
                for stable in [false, true] {
                    assert_eq!(
                        trace(count, raw, stable, true),
                        trace(count, raw, stable, false),
                        "count={count} raw={raw} stable={stable}"
                    );
                }
            }
        }
    }
}
