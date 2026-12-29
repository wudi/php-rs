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
            Self::Str(text) if text.counted().is_none() => Some(self.clone()),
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
            Self::Str(text) if text.counted().is_none() => Some(self.clone()),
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
        self.inline_string_key().or_else(|| self.other_string_key())
    }

    #[inline(always)]
    pub(crate) fn inline_string_key(&self) -> Option<&crate::zval::ZStr> {
        use crate::array::Key;
        if let Repr::Inline(Key::Str(text)) = &self.0 {
            return Some(text);
        }
        None
    }

    #[cold]
    fn other_string_key(&self) -> Option<&crate::zval::ZStr> {
        use crate::array::Key;
        match &**self {
            Key::Str(s) => Some(s),
            Key::Int(_) => None,
        }
    }

    #[inline(always)]
    pub(crate) fn is_inline_key(&self) -> bool {
        matches!(self.0, Repr::Inline(_))
    }

    /// Unpromoted buckets have no shared key version to retire.
    #[inline(always)]
    pub(crate) fn release_inline_key(self) {
        debug_assert!(self.is_inline_key());
        if let Repr::Inline(crate::array::Key::Str(text)) = self.0 {
            drop(text);
        } else {
            std::mem::forget(self);
        }
    }

    /// A nested table can also contain keys retained by a read handle.
    /// Keep the version's finalizer out of the inline bucket walk.
    #[inline(always)]
    pub(crate) fn release_key(self) {
        #[inline(never)]
        fn release_version(version: Rc<crate::array::Key>) {
            drop(version);
        }

        match self.0 {
            Repr::Inline(crate::array::Key::Str(text)) => drop(text),
            Repr::Read(version) => release_version(version),
            Repr::Inline(crate::array::Key::Int(_)) | Repr::Hole | Repr::Vacant => {}
        }
    }

    /// Keep the tag check separate from accessing the string header.
    #[inline(always)]
    pub(crate) fn counted_string_key(&self) -> Option<crate::kernel::string::CountedString<'_>> {
        debug_assert!(self.is_inline_key());
        self.inline_string_key()?.counted()
    }

    #[inline(always)]
    pub(crate) fn inline_key(&self) -> &crate::array::Key {
        let Repr::Inline(key) = &self.0 else {
            unreachable!("expected an unpromoted array key");
        };
        key
    }
}

impl ArraySlot<crate::zval::Zval> {
    /// A direct match also excludes holes and shared read versions.
    #[inline(always)]
    pub(crate) fn inline_object(&self) -> Option<&crate::object::ZObj> {
        match &self.0 {
            Repr::Inline(crate::zval::Zval::Obj(object)) => Some(object),
            _ => None,
        }
    }

    /// A separating copy of an unpromoted table can copy each complete
    /// inline slot while retaining its payload. Preserve holes independently
    /// of live Undef values. The caller has ruled out reference separation.
    #[inline(always)]
    pub(crate) fn copy_inline(&self) -> Self {
        use crate::zval::Zval;
        match &self.0 {
            // Retain the handle directly on object maps. The remaining
            // owners use the normal slot copy, including nested arrays.
            Repr::Inline(Zval::Obj(object)) => Self::new(Zval::Obj(object.clone())),
            Repr::Inline(value) => Self::new(value.clone()),
            Repr::Hole => Self::hole(),
            _ => unreachable!("expected an unpromoted array slot"),
        }
    }

    /// Retire the only possible value owner in a plain table. Leave a
    /// hole before dropping it so the vector still owns a valid suffix
    /// and the entire allocation if a release unwinds.
    #[inline(always)]
    pub(crate) fn clear_plain_string(&mut self) {
        if let Repr::Inline(crate::zval::Zval::Str(text)) = &self.0
            && text.counted().is_some()
        {
            std::mem::replace(self, Self::hole()).release_plain();
        }
    }

    /// An unpromoted table with only strings, scalars and holes has
    /// just one owning variant. Avoid general value drop glue in this walk.
    #[inline(always)]
    pub(crate) fn release_plain(self) {
        use crate::zval::Zval;
        if let Repr::Inline(Zval::Str(text)) = self.0 {
            drop(text);
        } else {
            debug_assert!(matches!(
                self.0,
                Repr::Inline(
                    Zval::Undef | Zval::Null | Zval::Bool(_) | Zval::Long(_) | Zval::Double(_)
                ) | Repr::Hole
            ));
            // The table flags exclude all other owners. Avoid dispatching
            // general value drop glue for the non-string tags.
            std::mem::forget(self);
        }
    }

    /// Check each occurrence separately. Only a non-final owner already
    /// in the root buffer can skip the collector notification.
    #[inline(always)]
    fn release_object(object: crate::object::ZObj) {
        if object.is_buffered_and_shared() {
            object.drop_borrow();
        } else {
            drop(object);
        }
    }

    /// Keep the key alive through the value release, including on unwind.
    #[inline(always)]
    pub(crate) fn release_with_key(self, key: ArraySlot<crate::array::Key>) {
        self.release_replaced();
        key.release_inline_key();
    }

    /// Retire a checked write after the table borrow has ended. Promoted
    /// versions stay shared with their readers until the last read ends.
    #[inline(always)]
    pub(crate) fn release_replaced(self) {
        use crate::zval::Zval;
        match self.0 {
            Repr::Inline(Zval::Obj(object)) => Self::release_object(object),
            Repr::Inline(Zval::Str(text)) => drop(text),
            Repr::Inline(
                Zval::Undef | Zval::Null | Zval::Bool(_) | Zval::Long(_) | Zval::Double(_),
            )
            | Repr::Hole => {
                std::mem::forget(self);
            }
            _ => self.release_other_value(),
        }
    }

    // Keep general drop glue outside the bucket loop and checked writes.
    #[inline(never)]
    fn release_other_value(self) {
        drop(self);
    }

    /// Release non-array owners in place. A promoted array can be handed
    /// to the iterative destructor only when no read retains this version.
    #[inline(always)]
    pub(crate) fn release_except_array(self) -> Option<crate::array::ArrayHandle> {
        use crate::zval::Zval;

        // Keep the general Zval destructor and promoted version handling
        // off the path that hands an inline child to the traversal cursor.
        match self.0 {
            Repr::Inline(Zval::Arr(child)) => return Some(child),
            Repr::Inline(Zval::Str(text)) => drop(text),
            Repr::Inline(Zval::Obj(object)) => Self::release_object(object),
            Repr::Inline(
                Zval::Undef | Zval::Null | Zval::Bool(_) | Zval::Long(_) | Zval::Double(_),
            )
            | Repr::Hole
            | Repr::Vacant => std::mem::forget(self),
            _ => return self.release_other(),
        }
        None
    }

    #[inline(never)]
    fn release_other(self) -> Option<crate::array::ArrayHandle> {
        use crate::zval::Zval;
        if let Repr::Read(version) = self.0
            && let Some(Zval::Arr(child)) = Rc::into_inner(version)
        {
            return Some(child);
        }
        None
    }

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

    /// Resolve the slot once for both the liveness check and the read.
    /// A temporarily extracted value also reads as undefined.
    #[inline(always)]
    pub(crate) fn live_value(&self) -> Option<&crate::zval::Zval> {
        let value = match &self.0 {
            Repr::Inline(value) => value,
            Repr::Read(value) => value.as_ref(),
            Repr::Hole => return None,
            Repr::Vacant => unreachable!("array slot promotion is not reentrant"),
        };
        (!value.is_undef()).then_some(value)
    }

    #[inline(always)]
    pub(crate) fn is_undef(&self) -> bool {
        self.live_value().is_none()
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
        self.replace_live(value).into_displaced()
    }

    #[inline(always)]
    pub(crate) fn replace_live(&mut self, value: crate::zval::Zval) -> Self {
        assert!(!self.is_hole(), "cannot replace a deleted array bucket");
        std::mem::replace(self, Self::new(value))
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
