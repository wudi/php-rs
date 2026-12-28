//! Frame control payload backed inline by [`OwnedVec`] (`KernelVec<T>`).

#![forbid(unsafe_code)]

use crate::owned_vec::OwnedVec;
use std::ops::{Deref, DerefMut};

pub struct FrameControlBuffer<T> {
    // Most user frames never have a pending call. Keep the vector inline
    // but initialize it only on first push. An empty allocated vector still
    // owns its capacity across pop, clear and fiber transfer.
    values: Option<OwnedVec<T>>,
}

/// The existing name for the pending-call specialization.
pub type CallBuffer<T> = FrameControlBuffer<T>;

impl<T> FrameControlBuffer<T> {
    #[inline(always)]
    pub const fn new() -> Self {
        Self { values: None }
    }

    #[inline(always)]
    pub const fn pooled() -> Self {
        Self::new()
    }

    #[inline(always)]
    pub(crate) fn install_payload(&mut self, values: OwnedVec<T>) {
        self.values = Some(values);
    }

    /// Completed calls leave an empty vector. Only an unwind needs to
    /// release pending calls before the frame's cold fields and locals.
    #[inline(always)]
    pub(crate) fn recycle_into(&mut self, pool: &mut Vec<OwnedVec<T>>) {
        if let Some(values) = self
            .values
            .take_if(|v| v.capacity() != 0 && pool.len() < 32)
        {
            if values.is_empty() {
                pool.push(values);
            } else {
                Self::clear_and_recycle(values, pool);
            }
        }
    }

    #[inline(never)]
    fn clear_and_recycle(mut values: OwnedVec<T>, pool: &mut Vec<OwnedVec<T>>) {
        values.clear();
        pool.push(values);
    }

    // Native fiber switches park and restore frame buffers.
    #[cfg(not(target_os = "wasi"))]
    #[inline(always)]
    pub(crate) fn replace_payload(&mut self, values: OwnedVec<T>) {
        // take_payload represents an uninitialized buffer by an empty vector.
        self.values = (values.capacity() != 0).then_some(values);
    }

    #[cfg(not(target_os = "wasi"))]
    #[inline(always)]
    pub(crate) fn take_payload(&mut self) -> OwnedVec<T> {
        self.values.take().unwrap_or_default()
    }

    #[inline(always)]
    pub fn capacity(&self) -> usize {
        if size_of::<T>() == 0 {
            usize::MAX
        } else {
            self.values.as_ref().map_or(0, OwnedVec::capacity)
        }
    }

    // Test the descriptor before loading the attached vector's length.
    // A detached frame has no slice or element address to compute.
    #[inline(always)]
    pub fn is_empty(&self) -> bool {
        self.values.as_ref().is_none_or(|values| values.is_empty())
    }

    #[inline(always)]
    pub fn last(&self) -> Option<&T> {
        self.values.as_ref()?.last()
    }

    #[inline(always)]
    pub fn last_mut(&mut self) -> Option<&mut T> {
        self.values.as_mut()?.last_mut()
    }

    #[inline(always)]
    pub fn push(&mut self, value: T) {
        self.push_with(|| value);
    }

    #[inline(always)]
    pub(crate) fn push_with(&mut self, init: impl FnOnce() -> T) {
        self.values.get_or_insert_default().push_with(init);
    }

    /// An attached buffer stays with the frame across successive calls.
    /// Consult the request pool only on the first push after installation
    /// or after restoring a fiber without a reservation.
    #[inline(always)]
    pub(super) fn push_pooled_with(
        &mut self,
        pool: &mut Vec<OwnedVec<T>>,
        init: impl FnOnce() -> T,
    ) {
        self.values
            .get_or_insert_with(|| pool.pop().unwrap_or_default())
            .push_with(init);
    }

    #[inline(always)]
    pub fn pop(&mut self) -> Option<T> {
        self.values.as_mut()?.pop()
    }

    /// Retire a completed call in place without moving its argument buffer.
    #[inline]
    pub(crate) fn drop_last(&mut self) {
        if let Some(values) = &mut self.values
            && let Some(last) = values.len().checked_sub(1)
        {
            values.truncate(last);
        }
    }

    #[inline(always)]
    pub fn remove(&mut self, index: usize) -> T {
        self.values
            .as_mut()
            .expect("empty control buffer")
            .remove(index)
    }

    #[inline(always)]
    pub fn retain(&mut self, keep: impl FnMut(&T) -> bool) {
        if let Some(values) = &mut self.values {
            values.retain(keep);
        }
    }

    #[inline(always)]
    pub fn clear(&mut self) {
        if let Some(values) = &mut self.values {
            values.clear();
        }
    }
}

impl<T: Clone> Clone for FrameControlBuffer<T> {
    fn clone(&self) -> Self {
        let mut snapshot = Self::new();
        if !self.is_empty() {
            snapshot.install_payload(OwnedVec::from_exact_iter(self.iter().cloned()));
        }
        snapshot
    }
}

impl<T> Default for FrameControlBuffer<T> {
    #[inline(always)]
    fn default() -> Self {
        Self::new()
    }
}

impl<T> Deref for FrameControlBuffer<T> {
    type Target = [T];
    #[inline(always)]
    fn deref(&self) -> &[T] {
        self.values.as_deref().unwrap_or_default()
    }
}

impl<T> DerefMut for FrameControlBuffer<T> {
    #[inline(always)]
    fn deref_mut(&mut self) -> &mut [T] {
        self.values.as_deref_mut().unwrap_or_default()
    }
}

impl<'a, T> IntoIterator for &'a FrameControlBuffer<T> {
    type Item = &'a T;
    type IntoIter = std::slice::Iter<'a, T>;
    #[inline(always)]
    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

impl<'a, T> IntoIterator for &'a mut FrameControlBuffer<T> {
    type Item = &'a mut T;
    type IntoIter = std::slice::IterMut<'a, T>;
    #[inline(always)]
    fn into_iter(self) -> Self::IntoIter {
        self.iter_mut()
    }
}

#[cfg(test)]
mod tests {
    use super::FrameControlBuffer;

    #[test]
    fn pooled_push_reuses_only_detached_buffers() {
        let _request = crate::RequestGuard::begin();
        let mut pool = Vec::new();
        let mut source = FrameControlBuffer::new();
        source.push(1);
        source.push(2);
        let capacity = source.capacity();
        source.clear();
        let mut snapshot = source.clone();
        source.recycle_into(&mut pool);
        assert_eq!(pool.len(), 1);
        #[cfg(not(target_os = "wasi"))]
        {
            let payload = snapshot.take_payload();
            snapshot.replace_payload(payload);
        }
        snapshot.push_pooled_with(&mut pool, || 3);
        assert!(pool.is_empty());
        assert_eq!(snapshot.capacity(), capacity);
        source.push(4);
        source.recycle_into(&mut pool);
        snapshot.push_pooled_with(&mut pool, || 5);
        assert_eq!(pool.len(), 1);
        assert_eq!(&*snapshot, &[3, 5]);
    }

    #[test]
    fn empty_control_buffer_keeps_reserved_capacity() {
        let _request = crate::RequestGuard::begin();
        let mut buffer = FrameControlBuffer::<u32>::new();
        assert!(buffer.is_empty());
        assert_eq!(buffer.capacity(), 0);
        assert_eq!(buffer.pop(), None);
        buffer.clear();
        buffer.retain(|_| unreachable!());
        buffer.push(11);
        buffer.push(12);
        let capacity = buffer.capacity();
        let snapshot = buffer.clone();
        assert_eq!(buffer.remove(0), 11);
        assert_eq!(buffer.pop(), Some(12));
        assert_eq!(buffer.capacity(), capacity);
        assert_eq!(&*snapshot, &[11, 12]);
        #[cfg(not(target_os = "wasi"))]
        {
            let saved = buffer.take_payload();
            assert_eq!(buffer.capacity(), 0);
            buffer.replace_payload(saved);
            assert_eq!(buffer.capacity(), capacity);
        }
        buffer.push(13);
        buffer.clear();
        assert_eq!(buffer.capacity(), capacity);
        assert!(buffer.is_empty());
    }
}
