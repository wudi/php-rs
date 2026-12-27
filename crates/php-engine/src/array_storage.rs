//! Array bucket storage; metadata sharing never copies a PHP key or value.

#![forbid(unsafe_code)]

use std::ops::Deref;
use std::rc::Rc;

pub(crate) trait ArrayPayload: Clone + 'static {
    fn hole_value() -> &'static Self;
    /// A snapshot that carries no PHP owner can live in the read handle.
    fn inline_snapshot(&self) -> Option<Self>;
}

impl ArrayPayload for crate::zval::Zval {
    fn hole_value() -> &'static Self {
        &crate::zval::Zval::Undef
    }

    #[inline(always)]
    fn inline_snapshot(&self) -> Option<Self> {
        match self {
            Self::Undef | Self::Null | Self::Bool(_) | Self::Long(_) | Self::Double(_) => {
                Some(self.clone())
            }
            _ => None,
        }
    }
}

impl ArrayPayload for crate::array::Key {
    fn hole_value() -> &'static Self {
        unreachable!("array keys are never tombstones")
    }

    #[inline(always)]
    fn inline_snapshot(&self) -> Option<Self> {
        match self {
            Self::Int(i) => Some(Self::Int(*i)),
            Self::Str(_) => None,
        }
    }
}

enum Repr<T> {
    Inline(T),
    Read(Rc<T>),
    /// Only used during promotion, which invokes no PHP code.
    Vacant,
    /// A deleted bucket or packed gap, distinct from a live slot whose value
    /// was temporarily extracted as Undef by an owning update.
    Hole,
}

pub(crate) struct ArraySlot<T>(Repr<T>);

enum SlotReadRepr<T> {
    Shared(Rc<T>),
    Inline(T),
}

/// Kept private to the crate: exported array reads must bind this metadata to
/// their existing container owner, rather than treating it as another GC root.
pub(crate) struct SlotRead<T>(SlotReadRepr<T>);

impl<T> SlotRead<T> {
    #[inline(always)]
    pub(crate) fn inline(value: T) -> Self {
        Self(SlotReadRepr::Inline(value))
    }

    #[inline(always)]
    pub(crate) fn is_shared(&self) -> bool {
        matches!(self.0, SlotReadRepr::Shared(_))
    }
}

impl<T: ArrayPayload> ArraySlot<T> {
    #[inline(always)]
    pub(crate) fn new(value: T) -> Self {
        Self(Repr::Inline(value))
    }

    #[inline]
    pub(crate) fn snapshot(&mut self) -> SlotRead<T> {
        if let Repr::Inline(value) = &self.0
            && let Some(copy) = value.inline_snapshot()
        {
            return SlotRead::inline(copy);
        }
        self.read()
    }

    /// Always promote the slot, including scalars. The layout probe uses
    /// this operation to inspect the shared representation directly.
    #[inline(never)]
    pub(crate) fn read(&mut self) -> SlotRead<T> {
        if let Repr::Read(value) = &self.0 {
            return SlotRead(SlotReadRepr::Shared(value.clone()));
        }
        assert!(
            !matches!(self.0, Repr::Hole),
            "cannot read a deleted array bucket"
        );
        // Establish the metadata scope before moving the payload. Rc allocation
        // failure aborts; no user callback runs while the slot is vacant.
        let _metadata = crate::mem::pause();
        let Repr::Inline(value) = std::mem::replace(&mut self.0, Repr::Vacant) else {
            unreachable!("array slot promotion is not reentrant");
        };
        let value = Rc::new(value);
        self.0 = Repr::Read(value.clone());
        SlotRead(SlotReadRepr::Shared(value))
    }

    /// Destruction must release a shared version without cloning its PHP
    /// payload. Only explicit owned extraction may need such a copy.
    pub(crate) fn try_into_inner(self) -> Result<T, SlotRead<T>> {
        match self.0 {
            Repr::Inline(value) => Ok(value),
            Repr::Read(value) => {
                Rc::try_unwrap(value).map_err(|rc| SlotRead(SlotReadRepr::Shared(rc)))
            }
            Repr::Hole => Ok(T::hole_value().clone()),
            Repr::Vacant => unreachable!("array slot promotion is not reentrant"),
        }
    }
}

impl ArraySlot<crate::array::Key> {
    /// Test the common inline string directly. An integer with the same
    /// index tag is a miss, but a promoted key still needs comparison.
    #[inline(always)]
    pub(crate) fn string_key(&self) -> Option<&crate::zval::ZStr> {
        use crate::array::Key;
        if let Repr::Inline(Key::Str(text)) = &self.0 {
            return Some(text);
        }
        self.other_string_key()
    }

    #[cold]
    fn other_string_key(&self) -> Option<&crate::zval::ZStr> {
        use crate::array::Key;
        match &**self {
            Key::Str(s) => Some(s),
            Key::Int(_) => None,
        }
    }

    /// A scalar table's bulk copy and release only need the keys that
    /// own a count. Check this before moving or cloning a string so the
    /// inline key tag and view flags can be tested together.
    #[inline(always)]
    pub(crate) fn counted_string_key(&self) -> Option<&crate::zval::ZStr> {
        debug_assert!(self.is_inline());
        if let Repr::Inline(crate::array::Key::Str(text)) = &self.0
            && text.is_refcounted()
        {
            Some(text)
        } else {
            None
        }
    }

    #[inline(always)]
    pub(crate) fn is_inline(&self) -> bool {
        matches!(self.0, Repr::Inline(_))
    }

    /// Bulk copies are only valid before slot promotion. Validate the
    /// representation separately from retaining the key's PHP owner.
    #[inline(always)]
    pub(crate) fn inline_key(&self) -> &crate::array::Key {
        let Repr::Inline(key) = &self.0 else {
            unreachable!("expected an unpromoted array key");
        };
        key
    }
}

impl ArraySlot<crate::zval::Zval> {
    /// The index normally points directly at a live inline value.
    #[inline(always)]
    pub(crate) fn indexed_value(&self) -> &crate::zval::Zval {
        if let Repr::Inline(value) = &self.0 {
            return value;
        }
        self.other_indexed_value()
    }

    #[cold]
    fn other_indexed_value(&self) -> &crate::zval::Zval {
        self
    }

    /// Position scans need only the tag. Avoid projecting holes to a
    /// borrowed sentinel and then inspecting that sentinel a second time.
    #[inline(always)]
    pub(crate) fn is_undef(&self) -> bool {
        match &self.0 {
            Repr::Inline(value) => value.is_undef(),
            Repr::Read(value) => value.is_undef(),
            Repr::Hole => true,
            Repr::Vacant => unreachable!("array slot promotion is not reentrant"),
        }
    }

    #[inline(always)]
    pub(crate) fn hole() -> Self {
        Self(Repr::Hole)
    }

    #[inline(always)]
    pub(crate) fn is_hole(&self) -> bool {
        matches!(self.0, Repr::Hole)
    }

    #[inline(always)]
    pub(crate) fn remove(&mut self) -> crate::slot::DisplacedValue {
        let old = std::mem::replace(self, Self::hole());
        old.into_displaced()
    }

    #[inline(always)]
    pub(crate) fn displace(&mut self, value: crate::zval::Zval) -> crate::slot::DisplacedValue {
        assert!(!self.is_hole(), "cannot replace a deleted array bucket");
        std::mem::replace(self, Self::new(value)).into_displaced()
    }

    #[inline(always)]
    fn into_displaced(self) -> crate::slot::DisplacedValue {
        use crate::slot::DisplacedValue;
        match self.0 {
            Repr::Inline(value) => DisplacedValue::from_value(value),
            Repr::Read(value) => DisplacedValue::from_shared(value),
            Repr::Hole => DisplacedValue::from_value(crate::zval::Zval::Undef),
            Repr::Vacant => unreachable!("array slot promotion is not reentrant"),
        }
    }

    /// A speculative update may not split a held read or promote a slot.
    #[inline]
    pub(crate) fn unshared_mut(&mut self) -> Option<&mut crate::zval::Zval> {
        match &mut self.0 {
            Repr::Inline(value) => Some(value),
            Repr::Read(value) => Rc::get_mut(value),
            Repr::Hole => None,
            Repr::Vacant => unreachable!("array slot promotion is not reentrant"),
        }
    }

    /// Start a new immutable version when a previous read is still held.
    /// Zval::clone only shares PHP payload owners; the new Rc allocation is
    /// Rust metadata. Callers return displaced ownership before cleanup.
    pub(crate) fn exclusive_mut(&mut self) -> &mut crate::zval::Zval {
        match &mut self.0 {
            Repr::Inline(value) => value,
            Repr::Read(value) => {
                let _metadata = crate::mem::pause();
                Rc::make_mut(value)
            }
            Repr::Vacant => unreachable!("array slot promotion is not reentrant"),
            Repr::Hole => panic!("cannot update a deleted array bucket"),
        }
    }
}

impl<T: ArrayPayload> ArraySlot<T> {
    pub(crate) fn into_inner(self) -> T {
        self.try_into_inner()
            .unwrap_or_else(|value| (*value).clone())
    }

    pub(crate) fn replace(&mut self, value: T) -> T {
        std::mem::replace(self, Self::new(value)).into_inner()
    }
}

impl<T: ArrayPayload> Deref for ArraySlot<T> {
    type Target = T;

    #[inline(always)]
    fn deref(&self) -> &T {
        match &self.0 {
            Repr::Inline(value) => value,
            Repr::Read(value) => value,
            Repr::Hole => T::hole_value(),
            Repr::Vacant => unreachable!("array slot promotion is not reentrant"),
        }
    }
}

impl<T> Deref for SlotRead<T> {
    type Target = T;

    #[inline(always)]
    fn deref(&self) -> &T {
        match &self.0 {
            SlotReadRepr::Shared(rc) => rc,
            SlotReadRepr::Inline(value) => value,
        }
    }
}
