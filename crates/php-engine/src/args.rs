//! Shared call arguments. Read views own their storage, never a VM borrow.

#![forbid(unsafe_code)]

use std::cell::RefCell;
use std::fmt;
use std::ops::{Bound, RangeBounds};
#[cfg(test)]
use std::rc::Rc;

use crate::kernel::rc::{KernelRc, KernelWeak};
use crate::owned_vec::OwnedVec;
use crate::zval::{Ty, ZStr, Zval};

/// Argument values retain buffer provenance through storage and iteration.
pub type ArgumentValues = OwnedVec<Zval>;

pub use crate::slot::{DisplacedValue, ValueRead as Argument};
use crate::slot::{SlotHandle, ValueSlot};

struct Storage {
    // Drop PHP values before releasing their charged argument-buffer capacity.
    values: RefCell<Vec<ValueSlot>>,
    // Undef placeholders preserve the original Vec's allocation accounting.
    backing: RefCell<ArgumentValues>,
}

/// Non-owning identity for a live argument store. A frame location uses it to
/// distinguish executions without retaining any argument values after return.
/// Weak keeps the allocation address reserved until the identity is dropped.
#[derive(Clone)]
pub(crate) struct ArgumentsIdentity(KernelWeak<Storage>);

impl ArgumentsIdentity {
    pub(crate) fn matches(&self, args: &Arguments) -> bool {
        args.storage
            .as_ref()
            .is_some_and(|storage| std::ptr::eq(self.0.as_ptr(), KernelRc::as_ptr(storage)))
    }
}

/// A call's arguments, or a view into a range of its slots.
///
/// Clone makes an owning value snapshot, as Frame::clone requires. Execution
/// sharing is explicit through share(); range views share their existing slots.
/// Neither reads nor replacements retain a RefCell guard across PHP callbacks.
pub struct Arguments {
    storage: Option<KernelRc<Storage>>,
    start: usize,
    end: usize,
}

impl Default for Arguments {
    fn default() -> Self {
        Self::new()
    }
}

impl Clone for Arguments {
    fn clone(&self) -> Self {
        Self::from(self.to_values())
    }
}

impl fmt::Debug for Arguments {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.iter()).finish()
    }
}

impl From<Vec<Zval>> for Arguments {
    fn from(values: Vec<Zval>) -> Self {
        // Only legacy callers enter here. This does not adopt or charge their
        // pre-existing allocation; migrate producers to ArgumentValues.
        Self::from(ArgumentValues::from_legacy_vec(values))
    }
}

impl From<crate::value_buffer::ValueBuffer> for Arguments {
    fn from(values: crate::value_buffer::ValueBuffer) -> Self {
        Self::from(values.into_values())
    }
}

impl From<ArgumentValues> for Arguments {
    fn from(mut values: ArgumentValues) -> Self {
        if values.capacity() == 0 {
            return Self::new();
        }
        let _metadata = crate::mem::pause();
        let slots = values
            .iter_mut()
            .map(|value| ValueSlot::new(std::mem::take(value)))
            .collect();
        Self {
            storage: Some(KernelRc::new(Storage {
                values: RefCell::new(slots),
                backing: RefCell::new(values),
            })),
            start: 0,
            end: usize::MAX,
        }
    }
}

impl<const N: usize> From<[Zval; N]> for Arguments {
    fn from(values: [Zval; N]) -> Self {
        // Callers previously passed these local argument arrays on the Rust
        // stack. Their backing storage must not become a PHP heap charge.
        let _metadata = crate::mem::pause();
        Self::from(ArgumentValues::from_exact_iter(values.into_iter()))
    }
}

impl FromIterator<Zval> for Arguments {
    fn from_iter<T: IntoIterator<Item = Zval>>(iter: T) -> Self {
        Self::from(iter.into_iter().collect::<Vec<_>>())
    }
}

impl Arguments {
    pub const fn new() -> Self {
        Self {
            storage: None,
            start: 0,
            end: usize::MAX,
        }
    }

    /// Reuse a pooled `Arguments` allocation by refilling its `Storage` from `values`.
    pub(crate) fn refill_from_buffer(&mut self, values: crate::value_buffer::ValueBuffer) {
        let mut values = values.into_values();
        if values.capacity() == 0 {
            if let Some(storage) = &self.storage {
                storage.values.borrow_mut().clear();
                storage.backing.borrow_mut().clear();
            }
            self.start = 0;
            self.end = usize::MAX;
            return;
        }
        if let Some(storage) = &self.storage
            && KernelRc::strong_count(storage) == 1
            && KernelRc::weak_count(storage) == 0
        {
            let mut slots = storage.values.borrow_mut();
            // clear_for_pool retired the previous owners and backing. Only
            // growing the Rust slot metadata needs an accounting pause.
            debug_assert!(slots.is_empty());
            if slots.capacity() < values.len() {
                let _metadata = crate::mem::pause();
                slots.reserve(values.len());
            }
            for value in values.iter_mut() {
                slots.push(ValueSlot::new(std::mem::take(value)));
            }
            *storage.backing.borrow_mut() = values;
            self.start = 0;
            self.end = usize::MAX;
            return;
        }
        *self = Self::from(values);
    }

    /// Keep exclusive slot metadata for reuse after releasing the call's arguments.
    pub(crate) fn clear_for_pool(&mut self) -> bool {
        if let Some(storage) = &self.storage
            && KernelRc::strong_count(storage) == 1
            && KernelRc::weak_count(storage) == 0
            && storage.values.borrow().capacity() > 0
        {
            storage.values.borrow_mut().clear();
            // A refill replaces the backing unconditionally. Only the slot
            // metadata is reusable, so release the completed call's charge.
            let mut backing = std::mem::take(&mut *storage.backing.borrow_mut());
            // The values were moved to ValueSlots at entry. All later
            // pushes also placed only Undef placeholders in the backing.
            backing.clamp_frame_len(0);
            self.start = 0;
            self.end = usize::MAX;
            return true;
        }
        false
    }

    pub fn len(&self) -> usize {
        self.storage.as_ref().map_or(0, |storage| {
            storage
                .values
                .borrow()
                .len()
                .min(self.end)
                .saturating_sub(self.start)
        })
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn absolute_index(&self, index: usize) -> Option<usize> {
        self.start
            .checked_add(index)
            .filter(|&index| index < self.end)
    }

    pub fn get(&self, index: usize) -> Option<Argument> {
        let index = self.absolute_index(index)?;
        self.storage
            .as_ref()?
            .values
            .borrow_mut()
            .get_mut(index)
            .map(ValueSlot::read)
    }

    /// Scalar queries and owned PHP copies need no escaping read allocation.
    pub fn is_defined(&self, index: usize) -> bool {
        let Some(index) = self.absolute_index(index) else {
            return false;
        };
        self.storage.as_ref().is_some_and(|storage| {
            storage
                .values
                .borrow()
                .get(index)
                .is_some_and(|value| !value.is_undef())
        })
    }

    pub fn value_type(&self, index: usize) -> Option<Ty> {
        let index = self.absolute_index(index)?;
        self.storage
            .as_ref()?
            .values
            .borrow()
            .get(index)
            .map(ValueSlot::value_type)
    }

    /// Copy an argument with its reference wrapper, without promoting the
    /// slot to an escaping read. The copy can outlive a reentrant coercion.
    #[inline]
    pub(crate) fn copy_value(&self, index: usize) -> Option<Zval> {
        self.with_slots(|slots| slots.get(index).map(ValueSlot::to_value))
    }

    #[inline]
    pub fn deref_value(&self, index: usize) -> Option<Zval> {
        let index = self.absolute_index(index)?;
        self.storage
            .as_ref()?
            .values
            .borrow()
            .get(index)
            .map(ValueSlot::deref_value)
    }

    pub(crate) fn object_handle(&self, index: usize) -> Option<u32> {
        let index = self.absolute_index(index)?;
        self.storage
            .as_ref()?
            .values
            .borrow()
            .get(index)
            .and_then(ValueSlot::object_handle)
    }

    /// Copy a string accepted by ZPP without cloning unrelated PHP values.
    pub(crate) fn string_value(&self, index: usize) -> Option<ZStr> {
        let index = self.absolute_index(index)?;
        self.storage
            .as_ref()?
            .values
            .borrow()
            .get(index)
            .and_then(ValueSlot::string_value)
    }

    pub(crate) fn slot_handle(&self, index: usize) -> Option<SlotHandle> {
        let index = self.absolute_index(index)?;
        self.storage
            .as_ref()?
            .values
            .borrow_mut()
            .get_mut(index)
            .map(ValueSlot::handle)
    }

    pub fn at(&self, index: usize) -> Argument {
        self.get(index).expect("argument index out of bounds")
    }

    pub fn first(&self) -> Option<Argument> {
        self.get(0)
    }

    pub fn last(&self) -> Option<Argument> {
        self.len().checked_sub(1).and_then(|index| self.get(index))
    }

    /// Replace a slot, returning its previous value outside the storage borrow.
    /// An inline previous value moves out without creating a read view.
    pub fn replace(&self, index: usize, value: Zval) -> Option<DisplacedValue> {
        if index >= self.len() {
            return None;
        }
        let old = {
            let mut slots = self.storage.as_ref()?.values.borrow_mut();
            slots[self.start + index].replace(value)
        };
        Some(old)
    }

    pub fn take(&self, index: usize) -> Option<Zval> {
        let index = self.absolute_index(index)?;
        self.storage
            .as_ref()?
            .values
            .borrow_mut()
            .get_mut(index)
            .map(ValueSlot::take)
    }

    /// Retain the current slots for execution, including an empty call's stable
    /// identity. This does not make another owner of any PHP value.
    pub(crate) fn share(&mut self) -> Self {
        let start = self.start;
        let end = self.end;
        let storage = self.ensure_storage().clone();
        Self {
            storage: Some(storage),
            start,
            end,
        }
    }

    /// An opaque identity; never used to reconstruct a pointer or ownership.
    pub(crate) fn identity(&self) -> usize {
        self.storage
            .as_ref()
            .map_or(0, |storage| KernelRc::as_ptr(storage) as usize)
    }

    pub(crate) fn identity_token(&mut self) -> ArgumentsIdentity {
        ArgumentsIdentity(KernelRc::downgrade(self.ensure_storage()))
    }

    pub fn slice(&self, range: impl RangeBounds<usize>) -> Self {
        let start = match range.start_bound() {
            Bound::Unbounded => 0,
            Bound::Included(&n) => n,
            Bound::Excluded(&n) => n.checked_add(1).expect("argument range overflow"),
        };
        let end = match range.end_bound() {
            Bound::Unbounded => self.len(),
            Bound::Excluded(&n) => n,
            Bound::Included(&n) => n.checked_add(1).expect("argument range overflow"),
        };
        assert!(
            start <= end && end <= self.len(),
            "argument range out of bounds"
        );
        Self {
            storage: self.storage.clone(),
            start: self.start + start,
            end: self.start + end,
        }
    }

    /// Iteration fixes its index range; values are read when visited. A slot
    /// removed during reentry reads as Undef, without invalidating the iterator.
    pub fn iter(&self) -> Iter<'_> {
        Iter {
            args: self,
            front: 0,
            back: self.len(),
        }
    }

    /// Snapshot builders only copy handles and must not reenter PHP while
    /// the slot store is borrowed.
    fn with_slots<R>(&self, build: impl FnOnce(&[ValueSlot]) -> R) -> R {
        let Some(storage) = &self.storage else {
            return build(&[]);
        };
        let slots = storage.values.borrow();
        let end = slots.len().min(self.end);
        build(slots.get(self.start..end).unwrap_or_default())
    }

    pub fn to_vec(&self) -> Vec<Zval> {
        self.with_slots(|slots| slots.iter().map(ValueSlot::to_value).collect())
    }

    /// Copy values without promotion, preserving std slice/map's exact initial
    /// allocation before its non-allocating PHP-handle copies.
    pub fn to_values(&self) -> ArgumentValues {
        self.with_slots(|slots| {
            ArgumentValues::from_exact_iter(slots.iter().map(ValueSlot::to_value))
        })
    }

    pub(crate) fn to_packed_array(&self) -> crate::array::ZArray {
        self.with_slots(|slots| {
            crate::array::ZArray::from_exact_values(slots.iter().map(ValueSlot::to_value))
        })
    }

    /// Copy dereferenced arguments with the capacity of the previous
    /// `iter().map(...).collect::<Vec<_>>()` path, including its minimum
    /// allocation for a short nonempty list.
    pub(crate) fn to_dereferenced_values(&self) -> ArgumentValues {
        let mut values = ArgumentValues::new();
        values.reserve(self.len());
        for value in self {
            values.push(value.deref());
        }
        values
    }

    /// Recover a unique full backing in place, or copy a shared/range view.
    /// The result keeps the allocation owner through later consuming iteration.
    pub fn into_values(self) -> ArgumentValues {
        if self.start != 0 || self.end != usize::MAX {
            return self.to_values();
        }
        let Some(storage) = self.storage else {
            return ArgumentValues::default();
        };
        match KernelRc::try_unwrap(storage) {
            Ok(storage) => {
                let mut backing = storage.backing.into_inner();
                for (slot, value) in backing.iter_mut().zip(storage.values.into_inner()) {
                    *slot = value.into_value();
                }
                backing
            }
            Err(storage) => Self {
                storage: Some(storage),
                start: 0,
                end: usize::MAX,
            }
            .to_values(),
        }
    }

    pub fn capacity(&self) -> usize {
        self.storage
            .as_ref()
            .map_or(0, |storage| storage.backing.borrow().capacity())
    }

    fn ensure_storage(&mut self) -> &KernelRc<Storage> {
        self.storage.get_or_insert_with(|| {
            let _metadata = crate::mem::pause();
            KernelRc::new(Storage {
                values: RefCell::new(Vec::new()),
                backing: RefCell::new(ArgumentValues::default()),
            })
        })
    }

    fn assert_full_view(&self) {
        assert!(
            self.start == 0 && self.end == usize::MAX,
            "cannot resize an argument range view"
        );
    }

    pub fn reserve(&mut self, additional: usize) {
        self.assert_full_view();
        let storage = self.ensure_storage();
        storage.backing.borrow_mut().reserve(additional);
        let _metadata = crate::mem::pause();
        storage.values.borrow_mut().reserve(additional);
    }

    pub fn reserve_exact(&mut self, additional: usize) {
        self.assert_full_view();
        let storage = self.ensure_storage();
        storage.backing.borrow_mut().reserve_exact(additional);
        let _metadata = crate::mem::pause();
        storage.values.borrow_mut().reserve_exact(additional);
    }

    #[inline]
    pub fn push(&mut self, value: Zval) {
        self.assert_full_view();
        let storage = self.ensure_storage();
        storage.backing.borrow_mut().push(Zval::Undef);
        let mut slots = storage.values.borrow_mut();
        let value = ValueSlot::new(value);
        if slots.len() == slots.capacity() {
            let _metadata = crate::mem::pause();
            slots.reserve(1);
        }
        slots.push(value);
    }

    pub fn pop(&mut self) -> Option<Zval> {
        self.assert_full_view();
        let storage = self.storage.as_ref()?;
        let value = storage.values.borrow_mut().pop()?;
        storage.backing.borrow_mut().pop();
        Some(value.into_value())
    }

    pub fn truncate(&mut self, len: usize) {
        self.assert_full_view();
        if len >= self.len() {
            return;
        }
        let storage = self
            .storage
            .as_ref()
            .expect("nonempty arguments have storage");
        let retired = {
            let _metadata = crate::mem::pause();
            storage.values.borrow_mut().split_off(len)
        };
        storage.backing.borrow_mut().truncate(len);
        drop(retired);
    }

    pub fn clear(&mut self) {
        self.truncate(0);
    }

    pub fn resize(&mut self, len: usize, value: Zval) {
        self.assert_full_view();
        let old_len = self.len();
        if len <= old_len {
            self.truncate(len);
            return;
        }
        self.reserve(len - old_len);
        for _ in old_len + 1..len {
            self.push(value.clone());
        }
        self.push(value);
    }

    pub fn extend(&mut self, values: impl IntoIterator<Item = Zval>) {
        let values = values.into_iter();
        self.reserve(values.size_hint().0);
        for value in values {
            self.push(value);
        }
    }
}

pub struct Iter<'a> {
    args: &'a Arguments,
    front: usize,
    back: usize,
}

impl Iterator for Iter<'_> {
    type Item = Argument;

    fn next(&mut self) -> Option<Argument> {
        if self.front == self.back {
            return None;
        }
        let index = self.front;
        self.front += 1;
        Some(self.args.get(index).unwrap_or_else(Argument::undef))
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let remaining = self.back - self.front;
        (remaining, Some(remaining))
    }
}

impl DoubleEndedIterator for Iter<'_> {
    fn next_back(&mut self) -> Option<Argument> {
        if self.front == self.back {
            return None;
        }
        self.back -= 1;
        Some(self.args.get(self.back).unwrap_or_else(Argument::undef))
    }
}

impl ExactSizeIterator for Iter<'_> {}
impl std::iter::FusedIterator for Iter<'_> {}

impl<'a> IntoIterator for &'a Arguments {
    type Item = Argument;
    type IntoIter = Iter<'a>;

    fn into_iter(self) -> Iter<'a> {
        self.iter()
    }
}

impl<'a> IntoIterator for &'a mut Arguments {
    type Item = Argument;
    type IntoIter = Iter<'a>;

    fn into_iter(self) -> Iter<'a> {
        self.iter()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::zval::ZRef;

    #[test]
    fn identity_tracks_execution_without_retaining_payloads() {
        let value = ZRef::new(Zval::Long(1));
        let mut args = Arguments::from(vec![Zval::Ref(value.clone())]);
        let identity = args.identity_token();
        let shared = args.share();
        assert!(identity.matches(&shared));
        assert!(!identity.matches(&args.clone()));
        drop(args);
        assert!(identity.matches(&shared));
        drop(shared);
        assert_eq!(value.refcount(), 1);
        assert!(identity.0.upgrade().is_none());
        let mut next = Arguments::new();
        assert!(!identity.matches(&next));
        let next_identity = next.identity_token();
        assert!(!identity.matches(&next));
        assert!(next_identity.matches(&next));
    }

    #[test]
    fn packed_snapshot_copies_only_the_selected_argument_handles() {
        let value = ZRef::new(Zval::Long(7));
        let other = ZRef::new(Zval::Null);
        let args = Arguments::from([
            Zval::Ref(other.clone()),
            Zval::Ref(value.clone()),
            Zval::Long(3),
        ]);
        let snapshot = args.slice(1..).to_packed_array();
        assert!(snapshot.is_list());
        assert_eq!(snapshot.len(), 2);
        assert_eq!(other.refcount(), 2);
        assert_eq!(value.refcount(), 3);
        drop(args);
        assert_eq!(value.refcount(), 2);
        drop(snapshot);
        assert_eq!(value.refcount(), 1);
        assert!(Arguments::new().to_packed_array().is_empty());
    }

    #[test]
    fn read_views_survive_replacement_without_copying_php_owners() {
        let value = ZRef::new(Zval::Long(1));
        let mut args = Arguments::from(vec![Zval::Ref(value.clone())]);
        let frame = args.share();
        let read = args.at(0);
        assert_eq!(value.refcount(), 2);
        drop(args.replace(0, Zval::Long(2)));
        assert_eq!(value.refcount(), 2);
        assert!(matches!(&*read, Zval::Ref(_)));
        assert!(matches!(&*frame.at(0), Zval::Long(2)));
        drop(read);
        assert_eq!(value.refcount(), 1);
    }

    #[test]
    fn replaced_payload_cleanup_can_reenter_argument_storage() {
        use crate::object::{Extra, NativeData, ZObj};
        use std::cell::Cell;

        struct Reenter {
            args: Arguments,
            seen: Rc<Cell<i64>>,
        }
        impl NativeData for Reenter {
            fn trace(&self, visit: &mut dyn FnMut(&Zval)) {
                for value in self.args.iter() {
                    visit(&value);
                }
            }
        }
        impl Drop for Reenter {
            fn drop(&mut self) {
                let Some(Zval::Long(value)) = self.args.deref_value(0) else {
                    panic!("replacement must be visible before cleanup");
                };
                self.seen.set(value);
                drop(self.args.replace(0, Zval::Long(3)));
            }
        }

        let _request = crate::RequestGuard::begin();
        let mut args = Arguments::from(vec![Zval::Null]);
        let seen = Rc::new(Cell::new(0));
        let object = ZObj::new(
            crate::class::class_by_id(crate::class::reserve_class_id(&ZStr::from("ArgumentDrop"))),
            Vec::new(),
            Extra::Native(Box::new(Reenter {
                args: args.share(),
                seen: seen.clone(),
            })),
        );
        drop(args.replace(0, Zval::Obj(object)));
        let old = args.replace(0, Zval::Long(2)).unwrap();
        assert_eq!(seen.get(), 0);
        drop(old);
        assert_eq!(seen.get(), 2);
        assert!(matches!(args.deref_value(0), Some(Zval::Long(3))));
    }

    #[test]
    fn snapshots_copy_values_and_execution_views_share_slots() {
        let mut args = Arguments::from(vec![Zval::Long(1), Zval::Long(2)]);
        let frame = args.share();
        let snapshot = args.clone();
        drop(args.replace(0, Zval::Long(3)));
        assert!(matches!(&*frame.at(0), Zval::Long(3)));
        assert!(matches!(&*snapshot.at(0), Zval::Long(1)));
        assert_eq!(args.identity(), frame.identity());
        assert_ne!(args.identity(), snapshot.identity());
    }

    #[test]
    fn slot_reads_do_not_hold_borrow_guards() {
        let mut args = Arguments::from(vec![Zval::Long(1), Zval::Long(2)]);
        let mut reentrant = args.share();
        let read = args.at(0);
        let mut iter = args.iter();
        reentrant.clear();
        assert!(matches!(&*read, Zval::Long(1)));
        assert!(matches!(&*iter.next().unwrap(), Zval::Undef));
        assert_eq!(iter.len(), 1);
        assert!(matches!(&*iter.next_back().unwrap(), Zval::Undef));
        assert!(iter.next().is_none());
    }

    #[test]
    fn consuming_a_slot_moves_the_php_value_when_unread() {
        let value = ZRef::new(Zval::Long(1));
        let args = Arguments::from(vec![Zval::Ref(value.clone())]);
        let taken = args.take(0).unwrap();
        assert_eq!(value.refcount(), 2);
        assert!(args.at(0).is_undef());
        drop(taken);
        assert_eq!(value.refcount(), 1);
    }

    #[test]
    fn range_views_update_the_original_slots() {
        let args = Arguments::from(vec![Zval::Long(1), Zval::Long(2), Zval::Long(3)]);
        let rest = args.slice(1..);
        drop(rest.replace(0, Zval::Long(4)));
        assert!(matches!(&*args.at(1), Zval::Long(4)));
        assert_eq!(rest.len(), 2);
    }

    #[test]
    fn pooling_slots_releases_the_completed_call_buffer() {
        crate::mem::calibrate();
        let before = crate::mem::usage_now();
        let mut values = ArgumentValues::with_capacity(17);
        values.push(Zval::Long(1));
        let mut args = Arguments::from(values);
        assert!(crate::mem::usage_now() > before);
        assert!(args.clear_for_pool());
        assert!(args.is_empty());
        assert_eq!(crate::mem::usage_now(), before);
    }

    #[test]
    fn slot_bookkeeping_preserves_argument_buffer_accounting() {
        let values = vec![Zval::Long(1), Zval::Long(2), Zval::Long(3)];
        let charged = crate::mem::usage_now();
        let args = Arguments::from(values);
        assert_eq!(crate::mem::usage_now(), charged);
        let values = args.into_values();
        assert_eq!(crate::mem::usage_now(), charged);
        assert!(matches!(values[1], Zval::Long(2)));
    }

    #[test]
    fn dereferenced_snapshot_preserves_legacy_capacity_and_charge() {
        for count in 0..8i32 {
            let args = Arguments::from(ArgumentValues::from_exact_iter((0..count).map(|i| {
                let value = Zval::Long(i64::from(i));
                if i == 0 {
                    Zval::Ref(ZRef::new(value))
                } else {
                    value
                }
            })));
            let baseline = crate::mem::usage_now();
            let legacy: Vec<_> = args.iter().map(|value| value.deref()).collect();
            let capacity = legacy.capacity();
            let live = crate::mem::usage_now();
            drop(legacy);

            let owned = args.to_dereferenced_values();
            assert_eq!(owned.capacity(), capacity);
            assert_eq!(crate::mem::usage_now(), live);
            assert!(
                owned
                    .iter()
                    .zip(0..count)
                    .all(|(value, i)| matches!(value, Zval::Long(n) if *n == i64::from(i)))
            );
            drop(owned);
            assert_eq!(crate::mem::usage_now(), baseline);
        }
    }

    #[test]
    fn storage_keeps_the_existing_frame_field_size() {
        assert_eq!(
            std::mem::size_of::<Arguments>(),
            std::mem::size_of::<Vec<Zval>>()
        );
        assert_eq!(
            std::mem::align_of::<Arguments>(),
            std::mem::align_of::<Vec<Zval>>()
        );
    }

    #[test]
    fn owned_backing_round_trip_preserves_pointer_capacity_and_php_read_lifetimes() {
        for retain_read in [false, true] {
            let value = ZRef::new(Zval::Long(7));
            let mut values = ArgumentValues::with_capacity(17);
            values.push(Zval::Ref(value.clone()));
            let pointer = values.as_ptr();
            let before = crate::mem::usage_now();
            let args = Arguments::from(values);
            assert_eq!(args.capacity(), 17);
            assert_eq!(crate::mem::usage_now(), before);
            let read = retain_read.then(|| args.at(0));
            assert_eq!(value.refcount(), 2);
            let values = args.into_values();
            assert_eq!(values.as_ptr(), pointer);
            assert_eq!(values.capacity(), 17);
            assert_eq!(crate::mem::usage_now(), before);
            assert_eq!(value.refcount(), if retain_read { 3 } else { 2 });
            drop(values);
            assert_eq!(value.refcount(), if retain_read { 2 } else { 1 });
            drop(read);
            assert_eq!(value.refcount(), 1);
        }
    }

    #[test]
    fn shared_and_range_consumption_copy_only_selected_values_with_exact_capacity() {
        for range in [false, true] {
            let mut values = ArgumentValues::with_capacity(17);
            for i in 0..5 {
                values.push(Zval::Long(i));
            }
            let pointer = values.as_ptr();
            let mut args = Arguments::from(values);
            let view = if range {
                args.slice(1..4)
            } else {
                args.share()
            };
            let expected = view.to_vec();
            let values = view.into_values();
            assert_eq!(values.capacity(), expected.capacity());
            assert_ne!(values.as_ptr(), pointer);
            assert_eq!(values.len(), if range { 3 } else { 5 });
            assert!(matches!(values[0],Zval::Long(n) if n==if range {1}else{0}));
            assert_eq!(args.capacity(), 17);
            drop(values);
            assert_eq!(args.len(), 5);
        }
    }

    #[test]
    fn owned_truncate_retires_slots_before_native_cleanup_reenters_and_grows() {
        use crate::object::{Extra, NativeData, ZObj};
        use std::cell::Cell;
        struct Reenter {
            args: Arguments,
            old: SlotHandle,
            seen: Rc<Cell<bool>>,
        }
        impl NativeData for Reenter {
            fn trace(&self, visit: &mut dyn FnMut(&Zval)) {
                for value in self.args.iter() {
                    visit(&value);
                }
            }
        }
        impl Drop for Reenter {
            fn drop(&mut self) {
                assert_eq!(self.args.len(), 1);
                assert!(self.old.replace(Zval::Long(99)).is_err());
                self.args.push(Zval::Long(3));
                self.seen.set(true);
            }
        }
        let _request = crate::RequestGuard::begin();
        let mut args = Arguments::from(ArgumentValues::from_exact_iter(
            [Zval::Long(1), Zval::Null].into_iter(),
        ));
        let old = args.slot_handle(1).unwrap();
        let seen = Rc::new(Cell::new(false));
        let object = ZObj::new(
            crate::class::class_by_id(crate::class::reserve_class_id(&ZStr::from(
                "OwnedArgumentTruncate",
            ))),
            Vec::new(),
            Extra::Native(Box::new(Reenter {
                args: args.share(),
                old,
                seen: seen.clone(),
            })),
        );
        drop(args.replace(1, Zval::Obj(object)));
        args.truncate(1);
        assert!(seen.get());
        assert_eq!(args.len(), 2);
        assert!(matches!(args.deref_value(1), Some(Zval::Long(3))));
        #[cfg(feature = "heap-accounting-shadow")]
        {
            let (owned, observed) = crate::mem::accounting_comparison();
            assert_eq!(owned, observed);
        }
    }

    #[test]
    fn owned_argument_provenance_survives_paused_and_retired_growth_and_recovery() {
        crate::mem::reset_request();
        let make = || Arguments::from(ArgumentValues::from_exact_iter([Zval::Long(7)].into_iter()));
        let mut retired = make();
        let mut paused = {
            let _metadata = crate::mem::pause();
            make()
        };
        crate::mem::reset_request();
        crate::mem::calibrate();
        let baseline = crate::mem::usage_now();
        let fresh = retired.to_values();
        assert!(crate::mem::usage_now() > baseline);
        #[cfg(feature = "heap-accounting-shadow")]
        {
            let (owned, observed) = crate::mem::accounting_comparison();
            assert_eq!(owned, observed);
        }
        drop(fresh);
        assert_eq!(crate::mem::usage_now(), baseline);
        retired.reserve_exact(8193);
        paused.reserve_exact(8193);
        retired.push(Zval::Long(8));
        paused.push(Zval::Long(8));
        assert_eq!(crate::mem::usage_now(), baseline);
        let values = retired.into_values();
        assert_eq!(values.len(), 2);
        drop(values);
        drop(paused);
        assert_eq!(crate::mem::usage_now(), baseline);
        // The legacy physical observer cannot model a retired realloc's epoch;
        // its lane is only compared before that stale growth above.
    }

    #[cfg(feature = "heap-accounting-shadow")]
    #[test]
    fn owned_argument_grow_copy_truncate_and_drop_trace_matches_real_std_vec() {
        use crate::mem::{self, AccountingState};
        enum Buffer {
            Legacy(Vec<Zval>),
            Owned(Arguments),
        }
        impl Buffer {
            fn capacity(&self) -> usize {
                match self {
                    Self::Legacy(v) => v.capacity(),
                    Self::Owned(v) => v.capacity(),
                }
            }
            fn push(&mut self, value: Zval) {
                match self {
                    Self::Legacy(v) => v.push(value),
                    Self::Owned(v) => v.push(value),
                }
            }
            fn reserve(&mut self, n: usize) {
                match self {
                    Self::Legacy(v) => v.reserve(n),
                    Self::Owned(v) => v.reserve(n),
                }
            }
            fn reserve_exact(&mut self, n: usize) {
                match self {
                    Self::Legacy(v) => v.reserve_exact(n),
                    Self::Owned(v) => v.reserve_exact(n),
                }
            }
            fn pop(&mut self) -> Option<Zval> {
                match self {
                    Self::Legacy(v) => v.pop(),
                    Self::Owned(v) => v.pop(),
                }
            }
            fn truncate(&mut self, n: usize) {
                match self {
                    Self::Legacy(v) => v.truncate(n),
                    Self::Owned(v) => v.truncate(n),
                }
            }
            fn copy(&self) -> Self {
                match self {
                    Self::Legacy(v) => Self::Legacy(v.clone()),
                    Self::Owned(v) => Self::Owned(v.clone()),
                }
            }
        }
        fn record(trace: &mut Vec<(AccountingState, usize, bool)>, values: &Buffer) {
            let (owned, observed) = mem::accounting_comparison();
            assert_eq!(owned, observed);
            let item = (owned, values.capacity(), mem::next_is_raw());
            let _metadata = mem::pause();
            trace.push(item);
        }
        fn trace(capacity: usize, raw: bool, owned: bool) -> Vec<(AccountingState, usize, bool)> {
            mem::reset_request();
            mem::calibrate();
            let mut trace = Vec::new();
            if raw {
                mem::raw_next();
            }
            let mut values = if owned {
                Buffer::Owned(Arguments::from(ArgumentValues::with_capacity(capacity)))
            } else {
                Buffer::Legacy(Vec::with_capacity(capacity))
            };
            record(&mut trace, &values);
            values.push(Zval::Long(7));
            record(&mut trace, &values);
            for i in 0..17 {
                let payload = Zval::Str(ZStr::from_slice(&[b'x'; 4096][..[0, 1, 17, 4096][i % 4]]));
                record(&mut trace, &values);
                values.push(payload);
                record(&mut trace, &values);
            }
            values.reserve(129);
            record(&mut trace, &values);
            values.reserve_exact(1025);
            record(&mut trace, &values);
            let value = values.pop();
            record(&mut trace, &values);
            drop(value);
            record(&mut trace, &values);
            values.truncate(5);
            record(&mut trace, &values);
            let copy = values.copy();
            record(&mut trace, &values);
            drop(copy);
            record(&mut trace, &values);
            values.truncate(0);
            record(&mut trace, &values);
            drop(values);
            let empty = Buffer::Legacy(Vec::new());
            record(&mut trace, &empty);
            trace
        }
        for capacity in [0, 1, 3, 17, 129] {
            for raw in [false, true] {
                assert_eq!(
                    trace(capacity, raw, true),
                    trace(capacity, raw, false),
                    "capacity={capacity} raw={raw}"
                );
            }
        }
    }
}
