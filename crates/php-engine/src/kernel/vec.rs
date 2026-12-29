//! Request-heap-backed contiguous growable array (`KernelVec<T>`).
//!
//! Small buffers (`<= 3072` bytes, `align <= 8`) are allocated directly from
//! [`crate::kernel::heap`] size-classed slabs in O(1) time (~1.5 ns, zero OS
//! `malloc`/`free`). Logical capacity belongs to the allocating request
//! whether the storage uses a slab, a large block or an over-aligned layout.

use std::alloc::{Layout, alloc, dealloc, handle_alloc_error};
use std::cell::Cell;
use std::marker::PhantomData;
use std::num::NonZeroU32;
use std::ops::{Deref, DerefMut};
use std::ptr::{self, NonNull};
use std::slice;

use crate::heap_allocation::SlabAllocation;
use crate::value_buffer::ValueBuffer;
use crate::zval::Zval;

use super::heap::{
    LARGE_BIN, alloc_charged_on, alloc_storage_from, free_bytes, release_buffer, slab_accounting,
};
use super::stack::{alloc_frame_slots, free_frame_slots};

const FLAG_PACKED: u8 = 1 << 0;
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

// Eight packed slots and the first four mixed buckets use the same
// physical slab. Keep their different logical charges through allocation.
const INITIAL_TABLE_BYTES: usize = 8 * size_of::<crate::array_storage::ArraySlot<Zval>>();

#[inline(never)]
fn first_table_slab<const PACKED: bool>(heap: &crate::mem::HeapAccounting) -> (NonNull<u8>, u64) {
    // SAFETY: callers require at most 8-byte alignment and this size fits a slab.
    const { assert!(INITIAL_TABLE_BYTES <= super::heap::MAX_SMALL_SIZE) };
    let (ptr, _, _, epoch) = unsafe { alloc_charged_on(heap, INITIAL_TABLE_BYTES, PACKED, PACKED) };
    (ptr, epoch)
}

/// Resolve the heap before entering the shared allocator so copies and
/// fresh buffers use the same allocation and accounting code.
#[inline(always)]
fn first_buffer(
    bytes: usize,
    packed: bool,
    source: Option<&crate::mem::HeapAccounting>,
) -> (NonNull<u8>, u8, SlabAllocation) {
    let raw = crate::mem::take_slab_raw();
    let (ptr, bin, epoch) = if bytes == INITIAL_TABLE_BYTES && (packed || !raw) {
        // Ordinary raw allocations must retain their one-shot charge below.
        let allocate = |heap: &crate::mem::HeapAccounting| {
            if packed {
                first_table_slab::<true>(heap)
            } else {
                first_table_slab::<false>(heap)
            }
        };
        let (ptr, epoch) = match source {
            Some(heap) => allocate(heap),
            None => crate::mem::with_heap(allocate),
        };
        (
            ptr,
            super::heap::size_to_bin(INITIAL_TABLE_BYTES).unwrap(),
            epoch,
        )
    } else {
        // Packed storage always uses raw charging. For ordinary vectors the
        // one-shot raw marker exists only under the allocation observer.
        let allocate = |heap: &crate::mem::HeapAccounting| {
            if packed {
                first_buffer_on::<true, true>(heap, bytes)
            } else if raw {
                first_buffer_on::<false, true>(heap, bytes)
            } else {
                first_buffer_on::<false, false>(heap, bytes)
            }
        };
        let (ptr, metadata) = match source {
            Some(heap) => allocate(heap),
            None => crate::mem::with_heap(allocate),
        };
        (ptr, metadata as u8, metadata >> 8)
    };
    let ticket =
        SlabAllocation::from_charged_epoch(epoch, packed, raw, ptr.as_ptr() as usize, bytes);
    (ptr, bin, ticket)
}

/// Return the pointer and one word of metadata so the caller can construct
/// the six-byte ticket directly in the vector. Slab epochs occupy 46 bits.
#[inline(never)]
fn first_buffer_on<const PACKED: bool, const RAW: bool>(
    heap: &crate::mem::HeapAccounting,
    bytes: usize,
) -> (NonNull<u8>, u64) {
    // SAFETY: callers check the byte count and require at most 8-byte alignment.
    let (ptr, bin, _, epoch) = unsafe { alloc_charged_on(heap, bytes, PACKED, RAW) };
    debug_assert!(epoch <= u64::MAX >> 8);
    (ptr, (epoch << 8) | u64::from(bin))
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
        self.reserve_exact_from(additional, None);
    }

    #[inline(always)]
    fn reserve_exact_from(&mut self, additional: usize, source: Option<&Self>) {
        if additional > self.capacity().saturating_sub(self.len) {
            if size_of::<T>() != 0 && self.bin == UNALLOCATED_BIN && align_of::<T>() <= 8 {
                debug_assert_eq!((self.len, self.cap), (0, 0));
                let bytes = additional
                    .checked_mul(size_of::<T>())
                    .expect("allocation overflow");
                assert!(bytes <= isize::MAX as usize, "allocation overflow");
                // SAFETY: a borrowed vector retains its tagged allocation.
                let local = source.and_then(|v| unsafe { slab_accounting(&v.ptr, v.bin) });
                let (ptr, bin, ticket) = first_buffer(bytes, self.flags & FLAG_PACKED != 0, local);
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
        let (new_ptr, new_bin, initial_alloc_ticket) = if initial_slab_alloc {
            let (raw, bin, ticket) = first_buffer(bytes, self.flags & FLAG_PACKED != 0, None);
            (raw.cast::<T>(), bin, Some(ticket))
        } else if align_of::<T>() <= 8 {
            // SAFETY: the original heap buffer stays live through the copy.
            let source = unsafe { slab_accounting(&self.ptr, self.bin) };
            let (raw, bin, _) = unsafe { alloc_storage_from::<false>(bytes, source) };
            (raw.cast::<T>(), bin, None)
        } else {
            let layout = Layout::from_size_align(bytes, align_of::<T>()).expect("valid layout");
            let _metadata = crate::mem::pause();
            let raw = unsafe { alloc(layout) };
            let Some(ptr) = NonNull::new(raw) else {
                handle_alloc_error(layout);
            };
            (ptr.cast::<T>(), LARGE_BIN, None)
        };

        let old_ptr = self.ptr;
        let old_cap = self.cap;
        let old_bin = self.bin;

        if self.len != 0 {
            unsafe {
                ptr::copy_nonoverlapping(old_ptr.as_ptr(), new_ptr.as_ptr(), self.len);
            }
        }

        self.ptr = new_ptr;
        self.cap = target_cap;
        self.bin = new_bin;
        self.flags &= !FLAG_UNDEF_TAIL;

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
                    free_backing::<T>(old_ptr, old_bin, old_cap);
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

    #[inline(always)]
    pub(crate) fn into_iter_owned(self) -> KernelIntoIter<T> {
        // Transfer the whole reservation, including the charge. The iterator
        // owns every live element and will release the backing on unwind.
        let mut source = std::mem::ManuallyDrop::new(self);
        KernelIntoIter {
            ptr: source.ptr,
            start: 0,
            end: source.len,
            cap: source.cap,
            bin: source.bin,
            allocation: std::mem::take(&mut source.allocation),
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
            // Stack slots must already be Undef. Retired heap properties
            // can also leave scalars or permanent strings because growth
            // initializes every slot.
            // Never restore a tail flag already cleared by an earlier move.
            debug_assert!(if self.is_on_stack() {
                self[used..].iter().all(Zval::is_undef)
            } else {
                self[used..].iter().all(inert_slot)
            });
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
                skip_undef_groups(live)
            };
            reset_slot_owners::<false>(live, |_, _| {});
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
    /// hole, non-owning inline scalar or permanent string.
    #[inline(always)]
    pub(crate) fn clear_scalars_no_drop(&mut self) {
        debug_assert!(
            self.as_slice()
                .iter()
                .all(|slot| slot.is_hole() || inert_slot(slot))
        );
        self.len = 0;
    }

    /// Bulk-copy a packed scalar-only slot vector with a single `memcpy` and
    /// zero per-element branching. Caller guarantees every slot is an inline
    /// scalar, permanent string or hole (never `Repr::Read` or an owning `Zval`).
    #[inline]
    pub(crate) fn clone_packed_scalars_memcpy(&self, capacity: usize) -> Self {
        debug_assert!(capacity >= self.len);
        let mut out = Self::new();
        out.set_packed_flag(true);
        out.reserve_exact_from(capacity, Some(self));
        let len = self.len;
        if len > 0 {
            unsafe {
                ptr::copy_nonoverlapping(self.ptr.as_ptr(), out.ptr.as_ptr(), len);
            }
            out.len = len;
        }
        out
    }

    /// Copy owning slots in one pass. Each slot copy retains its owner
    /// before writing the slot bytes. Only the completed prefix is live
    /// if an invariant check fails.
    #[inline]
    pub(crate) fn clone_packed_no_refs_memcpy(&self, capacity: usize) -> Self {
        debug_assert!(capacity >= self.len);
        let mut out = Self::new();
        out.set_packed_flag(true);
        out.reserve_exact_from(capacity, Some(self));
        out.extend_exact(self.iter().map(|slot| slot.copy_inline()));
        out
    }
}

#[cfg(all(
    not(target_os = "wasi"),
    any(target_arch = "aarch64", target_arch = "x86_64")
))]
impl crate::owned_vec::OwnedVec<crate::array::Bucket> {
    // The removal adapter forwards one position word. A bucket offset
    // always fits isize, leaving the top bit free to request value retains.
    const RETAIN_VALUES: usize = 1 << (usize::BITS - 1);

    #[inline(always)]
    pub(crate) fn clone_hash_inline_removing(&self, capacity: usize, pos: usize) -> Self {
        self.clone_hash_scalars_removing(capacity, pos | Self::RETAIN_VALUES)
    }
}

impl KernelVec<crate::array::Bucket> {
    /// Only inline string keys own storage in an unpromoted scalar table.
    #[inline]
    pub(crate) fn clear_keys_only_no_val_drop(&mut self) {
        struct RemainingBuckets<'a>(slice::IterMut<'a, crate::array::Bucket>);

        impl Drop for RemainingBuckets<'_> {
            fn drop(&mut self) {
                let suffix = std::mem::take(&mut self.0).into_slice();
                // SAFETY: only the unvisited suffix still owns its buckets.
                unsafe { ptr::drop_in_place(suffix) };
            }
        }

        let len = std::mem::take(&mut self.len);
        // SAFETY: the vector retains the allocation but no longer owns
        // any elements. Advance past each key before its final release.
        let buckets = unsafe { slice::from_raw_parts_mut(self.ptr.as_ptr(), len) };
        let mut remaining = RemainingBuckets(buckets.iter_mut());
        while let Some(bucket) = remaining.0.as_slice().first() {
            // Validate before advancing so an invariant failure also
            // releases the offending bucket.
            debug_assert!(bucket.val.is_hole() || inert_slot(&bucket.val));
            debug_assert!(bucket.key.is_inline_key());
            let bucket = remaining.0.next().unwrap();
            if let Some(key) = bucket.key.counted_string_key() {
                // SAFETY: this count belongs to the retired bucket alone.
                // Repeated keys must observe the preceding decrements.
                unsafe { key.release_key() };
            }
        }
        std::mem::forget(remaining);
    }

    /// Scalar values need no retain. Copy their representation in bulk and
    /// publish each bucket after retaining its key.
    #[inline]
    pub(crate) fn clone_hash_scalars(&self, capacity: usize) -> Self {
        let mut out = Self::new();
        out.reserve_exact_from(capacity.max(self.len), Some(self));
        // SAFETY: the reservation covers the slice. The copied bytes stay
        // outside the live prefix until the corresponding retains succeed.
        unsafe { ptr::copy_nonoverlapping(self.ptr.as_ptr(), out.ptr.as_ptr(), self.len) };
        for bucket in self.as_slice() {
            // Validate the inline representation once, including integer
            // and permanent keys that need no retain.
            if let crate::array::Key::Str(text) = bucket.key.inline_key()
                && let Some(key) = text.counted()
            {
                key.retain();
            }
            out.len += 1;
        }
        out
    }

    /// Bulk-copy a scalar-valued hash table while omitting bucket `skip`,
    /// preserving bucket indices with a hole at `skip` and never retaining
    /// the deleted key.
    #[cfg(all(
        not(target_os = "wasi"),
        any(target_arch = "aarch64", target_arch = "x86_64")
    ))]
    #[inline(always)]
    pub(crate) fn clone_hash_scalars_removing(&self, capacity: usize, skip: usize) -> Self {
        const RETAIN: usize = crate::owned_vec::OwnedVec::<crate::array::Bucket>::RETAIN_VALUES;
        if skip & RETAIN != 0 {
            return self.clone_hash_inline_removing(capacity, skip & !RETAIN);
        }
        assert!(skip < self.len);
        let mut out = Self::new();
        out.reserve_exact_from(capacity.max(self.len), Some(self));
        // SAFETY: the reservation covers the slice. Copy all bytes in one bulk
        // copy and install the hole at `skip` before publishing retained slots.
        unsafe {
            ptr::copy_nonoverlapping(self.ptr.as_ptr(), out.ptr.as_ptr(), self.len);
            ptr::write(out.ptr.as_ptr().add(skip), crate::array::Bucket::hole());
        }
        let slice = self.as_slice();
        for bucket in &slice[..skip] {
            if let crate::array::Key::Str(text) = bucket.key.inline_key()
                && let Some(key) = text.counted()
            {
                key.retain();
            }
            out.len += 1;
        }
        out.len += 1;
        for bucket in &slice[skip + 1..] {
            if let crate::array::Key::Str(text) = bucket.key.inline_key()
                && let Some(key) = text.counted()
            {
                key.retain();
            }
            out.len += 1;
        }
        out
    }

    /// Copy only the surviving runs. An interior hole keeps physical
    /// offsets stable, while a removed final bucket needs no replacement.
    #[cfg(all(
        not(target_os = "wasi"),
        any(target_arch = "aarch64", target_arch = "x86_64")
    ))]
    #[inline]
    fn clone_hash_inline_removing(&self, capacity: usize, pos: usize) -> Self {
        let (before, rest) = self.as_slice().split_at(pos);
        let after = &rest[1..];
        let out_len = if after.is_empty() { pos } else { self.len };
        let mut out = Self::new();
        out.reserve_exact_from(capacity.max(out_len), Some(self));
        let dst = out.ptr.as_ptr();
        // SAFETY: the fresh allocation covers both runs and the intervening
        // hole, if any. Until published below the copies own no counts.
        unsafe {
            ptr::copy_nonoverlapping(before.as_ptr(), dst, before.len());
            if !after.is_empty() {
                dst.add(pos).write(crate::array::Bucket::hole());
                ptr::copy_nonoverlapping(after.as_ptr(), dst.add(pos + 1), after.len());
            }
        }
        // Only the completed prefix may be dropped if a retain unwinds.
        for bucket in before {
            retain_inline_bucket(bucket);
            out.len += 1;
        }
        if !after.is_empty() {
            out.len += 1;
            for bucket in after {
                retain_inline_bucket(bucket);
                out.len += 1;
            }
        }
        out
    }

    /// Copy the representation once. Until the retain pass publishes a
    /// bucket, its bytes are outside the live prefix and own nothing.
    #[inline]
    pub(crate) fn clone_hash_no_refs_memcpy(&self, capacity: usize) -> Self {
        let mut out = Self::new();
        out.reserve_exact_from(capacity.max(self.len), Some(self));
        // SAFETY: the fresh allocation covers all buckets. Each iteration
        // validates both slots and acquires their owners before advancing len.
        unsafe { ptr::copy_nonoverlapping(self.ptr.as_ptr(), out.ptr.as_ptr(), self.len) };
        for bucket in self.as_slice() {
            retain_inline_bucket(bucket);
            out.len += 1;
        }
        out
    }
}

// Keep the key as an unwind guard until the value retain succeeds. In
// particular, a checked strong-count increment can fail. Forgetting the
// copies transfers their counts to the matching bucket bytes. copy_inline
// also rejects promoted versions and preserves holes independently of Undef.
#[inline(always)]
fn retain_inline_bucket(bucket: &crate::array::Bucket) {
    let key = bucket.key.inline_key().clone();
    std::mem::forget(bucket.val.copy_inline());
    std::mem::forget(key);
}

/// A compacting copy of an unpromoted scalar table retains only its keys.
#[inline(always)]
pub(crate) fn clone_scalar_bucket(bucket: crate::array::ScalarBucket<'_>) -> crate::array::Bucket {
    let bucket = bucket.get();
    debug_assert!(inert_slot(&bucket.val));
    if let Some(key) = bucket.key.counted_string_key() {
        key.retain();
    }
    // SAFETY: the scalar table invariant excludes shared versions and
    // owning values. The only possible owner just acquired its count.
    unsafe { ptr::read(bucket) }
}

/// Copy a complete slot after obtaining the same owner as `Zval::clone`.
/// This keeps scalar tags and payloads together when filling a property table.
#[inline(always)]
pub(crate) fn clone_slot(value: &Zval) -> Zval {
    copy_slot(value, SlotCopy::Value)
}

/// Scalar defaults require only a slot copy. Keep the full owner dispatch
/// out of each of the unrolled inline property initializers.
#[inline(always)]
pub(crate) fn clone_default_slot(value: &Zval) -> Zval {
    copy_slot(value, SlotCopy::Default)
}

/// Keep reference separation and uncommon owners out of the mapped
/// property copy loop. Non-reference slots use the same copy as defaults.
#[inline(always)]
pub(crate) fn clone_separated_slot(value: &Zval) -> Zval {
    copy_slot(value, SlotCopy::Separate)
}

#[inline(never)]
fn clone_other_property(value: &Zval) -> Zval {
    if let Zval::Ref(reference) = value
        && reference.refcount() == 1
    {
        return reference.get();
    }
    clone_slot(value)
}

#[inline(never)]
fn retain_default(value: &Zval) {
    crate::object::ZObj::mark_shared_source(value);
    bump_zval_refcount(value);
}

enum SlotCopy {
    Value,
    Default,
    Separate,
}

#[inline(always)]
fn copy_slot(value: &Zval, mode: SlotCopy) -> Zval {
    // String flags occupy a range of tags. Peel that range off first so
    // the adjacent scalar tags can be tested without decoding the flags.
    if let Zval::Str(text) = value {
        std::mem::forget(text.clone());
    } else if !scalar_slot(value) {
        if let Zval::Arr(array) = value {
            // Array defaults share their table even with nested references.
            std::mem::forget(array.clone());
        } else {
            match mode {
                SlotCopy::Separate => return clone_other_property(value),
                SlotCopy::Default => retain_default(value),
                SlotCopy::Value => bump_zval_refcount(value),
            }
        }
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
unsafe fn free_backing<T>(ptr: NonNull<T>, bin: u8, cap: usize) {
    if size_of::<T>() == 0 || cap == 0 || bin == UNALLOCATED_BIN {
        return;
    }
    let bytes = cap * size_of::<T>();
    if align_of::<T>() > 8 {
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

#[inline(always)]
fn inert_slot(slot: &Zval) -> bool {
    scalar_slot(slot) || matches!(slot, Zval::Str(text) if text.counted().is_none())
}

/// Skip whole groups of unused temporaries. At most three trailing
/// undefined slots remain for the caller to trim or clear.
#[inline(always)]
fn skip_undef_groups(slots: &mut [Zval]) -> &mut [Zval] {
    let mut rest = slots;
    while let [prefix @ .., a, b, c, d] = &*rest
        && a.is_undef() & b.is_undef() & c.is_undef() & d.is_undef()
    {
        let used = prefix.len();
        rest = &mut rest[..used];
    }
    rest
}

// Move only the active payload. Clear its tag before dropping the
// owner so the slot stays valid even when destruction unwinds.
macro_rules! take_slot_owner {
    ($slot:ident, $owner:ident) => {{
        // SAFETY: the match borrows the initialized payload exclusively.
        // No operation can unwind between the move and the overwrite.
        let owner = unsafe { ptr::read($owner) };
        unsafe { ptr::write($slot, Zval::Undef) };
        owner
    }};
}

/// Retire the prefix that needs no PHP callbacks.
/// Check each count at its turn: two arguments may be the last two owners
/// of the same payload. Moved tails belong to the reservation owner.
#[inline(always)]
pub(crate) fn reset_stack_values(slots: &mut [Zval]) {
    let owners = reset_stack_prefix(slots);
    if !owners.is_empty() {
        reset_stack_owners(owners, None);
    }
}

/// The tracked part of a frame prefix, including a full 128-slot prefix.
pub(crate) fn mask_low(len: usize) -> u128 {
    if len >= u128::BITS as usize {
        u128::MAX
    } else {
        (1u128 << len) - 1
    }
}

/// Retire a single slot that may own an allocation, using the fast inline
/// release paths for strings, shared/scalar arrays, and buffered shared
/// objects before falling back to general destruction.
#[inline(always)]
fn release_owner_slot<const STACK: bool>(slot: &mut Zval) {
    if inert_slot(slot) {
        if STACK {
            // SAFETY: scalars and permanent strings have no destructor.
            unsafe { ptr::write(slot, Zval::Undef) };
        }
        return;
    }
    match slot {
        Zval::Str(text) => {
            let owner = std::mem::ManuallyDrop::new(take_slot_owner!(slot, text));
            let counted = owner.counted().expect("permanent strings are inert");
            // SAFETY: owner holds the slot's one count and skips Drop.
            unsafe { counted.release_key() };
        }
        Zval::Arr(array) if crate::array::ArrayHandle::strong_count(array) > 1 => {
            // SAFETY: another owner keeps the array alive.
            unsafe { ptr::drop_in_place(array) };
            // SAFETY: payload has been released; restore Undef without re-dropping.
            unsafe { ptr::write(slot, Zval::Undef) };
        }
        Zval::Arr(array) if array.has_only_scalars() => {
            drop_scalar_array(take_slot_owner!(slot, array));
        }
        Zval::Obj(object) if object.is_buffered_and_shared() => {
            // SAFETY: consumes only the slot's count; cannot run a destructor.
            unsafe { ptr::read(object) }.drop_borrow();
            // SAFETY: payload has been released; restore Undef without re-dropping.
            unsafe { ptr::write(slot, Zval::Undef) };
        }
        Zval::Obj(object) if object.refcount() > 1 => {
            drop_shared_unbuffered_obj(take_slot_owner!(slot, object));
        }
        Zval::Ref(reference) if reference.0.gc_idx.get() != 0 && reference.refcount() > 1 => {
            // SAFETY: the reference is already rooted and remains live.
            unsafe { ptr::drop_in_place(reference) };
            // SAFETY: payload has been released; restore Undef without re-dropping.
            unsafe { ptr::write(slot, Zval::Undef) };
        }
        Zval::Ref(reference) if reference.refcount() > 1 => {
            drop_shared_ref(take_slot_owner!(slot, reference));
        }
        Zval::Arr(array) => drop(take_slot_owner!(slot, array)),
        Zval::Obj(object) => drop(take_slot_owner!(slot, object)),
        Zval::Ref(reference) => drop(take_slot_owner!(slot, reference)),
        _ => drop_rare_slot(std::mem::take(slot)),
    }
}

/// Retire only possible owners, in slot order. Stack reservations are handed
/// out already initialized, so even a proven scalar needs an Undef store.
/// Heap growth initializes each slot and can skip scalar runs entirely.
fn reset_masked<const STACK: bool>(slots: &mut [Zval], rc_mask: u128) {
    let slots = if STACK && slots.len() > 4 {
        trim_undef_tail(slots)
    } else {
        slots
    };
    let tracked = slots.len().min(u128::BITS as usize);
    let owners = rc_mask & mask_low(tracked);
    let (prefix, tail) = slots.split_at_mut(tracked);
    if owners == 0 {
        debug_assert!(prefix.iter().all(scalar_slot));
        if STACK {
            for scalar in prefix {
                // SAFETY: every slot in prefix is proven scalar.
                unsafe { ptr::write(scalar, Zval::Undef) };
            }
        }
        if !tail.is_empty() {
            reset_stack_values(tail);
        }
        return;
    }
    let owner_end = (u128::BITS - owners.leading_zeros()) as usize;
    let (owner_prefix, scalar_suffix) = prefix.split_at_mut(owner_end);
    debug_assert!(scalar_suffix.iter().all(scalar_slot));
    if STACK {
        for scalar in scalar_suffix {
            // SAFETY: every slot beyond the highest owner bit is proven scalar.
            unsafe { ptr::write(scalar, Zval::Undef) };
        }
    }
    // Guard both halves until all earlier drops have completed.
    let tail_guard = Remaining(tail.iter_mut());
    let mut remaining = Remaining(owner_prefix.iter_mut());
    let mut start = 0;
    if owner_end <= u64::BITS as usize {
        let mut bits = owners as u64;
        while bits != 0 {
            let index = bits.trailing_zeros() as usize;
            let gap = index - start;
            let slot = if STACK {
                for scalar in remaining.0.by_ref().take(gap) {
                    debug_assert!(scalar_slot(scalar));
                    // SAFETY: slot is proven scalar and holds no allocation.
                    unsafe { ptr::write(scalar, Zval::Undef) };
                }
                remaining.0.next()
            } else {
                debug_assert!(remaining.0.as_slice()[..gap].iter().all(scalar_slot));
                remaining.0.nth(gap)
            };
            release_owner_slot::<STACK>(slot.unwrap());
            bits &= bits - 1;
            start = index + 1;
        }
    } else {
        let mut bits = owners;
        while bits != 0 {
            let index = bits.trailing_zeros() as usize;
            let gap = index - start;
            let slot = if STACK {
                for scalar in remaining.0.by_ref().take(gap) {
                    debug_assert!(scalar_slot(scalar));
                    // SAFETY: slot is proven scalar and holds no allocation.
                    unsafe { ptr::write(scalar, Zval::Undef) };
                }
                remaining.0.next()
            } else {
                debug_assert!(remaining.0.as_slice()[..gap].iter().all(scalar_slot));
                remaining.0.nth(gap)
            };
            release_owner_slot::<STACK>(slot.unwrap());
            bits &= bits - 1;
            start = index + 1;
        }
    }
    std::mem::forget(remaining);
    std::mem::forget(tail_guard);
    // Slots outside the proof always follow ordinary guarded cleanup.
    if !tail.is_empty() {
        reset_stack_values(tail);
    }
}

pub(crate) fn reset_stack_values_masked(slots: &mut [Zval], rc_mask: u128) {
    reset_masked::<true>(slots, rc_mask);
}

/// Consume a stack reservation whose live prefix is proven scalar (no owners).
#[inline(never)]
pub(crate) fn release_scalar_stack_frame(slots: &mut ValueBuffer, used: usize) {
    slots.clamp_frame_len(used);
    let mut frame = std::mem::take(slots);
    if frame.is_on_stack() {
        let live = if frame.len() > 4 {
            trim_undef_tail(&mut frame)
        } else {
            &mut frame[..]
        };
        for scalar in live {
            debug_assert!(scalar_slot(scalar));
            // SAFETY: every slot in the prefix is proven scalar.
            unsafe { ptr::write(scalar, Zval::Undef) };
        }
    } else {
        debug_assert!(frame.iter().all(scalar_slot));
    }
    frame.clamp_frame_len(0);
}

/// Consume the reservation, leaving the caller an empty buffer. As for
/// clamp_frame_len, the suffix beyond used must already be retired.
#[inline(never)]
pub(crate) fn release_stack_frame_masked(slots: &mut ValueBuffer, used: usize, rc_mask: u128) {
    slots.clamp_frame_len(used);
    let mut frame = std::mem::take(slots);
    if frame.is_on_stack() {
        reset_stack_values_masked(&mut frame, rc_mask);
    } else {
        reset_masked::<false>(&mut frame, rc_mask);
    }
    // Keep the original owner through unwind. Its normal drop also resets
    // any moved, uninitialized tail outside the live slice.
    frame.clamp_frame_len(0);
}

// A private, unpromoted scalar table can only free strings and storage.
// Keep the final header and bucket cleanup out of the shared-owner loop.
#[inline(never)]
fn drop_scalar_array(array: crate::array::ArrayHandle) {
    drop(array);
}

// Non-final releases may buffer a possible root. Overflow only requests a
// safepoint. Keep collector access out of the already-buffered paths.
#[inline(never)]
fn drop_shared_unbuffered_obj(object: crate::object::ZObj) {
    drop(object);
}

#[inline(never)]
fn drop_shared_ref(reference: crate::zval::ZRef) {
    drop(reference);
}

#[inline(always)]
fn trim_undef_tail(slots: &mut [Zval]) -> &mut [Zval] {
    match slots {
        [prefix @ .., Zval::Undef] => {
            let mut tail = skip_undef_groups(prefix);
            while let [rest @ .., Zval::Undef] = tail {
                tail = rest;
            }
            tail
        }
        _ => slots,
    }
}

/// Return the range requiring guarded cleanup. Neither the cleared prefix
/// nor the untouched suffix can own a value when this returns.
#[inline(always)]
fn reset_stack_prefix(slots: &mut [Zval]) -> &mut [Zval] {
    // Short frames need only the forward pass unless we reach a guarded
    // owner. Long frames can skip whole groups of unused temporaries.
    let short = slots.len() <= 4;
    let live = reset_stack_live(if short { slots } else { trim_undef_tail(slots) });
    if short && !live.is_empty() {
        trim_undef_tail(live)
    } else {
        live
    }
}

// After the first guarded release the suffix has already been trimmed.
#[inline(always)]
fn reset_stack_live(mut live: &mut [Zval]) -> &mut [Zval] {
    while let Some(slot) = live.first_mut() {
        // Permanent string tags adjoin the scalar range. Neither needs
        // a payload load, even when interleaved with counted strings.
        if !inert_slot(slot) {
            match slot {
                Zval::Str(text) => {
                    // Detach before releasing the allocation. The same counted
                    // release as a retired key decrements shared owners inline
                    // and calls the finalizer only for the last occurrence.
                    let owner = std::mem::ManuallyDrop::new(take_slot_owner!(slot, text));
                    let counted = owner.counted().expect("permanent strings are inert");
                    // SAFETY: owner holds the slot's one count and skips Drop.
                    unsafe { counted.release_key() };
                    live = &mut live[1..];
                    continue;
                }
                Zval::Arr(array) if crate::array::ArrayHandle::strong_count(array) > 1 => {
                    // SAFETY: another owner keeps the array alive.
                    unsafe { ptr::drop_in_place(array) };
                }
                Zval::Arr(array) if array.has_only_scalars() => {
                    drop_scalar_array(take_slot_owner!(slot, array));
                    live = &mut live[1..];
                    continue;
                }
                Zval::Obj(object) if object.is_buffered_and_shared() => {
                    // SAFETY: this consumes only the slot's count. No destructor
                    // or root notification can run before the overwrite below.
                    unsafe { ptr::read(object) }.drop_borrow();
                }
                Zval::Obj(object) if object.refcount() > 1 => {
                    drop_shared_unbuffered_obj(take_slot_owner!(slot, object));
                    live = &mut live[1..];
                    continue;
                }
                Zval::Ref(reference)
                    if reference.0.gc_idx.get() != 0 && reference.refcount() > 1 =>
                {
                    // SAFETY: the reference is already rooted and remains live.
                    unsafe { ptr::drop_in_place(reference) };
                }
                Zval::Ref(reference) if reference.refcount() > 1 => {
                    drop_shared_ref(take_slot_owner!(slot, reference));
                    live = &mut live[1..];
                    continue;
                }
                _ => return live,
            }
        }
        // SAFETY: the slot was scalar or its non-final release completed
        // without unwinding. Overwrite it without running drop glue again.
        unsafe { ptr::write(slot, Zval::Undef) };
        live = &mut live[1..];
    }
    live
}

/// The first slot requires general destruction. Guard its suffix only
/// across that release, then recheck aliases with the same inline count
/// tests used at frame entry. The reservation outlives every suffix guard.
#[inline(never)]
fn reset_stack_owners(mut slots: &mut [Zval], _reservation: Option<StackFreeGuard>) {
    while let Some((first, tail)) = slots.split_first_mut() {
        let remaining = Remaining(tail.iter_mut());
        // The prefix handled all strings, scalars and non-final handles.
        // Move only the active payload and clear its slot before callbacks.
        match first {
            Zval::Arr(array) => drop(take_slot_owner!(first, array)),
            Zval::Obj(object) => drop(take_slot_owner!(first, object)),
            Zval::Ref(reference) => drop(take_slot_owner!(first, reference)),
            _ => drop_rare_slot(std::mem::take(first)),
        }
        std::mem::forget(remaining);
        slots = reset_stack_live(tail);
    }
}

/// Retire each property once, asking the store to prepare an object
/// before consuming its count. A rejected slot and its suffix remain
/// initialized for ordinary destruction, including on unwind.
#[inline(always)]
pub(crate) fn reset_property_prefix(
    live: &mut [Zval],
    mut prepare: impl FnMut(&crate::object::ZObj) -> bool,
) -> usize {
    for (index, slot) in live.iter_mut().enumerate() {
        if inert_slot(slot) {
            continue;
        }
        match slot {
            Zval::Str(text) => drop(take_slot_owner!(slot, text)),
            Zval::Arr(array)
                if crate::array::ArrayHandle::strong_count(array) > 1
                    || array.has_only_scalars() =>
            {
                drop(take_slot_owner!(slot, array));
            }
            Zval::Obj(object) if prepare(object) => take_slot_owner!(slot, object).drop_borrow(),
            _ => return index,
        }
    }
    live.len()
}

// An unwind must leave every unvisited slot ready for reuse.
struct Remaining<'a>(slice::IterMut<'a, Zval>);

impl Drop for Remaining<'_> {
    fn drop(&mut self) {
        for slot in self.0.by_ref() {
            drop(std::mem::take(slot));
        }
    }
}

/// Clear in slot order, taking ownership before running any destructor.
/// Give a property table its slot index before releasing a reference owner.
/// On unwind, release every remaining owner and restore stack slots to Undef.
#[inline(always)]
pub(crate) fn reset_slot_owners<const ON_STACK: bool>(
    slots: &mut [Zval],
    mut before_ref: impl FnMut(usize, &crate::zval::ZRef),
) {
    // Heap buffers initialize each slot on growth. Only stack reservations
    // must also reset scalar slots before they can be reused.
    let mut remaining = Remaining(slots.iter_mut());
    for (index, slot) in remaining.0.by_ref().enumerate() {
        if inert_slot(slot) {
            if ON_STACK {
                // SAFETY: scalars and permanent strings have no release.
                unsafe { ptr::write(slot, Zval::Undef) };
            }
            continue;
        }
        match slot {
            Zval::Str(text) => drop(take_slot_owner!(slot, text)),
            Zval::Arr(array) => drop(take_slot_owner!(slot, array)),
            Zval::Obj(object) => {
                let owner = take_slot_owner!(slot, object);
                // A buffered object needs no further root notification.
                // The read-release helper rechecks the count for each slot
                // and runs normal destruction on the last handle.
                if owner.gc_idx.get() != 0 {
                    owner.drop_borrow();
                }
            }
            Zval::Ref(reference) => {
                // Keep the current owner live across the source check, but
                // clear its slot even if the check itself unwinds.
                let owner = take_slot_owner!(slot, reference);
                before_ref(index, &owner);
                drop(owner);
            }
            _ => drop_rare_slot(std::mem::take(slot)),
        }
    }
    // Only an unwind can leave an unvisited suffix. Disarm the guard
    // explicitly so normal frame returns need no second iterator walk.
    std::mem::forget(remaining);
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

/// Share the complete stack return path across vector drop sites. A retiring
/// vector need not publish an empty descriptor before handing off ownership.
/// SAFETY: ptr owns cap stack slots with a live prefix of len values.
#[inline(never)]
unsafe fn release_stack_frame(ptr: NonNull<Zval>, len: usize, cap: usize, flags: u8) {
    if flags & FLAG_UNDEF_TAIL == 0 && len != cap {
        // SAFETY: only the prefix is initialized after a move.
        unsafe { release_partial_stack_frame(ptr, 0, len, cap) };
        return;
    }
    // SAFETY: an untouched tail is already Undef, even after clamping.
    let live = unsafe { slice::from_raw_parts_mut(ptr.as_ptr(), len) };
    let reservation = StackFreeGuard { ptr, cap };
    let owners = reset_stack_prefix(live);
    if !owners.is_empty() {
        reset_stack_owners(owners, Some(reservation));
    }
}

impl<T> Drop for KernelVec<T> {
    #[inline(always)]
    fn drop(&mut self) {
        if self.bin == STACK_BIN {
            // SAFETY: only Zval reservations can carry STACK_BIN.
            unsafe { release_stack_frame(self.ptr.cast(), self.len, self.cap, self.flags) };
        } else if self.len != 0 && std::mem::needs_drop::<T>() {
            self.drop_heap();
        } else if self.cap != 0 {
            // A cleared property or bucket buffer has no live owners.
            // Skip the typed slice destructor and its unwind guard.
            drop(self.heap_backing());
        }
    }
}

impl<T> KernelVec<T> {
    // Keep the heap destructor's unwind state off the VM stack return path.
    #[inline(never)]
    fn drop_heap(&mut self) {
        let len = std::mem::take(&mut self.len);
        let guard = self.heap_backing();
        // SAFETY: the guard owns the allocation until slice drop completes,
        // including when an element destructor unwinds.
        unsafe { ptr::drop_in_place(ptr::slice_from_raw_parts_mut(guard.ptr.as_ptr(), len)) };
    }

    #[inline(always)]
    fn heap_backing(&mut self) -> HeapBacking<'_, T> {
        HeapBacking {
            ptr: self.ptr,
            cap: self.cap,
            bin: self.bin,
            allocation: &self.allocation,
        }
    }
}

/// A vector and its consuming iterator own the same backing allocation.
/// Borrow the ticket in place until the last element has been destroyed.
struct HeapBacking<'a, T> {
    ptr: NonNull<T>,
    cap: usize,
    bin: u8,
    allocation: &'a SlabAllocation,
}

impl<T> Drop for HeapBacking<'_, T> {
    #[inline(always)]
    fn drop(&mut self) {
        debug_assert_ne!(self.bin, STACK_BIN);
        // Zero-capacity and zero-sized vectors never acquire a ticket. Every
        // allocation keeps its element type, so alignment selects the same
        // allocator here as in grow_for without a per-buffer flag.
        if self.cap == 0 {
            return;
        }
        debug_assert_ne!(self.bin, UNALLOCATED_BIN);
        let bytes = self.cap * size_of::<T>();
        if align_of::<T>() > 8 {
            let address = self.ptr.as_ptr() as usize;
            unsafe { free_backing(self.ptr, self.bin, self.cap) };
            self.allocation.changed(address, bytes, 0, 0);
        } else {
            // SAFETY: all owners have been retired. The original capacity
            // supplies both the ticket size and the large allocation layout.
            unsafe { release_buffer(self.ptr.cast(), self.bin, bytes, self.allocation) };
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
    #[inline]
    fn drop(&mut self) {
        if self.bin == STACK_BIN {
            // next_back can consume part of the original live prefix.
            unsafe {
                release_partial_stack_frame(self.ptr.cast(), self.start, self.end, self.cap);
            }
            return;
        }
        // Exhausted array walks can release storage directly. A partial
        // walk still owns the middle slice, including on unwind.
        let _backing = HeapBacking {
            ptr: self.ptr,
            cap: self.cap,
            bin: self.bin,
            allocation: &self.allocation,
        };
        if self.start != self.end && std::mem::needs_drop::<T>() {
            // SAFETY: both iterator ends exclude all moved elements.
            unsafe {
                let first = self.ptr.as_ptr().add(self.start);
                ptr::drop_in_place(ptr::slice_from_raw_parts_mut(first, self.end - self.start));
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

/// A worker's accounting key, shared by array storage and the object
/// store. It carries no request epoch and cannot travel between workers.
pub(crate) struct IndexHeap(NonNull<crate::mem::HeapAccounting>);

impl IndexHeap {
    #[inline(always)]
    pub(crate) fn current() -> Self {
        crate::mem::with_heap(|heap| Self(NonNull::from(heap)))
    }

    #[inline(always)]
    pub(crate) fn from_packed(
        slots: &crate::owned_vec::OwnedVec<crate::array_storage::ArraySlot<Zval>>,
    ) -> Option<Self> {
        type Slot = crate::array_storage::ArraySlot<Zval>;
        const { assert!(align_of::<Slot>() <= 8) };
        // Only Zval vectors can use the VM stack. Slot vectors grow
        // monotonically, so their capacity identifies slab storage even
        // after deleting the last element or growing within bin padding.
        if !(1..=super::heap::MAX_SMALL_SIZE / size_of::<Slot>()).contains(&slots.capacity()) {
            return None;
        }
        // SAFETY: the vector retains the slab throughout this lookup.
        Some(Self(unsafe {
            super::heap::packed_slab_accounting(slots.as_ptr().addr())
        }))
    }

    #[inline(always)]
    pub(crate) fn accounting(&self) -> &crate::mem::HeapAccounting {
        // SAFETY: both constructors point to the same destructor-free
        // accounting key, which outlives the store and arrays on this thread.
        unsafe { self.0.as_ref() }
    }
}

impl KernelU64Buf {
    // Probe slots contain only hashes and bucket positions. A separating
    // array write can keep sharing them until it changes the key set or
    // moves a bucket. Slabs have a one-word prefix for the owner count.
    // Keep large allocations private so their request charges and layouts
    // remain independent, including the largest exact-fit slab.
    const PREFIX: usize = size_of::<u64>();
    const MAX_SHARED_LEN: usize = (super::heap::MAX_SMALL_SIZE - Self::PREFIX) / size_of::<u64>();

    #[inline(always)]
    pub(crate) fn slab_heap(&self) -> Option<IndexHeap> {
        // SAFETY: the index owns these tagged probe words for the read.
        unsafe { slab_accounting(&self.ptr, self.bin) }.map(|heap| IndexHeap(NonNull::from(heap)))
    }

    // Return raw storage. Construct the slice owner only after initializing
    // every word, either by filling the table or copying an existing one.
    #[inline]
    fn allocate_words(len: NonZeroU32, source: Option<&Self>) -> (NonNull<u64>, u8) {
        let bytes = (len.get() as usize)
            .checked_mul(size_of::<u64>())
            .filter(|&bytes| bytes <= isize::MAX as usize)
            .expect("array hash index capacity overflow");
        let shared = len.get() as usize <= Self::MAX_SHARED_LEN;
        let size = if shared { bytes + Self::PREFIX } else { bytes };
        // SAFETY: the source retains the probe words, including their
        // optional prefix. Both allocation paths provide u64 alignment.
        let origin = source.and_then(|s| unsafe { slab_accounting(&s.ptr, s.bin) });
        let (raw, bin, _) = unsafe { alloc_storage_from::<true>(size, origin) };
        let mut ptr = raw.cast::<u64>();
        if shared {
            // SAFETY: the prefix is disjoint from the following len words.
            unsafe {
                raw.cast::<Cell<usize>>().as_ptr().write(Cell::new(1));
                ptr = ptr.add(1);
            }
        }
        (ptr, bin)
    }

    #[inline(always)]
    fn owners(&self) -> Option<&Cell<usize>> {
        if self.len() > Self::MAX_SHARED_LEN {
            return None;
        }
        // SAFETY: allocate_words initialized this prefix for exactly these lengths.
        // The thread-local handle keeps it live and slices exclude the count.
        Some(unsafe { self.ptr.sub(1).cast::<Cell<usize>>().as_ref() })
    }

    #[inline]
    pub(crate) fn new_filled(len: u32, fill: u64) -> Self {
        Self::filled_from(len, fill, None)
    }

    /// Rehash while the old probe words still identify the worker's slab.
    #[inline]
    pub(crate) fn filled_from(len: u32, fill: u64, source: Option<&Self>) -> Self {
        let count = NonZeroU32::new(len).expect("hash index requires probe slots");
        let (ptr, bin) = Self::allocate_words(count, source);
        // SAFETY: the allocation reserves exactly this many probe words.
        for i in 0..len as usize {
            unsafe { ptr.as_ptr().add(i).write(fill) };
        }
        Self {
            ptr,
            len: count,
            bin,
        }
    }

    #[inline]
    pub(crate) fn clone_buf(&self) -> Self {
        if let Some(owners) = self.owners() {
            owners.set(
                owners
                    .get()
                    .checked_add(1)
                    .expect("too many hash index owners"),
            );
            Self {
                ptr: self.ptr,
                len: self.len,
                bin: self.bin,
            }
        } else {
            self.copy_buf()
        }
    }

    #[inline]
    pub(crate) fn copy_buf(&self) -> Self {
        self.copy_buf_with(|_| {})
    }

    /// Patch a fresh copy before publishing it, without a COW ownership check.
    #[inline]
    pub(crate) fn copy_buf_with(&self, patch: impl FnOnce(&mut [u64])) -> Self {
        let (ptr, bin) = Self::allocate_words(self.len, Some(self));
        // SAFETY: the new allocation is disjoint and has the same length.
        unsafe { ptr::copy_nonoverlapping(self.ptr.as_ptr(), ptr.as_ptr(), self.len()) };
        let copy = Self {
            ptr,
            len: self.len,
            bin,
        };
        // SAFETY: copy is the sole owner and guards the allocation on unwind.
        patch(unsafe { slice::from_raw_parts_mut(ptr.as_ptr(), self.len()) });
        copy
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
        if self.owners().is_some_and(|owners| owners.get() != 1) {
            self.detach();
        }
        // SAFETY: the slots now have exactly one owner. Its exclusive
        // borrow prevents another clone for the lifetime of this slice.
        unsafe { slice::from_raw_parts_mut(self.ptr.as_ptr(), self.len()) }
    }

    #[inline(never)]
    fn detach(&mut self) {
        *self = self.copy_buf();
    }
}

impl Drop for KernelU64Buf {
    #[inline]
    fn drop(&mut self) {
        let bytes = self.len() * size_of::<u64>();
        if let Some(owners) = self.owners() {
            if owners.get() > 1 {
                owners.set(owners.get() - 1);
                return;
            }
            // SAFETY: this is the last owner of the prefixed allocation.
            unsafe { free_bytes(self.ptr.sub(1).cast(), self.bin, bytes + Self::PREFIX) };
        } else {
            unsafe { free_bytes(self.ptr.cast(), self.bin, bytes) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clearing_scalar_keys_releases_unique_storage_and_each_shared_count() {
        use crate::array::{Bucket, Key};
        use crate::array_storage::ArraySlot;
        use crate::zval::ZStr;

        let _request = crate::RequestGuard::begin();
        let shared = ZStr::from_slice(b"shared");
        let permanent = ZStr::one_byte(0xff);
        let permanent_count = permanent.rc_count();
        let mut buckets = KernelVec::with_capacity(8);
        let base = crate::mem::usage_now();
        let last_two = ZStr::from_slice(b"two owners");
        for key in [
            Key::Str(shared.clone()),
            Key::Str(last_two.clone()),
            Key::Str(ZStr::new(vec![1; 300])),
            Key::Int(-1),
            Key::Str(permanent.clone()),
            Key::Str(last_two),
            Key::Str(ZStr::from_slice(&vec![
                0;
                crate::kernel::heap::MAX_SMALL_SIZE
            ])),
            Key::Str(ZStr::interned(shared.rc())),
        ] {
            buckets.push(Bucket {
                key: ArraySlot::new(key),
                val: ArraySlot::new(Zval::Str(ZStr::interned_empty())),
            });
        }
        assert_eq!(shared.rc_count(), 3);
        buckets.clear_keys_only_no_val_drop();
        assert!(buckets.is_empty());
        assert_eq!(shared.rc_count(), 1);
        assert_eq!(permanent.rc_count(), permanent_count);
        assert_eq!(crate::mem::usage_now(), base);
        buckets.push(Bucket::hole());
        buckets.clear_keys_only_no_val_drop();
    }

    #[cfg(debug_assertions)]
    #[test]
    fn key_clear_unwind_retires_the_unvisited_suffix_once() {
        use crate::array::{Bucket, Key};
        use crate::array_storage::ArraySlot;
        use crate::zval::ZStr;
        use std::panic::{AssertUnwindSafe, catch_unwind};

        let _request = crate::RequestGuard::begin();
        let shared = ZStr::from_slice(b"held");
        for stop in 0..9 {
            let mut buckets = KernelVec::with_capacity(9);
            for _ in 0..9 {
                buckets.push(Bucket {
                    key: ArraySlot::new(Key::Str(shared.clone())),
                    val: ArraySlot::new(Zval::Null),
                });
            }
            // Fail the inline invariant after the preceding releases. The
            // promoted version must remain accessible through its reader.
            let read = buckets[stop].key.read();
            let result = catch_unwind(AssertUnwindSafe(|| buckets.clear_keys_only_no_val_drop()));
            assert!(result.is_err());
            assert!(buckets.is_empty());
            assert_eq!(shared.rc_count(), 2);
            drop(read);
            assert_eq!(shared.rc_count(), 1);
        }
    }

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
    fn inline_hash_copy_retains_each_owner_and_preserves_holes() {
        use crate::array::{ArrayHandle, Bucket, Key, ZArray};
        use crate::array_storage::ArraySlot;
        use crate::class::ClassEntry;
        use crate::object::ZObj;
        use crate::resource::{Resource, ResourceKind};
        use crate::zval::ZStr;
        use std::rc::Rc;

        let _request = crate::RequestGuard::begin();
        let text = ZStr::from_slice(b"shared");
        let permanent = ZStr::one_byte(b'p');
        let permanent_count = permanent.rc_count();
        let array = ArrayHandle::new(ZArray::new());
        let ce = ClassEntry::shared(ClassEntry::placeholder(0, "test".into()));
        let object = ZObj::from_defaults(&ce);
        let resource = Rc::new(Resource::new(1, ResourceKind::Closed));
        let mut buckets = KernelVec::new();
        for (key, value) in [
            (Key::Str(text.clone()), Zval::Str(text.clone())),
            (Key::Str(permanent.clone()), Zval::Arr(array.clone())),
            (Key::Int(-1), Zval::Obj(object.clone())),
            (Key::Int(2), Zval::Resource(resource.clone())),
            (Key::Int(3), Zval::Str(permanent.clone())),
            (Key::Int(4), Zval::Long(7)),
            (Key::Int(5), Zval::Undef),
        ] {
            buckets.push(Bucket {
                key: ArraySlot::new(key),
                val: ArraySlot::new(value),
            });
        }
        buckets.push(Bucket::hole());
        let check = |copies: usize| {
            assert_eq!(text.rc_count(), 1 + 2 * copies);
            assert_eq!(permanent.rc_count(), permanent_count);
            assert_eq!(ArrayHandle::strong_count(&array), 1 + copies);
            assert_eq!(object.refcount(), 1 + copies);
            assert_eq!(Rc::strong_count(&resource), 1 + copies);
        };
        let copy = buckets.clone_hash_no_refs_memcpy(12);
        check(2);
        drop(buckets);
        check(1);
        assert_eq!(copy.len(), 8);
        assert!(matches!(*copy[5].val, Zval::Long(7)));
        assert!(!copy[6].val.is_hole() && copy[6].val.is_undef());
        assert!(copy[7].val.is_hole());
        drop(copy);
        check(0);
    }

    #[cfg(all(
        not(target_os = "wasi"),
        any(target_arch = "aarch64", target_arch = "x86_64")
    ))]
    #[test]
    fn inline_hash_removal_retains_only_survivors_and_omits_the_tail() {
        use crate::array::{ArrayHandle, Bucket, Key, ZArray};
        use crate::array_storage::ArraySlot;
        use crate::class::ClassEntry;
        use crate::object::ZObj;
        use crate::owned_vec::OwnedVec;
        use crate::resource::{Resource, ResourceKind};
        use crate::zval::ZStr;
        use std::rc::Rc;

        let _request = crate::RequestGuard::begin();
        let text = ZStr::from_slice(b"shared");
        let permanent = ZStr::one_byte(b'p');
        let immortal_count = permanent.rc_count();
        let array = ArrayHandle::new(ZArray::new());
        let ce = ClassEntry::shared(ClassEntry::placeholder(0, "test".into()));
        let object = ZObj::from_defaults(&ce);
        let resource = Rc::new(Resource::new(1, ResourceKind::Closed));
        let bucket = |key, val| Bucket {
            key: ArraySlot::new(key),
            val: ArraySlot::new(val),
        };
        let buckets = OwnedVec::from([
            bucket(Key::Str(text.clone()), Zval::Str(text.clone())),
            Bucket::hole(),
            bucket(Key::Str(permanent.clone()), Zval::Arr(array.clone())),
            bucket(Key::Int(3), Zval::Obj(object.clone())),
            bucket(Key::Int(4), Zval::Str(permanent.clone())),
            bucket(Key::Int(5), Zval::Undef),
            bucket(Key::Int(6), Zval::Resource(resource.clone())),
        ]);
        let usage = crate::mem::usage_now();
        for pos in [0, 2, 3, 4, 6] {
            for reserve in [0, 12] {
                let copy = buckets.clone_hash_inline_removing(reserve, pos);
                let len = if pos == 6 { 6 } else { 7 };
                assert_eq!((copy.len(), copy.capacity()), (len, reserve.max(len)));
                for (i, item) in copy.iter().enumerate() {
                    assert_eq!(item.val.is_hole(), i == 1 || i == pos);
                    if i != pos {
                        assert_eq!(*item.key, *buckets[i].key);
                    }
                }
                assert!(copy[5].val.is_undef());
                assert_eq!(text.rc_count(), if pos == 0 { 3 } else { 5 });
                assert_eq!(permanent.rc_count(), immortal_count);
                assert_eq!(ArrayHandle::strong_count(&array), 2 + usize::from(pos != 2));
                assert_eq!(object.refcount(), 2 + usize::from(pos != 3));
                assert_eq!(Rc::strong_count(&resource), 2 + usize::from(pos != 6));
                drop(copy);
                assert_eq!(crate::mem::usage_now(), usage);
            }
        }
        drop(buckets);
        assert_eq!(text.rc_count(), 1);
        assert_eq!(ArrayHandle::strong_count(&array), 1);
        assert_eq!(object.refcount(), 1);
        assert_eq!(Rc::strong_count(&resource), 1);
    }

    #[cfg(all(
        not(target_os = "wasi"),
        any(target_arch = "aarch64", target_arch = "x86_64")
    ))]
    #[test]
    fn inline_hash_removal_unwinds_on_either_side_of_the_hole() {
        use crate::array::{Bucket, Key};
        use crate::array_storage::ArraySlot;
        use crate::owned_vec::OwnedVec;
        use crate::zval::ZStr;
        use std::panic::{AssertUnwindSafe, catch_unwind};

        let _request = crate::RequestGuard::begin();
        let text = ZStr::from_slice(b"shared");
        for stop in 0..5 {
            let mut source = OwnedVec::from_exact_iter((0..5).map(|_| Bucket {
                key: ArraySlot::new(Key::Str(text.clone())),
                val: ArraySlot::new(Zval::Str(text.clone())),
            }));
            let read = source[stop].val.read();
            let result = catch_unwind(AssertUnwindSafe(|| source.clone_hash_inline_removing(5, 2)));
            // Only the removed bucket can be promoted without being visited.
            assert_eq!(result.is_ok(), stop == 2);
            drop(result);
            assert_eq!(text.rc_count(), 11);
            drop(read);
            drop(source);
            assert_eq!(text.rc_count(), 1);
        }
    }

    #[test]
    fn owning_bucket_copy_releases_the_partial_bucket_and_completed_prefix() {
        use crate::array::{Bucket, Key};
        use crate::array_storage::ArraySlot;
        use crate::zval::ZStr;
        use std::panic::{AssertUnwindSafe, catch_unwind};

        let _request = crate::RequestGuard::begin();
        let text = ZStr::from_slice(b"repeated");
        // Fail at every position in two full groups and the partial tail.
        // The read holds a slot version without adding a PHP string owner.
        for stop in 0..11 {
            let mut buckets = KernelVec::with_capacity(11);
            for _ in 0..11 {
                buckets.push(Bucket {
                    key: ArraySlot::new(Key::Str(text.clone())),
                    val: ArraySlot::new(Zval::Str(text.clone())),
                });
            }
            let copy = buckets.clone_hash_no_refs_memcpy(12);
            assert_eq!(text.rc_count(), 45);
            drop(copy);
            let read = buckets[stop].val.read();
            let result = catch_unwind(AssertUnwindSafe(|| buckets.clone_hash_no_refs_memcpy(12)));
            assert!(result.is_err());
            assert_eq!(text.rc_count(), 23);
            drop(read);
            drop(buckets);
            assert_eq!(text.rc_count(), 1);
        }
    }

    #[test]
    fn slot_cleanup_clears_current_reference_and_suffix_on_unwind() {
        use crate::zval::{ZRef, ZStr};
        use std::panic::{AssertUnwindSafe, catch_unwind};

        let _request = crate::RequestGuard::begin();
        let text = ZStr::from_slice(b"held");
        let reference = ZRef::new(Zval::Long(3));
        let mut slots = [
            Zval::Str(text.clone()),
            Zval::Ref(reference.clone()),
            Zval::Str(text.clone()),
        ];
        let result = catch_unwind(AssertUnwindSafe(|| {
            reset_slot_owners::<true>(&mut slots, |_, _| panic!("source check"));
        }));
        assert!(result.is_err());
        assert!(slots.iter().all(Zval::is_undef));
        assert_eq!(reference.refcount(), 1);
        assert_eq!(text.rc_count(), 1);
    }

    #[test]
    fn copied_buckets_charge_the_current_request_independently_of_the_source() {
        use crate::array_storage::ArraySlot;
        use crate::mem;

        mem::reset_request();
        let mut source = KernelVec::new();
        source.set_packed_flag(true);
        source.reserve_exact(8);
        source.push(ArraySlot::new(Zval::Long(7)));
        mem::reset_request();
        mem::calibrate();
        let base = mem::usage_now();
        let excluded = {
            let _pause = mem::pause();
            source.clone_packed_scalars_memcpy(8)
        };
        assert_eq!(mem::usage_now(), base);
        let copy = excluded.clone_packed_scalars_memcpy(8);
        let live = mem::usage_now();
        assert!(live > base);
        drop((source, excluded));
        assert_eq!(mem::usage_now(), live);
        assert!(matches!(*copy[0], Zval::Long(7)));
        drop(copy);
        assert_eq!(mem::usage_now(), base);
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
            for count in [1, 5, 16, 61, 384, 385, 2048, 2049] {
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
    fn heap_release_keeps_the_buffer_charged_through_an_unwinding_suffix() {
        use std::cell::Cell;
        use std::panic::{AssertUnwindSafe, catch_unwind};

        struct Entry<'a>(usize, &'a Cell<usize>, &'a Cell<usize>);
        impl Drop for Entry<'_> {
            fn drop(&mut self) {
                assert_eq!(self.1.get(), self.0);
                self.1.set(self.0 + 1);
                self.2.set(crate::mem::usage_now());
                assert_ne!(self.0, 1);
            }
        }

        let _request = crate::RequestGuard::begin();
        for iter in [false, true] {
            let next = Cell::new(0);
            let usage = Cell::new(0);
            let before = crate::mem::usage_now();
            let mut values = KernelVec::with_capacity(64);
            for index in 0..4 {
                values.push(Entry(index, &next, &usage));
            }
            let charged = crate::mem::usage_now();
            assert!(
                catch_unwind(AssertUnwindSafe(|| {
                    if iter {
                        let mut entries = values.into_iter_owned();
                        drop(entries.next());
                    } else {
                        drop(values);
                    }
                }))
                .is_err()
            );
            assert_eq!(next.get(), 4);
            assert_eq!(usage.get(), charged);
            assert_eq!(crate::mem::usage_now(), before);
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
    fn over_aligned_buffers_keep_their_layout_across_growth_and_iteration() {
        use std::rc::Rc;

        #[repr(align(64))]
        struct Aligned(Rc<u8>);

        let _request = crate::RequestGuard::begin();
        let owner = Rc::new(1);
        let before = crate::mem::usage_now();
        let mut values = KernelVec::with_capacity(1);
        for _ in 0..17 {
            values.push(Aligned(owner.clone()));
            assert!(values.as_ptr().is_aligned());
        }
        let mut iter = values.into_iter_owned();
        let first = iter.next().unwrap();
        let last = iter.next_back().unwrap();
        drop(iter);
        assert_eq!(crate::mem::usage_now(), before);
        assert_eq!(Rc::strong_count(&owner), 3);
        assert!(Rc::ptr_eq(&first.0, &last.0));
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
                    let kept = skip_undef_groups(slots.as_mut_slice()).len();
                    assert_eq!(kept, used + (count - used) % 4);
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
    fn masked_reset_skips_scalar_gaps_and_drops_the_untracked_tail() {
        use crate::zval::{ZRef, ZStr};
        let _request = crate::RequestGuard::begin();
        let text = ZStr::from_slice(b"shared");
        for count in [0, 1, 4, 65, 127, 128, 129, 144] {
            let mut slots = vec![Zval::Long(42); count];
            let mask = (1 << 2) | (1 << 64) | (1 << 127);
            for (i, slot) in slots.iter_mut().enumerate() {
                if i >= 128 || mask & (1u128 << i) != 0 {
                    *slot = Zval::Ref(ZRef::new(Zval::Str(text.clone())));
                }
            }
            reset_stack_values_masked(&mut slots, mask);
            assert!(slots.iter().all(Zval::is_undef));
            assert_eq!(text.rc_count(), 1);
        }
    }

    #[test]
    fn masked_frame_release_recycles_undefined_slots_and_consumes_heap_buffers() {
        let _request = crate::RequestGuard::begin();
        let text = crate::zval::ZStr::from_slice(b"owner");
        for used in [0, 1, 4, 66, 128, 129] {
            for mask in [0, 1, 1 << 65, u128::MAX] {
                for stack in [true, false] {
                    let mut slots = if stack {
                        ValueBuffer::undef(132)
                    } else {
                        let mut heap = ValueBuffer::with_capacity(132);
                        heap.resize_undef(132);
                        heap
                    };
                    assert_eq!(slots.is_on_stack(), stack);
                    let base = slots.as_ptr();
                    for (i, slot) in slots[..used].iter_mut().enumerate() {
                        *slot = if i >= 128 || mask & (1u128 << i) != 0 {
                            Zval::Str(text.clone())
                        } else {
                            Zval::Double(1.5)
                        };
                    }
                    release_stack_frame_masked(&mut slots, used, mask);
                    assert_eq!(slots.capacity(), 0);
                    assert_eq!(text.rc_count(), 1);
                    if stack {
                        let reused = ValueBuffer::undef(132);
                        assert_eq!(reused.as_ptr(), base);
                        assert!(reused.iter().all(Zval::is_undef));
                    }
                }
            }
        }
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
            // Interleave shared, permanent and final string owners.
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
    fn stack_prefix_retires_even_the_last_string_before_a_guarded_owner() {
        use crate::zval::{ZRef, ZStr};

        let _request = crate::RequestGuard::begin();
        let shared = ZStr::from_slice(b"shared");
        let repeated = ZStr::from_slice(b"last two");
        let large = vec![0; crate::kernel::heap::MAX_SMALL_SIZE];
        let mut slots = [
            Zval::Str(shared.clone()),
            Zval::Str(repeated.clone()),
            Zval::Str(repeated),
            Zval::Str(ZStr::new(vec![0; 40])),
            Zval::Str(ZStr::from_slice(&large)),
            Zval::Ref(ZRef::new(Zval::Long(1))),
            Zval::Str(shared.clone()),
            Zval::Undef,
        ];
        let owners = reset_stack_prefix(&mut slots);
        assert!(matches!(owners, [Zval::Ref(_), Zval::Str(_)]));
        assert_eq!(shared.rc_count(), 2);
        reset_stack_values(owners);
        assert!(slots.iter().all(Zval::is_undef));
        assert_eq!(shared.rc_count(), 1);
    }

    #[test]
    fn stack_prefix_frees_final_storage_before_reusing_short_and_long_frames() {
        use crate::array::{ArrayHandle, Key, ZArray};
        use crate::zval::ZStr;

        let _request = crate::RequestGuard::begin();
        crate::mem::reset_request();
        crate::mem::calibrate();
        let large = vec![0xff; crate::kernel::heap::MAX_SMALL_SIZE];
        for len in [4, 5, 8, 33] {
            let mut slots = KernelVec::frame_slots_on_stack(len);
            let base = slots.as_ptr();
            let usage = crate::mem::usage_now();
            let text = ZStr::from_slice(b"shared by key and slot");
            let array = ArrayHandle::new(ZArray::from_entries(vec![
                (Key::Str(text.clone()), Zval::Str(ZStr::new(vec![1; 64]))),
                (Key::Int(1), Zval::Long(42)),
            ]));
            assert!(array.has_only_scalars());
            slots[0] = Zval::Str(ZStr::from_slice(b"unique slab"));
            slots[1] = Zval::Arr(array);
            slots[2] = Zval::Str(text);
            slots[3] = Zval::Str(ZStr::from_slice(&large));
            assert!(crate::mem::usage_now() > usage);
            assert!(reset_stack_prefix(&mut slots).is_empty());
            assert!(slots.iter().all(Zval::is_undef));
            assert_eq!(crate::mem::usage_now(), usage);
            drop(slots);
            let reused = KernelVec::frame_slots_on_stack(len);
            assert_eq!(reused.as_ptr(), base);
            assert!(reused.iter().all(Zval::is_undef));
        }
    }

    #[test]
    fn stack_prefix_keeps_object_and_nested_array_destructors_in_php_order() {
        let _request = crate::RequestGuard::begin();
        let mut vm = crate::Vm::new();
        vm.capture_output();
        let status = vm.run_direct(
            r#"
            class Marker {
                function __construct(public string $name, public bool $fail = false) {}
                function __destruct() {
                    echo $this->name;
                    if ($this->fail) { throw new Exception('!'); }
                }
            }
            function retire($a, $b, $c, $d, $e, $f, $g) { echo '['; }
            foreach ([false, true] as $fail) {
                try {
                    retire(str_repeat('x', 40), new Marker('A'), ['key' => str_repeat('y', 96)],
                           [new Marker('B', $fail), new Marker('C')], str_repeat('z', 20000),
                           new Marker('D'), ['nested' => [new Marker('E')]]);
                } catch (Exception $e) { echo $e->getMessage(); }
                echo ']';
            }
            "#,
        );
        assert_eq!(status, 0);
        assert_eq!(vm.take_output(), b"[ABCDE][ABCDE!]");
    }

    #[test]
    fn stack_prefix_buffers_shared_references_and_stops_at_the_last_owner() {
        use crate::array::{ArrayHandle, ZArray};
        use crate::zval::ZRef;

        let _request = crate::RequestGuard::begin();
        let array = ArrayHandle::new(ZArray::from_list(vec![Zval::Long(1)]));
        let weak = ArrayHandle::downgrade(&array);
        let reference = ZRef::new(Zval::Arr(array));
        let mut first = [Zval::Ref(reference.clone())];
        assert!(reset_stack_prefix(&mut first).is_empty());
        assert!(first[0].is_undef());
        assert_eq!(reference.refcount(), 1);
        assert_ne!(reference.0.gc_idx.get(), 0);
        let mut aliases = [
            Zval::Ref(reference.clone()),
            Zval::Ref(reference),
            Zval::Undef,
        ];
        let last = reset_stack_prefix(&mut aliases);
        assert!(matches!(last, [Zval::Ref(r)] if r.refcount() == 1));
        reset_stack_values(last);
        assert!(aliases.iter().all(Zval::is_undef));
        assert_eq!(weak.strong_count(), 0);
        assert_eq!(crate::vm::gc::status().3, 0);
    }

    #[test]
    fn stack_reset_buffers_shared_objects_and_releases_final_owners_in_order() {
        use crate::array::{ArrayHandle, ZArray};
        use crate::class::{class_by_id, reserve_class_id};
        use crate::object::{Extra, ZObj};
        use crate::zval::ZStr;

        let _request = crate::RequestGuard::begin();
        let ce = class_by_id(reserve_class_id(&"test".into()));
        let shared = ZObj::new_empty(ce.clone(), Extra::None);
        let last = ZObj::new_empty(ce.clone(), Extra::None);
        let other = ZObj::new_empty(ce, Extra::None);
        let weak = shared.downgrade();
        let final_weak = last.downgrade();
        let other_weak = other.downgrade();
        let text = ZStr::from_slice(b"held");
        let array = ArrayHandle::new(ZArray::from_list(vec![Zval::Str(text.clone())]));
        let array_weak = ArrayHandle::downgrade(&array);
        let mut slots = [
            Zval::Obj(shared.clone()),
            Zval::Str(text.clone()),
            Zval::Arr(array),
            Zval::Obj(shared.clone()),
            Zval::Obj(last),
            Zval::Obj(other.clone()),
            Zval::Str(text.clone()),
        ];
        assert_eq!(shared.gc_idx.get(), 0);
        assert_eq!(shared.refcount(), 3);
        let tail = reset_stack_prefix(&mut slots);
        assert!(matches!(tail, [Zval::Obj(_), Zval::Obj(_), Zval::Str(_)]));
        assert_eq!(shared.refcount(), 1);
        assert_ne!(shared.gc_idx.get(), 0);
        assert_eq!(crate::vm::gc::status().3, 1);
        assert_eq!(array_weak.strong_count(), 0);
        assert_eq!(text.rc_count(), 2);
        assert_eq!(other.gc_idx.get(), 0);
        assert_eq!(other.refcount(), 2);
        reset_stack_values(tail);
        assert!(slots.iter().all(Zval::is_undef));
        assert!(final_weak.upgrade().is_none());
        assert_eq!(text.rc_count(), 1);
        assert_eq!(other.refcount(), 1);
        assert_ne!(other.gc_idx.get(), 0);
        assert_eq!(crate::vm::gc::status().3, 2);
        drop((shared, other));
        assert!(weak.upgrade().is_none() && other_weak.upgrade().is_none());
        assert_eq!(crate::vm::gc::status().3, 0);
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
        assert!(reset_stack_prefix(&mut slots).is_empty());
        assert!(slots.iter().all(Zval::is_undef));
        assert_eq!(weak.strong_count(), 0);
        assert_eq!(text.rc_count(), 1);
    }

    #[test]
    fn stack_prefix_stops_at_final_complex_table() {
        use crate::array::{ArrayHandle, ZArray};
        use crate::zval::ZStr;

        let _request = crate::RequestGuard::begin();
        let text = ZStr::from_slice(b"shared");
        let plain = ArrayHandle::new(ZArray::from_list(vec![Zval::Str(text.clone())]));
        let nested = ArrayHandle::new(ZArray::from_list(vec![Zval::Arr(plain.clone())]));
        let weak = ArrayHandle::downgrade(&plain);
        let mut slots = [
            Zval::Arr(plain),
            Zval::Arr(nested.clone()),
            Zval::Arr(nested),
            Zval::Str(text.clone()),
        ];
        let owners = reset_stack_prefix(&mut slots);
        assert!(matches!(owners, [Zval::Arr(_), Zval::Str(_)]));
        assert_eq!(weak.strong_count(), 1);
        assert_eq!(text.rc_count(), 3);
        reset_stack_values(owners);
        assert!(slots.iter().all(Zval::is_undef));
        assert_eq!(weak.strong_count(), 0);
        assert_eq!(text.rc_count(), 1);
    }

    #[test]
    fn tiny_frames_retire_buffered_objects_with_shared_strings_and_arrays() {
        use crate::array::{ArrayHandle, ZArray};
        use crate::class::{class_by_id, reserve_class_id};
        use crate::object::{Extra, ZObj};
        use crate::zval::ZStr;

        let _request = crate::RequestGuard::begin();
        let text = ZStr::from_slice(b"shared");
        let array = ArrayHandle::new(ZArray::new());
        let object = ZObj::new_empty(class_by_id(reserve_class_id(&"test".into())), Extra::None);
        drop(object.clone());
        let root = object.gc_idx.get();
        assert_ne!(root, 0);
        for shift in 0..4 {
            let mut slots = KernelVec::frame_slots_on_stack(4);
            let base = slots.as_ptr();
            slots[shift] = Zval::Obj(object.clone());
            slots[(shift + 1) % 4] = Zval::Str(text.clone());
            slots[(shift + 2) % 4] = Zval::Arr(array.clone());
            slots[(shift + 3) % 4] = Zval::Long(1);
            assert!(object.is_buffered_and_shared());
            drop(slots);
            assert_eq!(object.gc_idx.get(), root);
            assert_eq!(object.refcount(), 1);
            assert_eq!(text.rc_count(), 1);
            assert_eq!(ArrayHandle::strong_count(&array), 1);
            let reused = KernelVec::frame_slots_on_stack(4);
            assert_eq!(reused.as_ptr(), base);
            assert!(reused.iter().all(Zval::is_undef));
        }
    }

    #[test]
    fn guarded_stack_unwind_clears_the_suffix_before_reusing_the_reservation() {
        use crate::class::ClassEntry;
        use crate::object::{Extra, NativeData, ZObj};
        use crate::zval::{ZRef, ZStr};
        use std::panic::{AssertUnwindSafe, catch_unwind};

        struct PanicOnDrop;
        impl NativeData for PanicOnDrop {
            fn trace(&self, _: &mut dyn FnMut(&Zval)) {}
        }
        impl Drop for PanicOnDrop {
            fn drop(&mut self) {
                panic!("native payload");
            }
        }

        let _request = crate::RequestGuard::begin();
        let class = ClassEntry::shared(ClassEntry::placeholder(0, "test".into()));
        let text = ZStr::from_slice(b"shared");
        for masked in [false, true] {
            let mut slots = ValueBuffer::undef(6);
            let base = slots.as_ptr();
            slots[0] = Zval::Ref(ZRef::new(Zval::Long(1)));
            slots[1] = Zval::Str(text.clone());
            slots[2] = Zval::Obj(ZObj::new_empty(
                class.clone(),
                Extra::Native(Box::new(PanicOnDrop)),
            ));
            slots[3] = Zval::Long(2);
            slots[4] = Zval::Str(text.clone());
            assert!(
                catch_unwind(AssertUnwindSafe(move || {
                    if masked {
                        release_stack_frame_masked(&mut slots, 6, 0b010111);
                    } else {
                        drop(slots);
                    }
                }))
                .is_err()
            );
            assert_eq!(text.rc_count(), 1);
            let reused = KernelVec::frame_slots_on_stack(6);
            assert_eq!(reused.as_ptr(), base);
            assert!(reused.iter().all(Zval::is_undef));
        }
    }

    #[test]
    fn guarded_stack_cleanup_rechecks_aliases_after_complex_owners() {
        use crate::array::{ArrayHandle, ZArray};
        use crate::zval::{ZRef, ZStr};

        let _request = crate::RequestGuard::begin();
        let text = ZStr::from_slice(b"held");
        let array = ArrayHandle::new(ZArray::from_list(vec![Zval::Str(text.clone())]));
        let weak = ArrayHandle::downgrade(&array);
        let mut slots = [
            Zval::Ref(ZRef::new(Zval::Arr(array.clone()))),
            Zval::Long(4),
            Zval::Str(text.clone()),
            Zval::Arr(array.clone()),
            Zval::Str(ZStr::one_byte(b'x')),
            Zval::Ref(ZRef::new(Zval::Str(text.clone()))),
            Zval::Arr(array),
            Zval::Undef,
        ];
        reset_stack_values(&mut slots);
        assert!(slots.iter().all(Zval::is_undef));
        assert_eq!(weak.strong_count(), 0);
        assert_eq!(text.rc_count(), 1);
    }

    #[test]
    fn sparse_stack_frame_reuses_undef_gaps_across_guarded_releases() {
        use crate::array::{ArrayHandle, ZArray};
        use crate::zval::ZStr;

        let _request = crate::RequestGuard::begin();
        let text = ZStr::from_slice(b"shared");
        let child = ArrayHandle::new(ZArray::new());
        for last in 3..=16 {
            let mut frame = KernelVec::frame_slots_on_stack(17);
            let base = frame.as_ptr();
            frame[0] = Zval::Long(1);
            frame[2] = Zval::Arr(ArrayHandle::new(ZArray::from_list(vec![Zval::Arr(
                child.clone(),
            )])));
            frame[last] = Zval::Str(text.clone());
            drop(frame);
            assert_eq!(text.rc_count(), 1);
            assert_eq!(ArrayHandle::strong_count(&child), 1);
            let reused = KernelVec::frame_slots_on_stack(17);
            assert_eq!(reused.as_ptr(), base);
            assert!(reused.iter().all(Zval::is_undef));
        }
    }

    #[test]
    fn stack_frame_releases_consecutive_final_owners_and_rare_slots_before_reuse() {
        use crate::array::{ArrayHandle, ZArray};
        use crate::class::ClassEntry;
        use crate::object::ZObj;
        use crate::resource::{Resource, ResourceKind};
        use crate::zval::{ZRef, ZStr};
        use std::rc::Rc;

        let _request = crate::RequestGuard::begin();
        let ce = ClassEntry::shared(ClassEntry::placeholder(0, "test".into()));
        let text = ZStr::from_slice(b"shared");
        for len in [4, 5, 9, 32] {
            let mut frame = KernelVec::frame_slots_on_stack(len);
            let base = frame.as_ptr();
            let object = ZObj::from_defaults(&ce);
            let weak_object = object.downgrade();
            let nested = ArrayHandle::new(ZArray::from_list(vec![Zval::Obj(object.clone())]));
            let weak_array = ArrayHandle::downgrade(&nested);
            let resource = Rc::new(Resource::new(1, ResourceKind::Closed));
            let weak_resource = Rc::downgrade(&resource);
            frame[0] = Zval::Arr(nested);
            frame[1] = Zval::Obj(object);
            frame[2] = Zval::Ref(ZRef::new(Zval::Str(text.clone())));
            frame[3] = Zval::Resource(resource);
            drop(frame);
            assert_eq!(weak_array.strong_count(), 0);
            assert!(weak_object.upgrade().is_none());
            assert_eq!(text.rc_count(), 1);
            assert!(weak_resource.upgrade().is_none());
            let reused = KernelVec::frame_slots_on_stack(len);
            assert_eq!(reused.as_ptr(), base);
            assert!(reused.iter().all(Zval::is_undef));
        }
    }

    #[test]
    fn tiny_live_prefix_releases_aliases_and_resets_the_whole_reservation() {
        use crate::array::{ArrayHandle, ZArray};
        use crate::zval::ZStr;

        let _request = crate::RequestGuard::begin();
        let text = ZStr::from_slice(b"shared");
        let array = ArrayHandle::new(ZArray::new());
        for len in 0..=4 {
            for mut pattern in 0..5_usize.pow(len) {
                let mut slots = KernelVec::try_stack_capacity(4).unwrap();
                let ptr = slots.as_ptr();
                for _ in 0..len {
                    slots.push(match pattern % 5 {
                        0 => Zval::Undef,
                        1 => Zval::Long(17),
                        2 => Zval::Str(ZStr::one_byte(b'a')),
                        3 => Zval::Str(text.clone()),
                        _ => Zval::Arr(array.clone()),
                    });
                    pattern /= 5;
                }
                drop(slots);
                assert_eq!(text.rc_count(), 1);
                assert_eq!(ArrayHandle::strong_count(&array), 1);
                let reused = KernelVec::frame_slots_on_stack(4);
                assert_eq!(reused.as_ptr(), ptr);
                assert!(reused.iter().all(Zval::is_undef));
            }
        }
    }

    #[test]
    fn short_stack_returns_ignore_moved_owners_after_the_live_prefix() {
        use crate::array::{ArrayHandle, ZArray};
        use crate::zval::ZStr;

        let _request = crate::RequestGuard::begin();
        let text = ZStr::from_slice(b"moved tail");
        for len in 0..=4 {
            let mut slots = KernelVec::frame_slots_on_stack(len + 1);
            let base = slots.as_ptr();
            let array = ArrayHandle::new(ZArray::from_list(vec![Zval::Str(text.clone())]));
            let weak = ArrayHandle::downgrade(&array);
            slots[0] = Zval::Str(text.clone());
            for slot in &mut slots[1..] {
                *slot = Zval::Arr(array.clone());
            }
            let moved = slots.remove(0);
            drop(array);
            assert_eq!(weak.strong_count(), len);
            drop(slots);
            assert_eq!(weak.strong_count(), 0);
            assert_eq!(text.rc_count(), 2);
            let next = KernelVec::frame_slots_on_stack(len + 1);
            assert_eq!(next.as_ptr(), base);
            assert!(next.iter().all(Zval::is_undef));
            drop(moved);
            assert_eq!(text.rc_count(), 1);
        }
    }

    #[test]
    fn empty_stack_returns_preserve_moved_tail_cleanup() {
        let _request = crate::RequestGuard::begin();
        let text = crate::zval::ZStr::from_slice(b"moved");
        for moved in [false, true] {
            let mut slots = KernelVec::try_stack_capacity(8).unwrap();
            let base = slots.as_ptr();
            if moved {
                slots.push(Zval::Str(text.clone()));
                drop(slots.pop());
            } else {
                slots.resize_undef(8, true);
                slots.clamp_frame_len(0);
            }
            drop(slots);
            let reused = KernelVec::frame_slots_on_stack(8);
            assert_eq!(reused.as_ptr(), base);
            assert!(reused.iter().all(Zval::is_undef));
            assert_eq!(text.rc_count(), 1);
        }
    }

    #[test]
    fn stack_reset_finds_owners_next_to_undefined_suffixes() {
        let _request = crate::RequestGuard::begin();
        let owner = crate::zval::ZStr::from_slice(b"shared");
        for count in [1, 2, 3, 4, 5, 7, 8, 9, 31, 32, 33, 63, 64, 65, 512] {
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
