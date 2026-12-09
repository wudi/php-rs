//! Frame control payload backed inline by [`OwnedVec`] (`KernelVec<T>`).

#![forbid(unsafe_code)]

use crate::owned_vec::OwnedVec;
use std::ops::{Deref, DerefMut};

pub struct FrameControlBuffer<T> {
    values: OwnedVec<T>,
}

/// The existing name for the pending-call specialization.
pub type CallBuffer<T> = FrameControlBuffer<T>;

impl<T> FrameControlBuffer<T> {
    #[inline(always)]
    pub const fn new() -> Self {
        Self {
            values: OwnedVec::new(),
        }
    }

    #[inline(always)]
    pub const fn pooled() -> Self {
        Self::new()
    }

    // Native fiber switches park and restore frame buffers.
    #[cfg(not(target_os = "wasi"))]
    #[inline(always)]
    pub(crate) fn replace_payload(&mut self, values: OwnedVec<T>) {
        self.values = values;
    }

    #[cfg(not(target_os = "wasi"))]
    #[inline(always)]
    pub(crate) fn take_payload(&mut self) -> OwnedVec<T> {
        std::mem::take(&mut self.values)
    }

    #[inline(always)]
    pub fn capacity(&self) -> usize {
        self.values.capacity()
    }

    #[inline(always)]
    pub fn push(&mut self, value: T) {
        self.values.push(value);
    }

    #[inline(always)]
    pub fn pop(&mut self) -> Option<T> {
        self.values.pop()
    }

    #[inline(always)]
    pub fn remove(&mut self, index: usize) -> T {
        self.values.remove(index)
    }

    #[inline(always)]
    pub fn retain(&mut self, keep: impl FnMut(&T) -> bool) {
        self.values.retain(keep);
    }

    #[inline(always)]
    pub fn clear(&mut self) {
        self.values.clear();
    }
}

impl<T: Clone> Clone for FrameControlBuffer<T> {
    fn clone(&self) -> Self {
        let mut out = OwnedVec::with_capacity(self.values.len());
        for item in self.values.iter() {
            out.push(item.clone());
        }
        Self { values: out }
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
        &self.values
    }
}

impl<T> DerefMut for FrameControlBuffer<T> {
    #[inline(always)]
    fn deref_mut(&mut self) -> &mut [T] {
        &mut self.values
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
