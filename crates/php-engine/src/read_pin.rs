//! Temporary strong ownership whose release is not a PHP unset.

#![forbid(unsafe_code)]

use std::ops::Deref;

use crate::object::ZObj;
use crate::zval::ZRef;

pub(crate) trait ReadPinValue {
    fn release_read(self);
}

impl ReadPinValue for ZObj {
    fn release_read(self) {
        self.drop_borrow();
    }
}

impl ReadPinValue for ZRef {
    fn release_read(self) {
        self.drop_borrow();
    }
}

/// The Option lets Drop consume the handle safely, without changing the layout
/// of ordinary PHP values. Deliberately not Clone: owning_clone explicitly
/// copies the underlying handle with ordinary GC release semantics.
pub(crate) struct ReadPin<T: ReadPinValue> {
    value: Option<T>,
}

impl<T: ReadPinValue> ReadPin<T> {
    pub(crate) fn new(value: T) -> Self {
        Self { value: Some(value) }
    }

    pub(crate) fn owning_clone(&self) -> T
    where
        T: Clone,
    {
        self.deref().clone()
    }
}

impl<T: ReadPinValue> Deref for ReadPin<T> {
    type Target = T;

    fn deref(&self) -> &T {
        self.value.as_ref().expect("a live read pin owns its value")
    }
}

impl<T: ReadPinValue> Drop for ReadPin<T> {
    fn drop(&mut self) {
        if let Some(value) = self.value.take() {
            value.release_read();
        }
    }
}
