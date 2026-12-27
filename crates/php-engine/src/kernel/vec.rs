//! Request-heap-backed contiguous growable array (`KernelVec<T>`).
//!
//! Small buffers (`<= 3072` bytes, `align <= 8`) are allocated directly from
//! [`crate::kernel::heap`] size-classed slabs in O(1) time (~1.5 ns, zero OS
//! `malloc`/`free`). Logical capacity belongs to the allocating request
//! whether the storage uses a slab, a large block or an over-aligned layout.

use std::alloc::{Layout, alloc, dealloc, handle_alloc_error};
use std::marker::PhantomData;
use std::num::NonZeroU32;
use std::ops::{Deref, DerefMut};
use std::ptr::{self, NonNull};
use std::slice;

use crate::heap_allocation::SlabAllocation;
use crate::zval::Zval;

use super::heap::{
    LARGE_BIN, alloc_bytes, alloc_bytes_and_charge_slab, alloc_bytes_deferred, free_bytes,
    free_storage_and_unaccount_slab,
};
use super::stack::{alloc_frame_slots, free_frame_slots};

const FLAG_PACKED: u8 = 1 << 0;
/// Buffer was allocated via global `Layout` with `align > 8`.
const FLAG_OVERALIGNED: u8 = 1 << 1;
/// Only fresh stack reservations have a known Undef suffix. A shortening
/// operation may leave moved or dropped bytes outside the live prefix.
const FLAG_UNDEF_TAIL: u8 = 1 << 2;

pub(crate) struct KernelVec<T> {
    ptr: NonNull<T>,
    len: usize,
    cap: usize,
    /// Slab bin (`0..NUM_BINS`), `LARGE_BIN` for large global alloc,
    /// `STACK_BIN` for contiguous `VmStack` frame slots, or `UNALLOCATED_BIN`.
    bin: u8,
    flags: u8,
    allocation: SlabAllocation,
    _marker: PhantomData<T>,
}

const UNALLOCATED_BIN: u8 = 0xFE;
const STACK_BIN: u8 = 0xFD;

/// Share the first allocation across element types. A fresh buffer has no
/// prefix to move, previous charge to resize or stack reservation to release.
#[inline(never)]
fn first_buffer(bytes: usize, packed: bool) -> (NonNull<u8>, u8, SlabAllocation) {
    let raw_flag = crate::mem::take_slab_raw();
    // SAFETY: callers check the byte count and require at most 8-byte alignment.
    let (raw, bin, _, epoch) = unsafe { alloc_bytes_and_charge_slab(bytes, packed, raw_flag) };
    let ticket =
        SlabAllocation::from_charged_epoch(epoch, packed, raw_flag, raw.as_ptr() as usize, bytes);
    (raw, bin, ticket)
}

#[cfg(target_pointer_width = "64")]
const _: () = {
    assert!(size_of::<KernelVec<u64>>() == 32);
};

impl<T> KernelVec<T> {
    #[inline(always)]
    pub(crate) const fn new() -> Self {
        Self {
            ptr: NonNull::dangling(),
            len: 0,
            cap: 0,
            bin: UNALLOCATED_BIN,
            flags: 0,
            allocation: SlabAllocation::empty(),
            _marker: PhantomData,
        }
    }

    #[inline(always)]
    pub(crate) fn with_capacity(capacity: usize) -> Self {
        let mut v = Self::new();
        if capacity != 0 {
            v.reserve_exact(capacity);
        }
        v
    }

    #[cfg(test)]
    #[inline(always)]
    pub(crate) fn len(&self) -> usize {
        self.len
    }

    #[inline(always)]
    pub(crate) fn capacity(&self) -> usize {
        if size_of::<T>() == 0 {
            usize::MAX
        } else {
            self.cap
        }
    }

    #[inline(always)]
    pub(crate) fn set_packed_flag(&mut self, packed: bool) {
        if packed {
            self.flags |= FLAG_PACKED;
        } else {
            self.flags &= !FLAG_PACKED;
        }
    }

    #[inline(always)]
    pub(crate) fn as_slice(&self) -> &[T] {
        // SAFETY: `self.ptr` is valid for `self.len` initialized elements.
        unsafe { slice::from_raw_parts(self.ptr.as_ptr(), self.len) }
    }

    #[inline(always)]
    pub(crate) fn as_mut_slice(&mut self) -> &mut [T] {
        // SAFETY: `self.ptr` is exclusively owned and valid for `self.len` elements.
        unsafe { slice::from_raw_parts_mut(self.ptr.as_ptr(), self.len) }
    }

    #[inline(always)]
    pub(crate) fn push(&mut self, value: T) {
        self.push_with(|| value);
    }

    /// Reserve before moving a large value out of its current owner. A
    /// failed allocation or initializer leaves the initialized length intact.
    #[inline(always)]
    pub(crate) fn push_with(&mut self, init: impl FnOnce() -> T) {
        if self.len == self.capacity() {
            self.grow_for(1, false);
        }
        let value = init();
        // SAFETY: growth reserved this uninitialized slot, and init cannot
        // access the exclusively borrowed vector. Publish only after writing.
        unsafe {
            self.ptr.as_ptr().add(self.len).write(value);
        }
        self.len += 1;
    }

    #[inline(always)]
    fn shorten(&mut self, len: usize) {
        self.flags &= !FLAG_UNDEF_TAIL;
        self.len = len;
    }

    #[inline(always)]
    pub(crate) fn pop(&mut self) -> Option<T> {
        if self.len == 0 {
            return None;
        }
        self.shorten(self.len - 1);
        unsafe { Some(self.ptr.as_ptr().add(self.len).read()) }
    }

    #[inline(always)]
    pub(crate) fn reserve(&mut self, additional: usize) {
        if additional > self.capacity().saturating_sub(self.len) {
            self.grow_for(additional, false);
        }
    }

    #[inline(always)]
    pub(crate) fn reserve_exact(&mut self, additional: usize) {
        if additional > self.capacity().saturating_sub(self.len) {
            if size_of::<T>() != 0 && self.bin == UNALLOCATED_BIN && align_of::<T>() <= 8 {
                debug_assert_eq!((self.len, self.cap), (0, 0));
                let bytes = additional
                    .checked_mul(size_of::<T>())
                    .expect("allocation overflow");
                assert!(bytes <= isize::MAX as usize, "allocation overflow");
                let (ptr, bin, ticket) = first_buffer(bytes, self.flags & FLAG_PACKED != 0);
                self.ptr = ptr.cast();
                self.bin = bin;
                self.cap = additional;
                self.allocation = ticket;
                return;
            }
            self.grow_for(additional, true);
        }
    }

    #[cold]
    #[inline(never)]
    fn grow_for(&mut self, additional: usize, exact: bool) {
        if size_of::<T>() == 0 {
            panic!("ZST capacity overflow");
        }
        let required = self.len.checked_add(additional).expect("capacity overflow");
        let target_cap = if exact {
            required
        } else {
            let min_non_zero = if size_of::<T>() <= 1 {
                8
            } else if size_of::<T>() <= 1024 {
                4
            } else {
                1
            };
            required.max(self.cap.saturating_mul(2)).max(min_non_zero)
        };
        let bytes = target_cap
            .checked_mul(size_of::<T>())
            .expect("allocation overflow");
        assert!(bytes <= isize::MAX as usize, "allocation overflow");

        // Keep logical capacity independent of slab rounding. An exact
        // reservation may grow into padding without moving the allocation.
        if let Some(&available) = super::heap::BIN_SIZES.get(self.bin as usize)
            && bytes <= available
        {
            let address = self.ptr.as_ptr() as usize;
            self.allocation
                .changed(address, self.cap * size_of::<T>(), address, bytes);
            self.cap = target_cap;
            return;
        }
        let initial_slab_alloc = (self.cap == 0 || self.bin == STACK_BIN) && align_of::<T>() <= 8;
        let (new_ptr, new_bin, new_overaligned, initial_alloc_ticket) = if initial_slab_alloc {
            let (raw, bin, ticket) = first_buffer(bytes, self.flags & FLAG_PACKED != 0);
            (raw.cast::<T>(), bin, false, Some(ticket))
        } else if align_of::<T>() <= 8 {
            let (raw, bin, _, _) = unsafe { alloc_bytes_deferred(bytes) };
            (raw.cast::<T>(), bin, false, None)
        } else {
            let layout = Layout::from_size_align(bytes, align_of::<T>()).expect("valid layout");
            let _metadata = crate::mem::pause();
            let raw = unsafe { alloc(layout) };
            let Some(ptr) = NonNull::new(raw) else {
                handle_alloc_error(layout);
            };
            (ptr.cast::<T>(), LARGE_BIN, true, None)
        };

        let old_ptr = self.ptr;
        let old_cap = self.cap;
        let old_bin = self.bin;
        let old_overaligned = self.flags & FLAG_OVERALIGNED != 0;

        if self.len != 0 {
            unsafe {
                ptr::copy_nonoverlapping(old_ptr.as_ptr(), new_ptr.as_ptr(), self.len);
            }
        }

        self.ptr = new_ptr;
        self.cap = target_cap;
        self.bin = new_bin;
        self.flags &= !FLAG_UNDEF_TAIL;
        if new_overaligned {
            self.flags |= FLAG_OVERALIGNED;
        } else {
            self.flags &= !FLAG_OVERALIGNED;
        }

        if old_cap != 0 {
            if old_bin == STACK_BIN {
                // Values in `0..self.len` were bitwise-moved to `new_ptr`;
                // also reset any slots vacated by shortening a pending call.
                unsafe {
                    let base = old_ptr.as_ptr() as *mut crate::zval::Zval;
                    for i in 0..old_cap {
                        base.add(i).write(crate::zval::Zval::Undef);
                    }
                    free_frame_slots(old_ptr.cast::<crate::zval::Zval>(), old_cap);
                }
            } else {
                unsafe {
                    free_backing::<T>(old_ptr, old_bin, old_cap, old_overaligned);
                }
            }
        }
        if let Some(ticket) = initial_alloc_ticket {
            self.allocation = ticket;
        } else if old_cap == 0 || old_bin == STACK_BIN {
            self.allocation = SlabAllocation::alloc_and_charge(
                self.flags & FLAG_PACKED != 0,
                new_ptr.as_ptr() as usize,
                bytes,
            );
        } else {
            self.allocation.changed(
                old_ptr.as_ptr() as usize,
                old_cap * size_of::<T>(),
                new_ptr.as_ptr() as usize,
                bytes,
            );
        }
    }

    pub(crate) fn remove(&mut self, index: usize) -> T {
        assert!(index < self.len, "removal index out of bounds");
        unsafe {
            let ptr = self.ptr.as_ptr().add(index);
            let value = ptr.read();
            ptr::copy(ptr.add(1), ptr, self.len - index - 1);
            self.shorten(self.len - 1);
            value
        }
    }

    #[inline]
    pub(crate) fn truncate(&mut self, new_len: usize) {
        if new_len >= self.len {
            return;
        }
        let old_len = self.len;
        self.shorten(new_len);
        if old_len - new_len == 1 {
            // SAFETY: the last element was initialized and has already
            // left the live prefix, even if its destructor unwinds.
            unsafe { ptr::drop_in_place(self.ptr.as_ptr().add(new_len)) };
        } else if std::mem::needs_drop::<T>() {
            // SAFETY: the entire detached suffix is still initialized.
            unsafe { self.drop_suffix(old_len) };
        }
    }

    /// Keep slice unwind handling off the single-frame return path.
    /// SAFETY: len..old_len must contain exclusively owned live values.
    #[inline(never)]
    unsafe fn drop_suffix(&mut self, old_len: usize) {
        unsafe {
            let first = self.ptr.as_ptr().add(self.len);
            ptr::drop_in_place(ptr::slice_from_raw_parts_mut(first, old_len - self.len));
        }
    }

    pub(crate) fn clear(&mut self) {
        self.truncate(0);
    }

    pub(crate) fn retain(&mut self, mut keep: impl FnMut(&T) -> bool) {
        let old_len = self.len;
        // Set len = 0 while scanning so a panic in `keep` never double-drops.
        self.shorten(0);
        struct Guard<'a, T> {
            vec: &'a mut KernelVec<T>,
            write: usize,
            read: usize,
            old_len: usize,
        }
        impl<T> Drop for Guard<'_, T> {
            fn drop(&mut self) {
                if self.read < self.old_len {
                    let rem = self.old_len - self.read;
                    unsafe {
                        ptr::copy(
                            self.vec.ptr.as_ptr().add(self.read),
                            self.vec.ptr.as_ptr().add(self.write),
                            rem,
                        );
                    }
                    self.write += rem;
                }
                self.vec.len = self.write;
            }
        }
        let mut g = Guard {
            vec: self,
            write: 0,
            read: 0,
            old_len,
        };
        while g.read < g.old_len {
            let cur = unsafe { &*g.vec.ptr.as_ptr().add(g.read) };
            if keep(cur) {
                if g.write != g.read {
                    unsafe {
                        let val = g.vec.ptr.as_ptr().add(g.read).read();
                        g.vec.ptr.as_ptr().add(g.write).write(val);
                    }
                }
                g.write += 1;
                g.read += 1;
            } else {
                let to_drop = unsafe { g.vec.ptr.as_ptr().add(g.read).read() };
                g.read += 1;
                drop(to_drop);
            }
        }
        drop(g);
    }

    pub(crate) fn split_off(&mut self, at: usize) -> Self {
        assert!(at <= self.len, "split_off index out of bounds");
        let tail_len = self.len - at;
        if tail_len == 0 {
            return Self::new();
        }
        let mut tail = Self::with_capacity(tail_len);
        unsafe {
            ptr::copy_nonoverlapping(self.ptr.as_ptr().add(at), tail.ptr.as_ptr(), tail_len);
        }
        self.shorten(at);
        tail.len = tail_len;
        tail
    }

    pub(crate) fn extend_from_iter(&mut self, iter: impl IntoIterator<Item = T>) {
        let iter = iter.into_iter();
        let (lower, _) = iter.size_hint();
        if lower > 0 {
            self.reserve(lower);
        }
        for item in iter {
            self.push(item);
        }
    }

    /// Let mapped iterators write directly into reserved slots. In particular,
    /// cloning property defaults need not pass each value through Option<Zval>.
    #[inline]
    pub(crate) fn extend_exact(&mut self, iter: impl ExactSizeIterator<Item = T>) {
        let add = iter.len();
        if add == 0 {
            return;
        }
        self.reserve(add);
        struct Guard<'a, T> {
            vec: &'a mut KernelVec<T>,
            written: usize,
        }
        impl<T> Drop for Guard<'_, T> {
            #[inline(always)]
            fn drop(&mut self) {
                self.vec.len += self.written;
            }
        }
        // Count from zero like the source iterator. This lets a slice map
        // prove the bound independently of the existing prefix length.
        // SAFETY: reserve made room for add elements after the live prefix.
        let base = unsafe { self.ptr.as_ptr().add(self.len) };
        let mut guard = Guard {
            vec: self,
            written: 0,
        };
        iter.for_each(|item| {
            // ExactSizeIterator is a safe trait. Bound even a misreported
            // length to the reservation, and publish only completed writes.
            assert!(guard.written < add, "iterator exceeded its exact length");
            // SAFETY: the next slot is within the reserved suffix.
            unsafe {
                base.add(guard.written).write(item);
            }
            guard.written += 1;
        });
    }

    #[inline]
    pub(crate) fn resize_with(&mut self, count: usize, mut f: impl FnMut() -> T) {
        if count <= self.len {
            self.truncate(count);
            return;
        }
        let add = count - self.len;
        self.reserve(add);
        let base = self.ptr.as_ptr();
        let start = self.len;
        for i in 0..add {
            unsafe {
                base.add(start + i).write(f());
            }
        }
        self.len = count;
    }

    pub(crate) fn into_iter_owned(mut self) -> KernelIntoIter<T> {
        let ptr = self.ptr;
        let len = self.len;
        let cap = self.cap;
        let bin = self.bin;
        let flags = self.flags;
        self.ptr = NonNull::dangling();
        self.len = 0;
        self.cap = 0;
        self.bin = UNALLOCATED_BIN;
        self.flags = 0;
        KernelIntoIter {
            ptr,
            start: 0,
            end: len,
            cap,
            bin,
            flags,
            allocation: std::mem::take(&mut self.allocation),
            _marker: PhantomData,
        }
    }
}

impl<T: Clone> KernelVec<T> {
    pub(crate) fn clone_all(&self) -> Self {
        if self.len == 0 {
            return Self::new();
        }
        let mut out = Self::with_capacity(self.len);
        out.extend_exact(self.as_slice().iter().cloned());
        out
    }

    pub(crate) fn resize(&mut self, new_len: usize, value: T) {
        if new_len <= self.len {
            self.truncate(new_len);
            return;
        }
        let add = new_len - self.len;
        self.reserve(add);
        for _ in 0..add {
            self.push(value.clone());
        }
    }
}

impl KernelVec<crate::zval::Zval> {
    /// A pending call owns its entire stack reservation but exposes only
    /// arguments already supplied. The remaining slots start as Undef.
    #[inline(always)]
    pub(crate) fn try_stack_capacity(count: usize) -> Option<Self> {
        Some(Self {
            ptr: alloc_frame_slots(count)?,
            len: 0,
            cap: count,
            bin: STACK_BIN,
            flags: FLAG_UNDEF_TAIL,
            allocation: SlabAllocation::empty(),
            _marker: PhantomData,
        })
    }

    /// Use the preinitialized VM stack when the entire frame fits.
    #[inline(always)]
    pub(crate) fn frame_slots_on_stack(count: usize) -> Self {
        if let Some(mut slots) = Self::try_stack_capacity(count) {
            slots.len = count;
            return slots;
        }
        let mut v = Self::with_capacity(count);
        v.resize_undef(count, true);
        v
    }

    /// Retire only the touched prefix of a returning frame. The reservation
    /// retains its full capacity until the original stack or heap release.
    #[inline(always)]
    pub(crate) fn clamp_frame_len(&mut self, used: usize) {
        if used < self.len {
            // Frame retirement can omit only slots proven to be Undef.
            // Unlike a pop, this leaves their initialized tags intact. Never
            // restore a tail flag already cleared by an earlier move.
            debug_assert!(self.as_mut_slice()[used..].iter().all(Zval::is_undef));
            self.len = used;
        }
    }

    #[inline(always)]
    pub(crate) fn is_on_stack(&self) -> bool {
        self.bin == STACK_BIN
    }

    /// Retire only initialized slots. Heap buffers initialize every new
    /// slot on growth, so their old scalar values need no reset.
    #[inline(never)]
    pub(crate) fn clear_zvals_fast(&mut self) {
        if self.is_on_stack() {
            reset_stack_values(self.as_mut_slice());
        } else if self.len != 0 {
            // Property tables and short argument lists usually have a
            // defined last slot. Avoid a second walk for small buffers.
            let live = self.as_mut_slice();
            let live = if live.len() <= 16 {
                live
            } else {
                trim_undef_tail(live)
            };
            reset_live_slots::<false>(live);
        }
        self.len = 0;
    }

    #[inline(always)]
    pub(crate) fn resize_undef(&mut self, new_len: usize, exact: bool) {
        if self.flags & FLAG_UNDEF_TAIL != 0 && new_len <= self.cap && new_len >= self.len {
            // The allocator supplied Undef in every slot. Appending a
            // parameter only touched the prefix already visible to PHP.
            self.len = new_len;
            return;
        }
        self.resize_undef_slow(new_len, exact);
    }

    fn resize_undef_slow(&mut self, new_len: usize, exact: bool) {
        if new_len <= self.len {
            self.truncate(new_len);
            return;
        }
        let add = new_len - self.len;
        if exact {
            self.reserve_exact(add);
        } else {
            self.reserve(add);
        }
        let base = self.ptr.as_ptr();
        for i in self.len..new_len {
            unsafe {
                base.add(i).write(crate::zval::Zval::Undef);
            }
        }
        self.len = new_len;
    }
}

impl KernelVec<crate::array_storage::ArraySlot<crate::zval::Zval>> {
    /// Drop-free O(1) clear when the caller guarantees every slot holds a
    /// hole or non-owning inline scalar `Zval` (`Undef`, `Null`, `Bool`, `Long`, `Double`).
    #[inline(always)]
    pub(crate) fn clear_scalars_no_drop(&mut self) {
        debug_assert!(self.as_slice().iter().all(|slot| {
            slot.is_hole()
                || matches!(
                    &**slot,
                    Zval::Undef | Zval::Null | Zval::Bool(_) | Zval::Long(_) | Zval::Double(_)
                )
        }));
        self.len = 0;
    }

    /// Bulk-copy a packed scalar-only slot vector with a single `memcpy` and
    /// zero per-element branching. Caller guarantees every slot is an inline
    /// scalar or hole (never `Repr::Read` or an owning `Zval`).
    #[inline]
    pub(crate) fn clone_packed_scalars_memcpy(&self, capacity: usize) -> Self {
        debug_assert!(capacity >= self.len);
        let mut out = Self::new();
        out.set_packed_flag(true);
        out.reserve_exact(capacity);
        let len = self.len;
        if len > 0 {
            unsafe {
                ptr::copy_nonoverlapping(self.ptr.as_ptr(), out.ptr.as_ptr(), len);
            }
            out.len = len;
        }
        out
    }

    /// Bulk-copy a packed slot vector via a single `memcpy` followed by a tight
    /// refcount bump for owning values. Caller guarantees no slot is `Repr::Read`
    /// and no slot holds a sole `Zval::Ref` requiring unwrapping.
    #[inline]
    pub(crate) fn clone_packed_no_refs_memcpy(&self, capacity: usize) -> Self {
        debug_assert!(capacity >= self.len);
        let mut out = Self::new();
        out.set_packed_flag(true);
        out.reserve_exact(capacity);
        let len = self.len;
        if len > 0 {
            let dst = out.ptr.as_ptr();
            unsafe {
                ptr::copy_nonoverlapping(self.ptr.as_ptr(), dst, len);
                for i in 0..len {
                    let s = &*dst.add(i);
                    if !s.is_hole() {
                        bump_zval_refcount(s);
                    }
                }
            }
            out.len = len;
        }
        out
    }
}

impl KernelVec<crate::array::Bucket> {
    /// Only inline string keys own storage in an unpromoted scalar table.
    #[inline]
    pub(crate) fn clear_keys_only_no_val_drop(&mut self) {
        let len = std::mem::take(&mut self.len);
        // SAFETY: the detached prefix is initialized and the allocation
        // stays live until all of its key owners have been released.
        let buckets = unsafe { slice::from_raw_parts(self.ptr.as_ptr(), len) };
        debug_assert!(
            buckets
                .iter()
                .all(|b| b.val.is_hole() || scalar_slot(&b.val))
        );
        let release_key = |key: Option<super::string::CountedString<'_>>| {
            if let Some(key) = key {
                // SAFETY: the detached bucket owns this count and will
                // never run drop glue. Other keys retain their own counts.
                unsafe { key.release() };
            }
        };
        // Read each tag once, before a final release can interrupt the
        // group. The borrowed handles still release in bucket order.
        let (groups, tail) = buckets.as_chunks::<4>();
        for group in groups {
            let keys = group.each_ref().map(|b| b.key.counted_string_key());
            for key in keys {
                release_key(key);
            }
        }
        for bucket in tail {
            release_key(bucket.key.counted_string_key());
        }
    }

    /// Copy and retain one group at a time so the key scan and the bucket
    /// copy use the same source cache lines. Values are scalars or holes.
    #[inline]
    pub(crate) fn clone_hash_scalars(&self, capacity: usize) -> Self {
        let mut out = Self::with_capacity(capacity.max(self.len));
        let (groups, tail) = self.as_slice().as_chunks::<4>();
        for group in groups {
            // Validate the whole group before retaining its first key. Load
            // the key tags before writing the copy, so a mixed group (including
            // gaps left by unset) needs no second pass through Key::clone.
            assert!(
                group.iter().fold(true, |ok, b| ok & b.key.is_inline_key()),
                "expected an unpromoted array key"
            );
            let keys = group.each_ref().map(|b| b.key.counted_string_key());
            // SAFETY: the reservation covers all source buckets. Only the
            // initialized prefix whose owners we retained is live on unwind.
            unsafe {
                ptr::copy_nonoverlapping(
                    group.as_ptr(),
                    out.ptr.as_ptr().add(out.len),
                    group.len(),
                );
            }
            for key in keys {
                if let Some(key) = key {
                    key.retain();
                }
                out.len += 1;
            }
        }
        for bucket in tail {
            let key = bucket.key.inline_key().clone();
            // SAFETY: as above, with one initialized inline key.
            unsafe {
                ptr::copy_nonoverlapping(bucket, out.ptr.as_ptr().add(out.len), 1);
            }
            std::mem::forget(key);
            out.len += 1;
        }
        out
    }

    /// Bulk-copy a bucket vector via a single `memcpy` followed by a tight
    /// refcount bump for string keys and owning values. Caller guarantees no
    /// slot is `Repr::Read` and no value holds a sole `Zval::Ref`.
    #[inline]
    pub(crate) fn clone_hash_no_refs_memcpy(&self, capacity: usize) -> Self {
        debug_assert!(capacity >= self.len);
        let mut out = Self::new();
        out.reserve_exact(capacity);
        let len = self.len;
        if len > 0 {
            let dst = out.ptr.as_ptr();
            unsafe {
                ptr::copy_nonoverlapping(self.ptr.as_ptr(), dst, len);
                for i in 0..len {
                    let b = &*dst.add(i);
                    std::mem::forget(b.key.inline_key().clone());
                    if !b.val.is_hole() {
                        bump_zval_refcount(&b.val);
                    }
                }
            }
            out.len = len;
        }
        out
    }
}

/// Copy a complete slot after obtaining the same owner as `Zval::clone`.
/// This keeps scalar tags and payloads together when filling a property table.
#[inline(always)]
pub(crate) fn clone_slot(value: &Zval) -> Zval {
    copy_slot::<false>(value)
}

/// Scalar defaults require only a slot copy. Keep the full owner dispatch
/// out of each of the unrolled inline property initializers.
#[inline(always)]
pub(crate) fn clone_default_slot(value: &Zval) -> Zval {
    copy_slot::<true>(value)
}

#[inline(never)]
fn retain_default(value: &Zval) {
    crate::object::ZObj::mark_shared_source(value);
    bump_zval_refcount(value);
}

#[inline(always)]
fn copy_slot<const DEFAULT: bool>(value: &Zval) -> Zval {
    if DEFAULT {
        // Array defaults share their table until a write. They only need
        // one strong count, even if a nested element is a reference.
        if let Zval::Arr(array) = value {
            std::mem::forget(array.clone());
        } else if !scalar_slot(value) {
            retain_default(value);
        }
    } else {
        bump_zval_refcount(value);
    }
    // SAFETY: every owning variant has just acquired one additional handle.
    // The source remains live and the returned value owns that handle.
    unsafe { ptr::read(value) }
}

#[inline(always)]
fn bump_zval_refcount(v: &Zval) {
    match v {
        Zval::Undef | Zval::Null | Zval::Bool(_) | Zval::Long(_) | Zval::Double(_) => {}
        Zval::Str(s) => std::mem::forget(s.clone()),
        Zval::Arr(a) => std::mem::forget(a.clone()),
        Zval::Obj(o) => std::mem::forget(o.clone()),
        Zval::Ref(r) => std::mem::forget(r.clone()),
        Zval::Resource(r) => std::mem::forget(r.clone()),
        Zval::Indirect(p) => std::mem::forget(p.clone()),
    }
}

#[inline]
unsafe fn free_backing<T>(ptr: NonNull<T>, bin: u8, cap: usize, overaligned: bool) {
    if size_of::<T>() == 0 || cap == 0 || bin == UNALLOCATED_BIN {
        return;
    }
    let bytes = cap * size_of::<T>();
    if overaligned {
        let layout = Layout::from_size_align(bytes, align_of::<T>()).expect("valid vector layout");
        unsafe { dealloc(ptr.as_ptr().cast::<u8>(), layout) };
    } else {
        unsafe { super::heap::free_storage(ptr.cast(), bin, bytes.next_multiple_of(8)) };
    }
}

#[inline(always)]
fn scalar_slot(slot: &Zval) -> bool {
    matches!(
        slot,
        Zval::Undef | Zval::Null | Zval::Bool(_) | Zval::Long(_) | Zval::Double(_)
    )
}

/// Inspect only initialized slots. A return can leave a long run of unused
/// temporaries, so test four tags per loop and finish at the last live slot.
/// Keep the scan shared by stack teardown and recycled heap buffers.
#[inline(never)]
fn trim_undef_tail(slots: &mut [Zval]) -> &mut [Zval] {
    let mut rest = match &*slots {
        [prefix @ .., Zval::Undef] => prefix,
        _ => return slots,
    };
    while let [prefix @ .., a, b, c, d] = rest {
        if !(a.is_undef() & b.is_undef() & c.is_undef() & d.is_undef()) {
            break;
        }
        rest = prefix;
    }
    while let [prefix @ .., Zval::Undef] = rest {
        rest = prefix;
    }
    let used = rest.len();
    &mut slots[..used]
}

// Move only the active payload. Clear its tag before dropping the
// owner so the slot stays valid even when destruction unwinds.
macro_rules! release_slot_owner {
    ($slot:ident, $owner:ident) => {{
        // SAFETY: the match borrows the initialized payload exclusively.
        // No operation can unwind between the move and the overwrite.
        let owner = unsafe { ptr::read($owner) };
        unsafe { ptr::write($slot, Zval::Undef) };
        drop(owner);
    }};
}

/// A stack reservation must read as Undef on reuse. Non-final strings,
/// arrays and already buffered objects can only decrement a count.
/// Enter guarded cleanup before a release can run a destructor or retire
/// an allocation.
#[inline(always)]
pub(crate) fn reset_stack_values(slots: &mut [Zval]) {
    // A short frame fits in two groups of four tags. Walk it once in
    // release order instead of scanning backwards before that walk.
    let live = if slots.len() <= 8 {
        slots
    } else {
        trim_undef_tail(slots)
    };
    reset_live_slots::<true>(live);
}

/// Heap property and argument buffers can retire a shared prefix just
/// like stack frames. Only the stack must also overwrite scalar slots.
#[inline(always)]
fn reset_live_slots<const ON_STACK: bool>(live: &mut [Zval]) {
    let (rest, _) = reset_shared_prefix::<ON_STACK>(live);
    if !rest.is_empty() {
        reset_slot_owners::<ON_STACK>(rest);
    }
}

/// Stop before the first release that can destroy a payload or register a
/// GC root. Recheck each count in order since two slots may alias. The flag
/// records whether an object or array was encountered by property cleanup.
#[inline(always)]
pub(crate) fn reset_shared_prefix<const RESET_SCALARS: bool>(
    mut live: &mut [Zval],
) -> (&mut [Zval], bool) {
    let mut compound = false;
    // A shared release cannot reenter PHP. Defer the tag store until after
    // the decrement so it cannot alias the count load used by the guard.
    // Keep the slot cleared on unwind as well.
    struct ClearSlot<'a>(&'a mut Zval);
    impl Drop for ClearSlot<'_> {
        #[inline(always)]
        fn drop(&mut self) {
            // SAFETY: the payload was moved to the local owner below.
            unsafe { ptr::write(self.0, Zval::Undef) };
        }
    }
    macro_rules! release_shared {
        ($slot:ident, $owner:ident) => {{
            // SAFETY: the match exclusively borrows the active payload.
            // ClearSlot retires its old representation exactly once.
            let owner = unsafe { ptr::read($owner) };
            let _clear = ClearSlot($slot);
            drop(owner);
        }};
    }

    // Keep the unprocessed suffix ready for guarded cleanup.
    while let Some(slot) = live.first_mut() {
        // Dispatch each tag once. In particular a shared string can
        // proceed directly from the permanent-storage test to its count.
        match slot {
            Zval::Str(text) => {
                if text.is_refcounted() && text.rc_count() <= 1 {
                    break;
                }
                release_shared!(slot, text);
            }
            Zval::Undef | Zval::Null | Zval::Bool(_) | Zval::Long(_) | Zval::Double(_) => {
                if RESET_SCALARS {
                    // SAFETY: these variants have no owning payload.
                    unsafe { ptr::write(slot, Zval::Undef) };
                }
            }
            Zval::Arr(array) if crate::array::ArrayHandle::strong_count(array) > 1 => {
                compound = true;
                release_shared!(slot, array);
            }
            Zval::Obj(object) if object.is_buffered_and_shared() => {
                compound = true;
                release_shared!(slot, object);
            }
            _ => break,
        }
        live = &mut live[1..];
    }
    (live, compound)
}

/// Clear in slot order, taking ownership before running any destructor.
/// On unwind, release every remaining owner and restore stack slots to Undef.
#[inline(never)]
fn reset_slot_owners<const ON_STACK: bool>(slots: &mut [Zval]) {
    struct Remaining<'a>(slice::IterMut<'a, Zval>);

    impl Drop for Remaining<'_> {
        fn drop(&mut self) {
            for slot in self.0.by_ref() {
                drop(std::mem::take(slot));
            }
        }
    }

    // The first owner can be followed by sparse temporaries. Leave
    // already undefined slots untouched and dispatch each other tag once.
    let mut remaining = Remaining(slots.iter_mut());
    for slot in remaining.0.by_ref() {
        if scalar_slot(slot) {
            if ON_STACK && !slot.is_undef() {
                // SAFETY: no scalar holds an owner. Assignment here would
                // dispatch through Zval drop glue for an already checked tag.
                unsafe { ptr::write(slot, Zval::Undef) };
            }
            continue;
        }
        match slot {
            Zval::Str(text) => release_slot_owner!(slot, text),
            Zval::Arr(array) => release_slot_owner!(slot, array),
            Zval::Obj(object) => release_slot_owner!(slot, object),
            Zval::Ref(reference) => release_slot_owner!(slot, reference),
            _ => drop_rare_slot(std::mem::take(slot)),
        }
    }
}

// Keep resource and indirect-property destruction out of each cleanup loop.
#[cold]
#[inline(never)]
fn drop_rare_slot(slot: Zval) {
    drop(slot);
}

struct StackFreeGuard {
    ptr: NonNull<Zval>,
    cap: usize,
}

impl Drop for StackFreeGuard {
    #[inline(always)]
    fn drop(&mut self) {
        // Both the live range and all moved slots have been reset.
        unsafe { free_frame_slots(self.ptr, self.cap) };
    }
}

/// SAFETY: the reservation is exclusive, with a live prefix and an
/// initialized Undef suffix. Keep moved ranges off the ordinary return path.
#[inline(never)]
unsafe fn release_stack_frame(ptr: NonNull<Zval>, len: usize, cap: usize) {
    let _guard = StackFreeGuard { ptr, cap };
    // SAFETY: the initialized live prefix contains exactly len slots.
    reset_stack_values(unsafe { slice::from_raw_parts_mut(ptr.as_ptr(), len) });
}

/// SAFETY: only start..end is live. An iterator can move either end,
/// and a shortened frame can leave an uninitialized suffix.
#[inline(never)]
unsafe fn release_partial_stack_frame(ptr: NonNull<Zval>, start: usize, end: usize, cap: usize) {
    let _guard = StackFreeGuard { ptr, cap };
    for i in 0..start {
        unsafe { ptr.as_ptr().add(i).write(Zval::Undef) };
    }
    for i in end..cap {
        unsafe { ptr.as_ptr().add(i).write(Zval::Undef) };
    }
    // SAFETY: exclude the moved bytes at both ends from the slice.
    let live = unsafe { slice::from_raw_parts_mut(ptr.as_ptr().add(start), end - start) };
    reset_stack_values(live);
}

impl<T> Drop for KernelVec<T> {
    #[inline]
    fn drop(&mut self) {
        if self.bin == STACK_BIN {
            let len = self.len;
            let cap = self.cap;
            self.len = 0;
            self.cap = 0;
            self.bin = UNALLOCATED_BIN;
            // SAFETY: STACK_BIN is exclusive to Zval buffers. An untouched
            // tail is already Undef, even if the live length was clamped.
            unsafe {
                if len == cap || self.flags & FLAG_UNDEF_TAIL != 0 {
                    release_stack_frame(self.ptr.cast(), len, cap);
                } else {
                    release_partial_stack_frame(self.ptr.cast(), 0, len, cap);
                }
            }
        } else if self.len != 0 || self.cap != 0 {
            self.drop_heap();
        }
    }
}

impl<T> KernelVec<T> {
    // Keep the heap destructor's unwind state off the VM stack return path.
    #[inline(never)]
    fn drop_heap(&mut self) {
        debug_assert_ne!(self.bin, STACK_BIN);
        let _guard = HeapBacking {
            ptr: self.ptr,
            bin: self.bin,
            cap: self.cap,
            allocation: std::mem::take(&mut self.allocation),
            overaligned: self.flags & FLAG_OVERALIGNED != 0,
        };
        let len = std::mem::take(&mut self.len);
        // SAFETY: the guard owns the allocation until slice drop completes,
        // including when an element destructor unwinds.
        unsafe { ptr::drop_in_place(ptr::slice_from_raw_parts_mut(self.ptr.as_ptr(), len)) };
    }
}

struct HeapBacking<T> {
    ptr: NonNull<T>,
    bin: u8,
    cap: usize,
    allocation: SlabAllocation,
    overaligned: bool,
}

impl<T> Drop for HeapBacking<T> {
    fn drop(&mut self) {
        let address = self.ptr.as_ptr() as usize;
        let bytes = self.cap * size_of::<T>();
        if size_of::<T>() == 0 || self.cap == 0 || self.bin == UNALLOCATED_BIN {
            self.allocation.changed(address, bytes, 0, 0);
            return;
        }
        if self.overaligned {
            unsafe { free_backing(self.ptr, self.bin, self.cap, true) };
            self.allocation.changed(address, bytes, 0, 0);
        } else {
            let free_info = self.allocation.unpack_free(address, bytes);
            unsafe {
                free_storage_and_unaccount_slab(
                    self.ptr.cast(),
                    self.bin,
                    bytes.next_multiple_of(8),
                    free_info,
                );
            }
        }
    }
}

impl<T> Deref for KernelVec<T> {
    type Target = [T];
    #[inline(always)]
    fn deref(&self) -> &[T] {
        self.as_slice()
    }
}

impl<T> DerefMut for KernelVec<T> {
    #[inline(always)]
    fn deref_mut(&mut self) -> &mut [T] {
        self.as_mut_slice()
    }
}

pub(crate) struct KernelIntoIter<T> {
    ptr: NonNull<T>,
    start: usize,
    end: usize,
    cap: usize,
    bin: u8,
    flags: u8,
    allocation: SlabAllocation,
    _marker: PhantomData<T>,
}

impl<T> Iterator for KernelIntoIter<T> {
    type Item = T;
    #[inline(always)]
    fn next(&mut self) -> Option<T> {
        if self.start == self.end {
            return None;
        }
        let idx = self.start;
        self.start += 1;
        unsafe { Some(self.ptr.as_ptr().add(idx).read()) }
    }
    #[inline(always)]
    fn size_hint(&self) -> (usize, Option<usize>) {
        let rem = self.end - self.start;
        (rem, Some(rem))
    }
}

impl<T> DoubleEndedIterator for KernelIntoIter<T> {
    #[inline(always)]
    fn next_back(&mut self) -> Option<T> {
        if self.start == self.end {
            return None;
        }
        self.end -= 1;
        unsafe { Some(self.ptr.as_ptr().add(self.end).read()) }
    }
}

impl<T> ExactSizeIterator for KernelIntoIter<T> {}

impl<T> Drop for KernelIntoIter<T> {
    fn drop(&mut self) {
        let rem = self.end - self.start;
        let ptr = self.ptr;
        let start = self.start;
        let cap = self.cap;
        let bin = self.bin;
        let overaligned = self.flags & FLAG_OVERALIGNED != 0;
        self.start = self.end;
        self.cap = 0;
        self.bin = UNALLOCATED_BIN;
        if bin == STACK_BIN {
            // next_back can consume part of the original live prefix.
            unsafe {
                release_partial_stack_frame(ptr.cast(), start, start + rem, cap);
            }
            return;
        }
        let _guard = HeapBacking {
            ptr,
            bin,
            cap,
            allocation: std::mem::take(&mut self.allocation),
            overaligned,
        };
        if rem != 0 {
            unsafe {
                let elems = slice::from_raw_parts_mut(ptr.as_ptr().add(start), rem);
                ptr::drop_in_place(elems);
            }
        }
    }
}

/// Compact 16-byte slab-backed `u64` buffer for [`crate::array::index::HashIndex`].
pub(crate) struct KernelU64Buf {
    ptr: NonNull<u64>,
    // Even an empty hash table has probe slots. Keeping this fact in
    // the type lets masked probes use len - 1 without a zero-length path.
    len: NonZeroU32,
    bin: u8,
}

#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<KernelU64Buf>() == 16);

impl KernelU64Buf {
    #[inline]
    pub(crate) fn new_filled(len: u32, fill: u64) -> Self {
        let count = NonZeroU32::new(len).expect("hash index requires probe slots");
        let bytes = (len as usize) * size_of::<u64>();
        let (raw, bin, _cap) = unsafe { alloc_bytes(bytes) };
        let ptr = raw.cast::<u64>();
        unsafe {
            slice::from_raw_parts_mut(ptr.as_ptr(), len as usize).fill(fill);
        }
        Self {
            ptr,
            len: count,
            bin,
        }
    }

    #[inline]
    pub(crate) fn clone_buf(&self) -> Self {
        let bytes = self.len() * size_of::<u64>();
        let (raw, bin, _cap) = unsafe { alloc_bytes(bytes) };
        let ptr = raw.cast::<u64>();
        unsafe {
            ptr::copy_nonoverlapping(self.ptr.as_ptr(), ptr.as_ptr(), self.len());
        }
        Self {
            ptr,
            len: self.len,
            bin,
        }
    }

    #[inline(always)]
    pub(crate) fn len(&self) -> usize {
        self.len.get() as usize
    }

    #[inline(always)]
    pub(crate) fn as_slice(&self) -> &[u64] {
        unsafe { slice::from_raw_parts(self.ptr.as_ptr(), self.len()) }
    }

    #[inline(always)]
    pub(crate) fn as_mut_slice(&mut self) -> &mut [u64] {
        unsafe { slice::from_raw_parts_mut(self.ptr.as_ptr(), self.len()) }
    }
}

impl Drop for KernelU64Buf {
    #[inline]
    fn drop(&mut self) {
        let bytes = self.len() * size_of::<u64>();
        unsafe { free_bytes(self.ptr.cast(), self.bin, bytes) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scalar_bucket_groups_retain_each_count_even_for_shared_key_buffers() {
        use crate::array::{Bucket, Key};
        use crate::array_storage::ArraySlot;
        use crate::zval::ZStr;

        let _request = crate::RequestGuard::begin();
        let text = ZStr::from_slice(b"shared key");
        let mut buckets = KernelVec::with_capacity(9);
        for i in 0..9 {
            let key = match i {
                5 => Key::Int(-1),
                6 => Key::Str(ZStr::one_byte(b'x')),
                7 => Key::Str(ZStr::interned(text.rc())),
                _ => Key::Str(text.clone()),
            };
            buckets.push(Bucket {
                key: ArraySlot::new(key),
                val: ArraySlot::new(Zval::Long(i)),
            });
        }
        assert_eq!(text.rc_count(), 8);
        let mut copy = buckets.clone_hash_scalars(buckets.len());
        assert_eq!(text.rc_count(), 15);
        buckets.clear_keys_only_no_val_drop();
        assert_eq!(text.rc_count(), 8);
        copy.clear_keys_only_no_val_drop();
        assert_eq!(text.rc_count(), 1);
    }

    #[test]
    fn scalar_bucket_copy_releases_only_retained_keys_on_unwind() {
        use crate::array::{Bucket, Key};
        use crate::array_storage::ArraySlot;
        use crate::zval::ZStr;
        use std::panic::{AssertUnwindSafe, catch_unwind};

        let _request = crate::RequestGuard::begin();
        let keys: Vec<_> = (0..19)
            .map(|i| ZStr::from_slice(format!("key-{i}").as_bytes()))
            .collect();
        for stop in 0..keys.len() {
            let mut buckets = KernelVec::with_capacity(keys.len());
            for key in &keys {
                buckets.push(Bucket {
                    key: ArraySlot::new(Key::Str(key.clone())),
                    val: ArraySlot::new(Zval::Null),
                });
            }
            // Force the representation check to fail inside a group or tail.
            let read = buckets[stop].key.read();
            let result = catch_unwind(AssertUnwindSafe(|| buckets.clone_hash_scalars(keys.len())));
            assert!(result.is_err());
            assert!(keys.iter().all(|key| key.rc_count() == 2));
            drop(read);
            drop(buckets);
            assert!(keys.iter().all(|key| key.rc_count() == 1));
        }
    }

    #[test]
    fn exact_first_buffer_matches_growth_charges_and_capacity() {
        let _request = crate::RequestGuard::begin();
        let mut empty = KernelVec::<()>::with_capacity(7);
        empty.push(());
        assert_eq!(empty.capacity(), usize::MAX);
        assert_eq!(empty.bin, UNALLOCATED_BIN);
        assert!(
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                empty.reserve_exact(usize::MAX);
            }))
            .is_err()
        );
        for packed in [false, true] {
            for count in [1, 5, 61, 384, 385, 2048, 2049] {
                let allocate = |fresh| {
                    let mut v = KernelVec::<u64>::new();
                    v.set_packed_flag(packed);
                    if fresh {
                        v.reserve_exact(count);
                    } else {
                        v.grow_for(count, true);
                    }
                    assert_eq!(v.capacity(), count);
                    (v.bin, crate::mem::usage_now())
                };
                let before = crate::mem::usage_now();
                let first = allocate(true);
                assert_eq!(crate::mem::usage_now(), before);
                assert_eq!(first, allocate(false));
                assert_eq!(crate::mem::usage_now(), before);
            }
        }
    }

    #[test]
    fn truncation_retires_the_suffix_once_even_on_unwind() {
        use std::cell::RefCell;
        use std::panic::{AssertUnwindSafe, catch_unwind};

        struct Entry<'a>(usize, &'a RefCell<Vec<usize>>);
        impl Drop for Entry<'_> {
            fn drop(&mut self) {
                self.1.borrow_mut().push(self.0);
                assert_ne!(self.0, 1);
            }
        }

        let _request = crate::RequestGuard::begin();
        for count in [2, 5] {
            let drops = RefCell::new(Vec::new());
            let mut values = KernelVec::new();
            for index in 0..count {
                values.push(Entry(index, &drops));
            }
            assert!(catch_unwind(AssertUnwindSafe(|| values.truncate(1))).is_err());
            assert_eq!(values.len(), 1);
            assert!(drops.borrow().iter().copied().eq(1..count));
            drop(values);
            assert!(drops.borrow().iter().copied().eq((1..count).chain([0])));
        }
    }

    #[test]
    fn exact_extension_publishes_only_completed_owners_on_unwind() {
        use std::panic::{AssertUnwindSafe, catch_unwind};
        use std::rc::Rc;

        let _request = crate::RequestGuard::begin();
        let owner = Rc::new(());
        for stop in 0..6 {
            let mut values = KernelVec::new();
            values.push(owner.clone());
            let result = catch_unwind(AssertUnwindSafe(|| {
                values.extend_exact((0..6).map(|i| {
                    assert_ne!(i, stop);
                    owner.clone()
                }));
            }));
            assert!(result.is_err());
            assert_eq!(values.len(), stop + 1);
            assert_eq!(Rc::strong_count(&owner), stop + 2);
            drop(values);
            assert_eq!(Rc::strong_count(&owner), 1);
        }
    }

    #[test]
    fn exact_extension_checks_the_reported_bound_before_writing() {
        struct ExtraItem(std::ops::Range<usize>);
        impl Iterator for ExtraItem {
            type Item = usize;
            fn next(&mut self) -> Option<usize> {
                self.0.next()
            }
            fn size_hint(&self) -> (usize, Option<usize>) {
                let len = self.0.len().saturating_sub(1);
                (len, Some(len))
            }
        }
        impl ExactSizeIterator for ExtraItem {}

        let _request = crate::RequestGuard::begin();
        let mut values = KernelVec::with_capacity(4);
        values.push(0);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            values.extend_exact(ExtraItem(1..5));
        }));
        assert!(result.is_err());
        assert_eq!(values.as_slice(), &[0, 1, 2, 3]);
    }

    #[test]
    fn push_with_transfers_each_owner_once_across_growth() {
        use std::rc::Rc;
        let owner = Rc::new(42);
        let mut values = KernelVec::new();
        for _ in 0..24 {
            let mut source = Some(owner.clone());
            values.push_with(|| source.take().unwrap());
            assert!(source.is_none());
        }
        assert_eq!(Rc::strong_count(&owner), 25);
        drop(values);
        assert_eq!(Rc::strong_count(&owner), 1);
    }

    #[test]
    fn stack_suffix_is_initialized_after_moving_or_dropping_values() {
        let _request = crate::RequestGuard::begin();
        let owner = crate::zval::ZStr::from_slice(b"held");
        for operation in 0..6 {
            let mut slots = KernelVec::try_stack_capacity(12).unwrap();
            let base = slots.as_ptr();
            slots.push(Zval::Long(17));
            slots.push(Zval::Str(owner.clone()));
            slots.push(Zval::Long(9));
            let mut moved = None;
            match operation {
                0 => slots.truncate(1),
                1 => moved = Some(slots.split_off(1)),
                2 => {
                    slots.pop();
                    slots.pop();
                }
                3 => {
                    slots.remove(1);
                    slots.remove(1);
                }
                4 => slots.retain(|v| matches!(v, Zval::Long(17))),
                _ => {
                    slots.truncate(2);
                    slots.clear_zvals_fast();
                    slots.push(Zval::Long(17));
                }
            }
            slots.resize_undef(4, false);
            slots.resize_undef(12, true);
            assert!(matches!(slots[0], Zval::Long(17)));
            assert!(slots[1..].iter().all(Zval::is_undef));
            drop(slots);
            let reused = KernelVec::frame_slots_on_stack(12);
            assert_eq!(reused.as_ptr(), base);
            assert!(reused.iter().all(Zval::is_undef));
            assert_eq!(owner.rc_count(), 1 + usize::from(moved.is_some()));
            drop(moved);
            assert_eq!(owner.rc_count(), 1);
        }
    }

    #[test]
    fn partially_consumed_stack_iterators_clear_both_ends_and_release_only_live_owners() {
        let _request = crate::RequestGuard::begin();
        let owner = crate::zval::ZStr::from_slice(b"shared");
        for live in 2..=12 {
            let mut slots = KernelVec::try_stack_capacity(12).unwrap();
            let base = slots.as_ptr();
            for _ in 0..live {
                slots.push(Zval::Str(owner.clone()));
            }
            let mut iter = slots.into_iter_owned();
            let first = iter.next().unwrap();
            let last = iter.next_back().unwrap();
            drop(iter);
            assert_eq!(owner.rc_count(), 3);
            let reused = KernelVec::frame_slots_on_stack(12);
            assert_eq!(reused.as_ptr(), base);
            assert!(reused.iter().all(Zval::is_undef));
            drop((first, last));
            assert_eq!(owner.rc_count(), 1);
        }
    }

    #[test]
    fn return_bound_preserves_only_an_already_initialized_tail() {
        let _request = crate::RequestGuard::begin();
        for moved in [false, true] {
            let mut slots = KernelVec::frame_slots_on_stack(64);
            let base = slots.as_ptr();
            slots[0] = Zval::str("local");
            if moved {
                slots[63] = Zval::Long(17);
                assert!(matches!(slots.pop(), Some(Zval::Long(17))));
            }
            slots.clamp_frame_len(1);
            assert_eq!(slots.len(), 1);
            assert_eq!(slots.flags & FLAG_UNDEF_TAIL != 0, !moved);
            drop(slots);
            let reused = KernelVec::frame_slots_on_stack(64);
            assert_eq!(reused.as_ptr(), base);
            assert!(reused.iter().all(Zval::is_undef));
        }
    }

    #[test]
    fn retirement_trims_only_undefined_slots_and_drops_each_owner_once() {
        let _request = crate::RequestGuard::begin();
        let owner = crate::zval::ZStr::from_slice(b"live");
        for count in [1, 2, 3, 4, 5, 8, 15, 16, 31, 32, 33, 65, 128, 511] {
            for used in 0..=count {
                for stack in [false, true] {
                    let mut slots = if stack {
                        KernelVec::try_stack_capacity(count).unwrap()
                    } else {
                        KernelVec::with_capacity(count)
                    };
                    slots.resize_undef(count, true);
                    if used > 0 {
                        slots[used - 1] = Zval::Str(owner.clone());
                    }
                    if used > 3 {
                        slots[0] = Zval::Long(42);
                        slots[1] = Zval::Str(owner.clone());
                        slots[2] = Zval::Bool(true);
                    }
                    assert_eq!(trim_undef_tail(slots.as_mut_slice()).len(), used);
                    slots.clear_zvals_fast();
                    assert_eq!(owner.rc_count(), 1);
                    slots.resize_undef(count, true);
                    assert!(slots.iter().all(Zval::is_undef));
                }
            }
        }
    }

    #[test]
    fn stack_reservation_can_grow_and_move_to_the_heap() {
        let _request = crate::RequestGuard::begin();
        for count in [1, 2, 4, 15, 16, 127, 511, 512] {
            let mut slots = KernelVec::try_stack_capacity(count).unwrap();
            let base = slots.as_ptr();
            slots.push(Zval::str("first"));
            slots.resize_undef(count, false);
            assert_eq!(slots.as_ptr(), base);
            assert!(slots[1..].iter().all(Zval::is_undef));
            slots.reserve_exact(1);
            assert!(!slots.is_on_stack());
            slots.resize_undef(count + 1, true);
            assert!(matches!(&slots[0], Zval::Str(s) if s.as_bytes() == b"first"));
            assert!(slots[1..].iter().all(Zval::is_undef));
            let reused = KernelVec::frame_slots_on_stack(count);
            assert_eq!(reused.as_ptr(), base);
            assert!(reused.iter().all(Zval::is_undef));
        }
    }

    #[test]
    fn clearing_heap_slots_releases_only_live_owners_and_keeps_capacity() {
        let _request = crate::RequestGuard::begin();
        let owner = crate::zval::ZStr::from_slice(b"held");
        let mut slots = KernelVec::with_capacity(600);
        let base = slots.as_ptr();
        for count in [520, 3, 33, 1, 0, 512] {
            slots.resize_undef(count, false);
            assert!(slots.iter().all(Zval::is_undef));
            if let Some(first) = slots.first_mut() {
                *first = Zval::Long(42);
            }
            for slot in slots.iter_mut().skip(1).step_by(9) {
                *slot = Zval::Str(owner.clone());
            }
            slots.clear_zvals_fast();
            assert_eq!(owner.rc_count(), 1);
            assert_eq!(slots.len(), 0);
            assert_eq!(slots.as_ptr(), base);
        }
    }

    #[test]
    fn heap_cleanup_rechecks_shared_owners_and_releases_the_suffix() {
        use crate::array::{ArrayHandle, ZArray};
        use crate::zval::ZStr;

        let _request = crate::RequestGuard::begin();
        let text = ZStr::from_slice(b"payload");
        let array = ArrayHandle::new(ZArray::from_list(vec![Zval::Str(text.clone())]));
        let weak = ArrayHandle::downgrade(&array);
        let mut slots = KernelVec::with_capacity(32);
        slots.push(Zval::Str(text.clone()));
        slots.push(Zval::Arr(array.clone()));
        slots.push(Zval::Long(42));
        slots.push(Zval::Arr(array));
        slots.push(Zval::Str(text.clone()));
        slots.resize_undef(32, true);
        slots.clear_zvals_fast();
        assert_eq!(weak.strong_count(), 0);
        assert_eq!(text.rc_count(), 1);
        slots.resize_undef(32, true);
        assert!(slots.iter().all(Zval::is_undef));
    }

    #[test]
    fn stack_reset_releases_every_owner_after_a_scalar_prefix() {
        let _request = crate::RequestGuard::begin();
        let owner = crate::zval::ZStr::from_slice(b"shared");
        for count in [1, 2, 3, 4, 7, 8, 9, 15, 31, 32, 33] {
            for prefix in 0..=count {
                let mut slots = KernelVec::frame_slots_on_stack(count);
                for (i, slot) in slots.iter_mut().enumerate() {
                    *slot = if i >= prefix && (i - prefix).is_multiple_of(2) {
                        Zval::Str(owner.clone())
                    } else {
                        Zval::Long(i as i64)
                    };
                }
                let base = slots.as_ptr();
                drop(slots);
                assert_eq!(owner.rc_count(), 1);
                let reused = KernelVec::frame_slots_on_stack(count);
                assert_eq!(reused.as_ptr(), base);
                assert!(reused.iter().all(Zval::is_undef));
            }
        }
    }

    #[test]
    fn slot_cleanup_distinguishes_permanent_strings_from_counted_interned_views() {
        use crate::zval::ZStr;

        let _request = crate::RequestGuard::begin();
        let text = ZStr::from_slice(b"held");
        let byte = ZStr::one_byte(0xff);
        let before = byte.rc_count();
        for stack in [true, false] {
            let mut slots = if stack {
                KernelVec::try_stack_capacity(6).unwrap()
            } else {
                KernelVec::with_capacity(6)
            };
            // Exercise both sides of the transition to guarded cleanup.
            slots.push(Zval::Str(byte.clone()));
            slots.push(Zval::Str(ZStr::interned(text.rc())));
            slots.push(Zval::str("final owner"));
            slots.push(Zval::Str(ZStr::interned_empty()));
            slots.push(Zval::Str(byte.clone()));
            slots.push(Zval::Str(ZStr::interned(text.rc())));
            assert_eq!(text.rc_count(), 3);
            slots.clear_zvals_fast();
            assert_eq!(text.rc_count(), 1);
            assert_eq!(byte.rc_count(), before);
            slots.resize_undef(6, true);
            assert!(slots.iter().all(Zval::is_undef));
        }
    }

    #[test]
    fn stack_reset_rechecks_repeated_owners_before_final_release() {
        use crate::array::{ArrayHandle, ZArray};
        use crate::zval::ZStr;

        let _request = crate::RequestGuard::begin();
        let text = ZStr::from_slice(b"payload");
        let array = ArrayHandle::new(ZArray::from_list(vec![Zval::Str(text.clone())]));
        let weak = ArrayHandle::downgrade(&array);
        let mut slots = [
            Zval::Str(text.clone()),
            Zval::Arr(array.clone()),
            Zval::Arr(array),
            Zval::Str(text.clone()),
            Zval::Long(42),
        ];
        reset_stack_values(&mut slots);
        assert!(slots.iter().all(Zval::is_undef));
        assert_eq!(weak.strong_count(), 0);
        assert_eq!(text.rc_count(), 1);
    }

    #[test]
    fn stack_reset_finds_owners_next_to_undefined_suffixes() {
        let _request = crate::RequestGuard::begin();
        let owner = crate::zval::ZStr::from_slice(b"shared");
        for count in [31, 32, 33, 63, 64, 65, 512] {
            for index in 0..count {
                let mut slots = KernelVec::frame_slots_on_stack(count);
                slots[index] = Zval::Str(owner.clone());
                drop(slots);
                assert_eq!(owner.rc_count(), 1);
                let reused = KernelVec::frame_slots_on_stack(count);
                assert!(reused.iter().all(Zval::is_undef));
            }
        }
    }

    #[test]
    fn kernel_vec_push_pop_retain_split_and_iter() {
        let mut v = KernelVec::new();
        for i in 0..32u64 {
            v.push(i);
        }
        assert_eq!(v.len(), 32);
        assert_eq!(v.pop(), Some(31));
        v.retain(|x| x % 2 == 0);
        assert_eq!(
            v.as_slice(),
            &[0, 2, 4, 6, 8, 10, 12, 14, 16, 18, 20, 22, 24, 26, 28, 30]
        );
        let tail = v.split_off(8);
        assert_eq!(v.len(), 8);
        assert_eq!(tail.len(), 8);
        let collected: Vec<u64> = tail.into_iter_owned().rev().collect();
        assert_eq!(collected, vec![30, 28, 26, 24, 22, 20, 18, 16]);
    }
}
