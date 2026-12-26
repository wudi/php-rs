//! Value storage that can promote an escaping read or write without moving it.

#![forbid(unsafe_code)]

use std::cell::{Cell, RefCell};
use std::fmt;
use std::ops::Deref;
use std::rc::Rc;

use crate::kernel::rc::KernelRc;
use crate::zval::{Ty, ZStr, Zval};

/// An owned immutable read. Sharing its storage never clones the PHP value.
/// A replaced value remains alive until its last reader leaves.
pub struct ValueRead(Option<KernelRc<Zval>>);

impl ValueRead {
    pub(crate) const fn undef() -> Self {
        Self(None)
    }

    fn new(value: Zval) -> Self {
        if value.is_undef() {
            Self::undef()
        } else {
            let _metadata = crate::mem::pause();
            Self(Some(KernelRc::new(value)))
        }
    }

    fn share(&self) -> Self {
        Self(self.0.clone())
    }

    /// Copy the PHP value, retaining references.
    pub fn to_value(&self) -> Zval {
        Zval::clone(self)
    }

    /// Copy the PHP value after following references, like reading a variable.
    pub fn deref(&self) -> Zval {
        Zval::deref(self)
    }

    /// Consume an unshared value without introducing a temporary PHP owner.
    pub fn into_value(self) -> Zval {
        match self.0 {
            Some(value) => KernelRc::try_unwrap(value).unwrap_or_else(|value| Zval::clone(&value)),
            None => Zval::Undef,
        }
    }
}

impl Deref for ValueRead {
    type Target = Zval;

    fn deref(&self) -> &Zval {
        self.0.as_deref().unwrap_or(&Zval::Undef)
    }
}

impl fmt::Debug for ValueRead {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&**self, f)
    }
}

impl std::borrow::Borrow<Zval> for ValueRead {
    fn borrow(&self) -> &Zval {
        self
    }
}

/// A value removed from storage. Inline values move out directly; promoted
/// values retain their existing immutable version until cleanup or consumption.
/// This is distinct from an escaping read and needs no new read allocation.
pub struct DisplacedValue(DisplacedRepr);

enum DisplacedRepr {
    Inline(Zval),
    Version(ValueRead),
    SharedArray(Rc<Zval>),
}

impl DisplacedValue {
    pub(crate) fn from_value(value: Zval) -> Self {
        Self(DisplacedRepr::Inline(value))
    }

    pub(crate) fn from_shared(value: Rc<Zval>) -> Self {
        Self(DisplacedRepr::SharedArray(value))
    }

    /// Move an unshared value, or copy the PHP value if another reader still
    /// retains its immutable version, exactly as `ValueRead::into_value` does.
    pub fn into_value(self) -> Zval {
        match self.0 {
            DisplacedRepr::Inline(value) => value,
            DisplacedRepr::Version(value) => value.into_value(),
            DisplacedRepr::SharedArray(value) => {
                Rc::try_unwrap(value).unwrap_or_else(|value| Zval::clone(&value))
            }
        }
    }
}

struct SharedSlot {
    live: Cell<bool>,
    value: RefCell<ValueRead>,
}

/// Identity of one writable slot, independent of its container's address.
/// Removing the owning slot retires this handle; a later insertion has a
/// different identity even when it uses the same key or vector position.
#[derive(Clone)]
pub(crate) struct SlotHandle(KernelRc<SharedSlot>);

impl SlotHandle {
    fn new(value: ValueRead) -> Self {
        let _metadata = crate::mem::pause();
        Self(KernelRc::new(SharedSlot {
            live: Cell::new(true),
            value: RefCell::new(value),
        }))
    }

    pub(crate) fn read(&self) -> ValueRead {
        self.0.value.borrow().share()
    }

    /// Return the old version after releasing the mutation borrow. A retired
    /// slot returns the input unchanged, so it cannot resurrect an old bucket.
    pub(crate) fn replace(&self, value: Zval) -> Result<ValueRead, Zval> {
        if !self.0.live.get() {
            return Err(value);
        }
        let replacement = ValueRead::new(value);
        Ok(self.0.value.replace(replacement))
    }

    fn retire(&self) -> ValueRead {
        self.0.live.set(false);
        self.0.value.replace(ValueRead::undef())
    }
}

enum Repr {
    Inline(Zval),
    Read(ValueRead),
    Shared(SlotHandle),
}

/// Ordinary values remain inline. Only an escaping read allocates an immutable
/// version, and only an escaping write allocates a stable cell. This is storage,
/// not a PHP reference: copies must explicitly copy the PHP value into a fresh
/// slot instead of sharing the writable identity.
pub(crate) struct ValueSlot(Repr);

impl ValueSlot {
    pub(crate) fn new(value: Zval) -> Self {
        Self(Repr::Inline(value))
    }

    fn take_repr(&mut self) -> Repr {
        std::mem::replace(&mut self.0, Repr::Inline(Zval::Undef))
    }

    pub(crate) fn read(&mut self) -> ValueRead {
        match &self.0 {
            Repr::Read(value) => return value.share(),
            Repr::Shared(slot) => return slot.read(),
            Repr::Inline(Zval::Undef) => return ValueRead::undef(),
            Repr::Inline(_) => {}
        }
        let Repr::Inline(value) = self.take_repr() else {
            unreachable!()
        };
        let value = ValueRead::new(value);
        let read = value.share();
        self.0 = Repr::Read(value);
        read
    }

    pub(crate) fn handle(&mut self) -> SlotHandle {
        if let Repr::Shared(slot) = &self.0 {
            return slot.clone();
        }
        let value = match self.take_repr() {
            Repr::Inline(value) => ValueRead::new(value),
            Repr::Read(value) => value,
            Repr::Shared(_) => unreachable!(),
        };
        let slot = SlotHandle::new(value);
        self.0 = Repr::Shared(slot.clone());
        slot
    }

    // The closure is private and only computes copies/scalar queries below.
    // No borrow of the shared cell escapes, and no PHP callback is invoked.
    fn inspect<R>(&self, f: impl FnOnce(&Zval) -> R) -> R {
        match &self.0 {
            Repr::Inline(value) => f(value),
            Repr::Read(value) => f(value),
            Repr::Shared(slot) => f(&slot.read()),
        }
    }

    pub(crate) fn to_value(&self) -> Zval {
        self.inspect(Zval::clone)
    }

    pub(crate) fn deref_value(&self) -> Zval {
        self.inspect(Zval::deref)
    }

    /// Reading an identity should not register the argument as a GC root
    /// through the release of a temporary object owner.
    pub(crate) fn object_handle(&self) -> Option<u32> {
        self.inspect(|value| match value {
            Zval::Obj(object) => Some(object.handle()),
            Zval::Ref(reference) => match &*reference.borrow() {
                Zval::Obj(object) => Some(object.handle()),
                _ => None,
            },
            _ => None,
        })
    }

    pub(crate) fn string_value(&self) -> Option<ZStr> {
        self.inspect(|value| match value {
            Zval::Str(value) => Some(value.clone()),
            Zval::Ref(reference) => match reference.get() {
                Zval::Str(value) => Some(value),
                _ => None,
            },
            _ => None,
        })
    }

    pub(crate) fn is_undef(&self) -> bool {
        self.inspect(Zval::is_undef)
    }

    pub(crate) fn value_type(&self) -> Ty {
        self.inspect(Zval::ty)
    }

    pub(crate) fn replace(&mut self, value: Zval) -> DisplacedValue {
        if let Repr::Shared(slot) = &self.0 {
            return DisplacedValue(DisplacedRepr::Version(
                slot.replace(value).expect("owning slot is live"),
            ));
        }
        DisplacedValue(match std::mem::replace(&mut self.0, Repr::Inline(value)) {
            Repr::Inline(old) => DisplacedRepr::Inline(old),
            Repr::Read(old) => DisplacedRepr::Version(old),
            Repr::Shared(_) => unreachable!(),
        })
    }

    pub(crate) fn take(&mut self) -> Zval {
        if let Repr::Shared(slot) = &self.0 {
            return slot
                .replace(Zval::Undef)
                .expect("owning slot is live")
                .into_value();
        }
        match self.take_repr() {
            Repr::Inline(value) => value,
            Repr::Read(value) => value.into_value(),
            Repr::Shared(_) => unreachable!(),
        }
    }

    pub(crate) fn into_value(mut self) -> Zval {
        match self.take_repr() {
            Repr::Inline(value) => value,
            Repr::Read(value) => value.into_value(),
            Repr::Shared(slot) => slot.retire().into_value(),
        }
    }
}

impl Drop for ValueSlot {
    fn drop(&mut self) {
        if let Repr::Shared(slot) = &self.0 {
            // Clear before releasing the handle, including when a native
            // payload's Drop reenters through another handle to this slot.
            drop(slot.retire());
        }
    }
}

#[cfg(target_pointer_width = "64")]
const _: () = {
    assert!(size_of::<ValueRead>() == size_of::<usize>());
    assert!(size_of::<DisplacedValue>() == size_of::<Zval>());
    assert!(size_of::<ValueSlot>() == size_of::<Zval>());
    assert!(align_of::<ValueSlot>() == align_of::<Zval>());
};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::zval::ZRef;

    #[test]
    fn replacement_avoids_new_metadata_for_inline_and_read_values() {
        for promoted in [false, true] {
            let reference = ZRef::new(Zval::Long(1));
            let mut slot = ValueSlot::new(Zval::Ref(reference.clone()));
            let read = promoted.then(|| slot.read());
            // Keep the returned value alive: an allocate-then-free pair would
            // otherwise disappear from this retained-allocation measurement.
            let (old, bytes) = crate::mem::measure_untracked(|| slot.replace(Zval::Long(2)));
            assert_eq!(bytes, 0, "replacement metadata, promoted={promoted}");
            assert_eq!(reference.refcount(), 2);
            assert!(matches!(slot.to_value(), Zval::Long(2)));
            let value = old.into_value();
            assert!(matches!(&value, Zval::Ref(r) if ZRef::ptr_eq(r, &reference)));
            assert_eq!(reference.refcount(), if promoted { 3 } else { 2 });
            drop(value);
            assert_eq!(reference.refcount(), if promoted { 2 } else { 1 });
            drop(read);
            assert_eq!(reference.refcount(), 1);
        }
    }

    #[test]
    fn escaping_handles_survive_growth_without_copying_php_owners() {
        let reference = ZRef::new(Zval::Long(1));
        let mut slots = vec![ValueSlot::new(Zval::Ref(reference.clone()))];
        let handle = slots[0].handle();
        let read = handle.read();
        for i in 0..1000 {
            slots.push(ValueSlot::new(Zval::Long(i)));
        }
        assert_eq!(reference.refcount(), 2);
        drop(handle.replace(Zval::Long(2)).unwrap());
        assert_eq!(reference.refcount(), 2);
        assert!(matches!(&*read, Zval::Ref(_)));
        assert!(matches!(&*slots[0].read(), Zval::Long(2)));
        drop(read);
        assert_eq!(reference.refcount(), 1);
    }

    #[test]
    fn retirement_releases_values_and_rejects_writes_to_reused_positions() {
        let reference = ZRef::new(Zval::Long(1));
        let mut slots = vec![ValueSlot::new(Zval::Ref(reference.clone()))];
        let old = slots[0].handle();
        slots.clear();
        assert_eq!(reference.refcount(), 1);
        assert!(old.read().is_undef());
        slots.push(ValueSlot::new(Zval::Long(2)));
        assert!(matches!(old.replace(Zval::Long(3)), Err(Zval::Long(3))));
        assert!(matches!(slots[0].to_value(), Zval::Long(2)));
    }

    #[test]
    fn value_copies_have_independent_writable_identity() {
        let mut original = ValueSlot::new(Zval::Long(1));
        let handle = original.handle();
        let mut copied = ValueSlot::new(original.to_value());
        let copy_handle = copied.handle();
        drop(handle.replace(Zval::Long(2)).unwrap());
        assert!(matches!(&*copy_handle.read(), Zval::Long(1)));
        let value = original.into_value();
        assert!(matches!(value, Zval::Long(2)));
        assert!(handle.replace(Zval::Null).is_err());
        assert!(copy_handle.replace(Zval::Long(3)).is_ok());
    }

    #[test]
    fn take_preserves_identity_and_unread_values_move_without_cloning() {
        let reference = ZRef::new(Zval::Null);
        let mut slot = ValueSlot::new(Zval::Ref(reference.clone()));
        let handle = slot.handle();
        let value = slot.take();
        assert_eq!(reference.refcount(), 2);
        assert!(handle.read().is_undef());
        drop(handle.replace(Zval::Long(2)).unwrap());
        assert!(matches!(slot.into_value(), Zval::Long(2)));
        drop(value);
        assert_eq!(reference.refcount(), 1);
    }

    #[test]
    fn promotion_preserves_charges_and_readers_control_payload_release() {
        // Request startup rebases the allocator's Rust-host footprint before
        // memory_get_usage can report small PHP payloads above its base floor.
        crate::mem::calibrate();
        let mut slot = ValueSlot::new(Zval::str(vec![b'x'; 8192]));
        let charge = crate::mem::usage_now();
        let read = slot.read();
        let handle = slot.handle();
        assert_eq!(crate::mem::usage_now(), charge);
        drop(slot);
        assert!(handle.read().is_undef());
        assert_eq!(crate::mem::usage_now(), charge);
        drop(read);
        assert!(crate::mem::usage_now() < charge);
    }

    #[test]
    fn native_payload_drops_reenter_after_replacement_and_retirement() {
        use crate::object::{Extra, NativeData, ZObj};
        use crate::zval::ZStr;

        struct Reenter {
            slot: SlotHandle,
            seen: Rc<Cell<i64>>,
            retiring: bool,
        }
        impl NativeData for Reenter {
            fn trace(&self, visit: &mut dyn FnMut(&Zval)) {
                visit(&self.slot.read());
            }
        }
        impl Drop for Reenter {
            fn drop(&mut self) {
                self.seen.set(match &*self.slot.read() {
                    Zval::Long(value) => *value,
                    Zval::Undef => -1,
                    _ => panic!("unexpected slot contents during Drop"),
                });
                let result = self.slot.replace(Zval::Long(3));
                assert_eq!(result.is_err(), self.retiring);
                drop(result);
            }
        }

        for retiring in [false, true] {
            let _request = crate::RequestGuard::begin();
            let mut slot = ValueSlot::new(Zval::Null);
            let handle = slot.handle();
            let seen = Rc::new(Cell::new(0));
            let object = ZObj::new(
                crate::class::class_by_id(crate::class::reserve_class_id(&ZStr::from("SlotDrop"))),
                Vec::new(),
                Extra::Native(Box::new(Reenter {
                    slot: handle.clone(),
                    seen: seen.clone(),
                    retiring,
                })),
            );
            drop(slot.replace(Zval::Obj(object)));
            if retiring {
                drop(slot);
                assert_eq!(seen.get(), -1);
            } else {
                drop(handle.replace(Zval::Long(2)).unwrap());
                assert_eq!(seen.get(), 2);
                assert!(matches!(slot.into_value(), Zval::Long(3)));
            }
        }
    }
}
