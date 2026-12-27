//! Call/frame payload owner backed inline by [`ArgumentValues`] (`KernelVec<Zval>`).
//!
//! Eliminates `Option<Box<ArgumentValues>>` double indirection and thread-local
//! descriptor/slot caches: small buffers are served directly in O(1) from
//! `RequestHeap` slabs, and drops skip `drop_glue<Zval>` for scalar slots.

#![forbid(unsafe_code)]

use crate::args::ArgumentValues;
use crate::zval::Zval;
use std::fmt;
use std::ops::{Deref, DerefMut};

pub struct ValueBuffer {
    values: ArgumentValues,
}

impl ValueBuffer {
    #[inline(always)]
    pub const fn new() -> Self {
        Self {
            values: ArgumentValues::new(),
        }
    }

    #[inline(always)]
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            values: ArgumentValues::with_capacity(capacity),
        }
    }

    #[inline(always)]
    pub(crate) fn undef(count: usize) -> Self {
        Self {
            values: ArgumentValues::frame_slots_on_stack(count),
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
    pub(crate) fn from_values(values: ArgumentValues) -> Self {
        Self { values }
    }

    /// Parameter CVs already occupy the leading slots. Only initialize the
    /// remaining locals once the call has passed argument validation.
    #[inline(always)]
    pub(crate) fn take_frame_slots(&mut self, count: usize) -> Self {
        if self.is_empty() {
            return Self::undef(count);
        }
        if self.capacity() >= count && self.len() <= count {
            let mut slots = std::mem::take(self);
            slots.resize_undef(count);
            return slots;
        }
        let mut slots = Self::undef(count);
        let n = self.len().min(count);
        slots[..n].swap_with_slice(&mut self[..n]);
        slots
    }

    #[inline(always)]
    pub fn capacity(&self) -> usize {
        self.values.capacity()
    }

    #[inline(always)]
    pub fn reserve(&mut self, additional: usize) {
        self.values.reserve(additional);
    }

    #[inline(always)]
    pub fn reserve_exact(&mut self, additional: usize) {
        self.values.reserve_exact(additional);
    }

    #[inline(always)]
    pub fn push(&mut self, value: Zval) {
        self.values.push(value);
    }

    #[inline]
    pub(crate) fn pop(&mut self) -> Option<Zval> {
        self.values.pop()
    }

    #[inline]
    pub fn resize(&mut self, len: usize, value: Zval) {
        self.values.resize_values(len, value);
    }

    #[inline(always)]
    pub(crate) fn resize_undef(&mut self, len: usize) {
        self.values.resize_undef(len);
    }

    #[inline]
    pub(crate) fn split_off(&mut self, at: usize) -> ArgumentValues {
        self.values.split_off(at)
    }

    #[inline(always)]
    pub fn into_values(mut self) -> ArgumentValues {
        std::mem::take(&mut self.values)
    }
}

impl Drop for ValueBuffer {
    #[inline(always)]
    fn drop(&mut self) {
        if !self.values.is_on_stack() && !self.values.is_empty() {
            self.values.retire_slots();
        }
    }
}

impl Clone for ValueBuffer {
    fn clone(&self) -> Self {
        Self {
            values: self.values.copy_values(),
        }
    }
}

impl Default for ValueBuffer {
    #[inline(always)]
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Debug for ValueBuffer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.values.fmt(f)
    }
}

impl Deref for ValueBuffer {
    type Target = [Zval];
    #[inline(always)]
    fn deref(&self) -> &[Zval] {
        &self.values
    }
}

impl DerefMut for ValueBuffer {
    #[inline(always)]
    fn deref_mut(&mut self) -> &mut [Zval] {
        &mut self.values
    }
}

impl IntoIterator for ValueBuffer {
    type Item = Zval;
    type IntoIter = crate::owned_vec::IntoIter<Zval>;
    #[inline(always)]
    fn into_iter(self) -> Self::IntoIter {
        self.into_values().into_iter()
    }
}

impl<'a> IntoIterator for &'a ValueBuffer {
    type Item = &'a Zval;
    type IntoIter = std::slice::Iter<'a, Zval>;
    #[inline(always)]
    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

impl<'a> IntoIterator for &'a mut ValueBuffer {
    type Item = &'a mut Zval;
    type IntoIter = std::slice::IterMut<'a, Zval>;
    #[inline(always)]
    fn into_iter(self) -> Self::IntoIter {
        self.iter_mut()
    }
}

/// Request-local heap buffers for pending calls. Each bin holds empty
/// allocations with at least 4, 8, 16, 32, 64 or 128 slots respectively.
/// Stack storage stays with its frame, and large allocations are short lived.
#[derive(Default)]
pub(crate) struct SlotPool {
    bins: [Vec<ValueBuffer>; 6],
}

impl SlotPool {
    /// Direct calls already know the complete argument list. Initialize
    /// the frame length once and fill its parameter prefix in place.
    #[inline(always)]
    pub(crate) fn frame_with_args(
        &mut self,
        count: usize,
        args: impl ExactSizeIterator<Item = Zval>,
    ) -> ValueBuffer {
        let mut slots = self.pending(count);
        slots.resize_undef(count);
        for (dst, value) in slots[..args.len()].iter_mut().zip(args) {
            // Each fresh slot is visited once and owns no value to release.
            debug_assert!(dst.is_undef());
            std::mem::forget(std::mem::replace(dst, value));
        }
        slots
    }

    /// Reserve the final frame while evaluating the remaining arguments.
    /// A nested call gets a disjoint reservation, including across suspension.
    #[inline(always)]
    pub(crate) fn pending(&mut self, count: usize) -> ValueBuffer {
        match ArgumentValues::try_stack_capacity(count) {
            Some(values) => ValueBuffer::from_values(values),
            None => self.acquire(count),
        }
    }

    #[inline]
    pub(crate) fn acquire(&mut self, count: usize) -> ValueBuffer {
        if count > 128 {
            return ValueBuffer::with_capacity(count);
        }
        let capacity = count.max(4).next_power_of_two();
        let bin = capacity.ilog2() as usize - 2;
        self.bins[bin]
            .pop()
            .unwrap_or_else(|| ValueBuffer::with_capacity(capacity))
    }

    #[inline]
    pub(crate) fn recycle(&mut self, mut slots: ValueBuffer) {
        debug_assert!(!slots.is_on_stack());
        let capacity = slots.capacity();
        if (4..=128).contains(&capacity) {
            let bin = &mut self.bins[capacity.ilog2() as usize - 2];
            if bin.len() < 64 {
                slots.values.retire_slots();
                bin.push(slots);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pending_stack_arguments_transfer_and_reclaim_out_of_order() {
        let _request = crate::RequestGuard::begin();
        let mut pool = SlotPool::default();
        let mut first = pool.pending(12);
        assert!(first.is_empty() && first.is_on_stack());
        let ptr = first.as_ptr();
        first.push(Zval::Long(7));
        let mut second = pool.pending(6);
        second.push(Zval::Long(8));
        let frame = first.take_frame_slots(12);
        assert_eq!(frame.as_ptr(), ptr);
        assert!(matches!(frame[0], Zval::Long(7)));
        assert!(frame[1..].iter().all(Zval::is_undef));
        drop(frame);
        assert!(matches!(second[0], Zval::Long(8)));
        drop(second);

        let reused = ValueBuffer::undef(18);
        assert_eq!(reused.as_ptr(), ptr);
        assert!(reused.iter().all(Zval::is_undef));
        assert!(!pool.pending(513).is_on_stack());
    }

    #[test]
    fn moved_pending_values_leave_undefined_stack_slots() {
        let _request = crate::RequestGuard::begin();
        let mut pool = SlotPool::default();
        let mut args = pool.pending(3);
        let ptr = args.as_ptr();
        args.push(Zval::Long(1));
        args.push(Zval::str("second"));
        args.push(Zval::Long(3));
        let tail = args.split_off(2);
        let mut iter = args.into_iter();
        let last = iter.next_back().unwrap();
        drop(iter);
        let mut grown = pool.pending(3);
        assert_eq!(grown.as_ptr(), ptr);
        for i in 0..4 {
            grown.push(Zval::Long(i));
        }
        assert!(!grown.is_on_stack());
        let reused = ValueBuffer::undef(3);
        assert_eq!(reused.as_ptr(), ptr);
        assert!(reused.iter().all(Zval::is_undef));
        assert!(matches!(tail[0], Zval::Long(3)));
        assert!(matches!(last, Zval::Str(s) if s.as_bytes() == b"second"));
    }

    #[test]
    fn recycled_arguments_only_initialize_live_slots() {
        let _request = crate::RequestGuard::begin();
        let mut pool = SlotPool::default();
        for count in [1, 4, 5, 8, 9, 17, 32, 65, 128] {
            let mut args = pool.acquire(count);
            let ptr = args.as_ptr();
            args.push(Zval::Long(13));
            let mut frame = args.take_frame_slots(count);
            assert_eq!(frame.as_ptr(), ptr);
            assert_eq!(frame.len(), count);
            assert!(matches!(frame[0], Zval::Long(13)));
            assert!(frame[1..].iter().all(Zval::is_undef));
            frame[count - 1] = Zval::Bool(true);
            pool.recycle(frame);
            let reused = pool.acquire(count);
            assert!(reused.is_empty());
            assert_eq!(reused.as_ptr(), ptr);
        }
        let large = pool.acquire(129);
        pool.recycle(large);
        assert!(pool.bins.iter().all(Vec::is_empty));
    }
}
