//! Typed allocation ownership, including consuming iteration and buffer reuse.

#![forbid(unsafe_code)]

use std::ops::{Deref, DerefMut};

use crate::heap_allocation::BufferAllocation;

pub struct OwnedVec<T> {
    values: Vec<T>,
    allocation: BufferAllocation,
}

struct Lease {
    allocation: BufferAllocation,
    pointer: usize,
    bytes: usize,
}

impl Lease {
    fn transfer(mut self) -> BufferAllocation {
        std::mem::replace(&mut self.allocation, BufferAllocation::legacy())
    }
}
impl Drop for Lease {
    fn drop(&mut self) {
        self.allocation.changed(self.pointer, self.bytes, 0, 0);
    }
}

impl<T> OwnedVec<T> {
    pub(crate) const fn new() -> Self {
        Self {
            values: Vec::new(),
            allocation: BufferAllocation::legacy(),
        }
    }
    /// Preserve the provenance and capacity of a buffer produced outside
    /// explicit request accounting. This does not claim an existing pointer.
    pub(crate) fn from_legacy_vec(values: Vec<T>) -> Self {
        Self {
            values,
            allocation: BufferAllocation::legacy(),
        }
    }
    pub(crate) fn with_capacity(capacity: usize) -> Self {
        let mut values = Self::new();
        values.reserve_exact(capacity);
        values
    }
    pub(crate) fn from_exact_iter(iter: impl ExactSizeIterator<Item = T>) -> Self {
        // Allocate before invoking the iterator: callbacks must not consume a
        // next-allocation marker intended for the vector's buffer.
        let mut values = Self::with_capacity(iter.len());
        if values.bytes() != 0 {
            // Preserve std's bulk/TrustedLen extension. Per-item push adds a
            // capacity branch to every bucket of a large COW copy.
            values.track(|target| target.extend(iter));
        } else {
            // Empty/ZST sources need no marker. If a safe iterator violates
            // its length hint, push establishes provenance at actual growth.
            for value in iter {
                values.push(value);
            }
        }
        values
    }
    pub fn capacity(&self) -> usize {
        self.values.capacity()
    }
    fn bytes(&self) -> usize {
        self.values.capacity() * size_of::<T>()
    }

    #[inline(always)]
    fn mutate<R>(&mut self, additional: usize, operation: impl FnOnce(&mut Vec<T>) -> R) -> R {
        if additional <= self.capacity() - self.len()
            || (self.allocation.is_untracked() && crate::mem::accounting_paused())
            || self
                .len()
                .checked_add(additional)
                .and_then(|len| len.checked_mul(size_of::<T>()))
                .is_none_or(|bytes| bytes > isize::MAX as usize)
        {
            return operation(&mut self.values);
        }
        self.track(operation)
    }

    #[cold]
    #[inline(never)]
    fn track<R>(&mut self, operation: impl FnOnce(&mut Vec<T>) -> R) -> R {
        if self.bytes() == 0 {
            self.allocation = BufferAllocation::new();
        }
        self.track_allocation(operation)
    }

    fn track_allocation<R>(&mut self, operation: impl FnOnce(&mut Vec<T>) -> R) -> R {
        struct Update<'a, T> {
            owner: &'a mut OwnedVec<T>,
            pointer: usize,
            bytes: usize,
        }
        impl<T> Drop for Update<'_, T> {
            fn drop(&mut self) {
                self.owner.allocation.changed(
                    self.pointer,
                    self.bytes,
                    self.owner.values.as_ptr() as usize,
                    self.owner.bytes(),
                );
            }
        }
        let bytes = self.bytes();
        let _physical = if bytes == 0 {
            self.allocation.physical_scope()
        } else {
            crate::mem::owned_allocation_scope(false)
        };
        let update = Update {
            pointer: self.values.as_ptr() as usize,
            bytes,
            owner: self,
        };
        operation(&mut update.owner.values)
    }
    #[inline]
    pub(crate) fn reserve_exact(&mut self, additional: usize) {
        self.mutate(additional, |values| values.reserve_exact(additional));
    }
    #[inline]
    pub(crate) fn reserve(&mut self, additional: usize) {
        self.mutate(additional, |values| values.reserve(additional));
    }
    #[inline]
    pub(crate) fn push(&mut self, value: T) {
        self.mutate(1, |values| values.push(value));
    }

    /// Push into a thread-local buffer whose capacity survives request reset.
    /// A real reallocation is charged with its existing request geometry.
    #[inline]
    pub(crate) fn push_retained(&mut self, value: T) {
        if self.len() == self.capacity() && self.bytes() != 0 {
            self.allocation.renew_retained();
        }
        self.push(value);
    }

    pub(crate) fn pop(&mut self) -> Option<T> {
        self.values.pop()
    }
    pub(crate) fn remove(&mut self, index: usize) -> T {
        self.values.remove(index)
    }
    pub(crate) fn truncate(&mut self, len: usize) {
        // Capacity and provenance do not change. Callers must release other
        // storage borrows before truncating payloads that can reenter them.
        self.values.truncate(len);
    }
    pub(crate) fn clear(&mut self) {
        self.values.clear();
    }
    pub(crate) fn retain(&mut self, keep: impl FnMut(&T) -> bool) {
        self.values.retain(keep);
    }

    pub(crate) fn split_off(&mut self, at: usize) -> Self {
        let mut tail = Self::new();
        if at == self.len() || size_of::<T>() == 0 {
            tail.values = self.values.split_off(at);
        } else {
            assert!(at < self.len(), "split index is out of bounds");
            // std keeps the original buffer and allocates only the tail.
            tail.track(|values| *values = self.values.split_off(at));
        }
        tail
    }

    pub(crate) fn extend_owned(&mut self, source: Self) {
        self.extend_remaining(source.into_iter());
    }

    pub(crate) fn extend_remaining(&mut self, mut source: IntoIter<T>) {
        let values = source.values.take().expect("live consuming iterator");
        // Keep std's IntoIter specialization and retire the source lease
        // after the destination's growth has been accounted for.
        self.mutate(values.len(), |target| target.extend(values));
        drop(source);
    }

    fn into_parts(mut self) -> (Vec<T>, Lease) {
        let values = std::mem::take(&mut self.values);
        let lease = Lease {
            allocation: std::mem::replace(&mut self.allocation, BufferAllocation::legacy()),
            pointer: values.as_ptr() as usize,
            bytes: values.capacity() * size_of::<T>(),
        };
        (values, lease)
    }

    fn reusable_as<U>() {
        assert!(size_of::<U>() != 0 && size_of::<T>() != 0);
        assert!(size_of::<T>().is_multiple_of(size_of::<U>()));
        assert_eq!(align_of::<T>(), align_of::<U>());
    }
    fn reused<U>(values: Vec<U>, lease: Lease) -> OwnedVec<U> {
        // These map/filter pipelines use std's existing in-place collect.
        // Equal alignment and divisible element sizes require no layout fixup.
        // Fail explicitly if a future std stops reusing this allocation; never
        // infer or rewrite allocation provenance from a hidden header.
        assert_eq!(values.capacity() * size_of::<U>(), lease.bytes);
        if lease.bytes != 0 {
            assert_eq!(values.as_ptr() as usize, lease.pointer);
        }
        OwnedVec {
            values,
            allocation: lease.transfer(),
        }
    }
    pub(crate) fn filter_map_in_place<U>(self, map: impl FnMut(T) -> Option<U>) -> OwnedVec<U> {
        Self::reusable_as::<U>();
        let (values, lease) = self.into_parts();
        Self::reused(values.into_iter().filter_map(map).collect(), lease)
    }
    pub(crate) fn map_in_place<U>(self, map: impl FnMut(T) -> U) -> OwnedVec<U> {
        Self::reusable_as::<U>();
        let (values, lease) = self.into_parts();
        Self::reused(values.into_iter().map(map).collect(), lease)
    }
}

impl OwnedVec<crate::array::Bucket> {
    pub(crate) fn is_packed_buffer(&self) -> bool {
        self.allocation.is_packed_buckets()
    }

    pub(crate) fn with_packed_capacity(capacity: usize) -> Self {
        if capacity == 0 {
            return Self::new();
        }
        let mut buckets = Self {
            values: Vec::new(),
            allocation: BufferAllocation::new_packed_buckets(),
        };
        buckets.track_allocation(|values| values.reserve_exact(capacity));
        buckets
    }

    pub(crate) fn from_packed_iter(
        capacity: usize,
        iter: impl ExactSizeIterator<Item = crate::array::Bucket>,
    ) -> Self {
        debug_assert!(capacity >= iter.len());
        let mut buckets = Self::with_packed_capacity(capacity);
        if capacity != 0 {
            buckets.track(|values| values.extend(iter));
        }
        buckets
    }
}

impl OwnedVec<crate::zval::Zval> {
    /// Reserve physical storage for empty cached frame slots. A lease is
    /// established separately for each use of the storage.
    pub(crate) fn idle_slots(capacity: usize) -> Self {
        let _metadata = crate::mem::pause();
        Self::from_legacy_vec(Vec::with_capacity(capacity))
    }

    #[inline]
    pub(crate) fn activate_slots(&mut self) {
        debug_assert!(self.is_empty() && self.capacity() != 0);
        if crate::mem::accounting_paused() {
            return;
        }
        self.allocation = BufferAllocation::new_reused();
        self.allocation
            .changed(0, 0, self.values.as_ptr() as usize, self.bytes());
    }

    #[inline]
    pub(crate) fn retire_slots(&mut self) {
        // Release PHP values first. Cleanup can reenter and allocate slots.
        self.values.clear();
        if self.allocation.is_untracked() {
            return;
        }
        self.allocation
            .changed(self.values.as_ptr() as usize, self.bytes(), 0, 0);
        self.allocation = BufferAllocation::legacy();
    }

    // Zval clones retain existing handles; they do not allocate PHP payloads
    // or call user code inside the buffer's physical allocation marker.
    pub(crate) fn copy_values(&self) -> Self {
        let allocation = BufferAllocation::new();
        let values = {
            let _physical = allocation.physical_scope();
            self.values.clone()
        };
        allocation.changed(
            0,
            0,
            values.as_ptr() as usize,
            values.capacity() * size_of::<crate::zval::Zval>(),
        );
        Self { values, allocation }
    }

    pub(crate) fn resize_values(&mut self, len: usize, value: crate::zval::Zval) {
        self.mutate(len.saturating_sub(self.len()), |values| {
            values.resize(len, value)
        });
    }

    #[inline]
    pub(crate) fn resize_undef(&mut self, len: usize) {
        self.mutate(len.saturating_sub(self.len()), |values| {
            values.resize_with(len, || crate::zval::Zval::Undef)
        });
    }

    /// Growing a user frame preserves the exact requested capacity.
    #[inline]
    pub(crate) fn resize_undef_exact(&mut self, len: usize) {
        let additional = len.saturating_sub(self.len());
        self.mutate(additional, |values| {
            values.reserve_exact(additional);
            values.resize_with(len, || crate::zval::Zval::Undef);
        });
    }
}

// Cursor positions are trivial copies. Keep these methods narrow: a generic
// Clone implementation could allocate or call user code inside the marker.
impl OwnedVec<u32> {
    pub(crate) fn copy(&self) -> Self {
        let allocation = BufferAllocation::new();
        let values = {
            let _physical = allocation.physical_scope();
            self.values.clone()
        };
        allocation.changed(
            0,
            0,
            values.as_ptr() as usize,
            values.capacity() * size_of::<u32>(),
        );
        Self { values, allocation }
    }

    pub(crate) fn copy_from(&mut self, source: &Self) {
        let additional = source.len().saturating_sub(self.len());
        self.mutate(additional, |values| values.clone_from(&source.values));
    }
}

// Key/Zval clones only copy scalars or retain existing handles. Keep this
// narrow: arbitrary Clone code could allocate or invoke PHP inside the scope.
impl OwnedVec<(crate::array::Key, crate::zval::Zval)> {
    pub(crate) fn copy_entries(&self) -> Self {
        let allocation = BufferAllocation::new();
        let values = {
            let _physical = allocation.physical_scope();
            self.values.clone()
        };
        allocation.changed(
            0,
            0,
            values.as_ptr() as usize,
            values.capacity() * size_of::<(crate::array::Key, crate::zval::Zval)>(),
        );
        Self { values, allocation }
    }
}

impl<T> Drop for OwnedVec<T> {
    fn drop(&mut self) {
        let values = std::mem::take(&mut self.values);
        let lease = Lease {
            allocation: std::mem::replace(&mut self.allocation, BufferAllocation::legacy()),
            pointer: values.as_ptr() as usize,
            bytes: values.capacity() * size_of::<T>(),
        };
        // The guard also retires the charge if an element destructor panics.
        drop(values);
        drop(lease);
    }
}

impl<T, const N: usize> From<[T; N]> for OwnedVec<T> {
    fn from(values: [T; N]) -> Self {
        let allocation = BufferAllocation::new();
        let values = {
            let _physical = allocation.physical_scope();
            Vec::from(values)
        };
        allocation.changed(
            0,
            0,
            values.as_ptr() as usize,
            values.capacity() * size_of::<T>(),
        );
        Self { values, allocation }
    }
}

impl<T> Default for OwnedVec<T> {
    fn default() -> Self {
        Self::new()
    }
}
impl<T: std::fmt::Debug> std::fmt::Debug for OwnedVec<T> {
    fn fmt(&self, fmt: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.values.fmt(fmt)
    }
}
impl<T> Deref for OwnedVec<T> {
    type Target = [T];
    fn deref(&self) -> &[T] {
        &self.values
    }
}
impl<T> DerefMut for OwnedVec<T> {
    fn deref_mut(&mut self) -> &mut [T] {
        &mut self.values
    }
}
impl<'a, T> IntoIterator for &'a OwnedVec<T> {
    type Item = &'a T;
    type IntoIter = std::slice::Iter<'a, T>;
    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}
impl<'a, T> IntoIterator for &'a mut OwnedVec<T> {
    type Item = &'a mut T;
    type IntoIter = std::slice::IterMut<'a, T>;
    fn into_iter(self) -> Self::IntoIter {
        self.iter_mut()
    }
}

pub struct IntoIter<T> {
    values: Option<std::vec::IntoIter<T>>,
    // Payload/physical storage ends before the charge, including on unwinding.
    _lease: Lease,
}
impl<T> IntoIter<T> {
    #[cfg(any(test, not(target_os = "wasi")))]
    pub(crate) fn take_prefix(&mut self, len: usize) -> OwnedVec<T> {
        let source = self.values.as_mut().expect("live consuming iterator");
        let mut prefix = OwnedVec::new();
        if len == 0 || source.len() == 0 || size_of::<T>() == 0 {
            prefix.values = source.by_ref().take(len).collect();
        } else {
            // Match Vec's capacity selection for this borrowing iterator.
            // Only existing elements move during collection.
            prefix.track(|values| *values = source.by_ref().take(len).collect());
        }
        prefix
    }
}

impl<T> Iterator for IntoIter<T> {
    type Item = T;
    fn next(&mut self) -> Option<T> {
        self.values.as_mut().unwrap().next()
    }
    fn size_hint(&self) -> (usize, Option<usize>) {
        self.values.as_ref().unwrap().size_hint()
    }
}
impl<T> DoubleEndedIterator for IntoIter<T> {
    fn next_back(&mut self) -> Option<T> {
        self.values.as_mut().unwrap().next_back()
    }
}
impl<T> ExactSizeIterator for IntoIter<T> {}
impl<T> Drop for IntoIter<T> {
    fn drop(&mut self) {
        drop(self.values.take());
    }
}
impl<T> IntoIterator for OwnedVec<T> {
    type Item = T;
    type IntoIter = IntoIter<T>;
    fn into_iter(self) -> Self::IntoIter {
        let (values, lease) = self.into_parts();
        IntoIter {
            values: Some(values.into_iter()),
            _lease: lease,
        }
    }
}

type RowIter<'a, T> = std::iter::Map<std::slice::Iter<'a, Vec<T>>, fn(&Vec<T>) -> &[T]>;

/// Preserve Vec<Vec<T>>'s charged row stride. Only leases live out of line;
/// neither an inline OwnedVec nor a boxed row changes the original payload.
pub(crate) struct OwnedRows<T> {
    rows: OwnedVec<Vec<T>>,
    leases: Vec<Option<Lease>>,
}

impl<T> OwnedRows<T> {
    pub(crate) fn from_exact_iter(iter: impl ExactSizeIterator<Item = OwnedVec<T>>) -> Self {
        // The original slice-iter/map collect allocates its exact outer buffer
        // BEFORE producing the first inner snapshot.
        let mut result = Self {
            rows: OwnedVec::with_capacity(iter.len()),
            leases: Vec::new(),
        };
        {
            let _metadata = crate::mem::pause();
            result.leases.reserve_exact(iter.len());
        }
        for row in iter {
            // A safe ExactSizeIterator may lie. Reserve both sides while row
            // still owns its complete pair; the two subsequent pushes cannot
            // allocate, call user code, or unwind between half-commits.
            result.rows.reserve(1);
            {
                let _metadata = crate::mem::pause();
                result.leases.reserve(1);
            }
            let (values, lease) = row.into_parts();
            {
                let _metadata = crate::mem::pause();
                result.leases.push(Some(lease));
            }
            result.rows.push(values);
        }
        result
    }

    pub(crate) fn len(&self) -> usize {
        self.rows.len()
    }

    // Keep the concrete std adapters: downstream argument Vec collection must
    // retain slice/map's TrustedLen preallocation before its first projection.
    pub(crate) fn iter(&self) -> RowIter<'_, T> {
        self.rows.iter().map(Vec::as_slice)
    }

    pub(crate) fn with_row_mut<R>(
        &mut self,
        index: usize,
        operation: impl FnOnce(&mut OwnedVec<T>) -> R,
    ) -> R {
        struct Restore<'a, T> {
            row: &'a mut Vec<T>,
            lease: &'a mut Option<Lease>,
            owner: Option<OwnedVec<T>>,
        }
        impl<T> Drop for Restore<'_, T> {
            fn drop(&mut self) {
                let (values, lease) = self.owner.take().unwrap().into_parts();
                *self.row = values;
                *self.lease = Some(lease);
            }
        }
        let row = &mut self.rows[index];
        let lease = &mut self.leases[index];
        let owner = OwnedVec::<T>::reused(std::mem::take(row), lease.take().unwrap());
        let mut restore = Restore {
            row,
            lease,
            owner: Some(owner),
        };
        operation(restore.owner.as_mut().unwrap())
    }
}

impl<T> std::ops::Index<usize> for OwnedRows<T> {
    type Output = [T];
    fn index(&self, index: usize) -> &[T] {
        &self.rows[index]
    }
}

impl<T> Drop for OwnedRows<T> {
    fn drop(&mut self) {
        struct Finish<'a, T> {
            rows: std::vec::Drain<'a, Vec<T>>,
            leases: std::vec::Drain<'a, Option<Lease>>,
        }
        impl<T> Finish<'_, T> {
            fn remaining(&mut self) {
                for values in self.rows.by_ref() {
                    let lease = self.leases.next().unwrap().unwrap();
                    // Each row owns its charge during element cleanup and
                    // retires it immediately after that row's physical free.
                    drop(OwnedVec::<T>::reused(values, lease));
                }
                debug_assert!(self.leases.next().is_none());
            }
        }
        impl<T> Drop for Finish<'_, T> {
            fn drop(&mut self) {
                self.remaining();
            }
        }
        let mut finish = Finish {
            rows: self.rows.values.drain(..),
            leases: self.leases.drain(..),
        };
        // If a payload panics, Finish::drop pairs the remaining rows rather
        // than letting two independent Drain fields release them in batches.
        finish.remaining();
    }
}

/// Keep std IntoIter's original stride in the charged DFS stack. Its parallel
/// leases are Rust metadata; growing that Vec never releases PHP payloads.
pub(crate) struct DropStack<T> {
    iterators: OwnedVec<std::vec::IntoIter<T>>,
    leases: Vec<Lease>,
}
impl<T> DropStack<T> {
    pub(crate) fn new(root: OwnedVec<T>) -> Self {
        let mut stack = Self {
            iterators: OwnedVec::with_capacity(1),
            leases: Vec::new(),
        };
        stack.push(root);
        stack
    }
    pub(crate) fn push(&mut self, values: OwnedVec<T>) {
        let (values, lease) = values.into_parts();
        {
            let _metadata = crate::mem::pause();
            self.leases.push(lease);
        }
        self.iterators.push(values.into_iter());
    }
    pub(crate) fn is_empty(&self) -> bool {
        self.iterators.is_empty()
    }
    pub(crate) fn next(&mut self) -> Option<T> {
        self.iterators.last_mut().unwrap().next()
    }
    pub(crate) fn pop(&mut self) {
        let iterator = self.iterators.pop().unwrap();
        let lease = self.leases.pop().unwrap();
        drop(iterator);
        drop(lease);
    }
}
impl<T> Drop for DropStack<T> {
    fn drop(&mut self) {
        // Preserve Vec's forward cleanup order if Rust unwinding interrupts DFS.
        for (iterator, lease) in self.iterators.values.drain(..).zip(self.leases.drain(..)) {
            drop(iterator);
            drop(lease);
        }
    }
}

#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<OwnedVec<u8>>() == 32);

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::rc::Rc;

    #[cfg(feature = "heap-accounting-shadow")]
    #[test]
    fn reused_buffer_charges_growth_in_a_fresh_request() {
        use crate::mem;

        mem::reset_request();
        mem::calibrate();
        let mut slots = OwnedVec::with_capacity(4);
        for item in 0u64..4 {
            slots.push_retained(item);
        }
        slots.clear();

        mem::reset_request();
        mem::calibrate();
        let start = mem::usage_now();
        for item in 0u64..4 {
            slots.push_retained(item);
        }
        assert_eq!(mem::usage_now(), start);
        slots.push_retained(4);
        assert!(mem::usage_now() > start);
        let (owned, observed) = mem::accounting_comparison();
        assert_eq!(owned, observed);
        drop(slots);
        let (owned, observed) = mem::accounting_comparison();
        assert_eq!(owned, observed);
    }

    fn equal_when_observed() {
        #[cfg(feature = "heap-accounting-shadow")]
        {
            let (owned, observed) = crate::mem::accounting_comparison();
            assert_eq!(owned, observed);
        }
    }

    #[test]
    fn fixed_argument_array_matches_vec_charge_through_consumption() {
        use crate::{mem, zval::Zval};

        for raw in [false, true] {
            mem::reset_request();
            mem::calibrate();
            let baseline = mem::usage_now();
            if raw {
                mem::raw_next();
            }
            let legacy = vec![Zval::Long(1), Zval::Long(2)];
            let capacity = legacy.capacity();
            let usage = mem::usage_now();
            drop(legacy);
            assert_eq!(mem::usage_now(), baseline);
            if raw {
                mem::raw_next();
            }
            let values = OwnedVec::from([Zval::Long(1), Zval::Long(2)]);
            assert_eq!(values.capacity(), capacity);
            assert_eq!(mem::usage_now(), usage);
            let mut values = values.into_iter();
            assert!(matches!(values.next(), Some(Zval::Long(1))));
            assert_eq!(mem::usage_now(), usage);
            equal_when_observed();
            drop(values);
            assert_eq!(mem::usage_now(), baseline);
            equal_when_observed();
        }
    }

    #[cfg(feature = "heap-accounting-shadow")]
    #[test]
    fn frame_stride_split_prefix_and_join_match_std_allocation_trace() {
        use crate::mem;
        type Entry = [u64; 38];
        type Checkpoint = (mem::AccountingState, usize, usize);

        fn snap(len: usize, capacity: usize) -> Checkpoint {
            let (owned, observed) = mem::accounting_comparison();
            assert_eq!(owned, observed);
            (observed, len, capacity)
        }

        macro_rules! trace {
            ($owned:expr, $raw:expr, $at:expr) => {{
                mem::reset_request();
                mem::calibrate();
                let baseline = snap(0, 0);
                let entries = (0usize..160).map(|i| [i as u64; 38]);
                let mut frames = $owned(entries);
                let start = snap(frames.len(), frames.capacity());
                if $raw && $at < frames.len() {
                    mem::raw_next();
                }
                let tail = frames.split_off($at);
                let split = snap(tail.len(), tail.capacity());
                assert_eq!(frames.capacity(), start.2);
                let rest = tail.into_iter();
                (frames, rest, [baseline, start, split])
            }};
        }

        for (at, count) in [(160, 0), (0, 3), (9, 150), (100, 10)] {
            for raw in [false, true] {
                let (mut old, mut old_rest, old_start) = trace!(Vec::<Entry>::from_iter, raw, at);
                let prefix: Vec<Entry> = old_rest.by_ref().take(count).collect();
                let prefix_state = snap(prefix.len(), prefix.capacity());
                old.extend(prefix);
                let rejoined = snap(old.len(), old.capacity());
                old.extend(old_rest);
                let done = snap(old.len(), old.capacity());
                assert!(old.iter().map(|entry| entry[0]).eq(0..160));
                let mut old_destination = Vec::new();
                old_destination.extend(old);
                let moved = snap(old_destination.len(), old_destination.capacity());
                drop(old_destination);
                let released = snap(0, 0);

                let (mut owned, mut rest, owned_start) = trace!(OwnedVec::from_exact_iter, raw, at);
                assert_eq!(owned_start, old_start, "initial: {at} {count} {raw}");
                let prefix = rest.take_prefix(count);
                assert_eq!(
                    snap(prefix.len(), prefix.capacity()),
                    prefix_state,
                    "prefix: {at} {count} {raw}"
                );
                owned.extend_owned(prefix);
                assert_eq!(snap(owned.len(), owned.capacity()), rejoined);
                owned.extend_remaining(rest);
                assert_eq!(snap(owned.len(), owned.capacity()), done);
                assert!(owned.iter().map(|entry| entry[0]).eq(0..160));
                let mut destination = OwnedVec::new();
                destination.extend_owned(owned);
                assert_eq!(snap(destination.len(), destination.capacity()), moved);
                drop(destination);
                assert_eq!(snap(0, 0), released);
            }
        }
    }

    #[test]
    fn consuming_iteration_keeps_capacity_charged_even_after_exhaustion() {
        crate::mem::reset_request();
        crate::mem::calibrate();
        let baseline = crate::mem::usage_now();
        let values = OwnedVec::from_exact_iter([[1u64; 4], [2; 4]].into_iter());
        let live = crate::mem::usage_now();
        assert!(live > baseline);
        let mut iter = values.into_iter();
        assert_eq!(iter.next(), Some([1; 4]));
        assert_eq!(iter.next_back(), Some([2; 4]));
        assert_eq!(iter.next(), None);
        assert_eq!(crate::mem::usage_now(), live);
        equal_when_observed();
        drop(iter);
        assert_eq!(crate::mem::usage_now(), baseline);
        equal_when_observed();
    }

    #[test]
    fn in_place_filter_and_smaller_map_preserve_original_bytes_and_provenance() {
        crate::mem::reset_request();
        crate::mem::calibrate();
        for raw in [false, true] {
            if raw {
                crate::mem::raw_next();
            }
            let mut values = OwnedVec::with_capacity(17);
            for n in 0..7u64 {
                values.push([n; 4]);
            }
            let pointer = values.as_ptr() as usize;
            let live = crate::mem::usage_now();
            let filtered = values.filter_map_in_place(|v| (v[0] % 2 == 0).then_some(v));
            assert_eq!(filtered.len(), 4);
            assert_eq!(filtered.capacity(), 17);
            assert_eq!(filtered.as_ptr() as usize, pointer);
            let smaller = filtered.map_in_place(|v| [v[0], v[1]]);
            assert_eq!(smaller.capacity(), 34);
            assert_eq!(smaller.as_ptr() as usize, pointer);
            assert_eq!(crate::mem::usage_now(), live);
            equal_when_observed();
            let empty = smaller.filter_map_in_place(|_| None::<[u64; 2]>);
            assert_eq!(empty.len(), 0);
            assert_eq!(empty.capacity(), 34);
            assert_eq!(empty.as_ptr() as usize, pointer);
            assert_eq!(crate::mem::usage_now(), live);
            drop(empty);
            equal_when_observed();
        }
    }

    struct Probe {
        drops: Rc<Cell<usize>>,
        panic: bool,
    }
    impl Drop for Probe {
        fn drop(&mut self) {
            self.drops.set(self.drops.get() + 1);
            assert!(!self.panic, "payload cleanup");
        }
    }

    #[test]
    fn panicking_payload_and_producer_still_retire_the_buffer_after_physical_free() {
        crate::mem::reset_request();
        crate::mem::calibrate();
        let drops = Rc::new(Cell::new(0));
        let values = OwnedVec::from_exact_iter([true, false].into_iter().map(|panic| Probe {
            drops: drops.clone(),
            panic,
        }));
        let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drop(values)));
        assert!(panic.is_err());
        drop(panic);
        assert_eq!(drops.get(), 2);
        equal_when_observed();
        let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            OwnedVec::from_exact_iter((0..8).map(|n| {
                assert!(n != 3, "producer stopped");
                Probe {
                    drops: drops.clone(),
                    panic: false,
                }
            }))
        }));
        assert!(panic.is_err());
        drop(panic);
        assert_eq!(drops.get(), 5);
        equal_when_observed();
    }

    #[test]
    fn dfs_stack_keeps_each_consumed_buffer_until_its_original_pop() {
        crate::mem::reset_request();
        crate::mem::calibrate();
        let baseline = crate::mem::usage_now();
        let mut stack = DropStack::new(OwnedVec::from_exact_iter([[0u64; 4]].into_iter()));
        let before_child = crate::mem::usage_now();
        let child = OwnedVec::from_exact_iter([[1u64; 4], [2; 4]].into_iter());
        let child_charge = crate::mem::usage_now() - before_child;
        stack.push(child);
        let live = crate::mem::usage_now();
        assert_eq!(stack.next(), Some([1; 4]));
        assert_eq!(stack.next(), Some([2; 4]));
        assert_eq!(stack.next(), None);
        assert_eq!(crate::mem::usage_now(), live);
        equal_when_observed();
        stack.pop();
        assert_eq!(crate::mem::usage_now(), live - child_charge);
        equal_when_observed();
        assert_eq!(stack.next(), Some([0; 4]));
        assert_eq!(stack.next(), None);
        stack.pop();
        assert!(stack.is_empty());
        drop(stack);
        assert_eq!(crate::mem::usage_now(), baseline);
        equal_when_observed();
    }

    #[test]
    fn retired_and_compiler_buffers_keep_their_provenance_during_growth_and_moves() {
        crate::mem::reset_request();
        let mut old = OwnedVec::from_exact_iter([[1u64; 4]].into_iter());
        let mut compiler = {
            let _pause = crate::mem::pause();
            OwnedVec::from_exact_iter([[2u64; 4]].into_iter())
        };
        crate::mem::reset_request();
        crate::mem::calibrate();
        let current = OwnedVec::from_exact_iter([[3u64; 4]].into_iter());
        let live = crate::mem::usage_now();
        old.reserve_exact(8192);
        compiler.reserve_exact(8192);
        assert_eq!(crate::mem::usage_now(), live);
        drop(old.into_iter());
        drop(compiler.map_in_place(|v| [v[0]; 2]));
        assert_eq!(crate::mem::usage_now(), live);
        drop(current);
    }
    #[test]
    fn position_copy_from_keeps_provenance_while_fresh_copy_captures_current_request() {
        crate::mem::reset_request();
        let mut retired = OwnedVec::from_exact_iter([7u32].into_iter());
        let mut compiler = {
            let _pause = crate::mem::pause();
            OwnedVec::from_exact_iter([9u32].into_iter())
        };
        crate::mem::reset_request();
        crate::mem::calibrate();
        let source = OwnedVec::from_exact_iter(0..8193u32);
        let live = crate::mem::usage_now();
        retired.copy_from(&source);
        compiler.copy_from(&source);
        assert_eq!(&*retired, &*source);
        assert_eq!(&*compiler, &*source);
        assert_eq!(crate::mem::usage_now(), live);
        let fresh = retired.copy();
        assert!(crate::mem::usage_now() > live);
        drop(fresh);
        assert_eq!(crate::mem::usage_now(), live);
        let excluded = {
            let _pause = crate::mem::pause();
            source.copy()
        };
        assert_eq!(crate::mem::usage_now(), live);
        drop(excluded);
        retired.clear();
        compiler.clear();
        drop(retired);
        drop(compiler);
        assert_eq!(crate::mem::usage_now(), live);
    }

    #[test]
    fn empty_position_copies_leave_the_next_raw_allocation_untouched() {
        crate::mem::reset_request();
        crate::mem::calibrate();
        let source = OwnedVec::<u32>::with_capacity(17);
        let baseline = crate::mem::usage_now();
        crate::mem::raw_next();
        let copy = source.copy();
        assert_eq!(copy.capacity(), 0);
        assert!(crate::mem::next_is_raw());
        let mut destination = OwnedVec::<u32>::new();
        destination.copy_from(&source);
        assert_eq!(destination.capacity(), 0);
        assert!(crate::mem::next_is_raw());
        assert_eq!(crate::mem::usage_now(), baseline);
        // The marker belongs to this later allocation, not the empty copies.
        let raw = OwnedVec::from_exact_iter([1u32, 2, 3].into_iter());
        assert!(!crate::mem::next_is_raw());
        equal_when_observed();
        drop(raw);
        drop(copy);
        drop(destination);
        assert_eq!(crate::mem::usage_now(), baseline);
        equal_when_observed();
    }
    #[test]
    fn position_copy_from_only_consumes_raw_marker_for_its_first_allocation() {
        crate::mem::reset_request();
        crate::mem::calibrate();
        let source = OwnedVec::from_exact_iter(0..8193u32);
        for capacity in [0, 1, 8193] {
            let mut destination = OwnedVec::with_capacity(capacity);
            if capacity != 0 {
                destination.push(99u32);
            }
            crate::mem::raw_next();
            destination.copy_from(&source);
            assert_eq!(&*destination, &*source);
            // Realloc retains the original buffer's tag; it must not consume
            // a raw marker intended for a later independent allocation.
            assert_eq!(crate::mem::next_is_raw(), capacity != 0);
            equal_when_observed();
            let following = OwnedVec::from_exact_iter([1u32, 2, 3].into_iter());
            assert!(!crate::mem::next_is_raw());
            equal_when_observed();
            drop(following);
            drop(destination);
            equal_when_observed();
        }
    }

    fn check_row_width<const N: usize>() {
        use crate::array::ZArray;
        use crate::zval::Zval;
        for count in [0, 1, 3, 9] {
            let sources: Vec<_> = (0..count)
                .map(|i| {
                    let mut source =
                        ZArray::from_list((0..[0, 1, 5, 17, 129][i % 5]).map(Zval::Long).collect());
                    drop(source.remove(&crate::array::Key::Int(1)));
                    source
                })
                .collect();
            let legacy: Vec<Vec<[u8; N]>> = sources
                .iter()
                .map(|source| source.map_entries(|_, _| [3; N]))
                .collect();
            let owned = OwnedRows::from_exact_iter(
                sources
                    .iter()
                    .map(|source| source.map_entries_owned(|_, _| [3; N])),
            );
            assert_eq!(owned.rows.capacity(), legacy.capacity());
            assert_eq!(size_of::<Vec<[u8; N]>>(), 24);
            for (i, row) in legacy.iter().enumerate() {
                assert_eq!(&owned[i], row.as_slice());
                assert_eq!(owned.rows[i].capacity(), row.capacity());
            }
            let old_projection: Vec<_> = legacy.iter().map(|_| [7u8; N]).collect();
            let new_projection: Vec<_> = owned.iter().map(|_| [7u8; N]).collect();
            assert_eq!(old_projection.capacity(), new_projection.capacity());
            equal_when_observed();
        }
    }

    #[test]
    fn nested_rows_keep_std_outer_and_inner_capacities_including_zst() {
        check_row_width::<0>();
        check_row_width::<1>();
        check_row_width::<32>();
        check_row_width::<2048>();
    }

    #[test]
    fn row_mutation_restores_a_rebuilt_owner_even_when_callback_panics() {
        crate::mem::reset_request();
        crate::mem::calibrate();
        let baseline = crate::mem::usage_now();
        let mut rows = OwnedRows::from_exact_iter(
            (0..3u32).map(|n| OwnedVec::from_exact_iter([n].into_iter())),
        );
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            rows.with_row_mut(1, |row| {
                drop(std::mem::take(row));
                row.reserve_exact(65);
                row.push(9);
                equal_when_observed();
                let _panic_metadata = crate::mem::pause();
                panic!("stop row mutation");
            });
        }));
        assert!(result.is_err());
        drop(result);
        assert_eq!(&rows[0], &[0]);
        assert_eq!(&rows[1], &[9]);
        assert_eq!(&rows[2], &[2]);
        assert_eq!(rows.rows[1].capacity(), 65);
        equal_when_observed();
        drop(rows);
        assert_eq!(crate::mem::usage_now(), baseline);
        equal_when_observed();
    }

    struct RowDropProbe {
        id: usize,
        log: Rc<std::cell::RefCell<Vec<usize>>>,
        panic_once: Rc<Cell<bool>>,
    }
    impl Drop for RowDropProbe {
        fn drop(&mut self) {
            equal_when_observed();
            {
                let _metadata = crate::mem::pause();
                self.log.borrow_mut().push(self.id);
            }
            if self.panic_once.replace(false) {
                let _panic_metadata = crate::mem::pause();
                panic!("stop first row payload");
            }
        }
    }

    #[test]
    fn nested_row_drop_and_constructor_unwind_pair_each_payload_with_its_lease() {
        for payload_panic in [false, true] {
            crate::mem::reset_request();
            crate::mem::calibrate();
            let (log, panic_once) = {
                let _metadata = crate::mem::pause();
                (
                    Rc::new(std::cell::RefCell::new(Vec::new())),
                    Rc::new(Cell::new(payload_panic)),
                )
            };
            let baseline = crate::mem::usage_now();
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let rows = OwnedRows::from_exact_iter((0..4).map(|id| {
                    if !payload_panic && id == 2 {
                        let _panic_metadata = crate::mem::pause();
                        panic!("stop row production");
                    }
                    OwnedVec::from_exact_iter(
                        [RowDropProbe {
                            id,
                            log: log.clone(),
                            panic_once: panic_once.clone(),
                        }]
                        .into_iter(),
                    )
                }));
                drop(rows);
            }));
            assert!(result.is_err());
            drop(result);
            assert_eq!(
                &*log.borrow(),
                if payload_panic {
                    &[0, 1, 2, 3][..]
                } else {
                    &[0, 1][..]
                }
            );
            assert_eq!(crate::mem::usage_now(), baseline);
            equal_when_observed();
        }
    }

    #[test]
    fn entry_copy_uses_std_clone_capacity_and_retains_only_existing_php_handles() {
        crate::mem::reset_request();
        crate::mem::calibrate();
        use crate::array::{ArrayHandle, Key, ZArray};
        use crate::zval::{ZRef, ZStr, Zval};
        let child = ArrayHandle::new(ZArray::new());
        let reference = ZRef::new(Zval::Long(7));
        let string = ZStr::from_slice(b"entry copy");
        let mut entries = OwnedVec::with_capacity(17);
        entries.push((Key::Int(0), Zval::Arr(child.clone())));
        entries.push((Key::Str(string.clone()), Zval::Ref(reference.clone())));
        let before = (
            ArrayHandle::strong_count(&child),
            reference.refcount(),
            string.rc().rc_count(),
        );
        let legacy = entries.values.clone();
        let copy = entries.copy_entries();
        assert_eq!(copy.capacity(), legacy.capacity());
        assert_eq!(copy.capacity(), entries.len());
        assert_eq!(ArrayHandle::strong_count(&child), before.0 + 2);
        assert_eq!(reference.refcount(), before.1 + 2);
        assert_eq!(string.rc().rc_count(), before.2 + 2);
        equal_when_observed();
        drop(copy);
        drop(legacy);
        assert_eq!(
            (
                ArrayHandle::strong_count(&child),
                reference.refcount(),
                string.rc().rc_count()
            ),
            before
        );
        let empty = OwnedVec::<(Key, Zval)>::with_capacity(17);
        crate::mem::raw_next();
        let copy = empty.copy_entries();
        assert_eq!(copy.capacity(), 0);
        assert!(crate::mem::next_is_raw());
        let following = OwnedVec::from_exact_iter([1u8].into_iter());
        assert!(!crate::mem::next_is_raw());
        drop(following);
        equal_when_observed();
    }

    #[cfg(feature = "heap-accounting-shadow")]
    #[test]
    fn nested_projection_trace_matches_real_std_collect_before_each_allocation() {
        use crate::array::{Key, ZArray};
        use crate::mem::{self, AccountingState};
        use crate::zval::{ZStr, Zval};
        fn record(trace: &mut Vec<(AccountingState, bool)>) {
            let (owned, observed) = mem::accounting_comparison();
            assert_eq!(owned, observed);
            let raw = mem::next_is_raw();
            let _metadata = mem::pause();
            trace.push((owned, raw));
        }
        fn trace(count: usize, raw: bool, owned: bool) -> Vec<(AccountingState, bool)> {
            let sources: Vec<_> = {
                let _metadata = mem::pause();
                (0..count)
                    .map(|i| {
                        let mut source = ZArray::from_list(
                            (0..[0, 1, 5, 17, 129][i % 5]).map(Zval::Long).collect(),
                        );
                        drop(source.remove(&Key::Int(1)));
                        source
                    })
                    .collect()
            };
            mem::reset_request();
            mem::calibrate();
            let mut trace = Vec::new();
            if raw {
                mem::raw_next();
            }
            let mut produce = |index: usize, source: &ZArray, owned| {
                if index.is_multiple_of(2) {
                    mem::raw_next();
                }
                let mut project = |_: &Key, value: &Zval| {
                    let Zval::Long(n) = value else { unreachable!() };
                    let payload =
                        ZStr::from_slice(&[b'x'; 4096][..[0, 1, 17, 4096][*n as usize % 4]]);
                    record(&mut trace);
                    payload
                };
                if owned {
                    let row = source.map_entries_owned(&mut project);
                    record(&mut trace);
                    Ok(row)
                } else {
                    let row = source.map_entries(&mut project);
                    record(&mut trace);
                    Err(row)
                }
            };
            if owned {
                let rows =
                    OwnedRows::from_exact_iter(sources.iter().enumerate().map(|(i, source)| {
                        match produce(i, source, true) {
                            Ok(row) => row,
                            Err(_) => unreachable!(),
                        }
                    }));
                record(&mut trace);
                let arguments: Vec<_> = rows
                    .iter()
                    .map(|_| {
                        record(&mut trace);
                        ZStr::from_slice(b"argument projection")
                    })
                    .collect();
                record(&mut trace);
                drop(arguments);
                record(&mut trace);
                drop(rows);
            } else {
                let rows: Vec<Vec<ZStr>> = sources
                    .iter()
                    .enumerate()
                    .map(|(i, source)| match produce(i, source, false) {
                        Err(row) => row,
                        Ok(_) => unreachable!(),
                    })
                    .collect();
                record(&mut trace);
                let arguments: Vec<_> = rows
                    .iter()
                    .map(|_| {
                        record(&mut trace);
                        ZStr::from_slice(b"argument projection")
                    })
                    .collect();
                record(&mut trace);
                drop(arguments);
                record(&mut trace);
                drop(rows);
            }
            record(&mut trace);
            // Preserve the no-allocation marker observation above, then consume
            // a still-pending marker at a real following allocation.
            if mem::next_is_raw() {
                drop(OwnedVec::<u8>::with_capacity(1));
            }
            trace
        }
        for count in [0, 1, 3, 9] {
            for raw in [false, true] {
                assert_eq!(
                    trace(count, raw, true),
                    trace(count, raw, false),
                    "rows={count} raw={raw}"
                );
            }
        }
    }

    #[test]
    fn nested_rows_preserve_retired_and_paused_provenance_while_copies_are_fresh() {
        use crate::array::Key;
        use crate::zval::Zval;
        let make = || {
            OwnedRows::from_exact_iter((0..3usize).map(|n| {
                OwnedVec::from_exact_iter([(Key::Int(n as i64), Zval::Long(n as i64))].into_iter())
            }))
        };
        crate::mem::reset_request();
        let mut retired = make();
        let mut paused = {
            let _compiler = crate::mem::pause();
            make()
        };
        crate::mem::reset_request();
        crate::mem::calibrate();
        let baseline = crate::mem::usage_now();
        let fresh = retired.with_row_mut(0, |row| row.copy_entries());
        assert!(crate::mem::usage_now() > baseline);
        equal_when_observed();
        drop(fresh);
        assert_eq!(crate::mem::usage_now(), baseline);
        let excluded = {
            let _compiler = crate::mem::pause();
            retired.with_row_mut(0, |row| row.copy_entries())
        };
        assert_eq!(crate::mem::usage_now(), baseline);
        drop(excluded);
        equal_when_observed();
        retired.with_row_mut(0, |row| row.reserve_exact(8193));
        paused.with_row_mut(1, |row| row.reserve_exact(8193));
        assert_eq!(crate::mem::usage_now(), baseline);
        // The old physical observer has no request epoch on realloc. From
        // this point it observes the retired buffer's physical growth, while
        // its explicit owner correctly keeps that growth out of this request.
        drop(retired);
        drop(paused);
        assert_eq!(crate::mem::usage_now(), baseline);
    }
}
