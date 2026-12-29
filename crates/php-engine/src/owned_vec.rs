//! Typed allocation ownership backed by [`crate::kernel::vec::KernelVec`].
//!
//! Small buffers (`<= 3072` bytes) are served from the thread-local
//! `RequestHeap` slab allocator. The vector owns its logical capacity charge.

#![forbid(unsafe_code)]

use std::ops::{Deref, DerefMut};

use crate::kernel::vec::{KernelIntoIter, KernelVec};

pub struct OwnedVec<T> {
    values: KernelVec<T>,
}

impl<T> OwnedVec<T> {
    #[inline(always)]
    pub(crate) const fn new() -> Self {
        Self {
            values: KernelVec::new(),
        }
    }

    pub(crate) fn from_legacy_vec(values: Vec<T>) -> Self {
        let mut out = Self::with_capacity(values.len());
        out.values.extend_from_iter(values);
        out
    }

    #[inline(always)]
    pub(crate) fn with_capacity(capacity: usize) -> Self {
        Self {
            values: KernelVec::with_capacity(capacity),
        }
    }

    #[inline]
    pub(crate) fn from_exact_iter(iter: impl ExactSizeIterator<Item = T>) -> Self {
        let mut values = Self::with_capacity(iter.len());
        values.values.extend_exact(iter);
        values
    }

    #[inline]
    pub(crate) fn from_exact_iter_with_capacity(
        capacity: usize,
        iter: impl ExactSizeIterator<Item = T>,
    ) -> Self {
        let mut values = Self::with_capacity(capacity.max(iter.len()));
        values.values.extend_exact(iter);
        values
    }

    #[inline(always)]
    pub fn capacity(&self) -> usize {
        self.values.capacity()
    }

    #[inline(always)]
    pub(crate) fn reserve_exact(&mut self, additional: usize) {
        self.values.reserve_exact(additional);
    }

    #[inline(always)]
    pub(crate) fn reserve(&mut self, additional: usize) {
        self.values.reserve(additional);
    }

    #[inline(always)]
    pub(crate) fn push(&mut self, value: T) {
        self.values.push(value);
    }

    #[inline(always)]
    pub(crate) fn push_with(&mut self, init: impl FnOnce() -> T) {
        self.values.push_with(init);
    }

    #[inline(always)]
    pub(crate) fn push_retained(&mut self, value: T) {
        self.values.push(value);
    }

    #[inline(always)]
    pub(crate) fn pop(&mut self) -> Option<T> {
        self.values.pop()
    }

    #[inline]
    pub(crate) fn remove(&mut self, index: usize) -> T {
        self.values.remove(index)
    }

    #[inline]
    pub(crate) fn truncate(&mut self, len: usize) {
        self.values.truncate(len);
    }

    #[inline]
    pub(crate) fn clear(&mut self) {
        self.values.clear();
    }

    #[inline]
    pub(crate) fn retain(&mut self, keep: impl FnMut(&T) -> bool) {
        self.values.retain(keep);
    }

    #[inline]
    pub(crate) fn split_off(&mut self, at: usize) -> Self {
        Self {
            values: self.values.split_off(at),
        }
    }

    // Native fibers and frame-location tests move owned stack segments.
    #[cfg(any(not(target_os = "wasi"), test))]
    #[inline]
    pub(crate) fn extend_owned(&mut self, source: Self) {
        self.extend_remaining(source.into_iter());
    }

    #[cfg(any(not(target_os = "wasi"), test))]
    #[inline]
    pub(crate) fn extend_remaining(&mut self, source: IntoIter<T>) {
        self.values.extend_from_iter(source);
    }

    pub(crate) fn filter_map_in_place<U>(self, mut map: impl FnMut(T) -> Option<U>) -> OwnedVec<U> {
        let mut out = OwnedVec::with_capacity(self.len());
        for item in self {
            if let Some(mapped) = map(item) {
                out.push(mapped);
            }
        }
        out
    }

    pub(crate) fn map_in_place<U>(self, mut map: impl FnMut(T) -> U) -> OwnedVec<U> {
        let mut out = OwnedVec::with_capacity(self.len());
        for item in self {
            out.push(map(item));
        }
        out
    }
}

impl OwnedVec<crate::array_storage::ArraySlot<crate::zval::Zval>> {
    #[inline]
    pub(crate) fn with_packed_capacity(capacity: usize) -> Self {
        let mut slots = Self::new();
        slots.values.set_packed_flag(true);
        slots.reserve_exact(capacity);
        slots
    }

    #[inline(always)]
    pub(crate) fn clear_scalars_no_drop(&mut self) {
        // Only callable on `ArraySlot<Zval>` when `ArrayBody` proves every slot
        // is an inline scalar or hole (no `Rc`/`Str`/`Arr`/`Obj`/`Ref`).
        self.values.clear_scalars_no_drop();
    }

    #[inline(always)]
    pub(crate) fn clone_packed_scalars_memcpy(&self, capacity: usize) -> Self {
        Self {
            values: self.values.clone_packed_scalars_memcpy(capacity),
        }
    }

    #[inline(always)]
    pub(crate) fn clone_packed_no_refs_memcpy(&self, capacity: usize) -> Self {
        Self {
            values: self.values.clone_packed_no_refs_memcpy(capacity),
        }
    }

    pub(crate) fn from_packed_iter(
        capacity: usize,
        iter: impl ExactSizeIterator<Item = crate::array_storage::ArraySlot<crate::zval::Zval>>,
    ) -> Self {
        debug_assert!(capacity >= iter.len());
        let mut slots = Self::with_packed_capacity(capacity);
        slots.values.extend_exact(iter);
        slots
    }

    #[inline]
    pub(crate) fn from_packed_fill_with(
        capacity: usize,
        count: usize,
        mut f: impl FnMut() -> crate::array_storage::ArraySlot<crate::zval::Zval>,
    ) -> Self {
        debug_assert!(capacity >= count);
        let mut slots = Self::with_packed_capacity(capacity);
        slots.values.resize_with(count, &mut f);
        slots
    }
}

impl OwnedVec<crate::array::Bucket> {
    #[inline(always)]
    pub(crate) fn clear_keys_only_no_val_drop(&mut self) {
        self.values.clear_keys_only_no_val_drop();
    }

    #[inline(always)]
    pub(crate) fn clone_hash_scalars(&self, capacity: usize) -> Self {
        Self {
            values: self.values.clone_hash_scalars(capacity),
        }
    }

    #[cfg(all(
        not(target_os = "wasi"),
        any(target_arch = "aarch64", target_arch = "x86_64")
    ))]
    #[inline(always)]
    pub(crate) fn clone_hash_scalars_removing(&self, capacity: usize, skip: usize) -> Self {
        Self {
            values: self.values.clone_hash_scalars_removing(capacity, skip),
        }
    }

    #[inline(always)]
    pub(crate) fn clone_hash_no_refs_memcpy(&self, capacity: usize) -> Self {
        Self {
            values: self.values.clone_hash_no_refs_memcpy(capacity),
        }
    }
}

impl OwnedVec<crate::zval::Zval> {
    #[inline(always)]
    pub(crate) fn try_stack_capacity(count: usize) -> Option<Self> {
        Some(Self {
            values: KernelVec::try_stack_capacity(count)?,
        })
    }

    #[inline(always)]
    pub(crate) fn frame_slots_on_stack(count: usize) -> Self {
        Self {
            values: KernelVec::frame_slots_on_stack(count),
        }
    }

    #[inline(always)]
    pub(crate) fn clamp_frame_len(&mut self, used: usize) {
        self.values.clamp_frame_len(used);
    }

    #[inline(always)]
    pub(crate) fn is_on_stack(&self) -> bool {
        self.values.is_on_stack()
    }

    #[inline(always)]
    pub(crate) fn retire_slots(&mut self) {
        self.values.clear_zvals_fast();
    }

    pub(crate) fn copy_values(&self) -> Self {
        Self {
            values: self.values.clone_all(),
        }
    }

    pub(crate) fn resize_values(&mut self, len: usize, value: crate::zval::Zval) {
        self.values.resize(len, value);
    }

    #[inline]
    pub(crate) fn resize_undef(&mut self, len: usize) {
        self.values.resize_undef(len, false);
    }
}

impl OwnedVec<u32> {
    pub(crate) fn copy(&self) -> Self {
        Self {
            values: self.values.clone_all(),
        }
    }

    pub(crate) fn copy_from(&mut self, source: &Self) {
        self.clear();
        self.reserve(source.len());
        for &v in source.iter() {
            self.push(v);
        }
    }
}

impl OwnedVec<(crate::array::Key, crate::zval::Zval)> {
    pub(crate) fn copy_entries(&self) -> Self {
        Self {
            values: self.values.clone_all(),
        }
    }
}

impl<T, const N: usize> From<[T; N]> for OwnedVec<T> {
    fn from(values: [T; N]) -> Self {
        let mut out = Self::with_capacity(N);
        out.values.extend_from_iter(values);
        out
    }
}

impl<T> Default for OwnedVec<T> {
    #[inline(always)]
    fn default() -> Self {
        Self::new()
    }
}

impl<T: std::fmt::Debug> std::fmt::Debug for OwnedVec<T> {
    fn fmt(&self, fmt: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.values.as_slice().fmt(fmt)
    }
}

impl<T> Deref for OwnedVec<T> {
    type Target = [T];
    #[inline(always)]
    fn deref(&self) -> &[T] {
        self.values.as_slice()
    }
}

impl<T> DerefMut for OwnedVec<T> {
    #[inline(always)]
    fn deref_mut(&mut self) -> &mut [T] {
        self.values.as_mut_slice()
    }
}

impl<'a, T> IntoIterator for &'a OwnedVec<T> {
    type Item = &'a T;
    type IntoIter = std::slice::Iter<'a, T>;
    #[inline(always)]
    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

impl<'a, T> IntoIterator for &'a mut OwnedVec<T> {
    type Item = &'a mut T;
    type IntoIter = std::slice::IterMut<'a, T>;
    #[inline(always)]
    fn into_iter(self) -> Self::IntoIter {
        self.iter_mut()
    }
}

pub struct IntoIter<T> {
    values: KernelIntoIter<T>,
}

impl<T> IntoIter<T> {
    #[cfg(any(test, not(target_os = "wasi")))]
    pub(crate) fn take_prefix(&mut self, len: usize) -> OwnedVec<T> {
        let take = len.min(self.values.len());
        let mut prefix = OwnedVec::with_capacity(take);
        for _ in 0..take {
            if let Some(item) = self.values.next() {
                prefix.push(item);
            }
        }
        prefix
    }
}

impl<T> Iterator for IntoIter<T> {
    type Item = T;
    #[inline(always)]
    fn next(&mut self) -> Option<T> {
        self.values.next()
    }
    #[inline(always)]
    fn size_hint(&self) -> (usize, Option<usize>) {
        self.values.size_hint()
    }
}

impl<T> DoubleEndedIterator for IntoIter<T> {
    #[inline(always)]
    fn next_back(&mut self) -> Option<T> {
        self.values.next_back()
    }
}

impl<T> ExactSizeIterator for IntoIter<T> {}

impl<T> IntoIterator for OwnedVec<T> {
    type Item = T;
    type IntoIter = IntoIter<T>;
    #[inline(always)]
    fn into_iter(self) -> Self::IntoIter {
        IntoIter {
            values: self.values.into_iter_owned(),
        }
    }
}

type RowIter<'a, T> = std::iter::Map<std::slice::Iter<'a, OwnedVec<T>>, fn(&OwnedVec<T>) -> &[T]>;

pub(crate) struct OwnedRows<T> {
    rows: OwnedVec<OwnedVec<T>>,
}

impl<T> OwnedRows<T> {
    pub(crate) fn from_exact_iter(iter: impl ExactSizeIterator<Item = OwnedVec<T>>) -> Self {
        Self {
            rows: OwnedVec::from_exact_iter(iter),
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.rows.len()
    }

    pub(crate) fn iter(&self) -> RowIter<'_, T> {
        fn as_slice<T>(v: &OwnedVec<T>) -> &[T] {
            v
        }
        self.rows
            .iter()
            .map(as_slice::<T> as fn(&OwnedVec<T>) -> &[T])
    }

    pub(crate) fn with_row_mut<R>(
        &mut self,
        index: usize,
        operation: impl FnOnce(&mut OwnedVec<T>) -> R,
    ) -> R {
        operation(&mut self.rows[index])
    }
}

impl<T> std::ops::Index<usize> for OwnedRows<T> {
    type Output = [T];
    fn index(&self, index: usize) -> &[T] {
        &self.rows[index]
    }
}

#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<OwnedVec<u8>>() == 32);
