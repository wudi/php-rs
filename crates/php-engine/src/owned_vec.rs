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

    fn mutate<R>(&mut self, additional: usize, operation: impl FnOnce(&mut Vec<T>) -> R) -> R {
        if additional <= self.capacity() - self.len()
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

    fn track<R>(&mut self, operation: impl FnOnce(&mut Vec<T>) -> R) -> R {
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
        if bytes == 0 {
            self.allocation = BufferAllocation::new();
        }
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
    pub(crate) fn reserve_exact(&mut self, additional: usize) {
        self.mutate(additional, |values| values.reserve_exact(additional));
    }
    pub(crate) fn push(&mut self, value: T) {
        self.mutate(1, |values| values.push(value));
    }
    pub(crate) fn pop(&mut self) -> Option<T> {
        self.values.pop()
    }
    pub(crate) fn retain(&mut self, keep: impl FnMut(&T) -> bool) {
        self.values.retain(keep);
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

    pub(crate) fn clear(&mut self) {
        self.values.clear();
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
impl<T> Default for OwnedVec<T> {
    fn default() -> Self {
        Self::new()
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

    fn equal_when_observed() {
        #[cfg(feature = "heap-accounting-shadow")]
        {
            let (owned, observed) = crate::mem::accounting_comparison();
            assert_eq!(owned, observed);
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
}
