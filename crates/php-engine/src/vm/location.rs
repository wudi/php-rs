//! Write locations resolve their owners at each access; frame access never
//! depends on a Vec's address.

#![forbid(unsafe_code)]

use crate::array::ArrayHandle;
use std::cell::RefCell;
use std::ops::Deref;
use std::rc::{Rc, Weak};

use crate::args::ArgumentsIdentity;
use crate::array::BucketToken;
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

/// Promoted from an existing object keeper without cloning its PHP owner.
/// Slot metadata stays weak so the original keeper controls the release point.
pub(crate) struct ObjectOwner(ReadPin<ZObj>);

impl ObjectOwner {
    pub(crate) fn new(pin: ReadPin<ZObj>) -> Rc<Self> {
        let _metadata = crate::mem::pause();
        Rc::new(Self(pin))
    }
}

impl Deref for ObjectOwner {
    type Target = ZObj;
    fn deref(&self) -> &ZObj {
        &self.0
    }
}

/// The keeper owns the original cell handle; weak slot metadata cannot extend
/// its lifetime or keep the cell's PHP-charged allocation header alive.
pub(crate) struct CellOwner(Rc<RefCell<Zval>>);

impl CellOwner {
    pub(crate) fn new(cell: Rc<RefCell<Zval>>) -> Rc<Self> {
        let _metadata = crate::mem::pause();
        Rc::new(Self(cell))
    }
}

/// Preserve the original charged Box and its value-before-buffer release order.
/// Only the surrounding Rust ownership/borrow metadata is untracked.
pub(crate) struct TemporaryOwner(RefCell<Box<Zval>>);

impl TemporaryOwner {
    pub(crate) fn new(value: Zval) -> Rc<Self> {
        let value = Box::new(value);
        let _metadata = crate::mem::pause();
        Rc::new(Self(RefCell::new(value)))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Retired,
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
    /// Only the returning fetch may carry this pending identity. Its caller
    /// binds the existing keeper after all callback-sensitive fetching ends.
    PendingDeclared {
        identity: usize,
        index: usize,
    },
    Declared {
        owner: Weak<ObjectOwner>,
        index: usize,
    },
    NativeDeclared {
        identity: crate::object::ObjectIdentity,
        index: usize,
    },
    PendingDynamic {
        identity: usize,
        bucket: BucketToken,
    },
    Dynamic {
        owner: Weak<ObjectOwner>,
        bucket: BucketToken,
    },
    Array(BucketToken),
    NativeReference(crate::reference_identity::ReferenceIdentity),
    WeakMapEntry(crate::builtins::weakmap_storage::WeakMapEntryToken),
    Reference(Weak<ReferenceOwner>),
    Cell(Weak<CellOwner>),
    Temporary(Weak<TemporaryOwner>),
}

impl From<crate::builtins::classes::DimSlot> for Slot {
    fn from(value: crate::builtins::classes::DimSlot) -> Self {
        match value {
            crate::builtins::classes::DimSlot::Array(bucket) => Self::Array(bucket),
            crate::builtins::classes::DimSlot::NativeReference(identity) => {
                Self::NativeReference(identity)
            }
            crate::builtins::classes::DimSlot::WeakMapEntry(token) => Self::WeakMapEntry(token),
            crate::builtins::classes::DimSlot::NativeDeclared { identity, index } => {
                Self::NativeDeclared { identity, index }
            }
        }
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

    pub(crate) fn object_identity(object: &ZObj) -> usize {
        std::ptr::from_ref::<crate::object::ZObject>(object) as usize
    }

    pub(crate) fn pending_declared(object: &ZObj, index: usize) -> Self {
        Self::PendingDeclared {
            identity: Self::object_identity(object),
            index,
        }
    }

    pub(crate) fn pending_dynamic(object: &ZObj, bucket: BucketToken) -> Self {
        Self::PendingDynamic {
            identity: Self::object_identity(object),
            bucket,
        }
    }

    pub(crate) fn pending_object(&self) -> Option<usize> {
        match self {
            Self::PendingDeclared { identity, .. } | Self::PendingDynamic { identity, .. } => {
                Some(*identity)
            }
            _ => None,
        }
    }

    pub(crate) fn bind_property(&mut self, owner: &Rc<ObjectOwner>) {
        match self {
            Self::PendingDeclared { identity, index } => {
                assert_eq!(*identity, Self::object_identity(owner));
                *self = Self::Declared {
                    owner: Rc::downgrade(owner),
                    index: *index,
                };
            }
            Self::PendingDynamic { identity, bucket } => {
                assert_eq!(*identity, Self::object_identity(owner));
                *self = Self::Dynamic {
                    owner: Rc::downgrade(owner),
                    bucket: bucket.clone(),
                };
            }
            _ => {}
        }
    }

    pub(crate) fn reference(owner: &Rc<ReferenceOwner>) -> Self {
        Self::Reference(Rc::downgrade(owner))
    }

    pub(crate) fn cell(owner: &Rc<CellOwner>) -> Self {
        Self::Cell(Rc::downgrade(owner))
    }

    pub(crate) fn temporary(owner: &Rc<TemporaryOwner>) -> Self {
        Self::Temporary(Rc::downgrade(owner))
    }

    /// The result cannot borrow from the value. The closure runs under the
    /// borrow and must not call PHP; diagnostics and cleanup run afterward.
    pub(crate) fn read<R>(&self, vm: &Vm, read: impl FnOnce(&Zval) -> R) -> R {
        match self {
            Self::Frame { index, .. } => {
                let value = self
                    .frame_index(vm)
                    .and_then(|frame| vm.frames[frame].slots.get(*index))
                    .unwrap_or(&Zval::Undef);
                read(value)
            }
            Self::PendingDeclared { .. } | Self::PendingDynamic { .. } => {
                panic!("property location requires its fetch keeper")
            }
            Self::NativeDeclared { identity, index } => {
                let owner = identity.resolve();
                let properties = owner.as_ref().map(|owner| owner.props.borrow());
                read(
                    properties
                        .as_ref()
                        .and_then(|values| values.get(*index))
                        .unwrap_or(&Zval::Undef),
                )
            }
            Self::Declared { owner, index } => {
                let owner = owner.upgrade().expect("active object keeper");
                let properties = owner.props.borrow();
                read(&properties[*index])
            }
            Self::Dynamic { owner, bucket } => {
                let owner = owner.upgrade().expect("active object keeper");
                let properties = owner.dyn_props.borrow();
                match properties.as_ref() {
                    Some(table) => table.query_bucket_or(bucket, &Zval::Undef, read),
                    None => read(&Zval::Undef),
                }
            }
            Self::Array(bucket) => {
                let mut read = Some(read);
                bucket
                    .query(|value| read.take().unwrap()(value))
                    .unwrap_or_else(|| read.take().unwrap()(&Zval::Undef))
            }
            Self::NativeReference(identity) => {
                let mut read = Some(read);
                identity
                    .query(|value| read.take().unwrap()(value))
                    .unwrap_or_else(|| read.take().unwrap()(&Zval::Undef))
            }
            Self::WeakMapEntry(token) => {
                let mut read = Some(read);
                token
                    .query(|value| read.take().unwrap()(value))
                    .unwrap_or_else(|| read.take().unwrap()(&Zval::Undef))
            }
            Self::Reference(owner) => {
                let owner = owner.upgrade().expect("active reference keeper");
                let value = owner.borrow();
                read(&value)
            }
            Self::Cell(owner) => {
                let owner = owner.upgrade().expect("active cell keeper");
                let value = owner.0.borrow();
                read(&value)
            }
            Self::Temporary(owner) => {
                let owner = owner.upgrade().expect("active temporary keeper");
                let value = owner.0.borrow();
                read(&value)
            }
        }
    }

    /// The owner frame/keeper must still be active. The closure must not call
    /// PHP or destroy displaced
    /// PHP values; return them for cleanup after this operation ends.
    pub(crate) fn update<R>(&self, vm: &mut Vm, update: impl FnOnce(&mut Zval) -> R) -> Option<R> {
        match self {
            Self::Frame { index, .. } => {
                let frame = self.frame_index(vm).expect("active writable frame");
                Some(update(&mut vm.frames[frame].slots[*index]))
            }
            Self::PendingDeclared { .. } | Self::PendingDynamic { .. } => {
                panic!("property location requires its fetch keeper")
            }
            Self::NativeDeclared { identity, index } => {
                let owner = identity.resolve();
                let mut properties = owner.as_ref().map(|owner| owner.props.borrow_mut());
                let mut update = Some(update);
                let result = properties
                    .as_mut()
                    .and_then(|values| values.get_mut(*index))
                    .map(|value| update.take().unwrap()(value));
                drop(properties);
                drop(owner);
                drop(update);
                result
            }
            Self::Declared { owner, index } => {
                let owner = owner.upgrade().expect("active object keeper");
                let mut properties = owner.props.borrow_mut();
                Some(update(&mut properties[*index]))
            }
            Self::Dynamic { owner, bucket } => {
                let owner = owner.upgrade().expect("active object keeper");
                let mut properties = owner.dyn_props.borrow_mut();
                let mut update = Some(update);
                let result = properties.as_mut().and_then(|table| {
                    table.update_bucket(bucket, |value| update.take().unwrap()(value))
                });
                drop(properties);
                drop(owner);
                drop(update);
                result
            }
            Self::Array(bucket) => bucket.update(update),
            Self::NativeReference(identity) => identity.update(update),
            Self::WeakMapEntry(token) => token.update(update),
            Self::Reference(owner) => {
                let owner = owner.upgrade().expect("active reference keeper");
                let mut value = owner.borrow_mut();
                Some(update(&mut value))
            }
            Self::Cell(owner) => {
                let owner = owner.upgrade().expect("active cell keeper");
                let mut value = owner.0.borrow_mut();
                Some(update(&mut value))
            }
            Self::Temporary(owner) => {
                let owner = owner.upgrade().expect("active temporary keeper");
                let mut value = owner.0.borrow_mut();
                Some(update(&mut value))
            }
        }
    }

    /// Cleanup of the returned value may reenter PHP: all slot borrows have
    /// ended before this returns.
    pub(crate) fn replace(&self, vm: &mut Vm, value: Zval) -> crate::slot::DisplacedValue {
        use crate::slot::DisplacedValue;
        match self {
            Self::Array(bucket) => {
                return bucket
                    .replace(value)
                    .unwrap_or_else(DisplacedValue::from_value);
            }
            Self::Dynamic { owner, bucket } => {
                let owner = owner.upgrade().expect("active object keeper");
                let properties = owner.dyn_props.borrow();
                return match properties.as_ref() {
                    Some(table) => table
                        .replace_bucket(bucket, value)
                        .unwrap_or_else(DisplacedValue::from_value),
                    None => DisplacedValue::from_value(value),
                };
            }
            _ => {}
        }
        let mut pending = Some(value);
        let old = self
            .update(vm, |slot| std::mem::replace(slot, pending.take().unwrap()))
            .unwrap_or_else(|| pending.take().unwrap());
        DisplacedValue::from_value(old)
    }

    pub(crate) fn snapshot(&self, vm: &Vm) -> Zval {
        self.read(vm, Zval::clone)
    }

    pub(crate) fn deref_value(&self, vm: &Vm) -> Zval {
        self.read(vm, Zval::deref)
    }

    pub(crate) fn kind(&self, vm: &Vm) -> Kind {
        let classify = |value: &Zval| match value {
            Zval::Undef | Zval::Null => Kind::Null,
            Zval::Bool(false) => Kind::False,
            Zval::Arr(_) => Kind::Array,
            Zval::Str(_) => Kind::String,
            Zval::Obj(_) => Kind::Object,
            _ => Kind::Other,
        };
        if let Self::NativeDeclared { identity, index } = self {
            let owner = identity.resolve();
            let properties = owner.as_ref().map(|owner| owner.props.borrow());
            return properties
                .as_ref()
                .and_then(|values| values.get(*index))
                .map(classify)
                .unwrap_or(Kind::Retired);
        }
        if let Self::NativeReference(identity) = self {
            return identity.query(classify).unwrap_or(Kind::Retired);
        }
        if let Self::WeakMapEntry(token) = self {
            return token.query(classify).unwrap_or(Kind::Retired);
        }
        if let Self::Array(bucket) = self {
            return bucket.query(classify).unwrap_or(Kind::Retired);
        }
        if let Self::Dynamic { owner, bucket } = self {
            let owner = owner.upgrade().expect("active object keeper");
            let properties = owner.dyn_props.borrow();
            return properties
                .as_ref()
                .and_then(|table| table.query_bucket(bucket, classify))
                .unwrap_or(Kind::Retired);
        }
        self.read(vm, classify)
    }

    pub(crate) fn array_read<R>(&self, vm: &Vm, read: impl FnOnce(&ArrayHandle) -> R) -> Option<R> {
        {
            self.read(vm, |value| match value {
                Zval::Arr(array) => Some(read(array)),
                _ => None,
            })
        }
    }

    /// Release displaced values after the closure returns, before calling PHP.
    pub(crate) fn array_update<R>(
        &self,
        vm: &mut Vm,
        update: impl FnOnce(&mut ArrayHandle) -> R,
    ) -> Option<R> {
        {
            self.update(vm, |value| match value {
                Zval::Arr(array) => Some(update(array)),
                _ => None,
            })
        }
        .flatten()
    }

    pub(crate) fn object(&self, vm: &Vm) -> Option<ZObj> {
        {
            self.read(vm, |value| match value {
                Zval::Obj(object) => Some(object.clone()),
                _ => None,
            })
        }
    }

    pub(crate) fn string(&self, vm: &Vm) -> Option<ZStr> {
        {
            self.read(vm, |value| match value {
                Zval::Str(string) => Some(string.clone()),
                _ => None,
            })
        }
    }

    pub(crate) fn make_ref(&self, vm: &mut Vm) -> ZRef {
        self.update(vm, super::make_ref)
            .expect("active reference target")
    }

    pub(crate) fn points_to_reference(&self, reference: &ZRef) -> bool {
        match self {
            Self::Reference(owner) => owner
                .upgrade()
                .is_some_and(|owner| ZRef::ptr_eq(&owner, reference)),
            Self::NativeReference(identity) => identity.points_to(reference),
            Self::Frame { .. }
            | Self::PendingDeclared { .. }
            | Self::Declared { .. }
            | Self::NativeDeclared { .. }
            | Self::PendingDynamic { .. }
            | Self::Dynamic { .. }
            | Self::Array(_)
            | Self::WeakMapEntry(_)
            | Self::Cell(_)
            | Self::Temporary(_) => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vm::Frame;

    #[test]
    fn native_reference_locations_follow_aliases_without_retaining_them() {
        let mut vm = Vm::new();
        let reference = ZRef::new(Zval::Long(1));
        let slot = Slot::NativeReference(crate::reference_identity::ReferenceIdentity::capture(
            &reference,
        ));
        assert_eq!(reference.refcount(), 1);
        assert!(slot.points_to_reference(&reference));
        assert!(matches!(
            slot.replace(&mut vm, Zval::Long(2)).into_value(),
            Zval::Long(1)
        ));
        assert!(matches!(reference.get(), Zval::Long(2)));
        assert_eq!(reference.refcount(), 1);
        drop(reference);
        assert!(matches!(slot.kind(&vm), Kind::Retired));
        assert!(matches!(slot.snapshot(&vm), Zval::Undef));
        assert!(matches!(
            slot.replace(&mut vm, Zval::Long(3)).into_value(),
            Zval::Long(3)
        ));
    }

    #[test]
    fn native_declared_locations_resolve_moved_tables_and_retire_without_owners() {
        let request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        let object = ZObj::new(
            crate::class::class_by_id(crate::class::reserve_class_id(&ZStr::from("native_slot"))),
            vec![Zval::Long(1)],
            crate::object::Extra::None,
        );
        let slot = Slot::NativeDeclared {
            identity: crate::object::ObjectIdentity::capture(&object).unwrap(),
            index: 0,
        };
        assert_eq!(object.refcount(), 1);
        object.props.borrow_mut().reserve(1024);
        assert!(matches!(slot.snapshot(&vm), Zval::Long(1)));
        assert!(matches!(
            slot.replace(&mut vm, Zval::Long(2)).into_value(),
            Zval::Long(1)
        ));
        assert!(matches!(object.props.borrow()[0], Zval::Long(2)));
        assert_eq!(object.refcount(), 1);
        drop(object);
        assert!(matches!(slot.kind(&vm), Kind::Retired));
        assert!(matches!(slot.snapshot(&vm), Zval::Undef));
        assert!(matches!(
            slot.replace(&mut vm, Zval::Long(3)).into_value(),
            Zval::Long(3)
        ));
        assert_eq!(std::mem::size_of::<Slot>(), 32);
        drop(vm);
        drop(request);
    }

    #[test]
    fn cell_locations_share_only_metadata_and_release_borrows() {
        let mut vm = Vm::new();
        let reference = ZRef::new(Zval::Long(1));
        let cell = Rc::new(RefCell::new(Zval::Ref(reference.clone())));
        let owner = CellOwner::new(cell.clone());
        let slot = Slot::cell(&owner);
        assert_eq!(Rc::strong_count(&cell), 2);
        {
            slot.read(&vm, |value| {
                assert!(matches!(value, Zval::Ref(_)));
                assert_eq!(Rc::strong_count(&cell), 2);
                assert_eq!(reference.refcount(), 2);
            })
        };
        drop(slot.replace(&mut vm, Zval::Long(2)));
        assert_eq!(reference.refcount(), 1);
        *cell.borrow_mut() = Zval::Long(3);
        assert!(matches!(slot.snapshot(&vm), Zval::Long(3)));
        drop(owner);
        assert_eq!(Rc::strong_count(&cell), 1);
        let Slot::Cell(identity) = slot else {
            panic!("cell location");
        };
        assert!(identity.upgrade().is_none());
    }

    #[test]
    fn weak_cell_locations_do_not_retain_payloads_or_php_headers() {
        crate::mem::calibrate();
        let baseline = crate::mem::usage_now();
        let cell = Rc::new(RefCell::new(Zval::str(vec![b'x'; 8192])));
        let charged = crate::mem::usage_now();
        let owner = CellOwner::new(cell);
        let slot = Slot::cell(&owner);
        assert_eq!(crate::mem::usage_now(), charged);
        drop(owner);
        assert_eq!(crate::mem::usage_now(), baseline);
        drop(slot);
        assert_eq!(crate::mem::usage_now(), baseline);
    }

    #[test]
    fn temporary_locations_preserve_box_charges_and_php_owners() {
        let vm = Vm::new();
        crate::mem::calibrate();
        let baseline = crate::mem::usage_now();
        let boxed = Box::new(Zval::Long(1));
        let charged = crate::mem::usage_now();
        drop(boxed);
        assert_eq!(crate::mem::usage_now(), baseline);
        let owner = TemporaryOwner::new(Zval::Long(1));
        let slot = Slot::temporary(&owner);
        assert_eq!(crate::mem::usage_now(), charged);
        drop(owner);
        assert_eq!(crate::mem::usage_now(), baseline);
        drop(slot);
        assert_eq!(crate::mem::usage_now(), baseline);

        let reference = ZRef::new(Zval::Long(2));
        let owner = TemporaryOwner::new(Zval::Ref(reference.clone()));
        let slot = Slot::temporary(&owner);
        {
            slot.read(&vm, |value| {
                assert!(matches!(value, Zval::Ref(_)));
                assert_eq!(reference.refcount(), 2);
            })
        };
        drop(owner);
        assert_eq!(reference.refcount(), 1);
        let Slot::Temporary(identity) = slot else {
            panic!("temporary location");
        };
        assert!(identity.upgrade().is_none());
    }

    #[test]
    fn cell_and_temporary_cleanup_reenters_after_replacement() {
        use crate::object::{Extra, NativeData};
        use std::cell::Cell;

        enum Inspect {
            Cell(Weak<CellOwner>),
            Temporary(Weak<TemporaryOwner>),
        }
        struct Reenter {
            inspect: Inspect,
            seen: Rc<Cell<i64>>,
        }
        impl NativeData for Reenter {
            fn trace(&self, _visit: &mut dyn FnMut(&Zval)) {}
        }
        impl Drop for Reenter {
            fn drop(&mut self) {
                let value = match &self.inspect {
                    Inspect::Cell(owner) => {
                        let owner = owner.upgrade().unwrap();
                        let mut value = owner.0.borrow_mut();
                        std::mem::replace(&mut *value, Zval::Long(3))
                    }
                    Inspect::Temporary(owner) => {
                        let owner = owner.upgrade().unwrap();
                        let mut value = owner.0.borrow_mut();
                        std::mem::replace(&mut **value, Zval::Long(3))
                    }
                };
                let Zval::Long(value) = value else {
                    panic!("replacement visible before cleanup");
                };
                self.seen.set(value);
            }
        }
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        for temporary in [false, true] {
            let cell = (!temporary).then(|| CellOwner::new(Rc::new(RefCell::new(Zval::Null))));
            let temp = temporary.then(|| TemporaryOwner::new(Zval::Null));
            let (slot, inspect) = match (&cell, &temp) {
                (Some(owner), _) => (Slot::cell(owner), Inspect::Cell(Rc::downgrade(owner))),
                (_, Some(owner)) => (
                    Slot::temporary(owner),
                    Inspect::Temporary(Rc::downgrade(owner)),
                ),
                _ => unreachable!(),
            };
            let seen = Rc::new(Cell::new(0));
            let object = ZObj::new(
                crate::class::class_by_id(crate::class::reserve_class_id(&ZStr::from(
                    "CellTemporaryDrop",
                ))),
                Vec::new(),
                Extra::Native(Box::new(Reenter {
                    inspect,
                    seen: seen.clone(),
                })),
            );
            drop(slot.replace(&mut vm, Zval::Obj(object)));
            let old = slot.replace(&mut vm, Zval::Long(2));
            assert_eq!(seen.get(), 0);
            drop(old);
            assert_eq!(seen.get(), 2);
            assert!(matches!(slot.snapshot(&vm), Zval::Long(3)));
        }
    }

    #[test]
    fn reference_access_preserves_php_owners_and_releases_each_borrow() {
        let mut vm = Vm::new();
        let reference = ZRef::new(Zval::Long(1));
        let owner = ReferenceOwner::read(reference.clone());
        let slot = Slot::reference(&owner);
        assert_eq!(reference.refcount(), 2);
        {
            slot.read(&vm, |value| {
                assert!(matches!(value, Zval::Long(1)));
                assert_eq!(reference.refcount(), 2);
            })
        };
        assert!(matches!(
            slot.replace(&mut vm, Zval::Long(2)).into_value(),
            Zval::Long(1)
        ));
        assert!(matches!(reference.set(Zval::Long(3)), Zval::Long(2)));
        assert!(matches!(slot.snapshot(&vm), Zval::Long(3)));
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
        drop(slot.replace(&mut vm, Zval::Obj(object)));
        let old = slot.replace(&mut vm, Zval::Long(2));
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
        vm.frames = crate::vm::FrameStack::with_capacity(frames.capacity() + 32);
        vm.frames.extend_owned(frames);
        let slots = std::mem::take(&mut vm.frames[0].slots);
        vm.frames[0].slots =
            crate::value_buffer::ValueBuffer::with_capacity(slots.capacity() + 1024);
        for value in slots {
            vm.frames[0].slots.push(value);
        }
        vm.frames[0].slots.resize(1024, Zval::Undef);
        vm.frames.push(Frame::new(func.clone(), None));
        assert!(matches!(slot.snapshot(&vm), Zval::Long(1)));
        assert!(matches!(
            slot.replace(&mut vm, Zval::Long(2)).into_value(),
            Zval::Long(1)
        ));
        // Owner resolution is independent of the original frame index too.
        vm.frames.swap(0, 1);
        assert!(matches!(slot.snapshot(&vm), Zval::Long(2)));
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
