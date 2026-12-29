//! Framed and inline foreach cursors, fetch plans and iterator retirement.

use super::{
    SlowOpResult, can_fuse_opcodes, leaf_context_available, overwrite_scalar_slot,
    release_guarded_slot,
};
use crate::array::{ArrayHandle, Key, ZArray};
use crate::array_storage::ArraySlot;
use crate::object::ZObj;
use crate::opcode::{Op, Operand};
use crate::vm::Vm;
use crate::zval::Zval;

/// Active packed-array foreach cursor returned to JIT pre-headers.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub(crate) struct ForeachView {
    pub(crate) ptr: *mut ArraySlot<Zval>,
    pub(crate) len: usize,
    pub(crate) pos: usize,
}

/// Inspect an active `FeIter::Arr` on `frame.cold.iters` for `iter_tmp`.
/// Writes `(ptr, len, pos)` into `out` and returns `1` on packed array hit, `0` on miss.
pub(crate) unsafe extern "C" fn jit_foreach_enter(
    vm: *const Vm<'_>,
    fi: usize,
    iter_tmp: u32,
    out: *mut ForeachView,
) -> usize {
    let vm = unsafe { &*vm };
    let Some(cold) = vm.frames[fi].cold.as_deref() else {
        return 0;
    };
    let Some((id, iter)) = cold.iters.last() else {
        return 0;
    };
    if *id != iter_tmp {
        return 0;
    }
    let crate::vm::iter::FeIter::Arr { arr, pos } = iter else {
        return 0;
    };
    let Some((ptr, len)) = arr.jit_packed_slice_ptr() else {
        return 0;
    };
    unsafe {
        out.write(ForeachView {
            ptr,
            len,
            pos: *pos,
        });
    }
    1
}

/// Commit updated packed-array cursor `new_pos` back to `frame.cold.iters`.
pub(crate) unsafe extern "C" fn jit_foreach_sync(
    vm: *mut Vm<'_>,
    fi: usize,
    iter_tmp: u32,
    new_pos: usize,
) {
    let vm = unsafe { &mut *vm };
    if let Some(cold) = vm.frames[fi].cold.as_deref_mut()
        && let Some((id, crate::vm::iter::FeIter::Arr { pos, .. })) = cold.iters.last_mut()
        && *id == iter_tmp
    {
        *pos = new_pos;
    }
}

/// Commit updated packed-array cursor `new_pos` and copy the last yielded
/// object (`arr[new_pos - 1]`) into `frame.slots[val_cv]` on exit/deopt.
pub(crate) unsafe extern "C" fn jit_foreach_sync_obj(
    vm: *mut Vm<'_>,
    fi: usize,
    iter_tmp: u32,
    new_pos: usize,
    val_cv: u32,
) {
    let vm = unsafe { &mut *vm };
    let mut last_val: Option<Zval> = None;
    if let Some(cold) = vm.frames[fi].cold.as_deref_mut()
        && let Some((id, crate::vm::iter::FeIter::Arr { arr, pos })) = cold.iters.last_mut()
        && *id == iter_tmp
    {
        if new_pos > *pos {
            last_val = arr.query(&Key::Int((new_pos - 1) as i64), Clone::clone);
        }
        *pos = new_pos;
    }
    if let Some(v) = last_val {
        vm.frames[fi].slots[val_cv as usize] = v;
    }
}

/// Materialize an elided `FeIter::Arr` at `pos` in `frame.cold.iters` when a
/// nested JIT foreach loop deopts mid-iteration.
pub(crate) unsafe extern "C" fn jit_materialize_foreach_iter(
    vm: *mut Vm<'_>,
    fi: usize,
    iter_tmp: u32,
    arr_cv: u32,
    pos: usize,
) {
    let vm = unsafe { &mut *vm };
    let arr = match vm.frames[fi].slots.get(arr_cv as usize) {
        Some(Zval::Arr(a)) => a.clone(),
        Some(Zval::Ref(r)) => match &*r.0.val.borrow() {
            Zval::Arr(a) => a.clone(),
            _ => return,
        },
        _ => return,
    };
    let iters = &mut vm.frame_cold_mut(fi).iters;
    iters.retain(|(s, _)| *s != iter_tmp);
    iters.push((iter_tmp, crate::vm::iter::FeIter::Arr { arr, pos }));
}

/// A reset can run arbitrary PHP, including IteratorAggregate::getIterator.
/// Finish that opcode before consuming the first item of a native cursor.
pub(in crate::jit) extern "C" fn jit_reset_iterator(
    vm: &mut Vm<'_>,
    fi: usize,
    ip: usize,
) -> SlowOpResult {
    let (next_ip, status) = vm.exec_single_op_for_jit(fi, ip, |vm, fi, cursor| {
        vm.op_fe_reset(fi, cursor.op);
        true
    });
    if status == 0
        && next_ip == ip + 1
        && can_fuse_opcodes(vm)
        && vm.const_expr_loc.is_none()
        && !vm.main_finished
        && let Some(oa) = vm.frames[fi].oa()
        && let Some(fetch) = oa.ops.get(next_ip)
        && fetch.code == crate::opcode::Opcode::FeFetchR
        && fetch.op1 == oa.ops[ip].result
        && let Some(first) = FirstFetch::new(fetch)
        && first.fetch(vm, fi)
    {
        return SlowOpResult {
            next_ip: next_ip + 1,
            status: 0,
        };
    }
    SlowOpResult { next_ip, status }
}

/// Decoded destinations for an immediately following by-value fetch.
/// Keep the actual cursor in FrameCold across all calls and side exits.
pub(in crate::jit) struct FirstFetch {
    iter: u32,
    dst: u32,
    key: u32,
    temporary: bool,
}

impl FirstFetch {
    pub(in crate::jit) fn new(fetch: &Op) -> Option<Self> {
        let (Operand::Tmp(iter), Operand::Cv(dst) | Operand::Tmp(dst)) = (fetch.op1, fetch.op2)
        else {
            return None;
        };
        let key = match fetch.result {
            Operand::Unused => u32::MAX,
            Operand::Tmp(k) if k != iter && k != dst => k,
            _ => return None,
        };
        (iter != dst).then_some(Self {
            iter,
            dst,
            key,
            temporary: matches!(fetch.op2, Operand::Tmp(_)),
        })
    }

    #[inline(always)]
    fn fetch(&self, vm: &mut Vm<'_>, fi: usize) -> bool {
        let hit =
            fetch_framed::<true, false>(vm, fi, self.iter, self.dst, self.key, self.temporary) == 0;
        #[cfg(test)]
        if hit {
            crate::jit::TEST_FIRST_FETCHES.set(crate::jit::TEST_FIRST_FETCHES.get() + 1);
        }
        hit
    }
}

/// Fast `FeFetchR` on by-value arrays and native SPL array iterators.
/// Returns: `0` = fetched next item (continue at `ip + 1`), `1` = exhausted (jump to `op.jmp`),
/// `2` = miss (run slow path), `3` = fetched, but keep the next leaf's
/// ordinary guard. Check only after assignment and any SPL callback.
pub(crate) extern "C" fn jit_fe_fetch_r<const CHECK_LEAF: bool>(
    vm: &mut Vm<'_>,
    fi: usize,
    iter_tmp: u32,
    dst: u32,
    key_tmp: u32, // `u32::MAX` if key unused
    dst_is_tmp: usize,
) -> usize {
    let result = fetch_framed::<false, false>(vm, fi, iter_tmp, dst, key_tmp, dst_is_tmp != 0);
    if CHECK_LEAF && result == 0 && !leaf_context_available(vm) {
        return 3;
    }
    result
}

/// FE_FETCH_R followed by a key assignment into a distinct CV. The
/// temporary stays Undef throughout. Validate both destinations before
/// advancing and exclude callback-backed cursors from this fused step.
pub(in crate::jit) extern "C" fn jit_fe_fetch_pair<const CHECK_LEAF: bool>(
    vm: &mut Vm<'_>,
    fi: usize,
    iter: u32,
    dst: u32,
    key_tmp: u32,
    key_cv: u32,
) -> usize {
    if !vm.frames[fi].slots[key_tmp as usize].is_undef() {
        return 2;
    }
    let result = fetch_framed::<false, true>(vm, fi, iter, dst, key_cv, false);
    #[cfg(test)]
    if result == 0 {
        crate::jit::TEST_PAIR_FETCHES.set(crate::jit::TEST_PAIR_FETCHES.get() + 1);
    }
    if CHECK_LEAF && result == 0 && !leaf_context_available(vm) {
        return 3;
    }
    result
}

/// Destructuring a fetched row into locals. Each column records the integer
/// key, the intermediate FETCH_LIST_R temporary and the assignment target.
pub(in crate::jit) struct FetchList {
    pub(in crate::jit) fetch: FirstFetch,
    pub(in crate::jit) columns: Box<[(u32, u32, u32)]>,
}

impl FetchList {
    pub(in crate::jit) const LIMIT: usize = 8;
}

/// Commit FETCH exactly once. On a projection miss return 0 to continue at
/// the first list read, with the original row and key still in their slots.
/// Return 3 when the list assignments are complete. FREE still owns the row.
pub(in crate::jit) extern "C" fn jit_fe_fetch_list(
    vm: &mut Vm<'_>,
    fi: usize,
    plan: &FetchList,
) -> usize {
    let f = &plan.fetch;
    let result = fetch_framed::<false, false>(vm, fi, f.iter, f.dst, f.key, true);
    if result != 0 || !can_fuse_opcodes(vm) {
        return result;
    }
    let slots = &mut vm.frames[fi].slots;
    let Zval::Arr(row) = &slots[f.dst as usize] else {
        return 0;
    };
    let Some((ptr, len)) = row.jit_packed_slice_ptr() else {
        return fetch_list_columns(slots, plan);
    };
    // SAFETY: the fetched row owns these packed slots until FREE. The
    // projection cannot reenter PHP, and the destination guards exclude
    // the row itself as well as any assignment through a reference.
    let packed = unsafe { std::slice::from_raw_parts(ptr, len) };
    for &(index, tmp, dst) in &plan.columns {
        if !list_destination_ready(slots, tmp, dst)
            || !packed
                .get(index as usize)
                .is_some_and(|v| !v.is_undef() && crate::vm::execute::slot_is_safe_overwrite(v))
        {
            return 0;
        }
    }
    // No speculative owners or staging buffer. Each copy goes straight
    // to its destination after the last possible projection miss.
    for &(index, _, dst) in &plan.columns {
        let value = crate::kernel::vec::clone_slot(&packed[index as usize]);
        overwrite_scalar_slot(&mut slots[dst as usize], value);
    }
    3
}

#[inline(always)]
fn list_destination_ready(slots: &[Zval], tmp: u32, dst: u32) -> bool {
    slots[tmp as usize].is_undef()
        && crate::vm::execute::slot_is_safe_overwrite(&slots[dst as usize])
}

// A later miss must leave earlier destinations untouched. Only stage
// values whose speculative release cannot enqueue a root or run PHP.
#[inline]
fn read_list_column(
    slots: &[Zval],
    row: &ZArray,
    (index, tmp, dst): (u32, u32, u32),
) -> Option<Zval> {
    use crate::vm::execute::slot_is_safe_overwrite;
    if !list_destination_ready(slots, tmp, dst) {
        return None;
    }
    row.query_int(i64::from(index), |v| {
        (!v.is_undef() && slot_is_safe_overwrite(v)).then(|| crate::kernel::vec::clone_slot(v))
    })?
}

#[inline(never)]
fn fetch_list_columns(slots: &mut [Zval], plan: &FetchList) -> usize {
    let Zval::Arr(row) = &slots[plan.fetch.dst as usize] else {
        return 0;
    };
    let mut values = [const { Zval::Undef }; FetchList::LIMIT];
    for (column, value) in plan.columns.iter().zip(&mut values) {
        let Some(copy) = read_list_column(slots, row, *column) else {
            return 0;
        };
        *value = copy;
    }
    for (&(_, _, dst), value) in plan.columns.iter().zip(values) {
        overwrite_scalar_slot(&mut slots[dst as usize], value);
    }
    3
}

#[inline(always)]
fn fetch_destinations(
    slots: &mut [Zval],
    dst: u32,
    key_slot: u32,
    keyed: bool,
) -> Option<(&mut Zval, Option<&mut Zval>)> {
    let (value_dst, key_dst) = if keyed {
        let Ok([value, key]) = slots.get_disjoint_mut([dst as usize, key_slot as usize]) else {
            return None;
        };
        if !crate::vm::execute::slot_is_safe_overwrite(key) {
            return None;
        }
        (value, Some(key))
    } else {
        (&mut slots[dst as usize], None)
    };
    if !crate::vm::execute::can_release_slot(value_dst) {
        return None;
    }
    Some((value_dst, key_dst))
}

/// A CV strips a second reference layer on the initial fetch. The
/// intermediate handle is only a read pin, never a new possible GC root.
#[inline(always)]
fn commit_array_fetch<const INITIAL: bool>(
    value_dst: &mut Zval,
    key_dst: Option<&mut Zval>,
    key: Zval,
    value: Zval,
    dst_is_tmp: bool,
) {
    if INITIAL
        && !dst_is_tmp
        && let Zval::Ref(inner) = value
    {
        let value = inner.get();
        inner.drop_borrow();
        commit_fetch(value_dst, key_dst, key, value, true);
    } else {
        // On an initial CV fetch the failed pattern already ruled out
        // a second reference. There is nothing left to dereference.
        commit_fetch(value_dst, key_dst, key, value, INITIAL || dst_is_tmp);
    }
}

/// A fused first step must not run PHP or commit an exhausted SPL cursor.
/// The ordinary FETCH entry remains available on every miss.
#[inline(always)]
fn fetch_framed<const INITIAL: bool, const BIND_KEY: bool>(
    vm: &mut Vm<'_>,
    fi: usize,
    iter_tmp: u32,
    dst: u32,
    key_slot: u32,
    dst_is_tmp: bool,
) -> usize {
    let frame = &mut vm.frames[fi];
    // Keep the validated destinations through a callback-free step. The
    // reentrant SPL path resolves them again after running user code.
    let keyed = BIND_KEY || key_slot != u32::MAX;
    let Some((value_dst, key_dst)) = fetch_destinations(&mut frame.slots, dst, key_slot, keyed)
    else {
        return 2;
    };
    let Some(cold) = frame.cold.as_deref_mut() else {
        return 2;
    };
    let Some((id, iter)) = cold.iters.last_mut() else {
        return 2;
    };
    if *id != iter_tmp {
        return 2;
    }
    match iter {
        crate::vm::iter::FeIter::Arr { arr, pos } => {
            let Some((next, key, value)) = arr.next_valid_entry(*pos, keyed) else {
                return 1;
            };
            *pos = next;
            commit_array_fetch::<INITIAL>(value_dst, key_dst, key, value, dst_is_tmp);
        }
        crate::vm::iter::FeIter::SplArr {
            obj,
            by_ref: false,
            first,
            ..
        } => {
            if INITIAL {
                return fetch_initial_spl(obj, first, value_dst, key_dst, dst_is_tmp);
            }
            // Consume both option layers together. A successful step moves
            // both owners into the frame without leaving an empty pair to drop.
            match crate::builtins::spl_array::try_fetch_array(obj, first, keyed) {
                Some(Some((key, value))) => {
                    commit_fetch(value_dst, key_dst, key, value, dst_is_tmp);
                }
                Some(None) => return 1,
                None => {
                    // Reentrant iteration resolves the destinations again
                    // after callbacks and cannot fuse a key assignment.
                    if BIND_KEY || dst_is_tmp {
                        return 2;
                    }
                    let obj = obj.clone();
                    let advance = !std::mem::replace(first, false);
                    return fetch_spl_slow(vm, fi, obj, advance, dst, key_slot);
                }
            }
        }
        _ => return 2,
    }
    0
}

/// The fused first fetch cannot enter PHP. On exhaustion leave the SPL
/// cursor at its first step for the ordinary FETCH to observe.
#[inline(never)]
fn fetch_initial_spl(
    obj: &ZObj,
    first: &mut bool,
    value_dst: &mut Zval,
    key_dst: Option<&mut Zval>,
    dst_is_tmp: bool,
) -> usize {
    if !*first {
        return 2;
    }
    // Rewind has positioned the cursor. Give the inlined bucket reader
    // a known first step and publish it only when we commit a value.
    let mut initial = true;
    crate::builtins::spl_array::fetch_array_with(obj, &mut initial, key_dst.is_some(), |entry| {
        let Some((key, value)) = entry else {
            return 1;
        };
        *first = false;
        commit_fetch(value_dst, key_dst, key, value, dst_is_tmp);
        0
    })
    .unwrap_or(2)
}

/// Consume each cursor's success payload in its own arm. Moving the two
/// owners directly into the frame avoids dropping a nested SPL result with
/// the displaced key and an empty value still inside it.
#[inline(always)]
fn commit_fetch(
    value_dst: &mut Zval,
    key_dst: Option<&mut Zval>,
    key: Zval,
    value: Zval,
    dst_is_tmp: bool,
) {
    match (value_dst, value) {
        // Object collections repeatedly replace just the handle. No
        // dereference or second dispatch on the displaced tag is needed.
        (Zval::Obj(dst), Zval::Obj(next)) => std::mem::replace(dst, next).drop_borrow(),
        (dst, next) => {
            let next = if dst_is_tmp { next } else { next.unref() };
            release_guarded_slot(std::mem::replace(dst, next));
        }
    }
    if let Some(dst) = key_dst {
        overwrite_scalar_slot(dst, key);
    }
}

#[cold]
fn fetch_spl_slow(
    vm: &mut Vm<'_>,
    fi: usize,
    obj: ZObj,
    advance: bool,
    dst: u32,
    key_slot: u32,
) -> usize {
    if advance {
        crate::builtins::spl_array::it_next(vm, &obj);
    }
    let entry = crate::builtins::spl_array::it_current_vm(vm, &obj);
    if vm.exception.is_some()
        || vm.exiting
        || vm.bailout
        || vm.abandoning
        || vm.delayed_oom.is_some()
    {
        return 2;
    }
    let Some((key, value)) = entry else {
        return 1;
    };
    let frame = &mut vm.frames[fi];
    frame.slots[dst as usize] = value.unref();
    if key_slot != u32::MAX {
        frame.slots[key_slot as usize] = key.to_zval();
    }
    0
}

/// A temporary transfers its snapshot. A CV stays live and needs a
/// second owner. Only the empty path can require replay before transfer.
#[inline(always)]
fn reset_array<T>(
    slot: &mut Zval,
    temporary: bool,
    inspect: impl FnOnce(&ZArray) -> T,
) -> Result<(ArrayHandle, T), usize> {
    let Zval::Arr(arr) = slot else {
        return Err(2);
    };
    if arr.is_empty() {
        if temporary {
            if ArrayHandle::strong_count(arr) == 1 {
                return Err(2);
            }
            *slot = Zval::Undef;
        }
        return Err(1);
    }
    // Inspect the same body before any refcount or source-slot writes.
    // The snapshot keeps an inline view valid across the transfer.
    let view = inspect(arr);
    let owned = if temporary {
        let Zval::Arr(owned) = std::mem::take(slot) else {
            unreachable!()
        };
        owned
    } else {
        arr.clone()
    };
    Ok((owned, view))
}

/// Reset a framed array iterator. Return 0 to fetch normally, 1 on
/// exhaustion, 2 to replay RESET, 3 after also committing FETCH, or 4
/// when an empty array has no matching iterator or temporary to free.
pub(in crate::jit) unsafe extern "C" fn jit_fe_reset_r_framed<const MATCHING_FREE: bool>(
    vm: *mut Vm<'_>,
    fi: usize,
    src_slot: *mut Zval,
    is_tmp: usize,
    iter_tmp: u32,
    first: Option<&FirstFetch>,
) -> usize {
    let owned = match reset_array(unsafe { &mut *src_slot }, is_tmp != 0, |_| ()) {
        Ok((array, ())) => array,
        Err(1) if MATCHING_FREE && can_skip_empty_free(unsafe { &*vm }, fi, iter_tmp) => return 4,
        Err(status) => return status,
    };
    let vm = unsafe { &mut *vm };
    let first = first.filter(|_| can_fuse_opcodes(vm));
    let state: &mut crate::vm::VmState = vm;
    let frame = &mut state.frames[fi];
    let cold = state.frame_pool.cold_mut(&mut frame.cold);
    let mut status = 0;
    // push_with reserves capacity before the initializer. Growth and the
    // old iterator slot can request a safepoint, so poll again after both.
    cold.iters.push_with(|| {
        write_iterator_slot(&mut frame.slots[iter_tmp as usize], Zval::Long(0));
        let mut pos = 0;
        if let Some(first) = first
            && state.safepoint.get() == 0
        {
            // The emitter pairs FETCH only with this RESET's result.
            debug_assert_eq!(first.iter, iter_tmp);
            let keyed = first.key != u32::MAX;
            if let Some((dst, key_dst)) =
                fetch_destinations(&mut frame.slots, first.dst, first.key, keyed)
                && let Some((next, key, value)) = owned.next_valid_entry(0, keyed)
            {
                commit_array_fetch::<true>(dst, key_dst, key, value, first.temporary);
                pos = next;
                status = 3;
                #[cfg(test)]
                crate::jit::TEST_FIRST_FETCHES.set(crate::jit::TEST_FIRST_FETCHES.get() + 1);
            }
        }
        (iter_tmp, crate::vm::iter::FeIter::Arr { arr: owned, pos })
    });
    status
}

// A nested empty loop may still have a live cursor at this temporary.
#[inline(never)]
fn can_skip_empty_free(vm: &Vm<'_>, fi: usize, iter_tmp: u32) -> bool {
    let frame = &vm.frames[fi];
    frame.slots[iter_tmp as usize].is_undef()
        && !frame.iters().iter().any(|(id, _)| *id == iter_tmp)
}

/// Array cursors normally alternate between an integer and Undef. Keep
/// release of a split snapshot or any other old owner off that path.
#[inline(always)]
fn write_iterator_slot(slot: &mut Zval, value: Zval) {
    if matches!(slot, Zval::Undef | Zval::Long(_)) {
        std::mem::forget(std::mem::replace(slot, value));
    } else {
        replace_iterator_owner(slot, value);
    }
}

#[inline(never)]
fn replace_iterator_owner(slot: &mut Zval, value: Zval) {
    *slot = value;
}

/// Release the top array iterator or a shared, already rooted object.
/// Final object releases can run PHP and need the ordinary opcode boundary.
pub(crate) unsafe extern "C" fn jit_fe_free_framed(
    vm: *mut Vm<'_>,
    fi: usize,
    iter_tmp: u32,
) -> usize {
    use crate::vm::iter::FeIter;

    let vm = unsafe { &mut *vm };
    let frame = &mut vm.frames[fi];
    let iters = frame.iters();
    match iters.last() {
        Some((id, it)) if *id == iter_tmp => match it {
            FeIter::Arr { .. } => {}
            FeIter::SplArr {
                obj, by_ref: false, ..
            }
            | FeIter::Gen { obj, .. }
                if obj.gc_idx.get() != 0
                    && obj.refcount() > 1
                    && frame.slots[iter_tmp as usize].is_undef() => {}
            _ => return 0,
        },
        // Empty arrays jump to FE_FREE without installing an iterator.
        _ => {
            return usize::from(
                frame.slots[iter_tmp as usize].is_undef()
                    && !iters.iter().any(|(id, _)| *id == iter_tmp),
            );
        }
    }
    write_iterator_slot(&mut frame.slots[iter_tmp as usize], Zval::Undef);
    // Retire the cursor in place, including FeIter's array root notification.
    frame.cold.as_deref_mut().unwrap().iters.drop_last();
    if vm.safepoint.get() & crate::safepoint::DTORS != 0 {
        vm.run_dtors_safe();
    }
    1
}

/// On-stack native `foreach` iterator state (32 bytes per active loop in JIT frame).
/// A nonzero `arr_ptr` owns a raw `ArrayHandle`. With no array, position zero
/// means inactive and position one denotes an exhausted single-string snapshot.
/// In that case the iterator TMP owns the string until FE_FREE or materialization.
/// When the iterated array is packed & inline, `packed_ptr`/`packed_len` expose its
/// immutable `ArraySlot<Zval>` buffer for zero-C-call inline native `FeFetchR`!
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub(crate) struct JitFeIter {
    pub(crate) arr_ptr: usize,
    pub(crate) pos: usize,
    pub(crate) packed_ptr: usize,
    pub(crate) packed_len: usize,
}

/// Start a by-value `foreach` on `*arr_slot` directly into an on-stack `JitFeIter`
/// without `FrameCold`.
/// Returns: `0` = started (fall through to `ip + 1`), `1` = empty array (jump to `op.jmp`),
/// `2` = miss (run slow path).
pub(crate) unsafe extern "C" fn jit_fe_reset_r_inline(
    arr_slot: *mut Zval,
    is_tmp: usize,
    fe: *mut JitFeIter,
) -> usize {
    let (owned, view) = match reset_array(
        unsafe { &mut *arr_slot },
        is_tmp != 0,
        ZArray::jit_fe_read_slice_ptr,
    ) {
        Ok(snapshot) => snapshot,
        Err(status) => return status,
    };
    let (packed_ptr, packed_len) = match view {
        Some((p, len, is_hash)) => (p as usize, len | (usize::from(is_hash) << 63)),
        None => (0, 0),
    };
    let raw = unsafe { std::mem::transmute::<ArrayHandle, usize>(owned) };
    // Write each field through the raw pointer so inactive cursor storage
    // needs neither a &mut borrow nor an intermediate struct copy.
    unsafe {
        (&raw mut (*fe).arr_ptr).write(raw);
        (&raw mut (*fe).pos).write(0);
        (&raw mut (*fe).packed_ptr).write(packed_ptr);
        (&raw mut (*fe).packed_len).write(packed_len);
    }
    0
}

/// Advance an on-stack `JitFeIter`, writing value into `*dst_val` and optional key into `*dst_key`.
/// Returns: `0` = fetched item (continue at `ip + 1`), `1` = exhausted (jump to `op.jmp`),
/// `2` = miss (run slow path).
pub(crate) unsafe extern "C" fn jit_fe_fetch_r_inline(
    fe: *mut JitFeIter,
    dst_val: *mut Zval,
    dst_key: *mut Zval,
    dst_is_tmp: usize,
) -> usize {
    let fe = unsafe { &mut *fe };
    if fe.arr_ptr == 0 {
        return if fe.pos == 1 { 1 } else { 2 };
    }
    if std::ptr::eq(dst_val, dst_key) {
        return 2;
    }
    // SAFETY: the value and optional key are distinct live frame slots.
    let (dst, key_dst) = unsafe { (&mut *dst_val, dst_key.as_mut()) };
    if !crate::vm::execute::can_release_slot(dst)
        || key_dst
            .as_deref()
            .is_some_and(|key| !crate::vm::execute::slot_is_safe_overwrite(key))
    {
        return 2;
    }
    let borrowed = std::mem::ManuallyDrop::new(unsafe {
        std::mem::transmute::<usize, ArrayHandle>(fe.arr_ptr)
    });
    let Some((next, key, value)) = borrowed.next_valid_entry(fe.pos, key_dst.is_some()) else {
        return 1;
    };
    fe.pos = next;
    commit_fetch(dst, key_dst, key, value, dst_is_tmp != 0);
    0
}

/// Explicit FE_FREE also releases the iterator TMP. On early native exits
/// the common slot cleanup already owns this job.
pub(crate) unsafe extern "C" fn jit_fe_finish_inline(fe: *mut JitFeIter, slot: *mut Zval) {
    unsafe { jit_fe_free_inline(fe) };
    let slot = unsafe { &mut *slot };
    // Split snapshots reach this bridge with a string in the iterator TMP.
    // Release just that owner without dispatching through general Zval drop.
    if crate::vm::execute::slot_is_safe_overwrite(slot) {
        overwrite_scalar_slot(slot, Zval::Undef);
    } else {
        replace_iterator_owner(slot, Zval::Undef);
    }
}

/// Release an on-stack `JitFeIter` (no-op if already inactive).
pub(crate) unsafe extern "C" fn jit_fe_free_inline(fe: *mut JitFeIter) {
    let fe = unsafe { &mut *fe };
    let ptr = fe.arr_ptr;
    fe.pos = 0;
    if ptr != 0 {
        fe.arr_ptr = 0;
        fe.packed_ptr = 0;
        fe.packed_len = 0;
        let handle = unsafe { std::mem::transmute::<usize, ArrayHandle>(ptr) };
        drop(handle);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::opcode::Opcode;
    use crate::vm::{Frame, iter::FeIter};
    use crate::zval::{ZRef, ZStr};

    #[test]
    fn framed_reset_moves_only_temporaries_and_respects_empty_free() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        let mut frame = Frame::new(vm.find_function(b"strlen").unwrap(), None);
        frame.slots.resize_undef(2);
        vm.frames.push(frame);
        let first = FirstFetch::new(&Op::new(
            Opcode::FeFetchR,
            Operand::Tmp(0),
            Operand::Cv(1),
            Operand::Unused,
            1,
        ))
        .unwrap();
        let mut empty = Zval::new_arr();
        assert_eq!(
            unsafe { jit_fe_reset_r_framed::<true>(&mut vm, 0, &mut empty, 0, 0, Some(&first)) },
            4
        );
        for temporary in [0, 1] {
            let mut src = Zval::arr(ZArray::from_list(vec![Zval::Long(23)]));
            assert_eq!(
                unsafe {
                    jit_fe_reset_r_framed::<true>(&mut vm, 0, &mut src, temporary, 0, Some(&first))
                },
                3
            );
            assert_eq!(src.is_undef(), temporary != 0);
            assert!(matches!(vm.frames[0].slots[1], Zval::Long(23)));
            assert!(matches!(
                vm.frames[0].iters(),
                [(0, FeIter::Arr { pos: 1, .. })]
            ));
            assert_eq!(
                unsafe {
                    jit_fe_reset_r_framed::<true>(&mut vm, 0, &mut empty, 0, 0, Some(&first))
                },
                1
            );
            assert_eq!(unsafe { jit_fe_free_framed(&mut vm, 0, 0) }, 1);
            assert!(vm.frames[0].slots[0].is_undef());
            assert!(vm.frames[0].iters().is_empty());
        }
    }

    #[test]
    fn reset_fetch_skips_holes_and_preserves_reference_depth() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        let mut frame = Frame::new(vm.dummy_func(), None);
        frame.slots.resize_undef(3);
        vm.frames.push(frame);
        let inner = ZRef::new(Zval::Long(9));
        let outer = ZRef::new(Zval::Ref(inner.clone()));
        let mut rows = ZArray::from_list(vec![Zval::Null, Zval::Ref(outer), Zval::Long(42)]);
        rows.remove(&Key::Int(0));
        let mut src = Zval::arr(rows);
        for temporary in [false, true] {
            let first = FirstFetch {
                iter: 0,
                dst: 1,
                key: 2,
                temporary,
            };
            // SAFETY: src stays live and the three frame slots are distinct.
            let status =
                unsafe { jit_fe_reset_r_framed::<true>(&mut vm, 0, &mut src, 0, 0, Some(&first)) };
            assert_eq!(status, 3);
            assert!(matches!(
                vm.frames[0].iters(),
                [(0, FeIter::Arr { pos: 2, .. })]
            ));
            assert!(matches!(vm.frames[0].slots[2], Zval::Long(1)));
            if temporary {
                assert!(matches!(&vm.frames[0].slots[1], Zval::Ref(r) if ZRef::ptr_eq(r, &inner)));
                vm.frames[0].slots[1] = Zval::Undef;
            } else {
                assert!(matches!(vm.frames[0].slots[1], Zval::Long(9)));
                assert_eq!(inner.0.gc_idx.get(), 0);
            }
            assert_eq!(jit_fe_fetch_r::<false>(&mut vm, 0, 0, 1, 2, 0), 0);
            assert!(matches!(vm.frames[0].slots[1], Zval::Long(42)));
            assert!(matches!(vm.frames[0].slots[2], Zval::Long(2)));
            assert_eq!(jit_fe_fetch_r::<false>(&mut vm, 0, 0, 1, 2, 0), 1);
            // SAFETY: the matching cursor and frame are still live.
            assert_eq!(unsafe { jit_fe_free_framed(&mut vm, 0, 0) }, 1);
        }
    }

    #[test]
    fn reset_leaves_cursor_at_zero_when_key_or_value_cannot_be_replaced() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        let mut frame = Frame::new(vm.dummy_func(), None);
        frame.slots.resize_undef(3);
        vm.frames.push(frame);
        let first = FirstFetch {
            iter: 0,
            dst: 1,
            key: 2,
            temporary: false,
        };
        for blocked in [1, 2] {
            let mut src = Zval::arr(ZArray::from_list(vec![Zval::Long(7)]));
            vm.frames[0].slots[blocked] = Zval::Ref(ZRef::new(Zval::Null));
            // SAFETY: the temporary and all frame slots are distinct and live.
            let status =
                unsafe { jit_fe_reset_r_framed::<true>(&mut vm, 0, &mut src, 1, 0, Some(&first)) };
            assert_eq!(status, 0);
            assert!(src.is_undef());
            assert!(matches!(
                vm.frames[0].iters(),
                [(0, FeIter::Arr { pos: 0, .. })]
            ));
            assert!(matches!(vm.frames[0].slots[blocked], Zval::Ref(_)));
            assert!(vm.frames[0].slots[3 - blocked].is_undef());
            vm.frames[0].slots[blocked] = Zval::Undef;
            // SAFETY: the matching cursor and frame are still live.
            assert_eq!(unsafe { jit_fe_free_framed(&mut vm, 0, 0) }, 1);
        }
    }

    #[test]
    fn reset_defers_the_first_fetch_on_a_local_event() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        let mut frame = Frame::new(vm.dummy_func(), None);
        frame.slots.resize_undef(2);
        vm.frames.push(frame);
        let first = FirstFetch {
            iter: 0,
            dst: 1,
            key: u32::MAX,
            temporary: false,
        };
        let mut src = Zval::arr(ZArray::from_list(vec![Zval::Long(17)]));
        vm.exiting = true;
        // SAFETY: a live array and distinct, initialized frame slots.
        let status =
            unsafe { jit_fe_reset_r_framed::<false>(&mut vm, 0, &mut src, 0, 0, Some(&first)) };
        assert_eq!(status, 0);
        assert!(vm.frames[0].slots[1].is_undef());
        assert!(matches!(
            vm.frames[0].iters(),
            [(0, FeIter::Arr { pos: 0, .. })]
        ));
        vm.exiting = false;
        assert!(first.fetch(&mut vm, 0));
        assert!(matches!(vm.frames[0].slots[1], Zval::Long(17)));
    }

    #[test]
    fn first_fetch_distinguishes_cv_and_temporary_reference_depth() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        let mut frame = Frame::new(vm.dummy_func(), None);
        frame.slots.resize_undef(3);
        let inner = ZRef::new(Zval::Long(9));
        let outer = ZRef::new(Zval::Ref(inner.clone()));
        let rows = ZArray::from_list(vec![Zval::Ref(outer.clone()), Zval::Ref(outer)]);
        frame.cold_mut().iters.push((
            0,
            FeIter::Arr {
                arr: ArrayHandle::new(rows),
                pos: 0,
            },
        ));
        vm.frames.push(frame);
        let mut first = FirstFetch {
            iter: 0,
            dst: 1,
            key: 2,
            temporary: false,
        };
        assert!(first.fetch(&mut vm, 0));
        assert!(matches!(vm.frames[0].slots[1], Zval::Long(9)));
        assert!(matches!(vm.frames[0].slots[2], Zval::Long(0)));
        assert_eq!(inner.0.gc_idx.get(), 0);
        first.temporary = true;
        assert!(first.fetch(&mut vm, 0));
        assert!(matches!(vm.frames[0].slots[1], Zval::Ref(_)));
        assert!(matches!(vm.frames[0].slots[2], Zval::Long(1)));
    }

    #[test]
    fn list_fetch_commits_the_row_before_projecting_all_columns() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        let mut frame = Frame::new(vm.find_function(b"strlen").unwrap(), None);
        frame.slots.resize_undef(6);
        let text = ZStr::from_slice(b"column");
        let row = |second| Zval::arr(ZArray::from_list(vec![Zval::Str(text.clone()), second]));
        let mut hash = ZArray::new();
        hash.set(Key::Int(1), Zval::Long(9));
        hash.set(Key::Int(0), Zval::Long(8));
        let rows = ZArray::from_list(vec![
            row(Zval::Ref(ZRef::new(Zval::Long(3)))),
            row(Zval::Long(4)),
            Zval::arr(hash),
        ]);
        frame.cold_mut().iters.push((
            0,
            FeIter::Arr {
                arr: ArrayHandle::new(rows),
                pos: 0,
            },
        ));
        frame.slots[4] = Zval::Long(1);
        frame.slots[5] = Zval::Long(2);
        vm.frames.push(frame);
        let plan = FetchList {
            fetch: FirstFetch {
                iter: 0,
                dst: 1,
                key: u32::MAX,
                temporary: true,
            },
            columns: Box::new([(0, 2, 4), (1, 3, 5)]),
        };
        assert_eq!(jit_fe_fetch_list(&mut vm, 0, &plan), 0);
        assert!(matches!(vm.frames[0].slots[1], Zval::Arr(_)));
        assert!(matches!(vm.frames[0].slots[4], Zval::Long(1)));
        assert!(matches!(vm.frames[0].slots[5], Zval::Long(2)));
        assert_eq!(text.rc_count(), 3);
        assert_eq!(jit_fe_fetch_list(&mut vm, 0, &plan), 3);
        assert!(matches!(&vm.frames[0].slots[4], Zval::Str(s) if ZStr::ptr_eq(s, &text)));
        assert!(matches!(vm.frames[0].slots[5], Zval::Long(4)));
        assert_eq!(text.rc_count(), 4);
        assert_eq!(jit_fe_fetch_list(&mut vm, 0, &plan), 3);
        assert!(matches!(vm.frames[0].slots[4], Zval::Long(8)));
        assert!(matches!(vm.frames[0].slots[5], Zval::Long(9)));
        assert_eq!(text.rc_count(), 3);
        assert_eq!(jit_fe_fetch_list(&mut vm, 0, &plan), 1);
    }

    #[test]
    fn first_fetch_guards_before_advancing_and_frees_in_place() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        let mut frame = Frame::new(vm.find_function(b"strlen").unwrap(), None);
        frame.slots.resize_undef(3);
        let mut array = ZArray::new();
        array.set(
            Key::Str(ZStr::from("key")),
            Zval::Ref(ZRef::new(Zval::Long(42))),
        );
        let arr = ArrayHandle::new(array);
        frame.cold_mut().iters.push((
            0,
            FeIter::Arr {
                arr: arr.clone(),
                pos: 0,
            },
        ));
        frame.slots[0] = Zval::Long(0);
        frame.slots[1] = Zval::Str(ZStr::from("previous"));
        frame.slots[2] = Zval::Ref(ZRef::new(Zval::Long(5)));
        vm.frames.push(frame);
        let op = Op::new(
            Opcode::FeFetchR,
            Operand::Tmp(0),
            Operand::Cv(1),
            Operand::Tmp(2),
            1,
        );
        let first = FirstFetch::new(&op).unwrap();
        assert!(!first.fetch(&mut vm, 0));
        assert!(matches!(&vm.frames[0].slots[1], Zval::Str(s) if s.as_bytes() == b"previous"));
        vm.frames[0].slots[2] = Zval::Undef;
        assert!(first.fetch(&mut vm, 0));
        assert!(matches!(vm.frames[0].slots[1], Zval::Long(42)));
        assert!(matches!(&vm.frames[0].slots[2], Zval::Str(s) if s.as_bytes() == b"key"));
        assert!(!first.fetch(&mut vm, 0));
        assert_eq!(unsafe { jit_fe_free_framed(&mut vm, 0, 0) }, 1);
        assert!(vm.frames[0].iters().is_empty());
        assert!(vm.frames[0].slots[0].is_undef());
        assert_eq!(ArrayHandle::strong_count(&arr), 1);
    }

    #[test]
    fn first_fetch_skips_holes_and_rejects_overlapping_destinations() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        let mut frame = Frame::new(vm.find_function(b"strlen").unwrap(), None);
        frame.slots.resize_undef(2);
        let mut array = ZArray::from_list(vec![Zval::Null, Zval::Long(7)]);
        array.remove(&Key::Int(0));
        frame.cold_mut().iters.push((
            0,
            FeIter::Arr {
                arr: ArrayHandle::new(array),
                pos: 0,
            },
        ));
        vm.frames.push(frame);
        let mut op = Op::new(
            Opcode::FeFetchR,
            Operand::Tmp(0),
            Operand::Tmp(1),
            Operand::Unused,
            1,
        );
        assert!(FirstFetch::new(&op).unwrap().fetch(&mut vm, 0));
        assert!(matches!(vm.frames[0].slots[1], Zval::Long(7)));
        assert!(matches!(
            vm.frames[0].iters(),
            [(0, FeIter::Arr { pos: 2, .. })]
        ));
        for key in [Operand::Tmp(0), Operand::Tmp(1), Operand::Cv(1)] {
            op.result = key;
            assert!(FirstFetch::new(&op).is_none());
        }
        op.result = Operand::Unused;
        op.op2 = Operand::Tmp(0);
        assert!(FirstFetch::new(&op).is_none());
    }

    #[test]
    fn inline_fetch_preserves_cursor_on_miss_and_commits_guarded_owners() {
        let _request = crate::RequestGuard::begin();
        let text = ZStr::from_slice(b"old");
        let inner = ZRef::new(Zval::Long(42));
        let outer = ZRef::new(Zval::Ref(inner.clone()));
        let mut source = Zval::arr(ZArray::from_list(vec![
            Zval::Ref(outer.clone()),
            Zval::Ref(outer),
        ]));
        let mut cursor = std::mem::MaybeUninit::<JitFeIter>::uninit();
        let mut dst = Zval::Str(text.clone());
        let mut key = Zval::new_arr();
        // SAFETY: successful reset initializes all cursor fields. The
        // aliased destination must fail before either slot is borrowed.
        unsafe {
            assert_eq!(
                jit_fe_reset_r_inline(&mut source, 1, cursor.as_mut_ptr()),
                0
            );
            let mut cursor = cursor.assume_init();
            assert!(source.is_undef());
            assert_eq!(cursor.packed_len, 2);
            let ptr = &raw mut dst;
            assert_eq!(jit_fe_fetch_r_inline(&mut cursor, ptr, ptr, 0), 2);
            assert_eq!(jit_fe_fetch_r_inline(&mut cursor, &mut dst, &mut key, 0), 2);
            assert_eq!(cursor.pos, 0);
            key = Zval::Str(text.clone());
            assert_eq!(jit_fe_fetch_r_inline(&mut cursor, &mut dst, &mut key, 0), 0);
            assert!(matches!(dst, Zval::Long(42)));
            assert!(matches!(key, Zval::Long(0)));
            assert_eq!(text.rc_count(), 1);
            assert_eq!(
                jit_fe_fetch_r_inline(&mut cursor, &mut dst, std::ptr::null_mut(), 1),
                0
            );
            assert!(matches!(&dst, Zval::Ref(r) if ZRef::ptr_eq(r, &inner)));
            assert_eq!(cursor.pos, 2);
            jit_fe_finish_inline(&mut cursor, &mut key);
            assert!(key.is_undef());
            assert_eq!(
                (
                    cursor.arr_ptr,
                    cursor.pos,
                    cursor.packed_ptr,
                    cursor.packed_len
                ),
                (0, 0, 0, 0)
            );
        }
    }

    #[test]
    fn inline_reset_keeps_snapshot_owners_and_replays_unique_empty_temporaries() {
        let _request = crate::RequestGuard::begin();
        let mut cursor = JitFeIter {
            arr_ptr: 0,
            pos: 0,
            packed_ptr: 0,
            packed_len: 0,
        };
        // SAFETY: each successful reset owns the cursor until the matching
        // free. Source, cursor and fetch destinations are distinct.
        unsafe {
            let mut empty = Zval::arr(ZArray::filled_packed(3, 0, Zval::Null));
            assert_eq!(jit_fe_reset_r_inline(&mut empty, 1, &mut cursor), 2);
            let alias = empty.clone();
            assert_eq!(jit_fe_reset_r_inline(&mut empty, 1, &mut cursor), 1);
            assert!(empty.is_undef());
            assert!(matches!(alias, Zval::Arr(a) if ArrayHandle::strong_count(&a) == 1));
            assert_eq!(jit_fe_reset_r_inline(&mut empty, 0, &mut cursor), 2);
            assert_eq!(cursor.arr_ptr, 0);
            for temporary in [0, 1] {
                let mut table = ZArray::new();
                table.set(Key::from("key"), Zval::Long(7));
                let snapshot = ArrayHandle::new(table);
                let mut source = Zval::Arr(snapshot.clone());
                assert_eq!(
                    jit_fe_reset_r_inline(&mut source, temporary, &mut cursor),
                    0
                );
                assert_eq!(source.is_undef(), temporary != 0);
                assert_eq!(ArrayHandle::strong_count(&snapshot), 3 - temporary);
                let mut dst = Zval::Undef;
                let mut key = Zval::Undef;
                assert_eq!(jit_fe_fetch_r_inline(&mut cursor, &mut dst, &mut key, 0), 0);
                assert!(matches!(dst, Zval::Long(7)));
                assert!(matches!(&key, Zval::Str(s) if s.as_bytes() == b"key"));
                jit_fe_free_inline(&mut cursor);
                assert_eq!(ArrayHandle::strong_count(&snapshot), 2 - temporary);
            }
        }
    }

    #[test]
    fn initial_spl_fetch_commits_only_a_live_first_entry() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        let frame = Frame::new(vm.dummy_func(), None);
        vm.frames.push(frame);
        let ce = vm.find_class(b"ArrayIterator").unwrap();
        let ctor = ce.magic.ctor.clone().unwrap();
        for empty in [true, false] {
            let obj = vm.instantiate_raw(&ce);
            let mut table = ZArray::new();
            if !empty {
                table.set(Key::Int(3), Zval::Long(8));
                table.set(Key::Int(4), Zval::Long(9));
            }
            vm.call_method_func(obj.clone(), ctor.clone(), vec![Zval::arr(table)]);
            crate::builtins::spl_array::it_rewind(&obj);
            obj.note_possible_root();
            let mut first = true;
            let mut value = Zval::Long(-1);
            let mut key = Zval::Undef;
            let status = fetch_initial_spl(&obj, &mut first, &mut value, Some(&mut key), false);
            assert_eq!(status, usize::from(empty));
            assert_eq!(first, empty);
            if empty {
                assert!(matches!(value, Zval::Long(-1)));
                assert!(key.is_undef());
            } else {
                assert!(matches!(value, Zval::Long(8)));
                assert!(matches!(key, Zval::Long(3)));
                assert_eq!(
                    fetch_initial_spl(&obj, &mut first, &mut value, None, false),
                    2
                );
                assert!(matches!(
                    crate::builtins::spl_array::try_fetch_array(&obj, &mut first, true),
                    Some(Some((Zval::Long(4), Zval::Long(9))))
                ));
            }
        }
    }

    #[test]
    fn inline_finish_releases_string_snapshot_only_once() {
        let text = ZStr::from_slice(b"snapshot");
        let mut slot = Zval::Str(text.clone());
        let mut cursor = JitFeIter {
            arr_ptr: 0,
            pos: 1,
            packed_ptr: 0,
            packed_len: 0,
        };
        for _ in 0..2 {
            unsafe { jit_fe_finish_inline(&mut cursor, &mut slot) };
            assert_eq!(cursor.pos, 0);
            assert!(slot.is_undef());
            assert_eq!(text.rc_count(), 1);
        }
    }
}
