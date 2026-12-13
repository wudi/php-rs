//! Request-heap-backed contiguous growable array (`KernelVec<T>`).
//!
//! Small buffers (`<= 3072` bytes, `align <= 8`) are allocated directly from
//! [`crate::kernel::heap`] size-classed slabs in O(1) time (~1.5 ns, zero OS
//! `malloc`/`free`, zero TLS heap-model simulation). Larger buffers fall back
//! to the global allocator with direct `crate::mem` accounting.

use std::alloc::{Layout, alloc, dealloc, handle_alloc_error};
use std::marker::PhantomData;
use std::ops::{Deref, DerefMut};
use std::ptr::{self, NonNull};
use std::slice;

use super::heap::{LARGE_BIN, alloc_bytes, alloc_bytes_deferred, free_bytes};
use super::stack::{alloc_frame_slots, free_frame_slots};

const FLAG_PACKED: u8 = 1 << 0;
/// Buffer was allocated via global `Layout` with `align > 8`.
const FLAG_OVERALIGNED: u8 = 1 << 1;

pub(crate) struct KernelVec<T> {
    ptr: NonNull<T>,
    len: usize,
    cap: usize,
    /// Slab bin (`0..NUM_BINS`), `LARGE_BIN` for large global alloc,
    /// `STACK_BIN` for contiguous `VmStack` frame slots, or `UNALLOCATED_BIN`.
    bin: u8,
    flags: u8,
    _marker: PhantomData<T>,
}

const UNALLOCATED_BIN: u8 = 0xFE;
const STACK_BIN: u8 = 0xFD;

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
    pub(crate) fn pop(&mut self) -> Option<T> {
        if self.len == 0 {
            return None;
        }
        self.len -= 1;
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
            self.cap = target_cap;
            return;
        }
        let (new_ptr, new_bin, new_overaligned, charge) = if align_of::<T>() <= 8 {
            let (raw, bin, _, charge) = unsafe { alloc_bytes_deferred(bytes) };
            (raw.cast::<T>(), bin, false, charge)
        } else {
            let layout = Layout::from_size_align(bytes, align_of::<T>()).expect("valid layout");
            let raw = unsafe { alloc(layout) };
            let Some(ptr) = NonNull::new(raw) else {
                handle_alloc_error(layout);
            };
            (ptr.cast::<T>(), LARGE_BIN, true, bytes)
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
        if new_overaligned {
            self.flags |= FLAG_OVERALIGNED;
        } else {
            self.flags &= !FLAG_OVERALIGNED;
        }

        if old_cap != 0 {
            if old_bin == STACK_BIN {
                // Values in `0..self.len` were bitwise-moved to `new_ptr`;
                // re-seed those slots to `Zval::Undef` before returning to `VmStack`.
                unsafe {
                    let base = old_ptr.as_ptr() as *mut crate::zval::Zval;
                    for i in 0..self.len {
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
        if charge != 0 && !crate::mem::accounting_paused() {
            crate::mem::note_alloc(charge);
        }
    }

    pub(crate) fn remove(&mut self, index: usize) -> T {
        assert!(index < self.len, "removal index out of bounds");
        unsafe {
            let ptr = self.ptr.as_ptr().add(index);
            let value = ptr.read();
            ptr::copy(ptr.add(1), ptr, self.len - index - 1);
            self.len -= 1;
            value
        }
    }

    pub(crate) fn truncate(&mut self, new_len: usize) {
        if new_len >= self.len {
            return;
        }
        let old_len = self.len;
        self.len = new_len;
        unsafe {
            let tail = slice::from_raw_parts_mut(self.ptr.as_ptr().add(new_len), old_len - new_len);
            ptr::drop_in_place(tail);
        }
    }

    pub(crate) fn clear(&mut self) {
        self.truncate(0);
    }

    pub(crate) fn retain(&mut self, mut keep: impl FnMut(&T) -> bool) {
        let old_len = self.len;
        // Set len = 0 while scanning so a panic in `keep` never double-drops.
        self.len = 0;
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
        self.len = at;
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
        for item in self.as_slice() {
            out.push(item.clone());
        }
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
    /// Bump-allocate `count` pre-`Undef`-initialized `Zval` slots directly on
    /// the contiguous `VmStack` (~1 ns), falling back to `RequestHeap` if the
    /// frame is oversized or the stack segment is full.
    #[inline(always)]
    pub(crate) fn frame_slots_on_stack(count: usize) -> Self {
        if let Some(ptr) = alloc_frame_slots(count) {
            return Self {
                ptr,
                len: count,
                cap: count,
                bin: STACK_BIN,
                flags: 0,
                _marker: PhantomData,
            };
        }
        let mut v = Self::with_capacity(count);
        v.resize_undef(count, true);
        v
    }

    /// For `VmStack`-backed frame slots where only `0..used` were touched
    /// before an early return, clamp `len` so `Drop` only scans the touched prefix.
    #[inline(always)]
    pub(crate) fn clamp_stack_len(&mut self, used: usize) {
        if self.bin == STACK_BIN && used < self.len {
            self.len = used;
        }
    }

    #[inline(always)]
    pub(crate) fn is_on_stack(&self) -> bool {
        self.bin == STACK_BIN
    }

    /// Fast scalar-skipping clear that avoids `drop_glue<Zval>` calls on
    /// `Undef`/`Null`/`Bool`/`Long`/`Double` slots.
    #[inline]
    pub(crate) fn clear_zvals_fast(&mut self) {
        let old_len = self.len;
        if old_len == 0 {
            return;
        }
        if self.bin == STACK_BIN {
            // Preserve `VmStack` Undef invariant if cleared before Drop.
            let base = self.ptr.as_ptr();
            self.len = 0;
            for i in 0..old_len {
                unsafe {
                    let p = base.add(i);
                    match *p {
                        crate::zval::Zval::Undef => {}
                        crate::zval::Zval::Null
                        | crate::zval::Zval::Bool(_)
                        | crate::zval::Zval::Long(_)
                        | crate::zval::Zval::Double(_) => {
                            p.write(crate::zval::Zval::Undef);
                        }
                        _ => {
                            ptr::drop_in_place(p);
                            p.write(crate::zval::Zval::Undef);
                        }
                    }
                }
            }
            return;
        }
        self.len = 0;
        let base = self.ptr.as_ptr();
        for i in 0..old_len {
            unsafe {
                let p = base.add(i);
                if !matches!(
                    *p,
                    crate::zval::Zval::Undef
                        | crate::zval::Zval::Null
                        | crate::zval::Zval::Bool(_)
                        | crate::zval::Zval::Long(_)
                        | crate::zval::Zval::Double(_)
                ) {
                    ptr::drop_in_place(p);
                }
            }
        }
    }

    #[inline]
    pub(crate) fn resize_undef(&mut self, new_len: usize, exact: bool) {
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

#[inline]
unsafe fn free_backing<T>(ptr: NonNull<T>, bin: u8, cap: usize, overaligned: bool) {
    if size_of::<T>() == 0 || cap == 0 || bin == UNALLOCATED_BIN {
        return;
    }
    let bytes = cap * size_of::<T>();
    if overaligned {
        let layout = Layout::from_size_align(bytes, align_of::<T>()).expect("valid layout");
        unsafe {
            dealloc(ptr.as_ptr().cast::<u8>(), layout);
        }
        if !crate::mem::accounting_paused() {
            crate::mem::note_free(bytes);
        }
    } else {
        let actual_bytes = if bin == LARGE_BIN {
            bytes.next_multiple_of(8)
        } else {
            super::heap::BIN_SIZES[bin as usize]
        };
        unsafe {
            free_bytes(ptr.cast::<u8>(), bin, actual_bytes);
        }
    }
}

#[inline]
unsafe fn reset_and_free_stack_slots(ptr: NonNull<crate::zval::Zval>, len: usize, cap: usize) {
    struct StackFreeGuard {
        ptr: NonNull<crate::zval::Zval>,
        cap: usize,
    }
    impl Drop for StackFreeGuard {
        #[inline(always)]
        fn drop(&mut self) {
            unsafe {
                free_frame_slots(self.ptr, self.cap);
            }
        }
    }
    let _guard = StackFreeGuard { ptr, cap };
    let base = ptr.as_ptr();
    for i in 0..len {
        unsafe {
            let p = base.add(i);
            match *p {
                crate::zval::Zval::Undef => {}
                crate::zval::Zval::Null
                | crate::zval::Zval::Bool(_)
                | crate::zval::Zval::Long(_)
                | crate::zval::Zval::Double(_) => {
                    p.write(crate::zval::Zval::Undef);
                }
                _ => {
                    // Write `Undef` before dropping so unwinding never sees a
                    // partially-dropped slot on `VmStack`.
                    let v = p.read();
                    p.write(crate::zval::Zval::Undef);
                    drop(v);
                }
            }
        }
    }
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
            unsafe {
                reset_and_free_stack_slots(self.ptr.cast::<crate::zval::Zval>(), len, cap);
            }
            return;
        }
        if self.len != 0 {
            let old_len = self.len;
            self.len = 0;
            // Free the backing buffer even if an element destructor unwinds.
            struct FreeGuard<T> {
                ptr: NonNull<T>,
                bin: u8,
                cap: usize,
                overaligned: bool,
            }
            impl<T> Drop for FreeGuard<T> {
                fn drop(&mut self) {
                    unsafe {
                        free_backing(self.ptr, self.bin, self.cap, self.overaligned);
                    }
                }
            }
            let _guard = FreeGuard {
                ptr: self.ptr,
                bin: self.bin,
                cap: self.cap,
                overaligned: self.flags & FLAG_OVERALIGNED != 0,
            };
            self.cap = 0;
            self.bin = UNALLOCATED_BIN;
            unsafe {
                let elems = slice::from_raw_parts_mut(self.ptr.as_ptr(), old_len);
                ptr::drop_in_place(elems);
            }
        } else if self.cap != 0 {
            let cap = self.cap;
            let bin = self.bin;
            self.cap = 0;
            self.bin = UNALLOCATED_BIN;
            unsafe {
                free_backing(self.ptr, bin, cap, self.flags & FLAG_OVERALIGNED != 0);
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
            struct StackFreeGuard {
                ptr: NonNull<crate::zval::Zval>,
                cap: usize,
            }
            impl Drop for StackFreeGuard {
                fn drop(&mut self) {
                    unsafe {
                        free_frame_slots(self.ptr, self.cap);
                    }
                }
            }
            let _guard = StackFreeGuard {
                ptr: ptr.cast::<crate::zval::Zval>(),
                cap,
            };
            unsafe {
                let base = ptr.as_ptr() as *mut crate::zval::Zval;
                for i in 0..start {
                    base.add(i).write(crate::zval::Zval::Undef);
                }
                for i in start..(start + rem) {
                    let p = base.add(i);
                    let v = p.read();
                    p.write(crate::zval::Zval::Undef);
                    drop(v);
                }
            }
            return;
        }
        struct FreeGuard<T> {
            ptr: NonNull<T>,
            bin: u8,
            cap: usize,
            overaligned: bool,
        }
        impl<T> Drop for FreeGuard<T> {
            fn drop(&mut self) {
                unsafe {
                    free_backing(self.ptr, self.bin, self.cap, self.overaligned);
                }
            }
        }
        let _guard = FreeGuard {
            ptr,
            bin,
            cap,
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
    len: u32,
    bin: u8,
}

#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<KernelU64Buf>() == 16);

impl KernelU64Buf {
    #[inline]
    pub(crate) fn new_filled(len: u32, fill: u64) -> Self {
        debug_assert!(len > 0);
        let bytes = (len as usize) * size_of::<u64>();
        let (raw, bin, _cap) = unsafe { alloc_bytes(bytes) };
        let ptr = raw.cast::<u64>();
        unsafe {
            slice::from_raw_parts_mut(ptr.as_ptr(), len as usize).fill(fill);
        }
        Self { ptr, len, bin }
    }

    #[inline]
    pub(crate) fn clone_buf(&self) -> Self {
        let bytes = (self.len as usize) * size_of::<u64>();
        let (raw, bin, _cap) = unsafe { alloc_bytes(bytes) };
        let ptr = raw.cast::<u64>();
        unsafe {
            ptr::copy_nonoverlapping(self.ptr.as_ptr(), ptr.as_ptr(), self.len as usize);
        }
        Self {
            ptr,
            len: self.len,
            bin,
        }
    }

    #[inline(always)]
    pub(crate) fn len(&self) -> usize {
        self.len as usize
    }

    #[inline(always)]
    pub(crate) fn as_slice(&self) -> &[u64] {
        unsafe { slice::from_raw_parts(self.ptr.as_ptr(), self.len as usize) }
    }

    #[inline(always)]
    pub(crate) fn as_mut_slice(&mut self) -> &mut [u64] {
        unsafe { slice::from_raw_parts_mut(self.ptr.as_ptr(), self.len as usize) }
    }
}

impl Drop for KernelU64Buf {
    #[inline]
    fn drop(&mut self) {
        let bytes = (self.len as usize) * size_of::<u64>();
        unsafe { free_bytes(self.ptr.cast(), self.bin, bytes) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
