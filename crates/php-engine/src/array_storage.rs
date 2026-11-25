//! Array bucket storage; metadata sharing never copies a PHP key or value.

#![forbid(unsafe_code)]

use std::ops::Deref;
use std::rc::Rc;

enum Repr<T> {
    Inline(T),
    Read(Rc<T>),
    /// Only used during promotion, which invokes no PHP code.
    Vacant,
}

pub(crate) struct ArraySlot<T>(Repr<T>);

/// Kept private to the crate: exported array reads must bind this metadata to
/// their existing container owner, rather than treating it as another GC root.
pub(crate) struct SlotRead<T>(Rc<T>);

impl<T> ArraySlot<T> {
    pub(crate) fn new(value: T) -> Self {
        Self(Repr::Inline(value))
    }

    pub(crate) fn read(&mut self) -> SlotRead<T> {
        if let Repr::Read(value) = &self.0 {
            return SlotRead(value.clone());
        }
        // Establish the metadata scope before moving the payload. Rc allocation
        // failure aborts; no user callback runs while the slot is vacant.
        let _metadata = crate::mem::pause();
        let Repr::Inline(value) = std::mem::replace(&mut self.0, Repr::Vacant) else {
            unreachable!("array slot promotion is not reentrant");
        };
        let value = Rc::new(value);
        self.0 = Repr::Read(value.clone());
        SlotRead(value)
    }

    /// Used only with exclusive access to the containing array. An exported
    /// read borrows that owner, so it cannot overlap this operation.
    pub(crate) fn exclusive_mut(&mut self) -> &mut T {
        match &mut self.0 {
            Repr::Inline(value) => value,
            Repr::Read(value) => Rc::get_mut(value).expect("exclusive array slot"),
            Repr::Vacant => unreachable!("array slot promotion is not reentrant"),
        }
    }
}

impl<T: Clone> ArraySlot<T> {
    pub(crate) fn into_inner(self) -> T {
        match self.0 {
            Repr::Inline(value) => value,
            Repr::Read(value) => Rc::try_unwrap(value).unwrap_or_else(|value| (*value).clone()),
            Repr::Vacant => unreachable!("array slot promotion is not reentrant"),
        }
    }

    pub(crate) fn replace(&mut self, value: T) -> T {
        std::mem::replace(self, Self::new(value)).into_inner()
    }
}

impl<T> Deref for ArraySlot<T> {
    type Target = T;

    fn deref(&self) -> &T {
        match &self.0 {
            Repr::Inline(value) => value,
            Repr::Read(value) => value,
            Repr::Vacant => unreachable!("array slot promotion is not reentrant"),
        }
    }
}

impl<T> Deref for SlotRead<T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.0
    }
}
