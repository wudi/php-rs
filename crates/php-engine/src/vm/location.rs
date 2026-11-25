//! Write locations resolve their owners at each access. Legacy pointers remain
//! explicit during migration; frame access never depends on a Vec's address.

use std::ops::Deref;
use std::rc::{Rc, Weak};

use crate::args::ArgumentsIdentity;
use crate::array::ZArray;
use crate::object::ZObj;
use crate::read_pin::ReadPin;
use crate::zval::{ZRef, ZStr, Zval};

use super::Vm;

/// Metadata sharing does not create another PHP reference owner. A weak slot
/// cannot delay release of the keeper's pin or retain its charged allocation.
pub(crate) enum ReferenceOwner {
    Read(ReadPin<ZRef>),
    Value(ZRef),
}

impl ReferenceOwner {
    pub(crate) fn read(reference: ZRef) -> Rc<Self> {
        let _metadata = crate::mem::pause();
        Rc::new(Self::Read(reference.into_read_pin()))
    }

    pub(crate) fn value(reference: ZRef) -> Rc<Self> {
        let _metadata = crate::mem::pause();
        Rc::new(Self::Value(reference))
    }

    pub(crate) fn owning_clone(&self) -> ZRef {
        match self {
            Self::Read(reference) => reference.owning_clone(),
            Self::Value(reference) => reference.clone(),
        }
    }
}

impl Deref for ReferenceOwner {
    type Target = ZRef;

    fn deref(&self) -> &ZRef {
        match self {
            Self::Read(reference) => reference,
            Self::Value(reference) => reference,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Null,
    False,
    Array,
    String,
    Object,
    Other,
}

#[derive(Clone)]
pub(crate) enum Slot {
    Frame {
        identity: ArgumentsIdentity,
        hint: usize,
        index: usize,
    },
    Reference(Weak<ReferenceOwner>),
    /// Temporary migration debt for array/property/native owners.
    Legacy(*mut Zval),
}

impl From<*mut Zval> for Slot {
    fn from(value: *mut Zval) -> Self {
        Self::Legacy(value)
    }
}

impl From<&mut Zval> for Slot {
    fn from(value: &mut Zval) -> Self {
        Self::Legacy(value)
    }
}

impl From<&Slot> for Slot {
    fn from(value: &Slot) -> Self {
        value.clone()
    }
}

impl Slot {
    pub(crate) fn frame(vm: &mut Vm, frame: usize, index: usize) -> Self {
        Self::Frame {
            identity: vm.frames[frame].args.identity_token(),
            hint: frame,
            index,
        }
    }

    fn frame_index(&self, vm: &Vm) -> Option<usize> {
        let Self::Frame { identity, hint, .. } = self else {
            return None;
        };
        if vm
            .frames
            .get(*hint)
            .is_some_and(|frame| identity.matches(&frame.args))
        {
            return Some(*hint);
        }
        vm.frames
            .iter()
            .position(|frame| identity.matches(&frame.args))
    }

    pub(crate) fn reference(owner: &Rc<ReferenceOwner>) -> Self {
        Self::Reference(Rc::downgrade(owner))
    }

    /// # Safety
    /// A legacy owner's pin must keep its slot alive and at the same address.
    /// The result cannot borrow from the value. The closure runs under the
    /// borrow and must not call PHP; diagnostics and cleanup run afterward.
    pub(crate) unsafe fn read<R>(&self, vm: &Vm, read: impl FnOnce(&Zval) -> R) -> R {
        match self {
            Self::Frame { index, .. } => {
                let value = self
                    .frame_index(vm)
                    .and_then(|frame| vm.frames[frame].slots.get(*index))
                    .unwrap_or(&Zval::Undef);
                read(value)
            }
            Self::Reference(owner) => {
                let owner = owner.upgrade().expect("active reference keeper");
                let value = owner.borrow();
                read(&value)
            }
            Self::Legacy(pointer) => unsafe { read(&**pointer) },
        }
    }

    /// # Safety
    /// Legacy slots require a live owner/address. The owner frame/keeper must
    /// still be active. The closure must not call PHP or destroy displaced
    /// PHP values; return them for cleanup after this operation ends.
    pub(crate) unsafe fn update<R>(&self, vm: &mut Vm, update: impl FnOnce(&mut Zval) -> R) -> R {
        match self {
            Self::Frame { index, .. } => {
                let frame = self.frame_index(vm).expect("active writable frame");
                update(&mut vm.frames[frame].slots[*index])
            }
            Self::Reference(owner) => {
                let owner = owner.upgrade().expect("active reference keeper");
                let mut value = owner.borrow_mut();
                update(&mut value)
            }
            Self::Legacy(pointer) => unsafe { update(&mut **pointer) },
        }
    }

    /// # Safety
    /// Legacy slots require a live owner/address. Cleanup of the returned value
    /// may reenter PHP: all slot borrows have ended before this returns.
    pub(crate) unsafe fn replace(&self, vm: &mut Vm, value: Zval) -> Zval {
        unsafe { self.update(vm, |slot| std::mem::replace(slot, value)) }
    }

    /// # Safety
    /// The legacy slot owner must still pin its address.
    pub(crate) unsafe fn snapshot(&self, vm: &Vm) -> Zval {
        unsafe { self.read(vm, Zval::clone) }
    }

    /// # Safety
    /// The legacy slot owner must still pin its address.
    pub(crate) unsafe fn deref_value(&self, vm: &Vm) -> Zval {
        unsafe { self.read(vm, Zval::deref) }
    }

    /// # Safety
    /// The legacy slot owner must still pin its address.
    pub(crate) unsafe fn kind(&self, vm: &Vm) -> Kind {
        unsafe {
            self.read(vm, |value| match value {
                Zval::Undef | Zval::Null => Kind::Null,
                Zval::Bool(false) => Kind::False,
                Zval::Arr(_) => Kind::Array,
                Zval::Str(_) => Kind::String,
                Zval::Obj(_) => Kind::Object,
                _ => Kind::Other,
            })
        }
    }

    /// # Safety
    /// The legacy slot owner must still pin its address.
    pub(crate) unsafe fn array_read<R>(
        &self,
        vm: &Vm,
        read: impl FnOnce(&Rc<ZArray>) -> R,
    ) -> Option<R> {
        unsafe {
            self.read(vm, |value| match value {
                Zval::Arr(array) => Some(read(array)),
                _ => None,
            })
        }
    }

    /// # Safety
    /// The legacy slot owner must still pin its address. Release displaced
    /// values after the closure returns, before calling PHP.
    pub(crate) unsafe fn array_update<R>(
        &self,
        vm: &mut Vm,
        update: impl FnOnce(&mut Rc<ZArray>) -> R,
    ) -> Option<R> {
        unsafe {
            self.update(vm, |value| match value {
                Zval::Arr(array) => Some(update(array)),
                _ => None,
            })
        }
    }

    /// # Safety
    /// The legacy slot owner must still pin its address.
    pub(crate) unsafe fn object(&self, vm: &Vm) -> Option<ZObj> {
        unsafe {
            self.read(vm, |value| match value {
                Zval::Obj(object) => Some(object.clone()),
                _ => None,
            })
        }
    }

    /// # Safety
    /// The legacy slot owner must still pin its address.
    pub(crate) unsafe fn string(&self, vm: &Vm) -> Option<ZStr> {
        unsafe {
            self.read(vm, |value| match value {
                Zval::Str(string) => Some(string.clone()),
                _ => None,
            })
        }
    }

    /// # Safety
    /// The legacy slot owner must still pin its address.
    pub(crate) unsafe fn make_ref(&self, vm: &mut Vm) -> ZRef {
        unsafe { self.update(vm, super::make_ref) }
    }

    pub(crate) fn points_to_reference(&self, reference: &ZRef) -> bool {
        match self {
            Self::Reference(owner) => owner
                .upgrade()
                .is_some_and(|owner| ZRef::ptr_eq(&owner, reference)),
            Self::Legacy(pointer) => *pointer == reference.0.val.as_ptr(),
            Self::Frame { .. } => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vm::Frame;

    #[test]
    fn reference_access_preserves_php_owners_and_releases_each_borrow() {
        let mut vm = Vm::new();
        let reference = ZRef::new(Zval::Long(1));
        let owner = ReferenceOwner::read(reference.clone());
        let slot = Slot::reference(&owner);
        assert_eq!(reference.refcount(), 2);
        unsafe {
            slot.read(&vm, |value| {
                assert!(matches!(value, Zval::Long(1)));
                assert_eq!(reference.refcount(), 2);
            })
        };
        assert!(matches!(
            unsafe { slot.replace(&mut vm, Zval::Long(2)) },
            Zval::Long(1)
        ));
        assert!(matches!(reference.set(Zval::Long(3)), Zval::Long(2)));
        assert!(matches!(unsafe { slot.snapshot(&vm) }, Zval::Long(3)));
        drop(owner);
        assert_eq!(reference.refcount(), 1);
        let Slot::Reference(identity) = slot else {
            panic!("reference location");
        };
        assert!(identity.upgrade().is_none());
    }

    #[test]
    fn retired_reference_slots_do_not_retain_payloads_or_php_headers() {
        crate::mem::calibrate();
        let baseline = crate::mem::usage_now();
        let owner = ReferenceOwner::read(ZRef::new(Zval::str(vec![b'x'; 8192])));
        let slot = Slot::reference(&owner);
        assert!(crate::mem::usage_now() > baseline);
        drop(owner);
        assert_eq!(crate::mem::usage_now(), baseline);
        drop(slot);
        assert_eq!(crate::mem::usage_now(), baseline);
    }

    #[test]
    fn reference_owner_preserves_pin_and_value_root_notifications() {
        super::super::gc::reset();
        let reference = ZRef::new(Zval::new_arr());
        let read = ReferenceOwner::read(reference.clone());
        let read_slot = Slot::reference(&read);
        drop(read);
        assert_eq!(super::super::gc::status().3, 0);
        let value = ReferenceOwner::value(reference.clone());
        let value_slot = Slot::reference(&value);
        drop(value);
        assert_eq!(super::super::gc::status().3, 1);
        drop(reference);
        assert_eq!(super::super::gc::status().3, 0);
        drop((read_slot, value_slot));
        super::super::gc::reset();
    }

    #[test]
    fn reference_replacement_cleanup_can_reenter_its_payload() {
        use crate::object::{Extra, NativeData};
        use std::cell::Cell;

        struct Reenter {
            reference: ZRef,
            seen: Rc<Cell<i64>>,
        }
        impl NativeData for Reenter {
            fn trace(&self, visit: &mut dyn FnMut(&Zval)) {
                visit(&self.reference.get());
            }
        }
        impl Drop for Reenter {
            fn drop(&mut self) {
                let Zval::Long(value) = self.reference.get() else {
                    panic!("replacement visible before cleanup");
                };
                self.seen.set(value);
                drop(self.reference.set(Zval::Long(3)));
            }
        }

        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        let reference = ZRef::new(Zval::Null);
        let owner = ReferenceOwner::read(reference.clone());
        let slot = Slot::reference(&owner);
        let seen = Rc::new(Cell::new(0));
        let object = ZObj::new(
            crate::class::class_by_id(crate::class::reserve_class_id(&ZStr::from("ReferenceDrop"))),
            Vec::new(),
            Extra::Native(Box::new(Reenter {
                reference: reference.clone(),
                seen: seen.clone(),
            })),
        );
        drop(unsafe { slot.replace(&mut vm, Zval::Obj(object)) });
        let old = unsafe { slot.replace(&mut vm, Zval::Long(2)) };
        assert_eq!(seen.get(), 0);
        drop(old);
        assert_eq!(seen.get(), 2);
        assert!(matches!(reference.get(), Zval::Long(3)));
    }

    #[test]
    fn frame_location_survives_stack_and_slot_buffer_movement() {
        let mut vm = Vm::new();
        let func = vm.dummy_func();
        let mut frame = Frame::new(func.clone(), None);
        frame.slots.push(Zval::Long(1));
        vm.frames.push(frame);
        let slot = Slot::frame(&mut vm, 0, 0);
        // Model callback stack growth and dynamic CV allocation.
        let frames = std::mem::take(&mut vm.frames);
        vm.frames = Vec::with_capacity(frames.capacity() + 32);
        vm.frames.extend(frames);
        let slots = std::mem::take(&mut vm.frames[0].slots);
        vm.frames[0].slots = Vec::with_capacity(slots.capacity() + 1024);
        vm.frames[0].slots.extend(slots);
        vm.frames[0].slots.resize(1024, Zval::Undef);
        vm.frames.push(Frame::new(func.clone(), None));
        assert!(matches!(unsafe { slot.snapshot(&vm) }, Zval::Long(1)));
        assert!(matches!(
            unsafe { slot.replace(&mut vm, Zval::Long(2)) },
            Zval::Long(1)
        ));
        // Owner resolution is independent of the original frame index too.
        vm.frames.swap(0, 1);
        assert!(matches!(unsafe { slot.snapshot(&vm) }, Zval::Long(2)));
        vm.frames.pop();
        assert!(slot.frame_index(&vm).is_none());
        vm.frames.push(Frame::new(func, None));
        let _replacement = Slot::frame(&mut vm, 1, 0);
        assert!(slot.frame_index(&vm).is_none());
    }

    #[test]
    fn frame_snapshots_do_not_match_execution_locations() {
        let mut vm = Vm::new();
        let mut frame = Frame::new(vm.dummy_func(), None);
        frame.slots.push(Zval::Null);
        vm.frames.push(frame);
        let slot = Slot::frame(&mut vm, 0, 0);
        let snapshot = vm.frames[0].clone();
        vm.frames[0] = snapshot;
        assert!(slot.frame_index(&vm).is_none());
    }
}
