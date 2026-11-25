//! Shared call arguments. Read views own their storage, never a VM borrow.

#![forbid(unsafe_code)]

use std::cell::RefCell;
use std::fmt;
use std::ops::{Bound, RangeBounds};
use std::rc::{Rc, Weak};

use crate::zval::{Ty, ZStr, Zval};

pub use crate::slot::{DisplacedValue, ValueRead as Argument};
use crate::slot::{SlotHandle, ValueSlot};

struct Storage {
    // Drop PHP values before releasing their charged argument-buffer capacity.
    values: RefCell<Vec<ValueSlot>>,
    // Undef placeholders preserve the original Vec's allocation accounting.
    backing: RefCell<Vec<Zval>>,
}

/// Non-owning identity for a live argument store. A frame location uses it to
/// distinguish executions without retaining any argument values after return.
/// Weak keeps the allocation address reserved until the identity is dropped.
#[derive(Clone)]
pub(crate) struct ArgumentsIdentity(Weak<Storage>);

impl ArgumentsIdentity {
    pub(crate) fn matches(&self, args: &Arguments) -> bool {
        args.storage
            .as_ref()
            .is_some_and(|storage| std::ptr::eq(self.0.as_ptr(), Rc::as_ptr(storage)))
    }
}

/// A call's arguments, or a view into a range of its slots.
///
/// Clone makes an owning value snapshot, as Frame::clone requires. Execution
/// sharing is explicit through share(); range views share their existing slots.
/// Neither reads nor replacements retain a RefCell guard across PHP callbacks.
pub struct Arguments {
    storage: Option<Rc<Storage>>,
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
        Self::from(self.to_vec())
    }
}

impl fmt::Debug for Arguments {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.iter()).finish()
    }
}

impl From<Vec<Zval>> for Arguments {
    fn from(mut values: Vec<Zval>) -> Self {
        if values.capacity() == 0 {
            return Self::new();
        }
        let _metadata = crate::mem::pause();
        let slots = values
            .iter_mut()
            .map(|value| ValueSlot::new(std::mem::take(value)))
            .collect();
        Self {
            storage: Some(Rc::new(Storage {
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
        Self::from(Vec::from(values))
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

    pub fn deref_value(&self, index: usize) -> Option<Zval> {
        let index = self.absolute_index(index)?;
        self.storage
            .as_ref()?
            .values
            .borrow()
            .get(index)
            .map(ValueSlot::deref_value)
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
            .map_or(0, |storage| Rc::as_ptr(storage) as usize)
    }

    pub(crate) fn identity_token(&mut self) -> ArgumentsIdentity {
        ArgumentsIdentity(Rc::downgrade(self.ensure_storage()))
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

    pub fn to_vec(&self) -> Vec<Zval> {
        let Some(storage) = &self.storage else {
            return Vec::new();
        };
        let slots = storage.values.borrow();
        let end = slots.len().min(self.end);
        slots
            .get(self.start..end)
            .unwrap_or_default()
            .iter()
            .map(ValueSlot::to_value)
            .collect()
    }

    pub fn into_vec(self) -> Vec<Zval> {
        if self.start != 0 || self.end != usize::MAX {
            return self.to_vec();
        }
        let Some(storage) = self.storage else {
            return Vec::new();
        };
        match Rc::try_unwrap(storage) {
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
            .to_vec(),
        }
    }

    pub fn capacity(&self) -> usize {
        self.storage
            .as_ref()
            .map_or(0, |storage| storage.backing.borrow().capacity())
    }

    fn ensure_storage(&mut self) -> &Rc<Storage> {
        self.storage.get_or_insert_with(|| {
            let _metadata = crate::mem::pause();
            Rc::new(Storage {
                values: RefCell::new(Vec::new()),
                backing: RefCell::new(Vec::new()),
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

    pub fn push(&mut self, value: Zval) {
        self.assert_full_view();
        let storage = self.ensure_storage();
        storage.backing.borrow_mut().push(Zval::Undef);
        let value = ValueSlot::new(value);
        let _metadata = crate::mem::pause();
        storage.values.borrow_mut().push(value);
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
    fn slot_bookkeeping_preserves_argument_buffer_accounting() {
        let values = vec![Zval::Long(1), Zval::Long(2), Zval::Long(3)];
        let charged = crate::mem::usage_now();
        let args = Arguments::from(values);
        assert_eq!(crate::mem::usage_now(), charged);
        let values = args.into_vec();
        assert_eq!(crate::mem::usage_now(), charged);
        assert!(matches!(values[1], Zval::Long(2)));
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
}
