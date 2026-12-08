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
    pub(crate) fn clamp_stack_len(&mut self, used: usize) {
        self.values.clamp_stack_len(used);
    }

    #[inline(always)]
    pub(crate) fn is_on_stack(&self) -> bool {
        self.values.is_on_stack()
    }

    #[inline(always)]
    pub(crate) fn from_values(values: ArgumentValues) -> Self {
        Self { values }
    }

    #[inline]
    pub(crate) fn into_frame_slots(mut self, count: usize) -> Self {
        if self.values.len() < count {
            self.values.resize_undef_exact(count);
        }
        self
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

    #[inline(always)]
    pub(crate) fn push_reusing_first_slots(
        &mut self,
        value: Zval,
        callee_slots: impl FnOnce() -> Option<u32>,
    ) {
        if self.values.capacity() == 0
            && let Some(count) = callee_slots()
        {
            let count = (count as usize).max(4);
            self.values.reserve_exact(count);
        }
        self.values.push(value);
    }

    #[inline]
    pub fn resize(&mut self, len: usize, value: Zval) {
        self.values.resize_values(len, value);
    }

    #[inline(always)]
    pub(crate) fn resize_undef(&mut self, len: usize) {
        self.values.resize_undef(len);
    }

    #[inline(always)]
    pub(crate) fn clear_keep_capacity(&mut self) {
        self.values.retire_slots();
    }

    /// Reset `0..used` to `Zval::Undef` in place while keeping `len` unchanged,
    /// skipping `drop_in_place<Zval>` for scalar/undef slots.
    #[inline]
    pub(crate) fn reset_undef_in_place(&mut self, used: usize) {
        let n = used.min(self.values.len());
        for slot in &mut self.values[..n] {
            match slot {
                Zval::Undef => {}
                Zval::Null | Zval::Bool(_) | Zval::Long(_) | Zval::Double(_) => {
                    std::mem::forget(std::mem::replace(slot, Zval::Undef));
                }
                _ => {
                    *slot = Zval::Undef;
                }
            }
        }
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
        if !self.values.is_on_stack() {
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
