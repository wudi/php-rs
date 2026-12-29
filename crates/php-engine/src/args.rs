//! Shared call arguments. Read views own their storage, never a VM borrow.

#![forbid(unsafe_code)]

use std::cell::RefCell;
use std::fmt;
use std::ops::{Bound, RangeBounds};
#[cfg(test)]
use std::rc::Rc;

use crate::array::ArrayHandle;
use crate::kernel::rc::{KernelRc, KernelWeak};
use crate::owned_vec::OwnedVec;
use crate::zval::{Ty, ZRef, ZStr, Zval};

/// Argument values retain buffer provenance through storage and iteration.
pub type ArgumentValues = OwnedVec<Zval>;

pub use crate::slot::{DisplacedValue, ValueRead as Argument};
use crate::slot::{SlotHandle, ValueSlot};

/// The caller has verified that this default is a literal.
#[inline]
pub(crate) fn literal_default(param: &crate::func::ParamInfo) -> Zval {
    let Some(crate::constexpr::CExpr::Lit(value)) = &param.default else {
        unreachable!("plain builtin defaults are literals");
    };
    value.clone()
}

/// Retire the plain prefix of a builtin argument list without changing the
/// collector's suppression flag. A nonfinal object or reference release
/// under suppression consumes just one count, like a read handle. Check
/// each count immediately before release, including repeated aliases.
#[inline(always)]
fn clear_builtin_prefix(values: &mut [Zval]) -> &mut [Zval] {
    for (i, slot) in values.iter_mut().enumerate() {
        // Test the tag and count in place. A final closure must stay in
        // its original slot until the guarded suffix takes ownership.
        match slot {
            Zval::Undef => continue,
            Zval::Null | Zval::Bool(_) | Zval::Long(_) | Zval::Double(_) => {
                std::mem::forget(std::mem::take(slot));
            }
            Zval::Str(_) => drop(std::mem::take(slot)),
            Zval::Arr(a) if ArrayHandle::strong_count(a) > 1 || a.has_only_scalars() => {
                drop(std::mem::take(slot));
            }
            Zval::Obj(o) if o.refcount() > 1 => {
                let Zval::Obj(o) = std::mem::take(slot) else {
                    unreachable!()
                };
                o.drop_borrow();
            }
            Zval::Ref(r) if r.refcount() > 1 => {
                let Zval::Ref(r) = std::mem::take(slot) else {
                    unreachable!()
                };
                r.drop_borrow();
            }
            _ => return &mut values[i..],
        }
    }
    &mut []
}

/// A final owner (often a temporary closure) needs guarded destruction.
/// Start there instead of handing the entire reservation back to the
/// stack destructor for another scan. Both paths leave every slot Undef.
#[inline]
pub(crate) fn clear_builtin_values(values: &mut [Zval]) -> bool {
    if values.len() > 8 {
        return false;
    }
    let remaining = clear_builtin_prefix(values);
    if !remaining.is_empty() {
        clear_builtin_owners(remaining);
    }
    true
}

// Keep the suppression and unwind guards off the plain prefix's stack.
#[inline(never)]
fn clear_builtin_owners(values: &mut [Zval]) {
    crate::vm::gc::suppress_roots(|| match values {
        [last] => drop(std::mem::take(last)),
        // A temporary callback can be the first of two owners. Array
        // drop glue retires both in order even if the first drop unwinds.
        [first, last] => drop([std::mem::take(first), std::mem::take(last)]),
        [first, second, last] => drop([
            std::mem::take(first),
            std::mem::take(second),
            std::mem::take(last),
        ]),
        _ => crate::kernel::vec::reset_slot_owners::<true>(values, |_, _| {}),
    });
}

#[derive(Default)]
struct Storage {
    // Stable slots own a prefix. Its backing entries are Undef, followed
    // by untouched arguments. Field order also preserves destruction order.
    slots: Vec<ValueSlot>,
    backing: ArgumentValues,
    // An idle builtin store has no reservation until its next call.
    pooled: bool,
}

impl Storage {
    #[inline]
    fn release_backing(&mut self) {
        // Retire handles before the unpromoted tail. Only the prefix has
        // already been cleared in the backing when stable slots exist.
        let mut backing = std::mem::take(&mut self.backing);
        if self.slots.is_empty() {
            // The stack destructor already resets scalar tags, skips
            // permanent strings and releases counted strings in order.
            // Avoid a second walk of longer or mixed argument lists.
            if backing.is_empty()
                || (backing.is_on_stack()
                    && matches!(&*backing, [v] if crate::vm::execute::slot_is_safe_overwrite(v)))
            {
                return;
            }
            if clear_builtin_values(&mut backing) {
                backing.clamp_frame_len(0);
                return;
            }
        }
        self.release_remaining(backing);
    }

    #[inline(never)]
    fn release_remaining(&mut self, mut backing: ArgumentValues) {
        let promoted = self.slots.len();
        // A read may have promoted only the leading scalar arguments.
        // Retiring those versions cannot enqueue roots. Their backing
        // slots are already Undef, so only visit the untouched suffix.
        if backing.len() <= 8
            && self
                .slots
                .iter()
                .all(|slot| slot.inspect(crate::vm::execute::slot_is_safe_overwrite))
        {
            self.slots.clear();
            clear_builtin_values(&mut backing[promoted..]);
            backing.clamp_frame_len(0);
            return;
        }
        crate::vm::gc::suppress_roots(|| {
            if promoted == backing.len() {
                backing.clamp_frame_len(0);
            }
            self.slots.clear();
            drop(backing);
        });
    }

    /// Grow the stable prefix only through the requested location. Probing
    /// an absent optional argument leaves the entire SEND buffer untouched.
    fn promote(&mut self, index: usize) -> Option<&mut ValueSlot> {
        let start = self.slots.len();
        if index >= start {
            let prefix = self.backing.get_mut(start..=index)?;
            if index >= self.slots.capacity() {
                let _metadata = crate::mem::pause();
                self.slots.reserve(prefix.len());
            }
            self.slots
                .extend(prefix.iter_mut().map(|v| ValueSlot::new(std::mem::take(v))));
        }
        self.slots.get_mut(index)
    }

    #[inline]
    fn push(&mut self, value: Zval) {
        // Direct builtin calls have no pending SEND. Reserve room for
        // arguments and literal defaults together on the first push.
        if self.pooled
            && self.backing.capacity() == 0
            && let Some(values) = ArgumentValues::try_stack_capacity(8)
        {
            self.backing = values;
        }
        self.backing.push(value);
    }

    /// Only for scalar queries and PHP copies. No borrow may span reentry.
    #[inline]
    fn inspect<R>(&self, index: usize, f: impl FnOnce(&Zval) -> R) -> Option<R> {
        match self.slots.get(index) {
            Some(slot) => Some(slot.inspect(f)),
            None => self.backing.get(index).map(f),
        }
    }
}

/// Non-owning identity for a live argument store. A frame location uses it to
/// distinguish executions without retaining any argument values after return.
/// Weak keeps the allocation address reserved until the identity is dropped.
#[derive(Clone)]
pub(crate) struct ArgumentsIdentity(KernelWeak<RefCell<Storage>>);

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
    storage: Option<KernelRc<RefCell<Storage>>>,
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
    fn from(values: ArgumentValues) -> Self {
        if values.capacity() == 0 {
            return Self::new();
        }
        let _metadata = crate::mem::pause();
        Self {
            storage: Some(KernelRc::new(RefCell::new(Storage {
                slots: Vec::new(),
                backing: values,
                pooled: false,
            }))),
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

    /// Transfer the fixed prefix into parameter slots. The frame owns the
    /// remaining SEND buffer as an extra-argument view, so even wide variadic
    /// tails need no second allocation. RECV may replace values in that view.
    pub(crate) fn take_extras(
        mut pending: crate::value_buffer::ValueBuffer,
        params: &mut [Zval],
    ) -> Self {
        debug_assert!(pending.len() > params.len());
        debug_assert!(params.iter().all(Zval::is_undef));
        pending[..params.len()].swap_with_slice(params);
        let mut extras = Self::from(pending);
        extras.start = params.len();
        extras
    }

    /// Install the pending call's buffer without moving individual owners.
    #[inline]
    pub(crate) fn refill_from_buffer(&mut self, values: crate::value_buffer::ValueBuffer) {
        if let Some(storage) = self.storage.as_mut().and_then(KernelRc::get_mut) {
            let storage = storage.get_mut();
            debug_assert!(storage.slots.is_empty() && storage.backing.is_empty());
            // A retired store has already returned its reservation. A
            // zero-capacity descriptor owns neither slots nor a stack range.
            // Keep the normal release for an empty but reserved backing.
            if values.capacity() != 0 || storage.backing.capacity() != 0 {
                let idle = std::mem::replace(&mut storage.backing, values.into_values());
                if idle.capacity() == 0 {
                    std::mem::forget(idle);
                }
            }
            storage.pooled = false;
            self.start = 0;
            self.end = usize::MAX;
        } else {
            *self = Self::from(values);
        }
    }

    /// A builtin handler may have replaced a value or exported a view.
    /// Check exclusivity once, then inspect the live backing without a
    /// RefCell borrow. Shared stores must keep their identity and contents.
    #[inline]
    pub(crate) fn retire_builtin(mut self, pool: &mut Vec<Self>) {
        if self.storage.is_none() {
            return;
        }
        if pool.len() < 16 && self.clear_for_pool() {
            pool.push(self);
        } else {
            self.retire_unpooled();
        }
    }

    #[inline(never)]
    fn retire_unpooled(self) {
        // An exported view owns the storage independently. Releasing our
        // count cannot release a PHP value or register a possible GC root.
        if self
            .storage
            .as_ref()
            .is_some_and(|storage| KernelRc::strong_count(storage) > 1)
        {
            return;
        }
        crate::vm::gc::suppress_roots(|| drop(self));
    }

    #[inline]
    fn clear_for_pool(&mut self) -> bool {
        let Some(storage) = self.storage.as_mut().and_then(KernelRc::get_mut) else {
            return false;
        };
        let storage = storage.get_mut();
        if storage.backing.capacity() != 0 {
            storage.release_backing();
        }
        storage.pooled = true;
        self.start = 0;
        self.end = usize::MAX;
        true
    }

    pub fn len(&self) -> usize {
        self.storage.as_ref().map_or(0, |storage| {
            storage
                .borrow()
                .backing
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
            .borrow_mut()
            .promote(index)
            .map(ValueSlot::read)
    }

    #[inline]
    fn inspect<R>(&self, index: usize, f: impl FnOnce(&Zval) -> R) -> Option<R> {
        let index = self.absolute_index(index)?;
        self.storage.as_ref()?.borrow().inspect(index, f)
    }

    pub fn is_defined(&self, index: usize) -> bool {
        self.inspect(index, |v| !v.is_undef()).unwrap_or(false)
    }

    #[cfg(not(target_os = "wasi"))]
    #[inline]
    pub(crate) fn matches_array(&self, index: usize, array: &ArrayHandle) -> bool {
        self.inspect(
            index,
            |v| matches!(v, Zval::Arr(a) if ArrayHandle::ptr_eq(a, array)),
        )
        .unwrap_or(false)
    }

    /// Detach only the original array argument after a callback. A retained
    /// read can still own the array, so the caller must check exclusivity.
    #[inline]
    pub(crate) fn take_matching_array(&self, index: usize, array: &ArrayHandle) -> Option<Zval> {
        let index = self.absolute_index(index)?;
        let mut storage = self.storage.as_ref()?.borrow_mut();
        let same = |v: &Zval| matches!(v, Zval::Arr(a) if ArrayHandle::ptr_eq(a, array));
        if let Some(slot) = storage.slots.get_mut(index) {
            return slot.inspect(same).then(|| slot.take());
        }
        let value = storage.backing.get_mut(index)?;
        same(value).then(|| std::mem::take(value))
    }

    /// Inspect a contiguous prefix under one borrow. The predicate must
    /// neither reenter PHP nor retain a slot across a later coercion.
    #[inline]
    pub(crate) fn matching_prefix(
        &self,
        limit: usize,
        mut accepts: impl FnMut(&Zval) -> bool,
    ) -> usize {
        let Some(storage) = &self.storage else {
            return 0;
        };
        let storage = storage.borrow();
        let end = storage
            .backing
            .len()
            .min(self.end)
            .min(self.start.saturating_add(limit));
        if end <= self.start {
            return 0;
        }
        let split = storage.slots.len().clamp(self.start, end);
        if split > self.start {
            let matched = storage.slots[self.start..split]
                .iter()
                .take_while(|slot| slot.inspect(&mut accepts))
                .count();
            if matched < split - self.start {
                return matched;
            }
        }
        split - self.start
            + storage.backing[split..end]
                .iter()
                .take_while(|v| accepts(v))
                .count()
    }

    pub fn value_type(&self, index: usize) -> Option<Ty> {
        self.inspect(index, Zval::ty)
    }

    /// Copy an argument with its reference wrapper, without promoting the
    /// slot to an escaping read. The copy can outlive a reentrant coercion.
    #[inline]
    pub(crate) fn copy_value(&self, index: usize) -> Option<Zval> {
        self.inspect(index, Zval::clone)
    }

    #[inline]
    pub fn deref_value(&self, index: usize) -> Option<Zval> {
        self.inspect(index, Zval::deref)
    }

    /// Snapshot leading positional values under one borrow. As with arg(),
    /// absent arguments read as null. Callbacks only see the owned copies.
    #[inline]
    pub(crate) fn deref_prefix<const N: usize>(&self) -> [Zval; N] {
        let storage = self.storage.as_ref().map(|s| s.borrow());
        // Installed builtin frames normally contain a full positional prefix.
        // Check its bounds and representation once for the entire snapshot.
        if self.start == 0
            && self.end >= N
            && let Some(storage) = &storage
            && storage.slots.is_empty()
            && let Some(values) = storage.backing.first_chunk::<N>()
        {
            return std::array::from_fn(|i| values[i].deref());
        }
        std::array::from_fn(|i| {
            self.absolute_index(i)
                .and_then(|index| storage.as_ref()?.inspect(index, Zval::deref))
                .unwrap_or(Zval::Null)
        })
    }

    /// Keep only the reference needed across reentry, without promoting
    /// the other arguments to individually addressable slots.
    #[inline]
    pub(crate) fn reference_at(&self, index: usize) -> Option<ZRef> {
        self.inspect(index, |value| match value {
            Zval::Ref(r) => Some(r.clone()),
            _ => None,
        })?
    }

    /// An optional output may be absent or a literal default. Release the
    /// displaced value only after the argument storage borrow has ended.
    #[inline]
    pub(crate) fn write_reference(&self, index: usize, value: Zval) {
        drop(self.inspect(index, |slot| match slot {
            Zval::Ref(r) => r.set(value),
            _ => value,
        }));
    }

    /// Avoid registering a GC root through a temporary object owner.
    pub(crate) fn object_handle(&self, index: usize) -> Option<u32> {
        self.inspect(index, |value| match value {
            Zval::Obj(object) => Some(object.handle()),
            Zval::Ref(reference) => match &*reference.borrow() {
                Zval::Obj(object) => Some(object.handle()),
                _ => None,
            },
            _ => None,
        })?
    }

    /// Copy a string accepted by ZPP without cloning unrelated PHP values.
    pub(crate) fn string_value(&self, index: usize) -> Option<ZStr> {
        self.inspect(index, |value| match value {
            Zval::Str(value) => Some(value.clone()),
            Zval::Ref(reference) => match reference.get() {
                Zval::Str(value) => Some(value),
                _ => None,
            },
            _ => None,
        })?
    }

    pub(crate) fn slot_handle(&self, index: usize) -> Option<SlotHandle> {
        let index = self.absolute_index(index)?;
        self.storage
            .as_ref()?
            .borrow_mut()
            .promote(index)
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
        let index = self.absolute_index(index)?;
        let mut storage = self.storage.as_ref()?.borrow_mut();
        if let Some(slot) = storage.slots.get_mut(index) {
            return Some(slot.replace(value));
        }
        let slot = storage.backing.get_mut(index)?;
        Some(DisplacedValue::from_value(std::mem::replace(slot, value)))
    }

    pub fn take(&self, index: usize) -> Option<Zval> {
        let index = self.absolute_index(index)?;
        let mut storage = self.storage.as_ref()?.borrow_mut();
        if let Some(slot) = storage.slots.get_mut(index) {
            return Some(slot.take());
        }
        storage.backing.get_mut(index).map(std::mem::take)
    }

    /// Retain the current slots for execution, including an empty call's stable
    /// identity. This does not make another owner of any PHP value.
    #[inline]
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

    /// Even a zero-length view can own a reservation or a shared prefix.
    #[inline(always)]
    pub(crate) fn has_storage(&self) -> bool {
        self.storage.is_some()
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

    /// Snapshot builders only copy handles and cannot reenter PHP.
    fn copies(&self) -> impl ExactSizeIterator<Item = Zval> + '_ {
        let storage = self.storage.as_ref().map(|s| s.borrow());
        let end = storage
            .as_ref()
            .map_or(0, |s| s.backing.len().min(self.end));
        (self.start..end).map(move |index| {
            let storage = storage.as_ref().unwrap();
            match storage.slots.get(index) {
                Some(slot) => slot.to_value(),
                None => storage.backing[index].clone(),
            }
        })
    }

    pub fn to_vec(&self) -> Vec<Zval> {
        self.copies().collect()
    }

    pub fn to_values(&self) -> ArgumentValues {
        ArgumentValues::from_exact_iter(self.copies())
    }

    /// Retire the constructor's argument store while keeping its values alive
    /// past the receiver. A promoted store still owns its original SEND
    /// buffer, with one Undef for each slot. Restore the values there before
    /// returning the buffer. Shared stores and views need a separate snapshot.
    pub(crate) fn take_or_copy_values(&mut self) -> ArgumentValues {
        if self.start == 0
            && self.end == usize::MAX
            && let Some(cell) = self.storage.as_mut().and_then(KernelRc::get_mut)
        {
            let storage = cell.get_mut();
            if !storage.slots.is_empty() {
                debug_assert!(storage.slots.len() <= storage.backing.len());
                for (dst, slot) in storage.backing.iter_mut().zip(storage.slots.drain(..)) {
                    // Retire writable handles and copy only versions still
                    // held by an escaping read.
                    *dst = slot.into_value();
                }
            }
            return std::mem::take(&mut storage.backing);
        }
        self.to_values()
    }

    pub(crate) fn to_packed_array(&self) -> crate::array::ZArray {
        crate::array::ZArray::from_exact_values(self.copies())
    }

    /// Copy dereferenced arguments with the capacity of the previous
    /// `iter().map(...).collect::<Vec<_>>()` path, including its minimum
    /// allocation for a short nonempty list.
    pub(crate) fn to_dereferenced_values(&self) -> ArgumentValues {
        let mut values = ArgumentValues::new();
        let len = self.len();
        values.reserve(len);
        for i in 0..len {
            values.push(self.deref_value(i).unwrap());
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
                let Storage {
                    slots, mut backing, ..
                } = storage.into_inner();
                for (slot, value) in backing.iter_mut().zip(slots) {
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
            .map_or(0, |storage| storage.borrow().backing.capacity())
    }

    #[inline]
    fn ensure_storage(&mut self) -> &KernelRc<RefCell<Storage>> {
        #[inline(never)]
        fn allocate() -> KernelRc<RefCell<Storage>> {
            let _metadata = crate::mem::pause();
            KernelRc::new(RefCell::new(Storage::default()))
        }
        self.storage.get_or_insert_with(allocate)
    }

    fn assert_full_view(&self) {
        assert!(
            self.start == 0 && self.end == usize::MAX,
            "cannot resize an argument range view"
        );
    }

    pub fn reserve(&mut self, additional: usize) {
        self.assert_full_view();
        let mut storage = self.ensure_storage().borrow_mut();
        storage.backing.reserve(additional);
    }

    pub fn reserve_exact(&mut self, additional: usize) {
        self.assert_full_view();
        let mut storage = self.ensure_storage().borrow_mut();
        storage.backing.reserve_exact(additional);
    }

    #[inline]
    pub fn push(&mut self, value: Zval) {
        self.assert_full_view();
        let mut storage = self.ensure_storage().borrow_mut();
        storage.push(value);
    }

    /// Append a run of literal defaults. If growth is needed, clone each
    /// just before its push so heap charges follow the normal order.
    #[inline]
    pub(crate) fn push_defaults(&mut self, params: &[crate::func::ParamInfo]) {
        self.push_default_run(None, params);
    }

    /// Append an already evaluated default and its literal suffix under
    /// one storage borrow. The next expression must wait for this borrow.
    #[inline]
    pub(crate) fn push_default_run(
        &mut self,
        first: Option<Zval>,
        params: &[crate::func::ParamInfo],
    ) {
        let count = params.len() + usize::from(first.is_some());
        if count == 0 {
            return;
        }
        self.assert_full_view();
        let defaults = first.into_iter().chain(params.iter().map(literal_default));
        // Before the handler takes its shared view the frame usually owns
        // the original SEND buffer exclusively, with space for the defaults.
        if let Some(cell) = self.storage.as_mut().and_then(KernelRc::get_mut) {
            let storage = cell.get_mut();
            if count <= storage.backing.capacity() - storage.backing.len() {
                for value in defaults {
                    storage.backing.push(value);
                }
                return;
            }
        }
        let mut storage = self.ensure_storage().borrow_mut();
        for value in defaults {
            storage.push(value);
        }
    }

    pub fn pop(&mut self) -> Option<Zval> {
        self.assert_full_view();
        let mut storage = self.storage.as_ref()?.borrow_mut();
        let value = storage.backing.pop()?;
        if storage.slots.len() <= storage.backing.len() {
            return Some(value);
        }
        let slot = storage.slots.pop();
        drop(storage);
        Some(slot.map_or(value, ValueSlot::into_value))
    }

    pub fn truncate(&mut self, len: usize) {
        self.assert_full_view();
        if len >= self.len() {
            return;
        }
        let retired = {
            let mut storage = self.storage.as_ref().unwrap().borrow_mut();
            let retired = {
                let _metadata = crate::mem::pause();
                let split = storage.slots.len();
                let mut retired = storage.slots.split_off(len.min(split));
                retired.extend(
                    storage.backing[len.max(split)..]
                        .iter_mut()
                        .map(|v| ValueSlot::new(std::mem::take(v))),
                );
                retired
            };
            storage.backing.truncate(len);
            retired
        };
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
    fn retiring_plain_and_shared_builtin_arguments_preserves_views() {
        let _request = crate::RequestGuard::begin();
        let mut pool = Vec::new();
        Arguments::new().retire_builtin(&mut pool);
        assert!(pool.is_empty());
        let text = ZStr::from_slice(b"owned");
        let mut args = Arguments::from([Zval::Long(1), Zval::Str(text.clone()), Zval::Undef]);
        let shared = args.share();
        args.retire_builtin(&mut pool);
        assert!(pool.is_empty());
        assert!(matches!(shared.copy_value(0), Some(Zval::Long(1))));
        assert_eq!(text.rc_count(), 2);
        shared.retire_builtin(&mut pool);
        assert_eq!(text.rc_count(), 1);
        let mut reused = pool.pop().unwrap();
        assert_eq!(reused.capacity(), 0);
        reused.push(Zval::Bool(true));
        reused.push(Zval::Null);
        reused.retire_builtin(&mut pool);
        assert!(pool[0].is_empty());
    }

    #[test]
    fn matching_array_take_respects_promoted_reads_and_view_bounds() {
        let _request = crate::RequestGuard::begin();
        let a = ArrayHandle::new(crate::array::ZArray::new());
        let b = ArrayHandle::new(crate::array::ZArray::new());
        let args = Arguments::from([Zval::Null, Zval::Arr(a.clone()), Zval::Arr(b.clone())]);
        let view = args.slice(1..2);
        assert!(view.take_matching_array(1, &b).is_none());
        assert!(view.take_matching_array(0, &b).is_none());
        let read = args.at(1);
        drop(view.take_matching_array(0, &a).unwrap());
        assert!(!args.is_defined(1));
        assert!(matches!(&*read, Zval::Arr(v) if ArrayHandle::ptr_eq(v, &a)));
        assert_eq!(ArrayHandle::strong_count(&a), 2);
        drop(read);
        assert_eq!(ArrayHandle::strong_count(&a), 1);
        drop(args.take_matching_array(2, &b).unwrap());
        assert_eq!(ArrayHandle::strong_count(&b), 1);
    }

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
    fn empty_store_reuse_respects_views_and_weak_identities() {
        let _request = crate::RequestGuard::begin();
        let mut args = Arguments::new();
        let view = args.share();
        assert!(!args.clear_for_pool());
        drop(view);
        assert!(args.clear_for_pool());
        args.refill_from_buffer(crate::value_buffer::ValueBuffer::new());
        let identity = args.identity_token();
        assert!(!args.clear_for_pool());
        drop(identity);
        assert!(args.clear_for_pool());
    }

    #[test]
    fn constructor_snapshot_reuses_exclusive_buffers_and_preserves_reads() {
        let _request = crate::RequestGuard::begin();
        let r = ZRef::new(Zval::Long(7));
        let values = ArgumentValues::from_exact_iter([Zval::Ref(r.clone())].into_iter());
        let ptr = values.as_ptr();
        let mut args = Arguments::from(values);
        let view = args.share();
        let copy = args.take_or_copy_values();
        assert_ne!(copy.as_ptr(), ptr);
        assert_eq!(view.len(), 1);
        drop((view, copy));
        let moved = args.take_or_copy_values();
        assert_eq!(moved.as_ptr(), ptr);
        assert!(args.is_empty());
        assert!(args.clear_for_pool());
        let mut args = Arguments::from(moved);
        let read = args.at(0);
        let handle = args.slot_handle(0).unwrap();
        let restored = args.take_or_copy_values();
        assert_eq!(restored.as_ptr(), ptr);
        assert!(args.is_empty());
        assert!(handle.replace(Zval::Null).is_err());
        assert!(
            matches!((&*read, &restored[0]), (Zval::Ref(a), Zval::Ref(b)) if ZRef::ptr_eq(a, b))
        );
        assert!(args.clear_for_pool());
    }

    #[test]
    fn extra_arguments_keep_the_send_buffer_and_hide_moved_parameters() {
        let _request = crate::RequestGuard::begin();
        let alias = ZRef::new(Zval::Long(7));
        for mut values in [
            ArgumentValues::with_capacity(4),
            ArgumentValues::try_stack_capacity(4).unwrap(),
        ] {
            values.push(Zval::str("fixed"));
            values.push(Zval::Ref(alias.clone()));
            values.push(Zval::Long(3));
            let ptr = values.as_ptr();
            let mut params = [Zval::Undef];
            let extras = Arguments::take_extras(
                crate::value_buffer::ValueBuffer::from_values(values),
                &mut params,
            );
            assert_eq!(
                extras.storage.as_ref().unwrap().borrow().backing.as_ptr(),
                ptr
            );
            assert!(matches!(&params[0], Zval::Str(s) if s.as_bytes() == b"fixed"));
            assert_eq!(extras.len(), 2);
            let read = extras.at(0);
            drop(extras.replace(0, Zval::Long(9)));
            assert!(matches!(&*read, Zval::Ref(r) if ZRef::ptr_eq(r, &alias)));
            assert!(matches!(
                extras.clone().into_values().as_ref(),
                [Zval::Long(9), Zval::Long(3)]
            ));
        }
        assert_eq!(alias.refcount(), 1);
    }

    #[test]
    fn matching_prefix_stops_at_holes_and_view_boundaries() {
        let _request = crate::RequestGuard::begin();
        let mut args = Arguments::from([Zval::Undef, Zval::Long(1), Zval::Long(2), Zval::Undef]);
        let view = args.slice(1..);
        let defined = |v: &Zval| !v.is_undef();
        assert_eq!(view.matching_prefix(1, defined), 1);
        assert_eq!(view.matching_prefix(3, defined), 2);
        let read = view.at(0);
        assert_eq!(view.matching_prefix(3, defined), 2);
        assert_eq!(view.slice(..1).matching_prefix(3, defined), 1);
        args.truncate(1);
        assert_eq!(view.matching_prefix(3, defined), 0);
        assert!(matches!(*read, Zval::Long(1)));
    }

    #[test]
    fn prefix_snapshots_respect_range_and_promoted_slots() {
        let _request = crate::RequestGuard::begin();
        let r = ZRef::new(Zval::Long(7));
        let args = Arguments::from([Zval::Null, Zval::Ref(r.clone()), Zval::Long(3)]);
        let view = args.slice(1..2);
        let snapshot = view.deref_prefix::<2>();
        let read = view.at(0);
        r.set(Zval::Long(8));
        assert!(matches!(snapshot, [Zval::Long(7), Zval::Null]));
        assert!(matches!(
            view.deref_prefix::<2>(),
            [Zval::Long(8), Zval::Null]
        ));
        assert!(matches!(&*read, Zval::Ref(_)));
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
    fn promotion_preserves_live_ranges_and_retires_handles_before_reuse() {
        let reference = ZRef::new(Zval::Long(7));
        let mut args = Arguments::from([Zval::Long(0), Zval::Null]);
        let range = args.slice(1..);
        drop(range.replace(0, Zval::Ref(reference.clone())));
        args.push(Zval::Long(2));
        assert!(matches!(args.pop(), Some(Zval::Long(2))));
        assert!(matches!(range.deref_value(0), Some(Zval::Long(7))));
        assert!(args.storage.as_ref().unwrap().borrow().slots.is_empty());
        assert!(!args.clear_for_pool());

        let handle = range.slot_handle(0).unwrap();
        let read = args.at(1);
        assert_eq!(reference.refcount(), 2);
        args.push(Zval::Long(3));
        drop(handle.replace(Zval::Long(4)).unwrap());
        assert!(matches!(range.copy_value(0), Some(Zval::Long(4))));
        assert!(matches!(args.pop(), Some(Zval::Long(3))));
        drop(range);
        assert!(args.clear_for_pool());
        let mut pending = crate::value_buffer::ValueBuffer::new();
        pending.push(Zval::Long(5));
        pending.push(Zval::Long(6));
        args.refill_from_buffer(pending);
        assert!(handle.replace(Zval::Null).is_err());
        assert!(matches!(args.copy_value(1), Some(Zval::Long(6))));
        assert!(matches!(&*read, Zval::Ref(r) if ZRef::ptr_eq(r, &reference)));
        drop(read);
        assert_eq!(reference.refcount(), 1);
    }

    #[test]
    fn stable_prefix_grows_on_demand_and_retires_before_the_tail() {
        let _request = crate::RequestGuard::begin();
        let tail = ZRef::new(Zval::Long(7));
        let mut args = Arguments::from([Zval::Long(1), Zval::Long(2), Zval::Ref(tail.clone())]);
        assert!(args.get(3).is_none());
        assert!(args.storage.as_ref().unwrap().borrow().slots.is_empty());
        let first = args.at(0);
        let second = args.slot_handle(1).unwrap();
        assert_eq!(args.storage.as_ref().unwrap().borrow().slots.len(), 2);
        assert_eq!(args.matching_prefix(3, |v| !v.is_undef()), 3);
        assert!(matches!(args.take(2), Some(Zval::Ref(_))));
        drop(args.replace(2, Zval::Ref(tail.clone())));
        args.truncate(1);
        assert_eq!(tail.refcount(), 1);
        assert!(second.replace(Zval::Null).is_err());
        args.push(Zval::Ref(tail.clone()));
        let mut pool = Vec::new();
        args.retire_builtin(&mut pool);
        assert_eq!(pool.len(), 1);
        assert_eq!(tail.refcount(), 1);
        assert!(matches!(*first, Zval::Long(1)));
    }

    #[test]
    fn builtin_cleanup_distinguishes_permanent_and_counted_strings() {
        let _request = crate::RequestGuard::begin();
        let counted = ZStr::from_slice(b"counted");
        let mut values = [
            Zval::Long(1),
            Zval::Str(ZStr::interned_empty()),
            Zval::Str(ZStr::interned(counted.rc())),
        ];
        assert_eq!(counted.rc_count(), 2);
        assert!(clear_builtin_values(&mut values));
        assert!(values.iter().all(Zval::is_undef));
        assert_eq!(counted.rc_count(), 1);
    }

    #[test]
    fn builtin_cleanup_resets_short_mixed_buffers_and_releases_each_handle() {
        let _request = crate::RequestGuard::begin();
        let text = ZStr::from_slice(b"shared");
        let array = crate::array::ArrayHandle::new(crate::array::ZArray::new());
        let mut values = [
            Zval::Arr(array.clone()),
            Zval::Long(7),
            Zval::Str(text.clone()),
            Zval::Arr(array.clone()),
        ];
        assert!(clear_builtin_values(&mut values));
        assert!(values.iter().all(Zval::is_undef));
        assert_eq!(crate::array::ArrayHandle::strong_count(&array), 1);
        assert_eq!(text.rc_count(), 1);
    }

    #[test]
    fn builtin_cleanup_rechecks_aliases_before_final_release() {
        let _request = crate::RequestGuard::begin();
        let shared = ZRef::new(Zval::new_arr());
        let last = ZRef::new(Zval::Long(7));
        let mut values = [
            Zval::Ref(shared.clone()),
            Zval::Ref(last.clone()),
            Zval::Ref(last),
            Zval::str("tail"),
        ];
        assert_eq!(clear_builtin_prefix(&mut values).len(), 2);
        assert_eq!(shared.refcount(), 1);
        assert!(values[..2].iter().all(Zval::is_undef));
        assert!(matches!(&values[2], Zval::Ref(r) if r.refcount() == 1));
        assert!(matches!(&values[3], Zval::Str(s) if s.as_bytes() == b"tail"));
        assert!(clear_builtin_values(&mut values));
        assert!(values.iter().all(Zval::is_undef));
    }

    #[test]
    fn pooled_builtin_arguments_grow_off_stack_and_release_before_reuse() {
        let _request = crate::RequestGuard::begin();
        let mut args = Arguments::from([Zval::Null]);
        assert!(args.clear_for_pool());
        let output = ZRef::new(Zval::Null);
        for _ in 0..2 {
            args.push(Zval::Ref(output.clone()));
            let capacity = args.capacity();
            assert!(
                args.storage
                    .as_ref()
                    .unwrap()
                    .borrow()
                    .backing
                    .is_on_stack()
            );
            let view = args.slice(..1);
            for i in 0..capacity {
                args.push(Zval::Long(i as i64));
            }
            assert!(
                !args
                    .storage
                    .as_ref()
                    .unwrap()
                    .borrow()
                    .backing
                    .is_on_stack()
            );
            view.write_reference(0, Zval::Long(17));
            assert!(matches!(output.get(), Zval::Long(17)));
            assert!(!args.clear_for_pool());
            drop(view);
            assert!(args.clear_for_pool());
            assert_eq!(args.capacity(), 0);
            assert_eq!(output.refcount(), 1);
        }
    }

    #[test]
    fn builtin_outputs_survive_stack_growth_and_pool_reuse() {
        let output = ZRef::new(Zval::Null);
        let mut values = ArgumentValues::try_stack_capacity(2).unwrap();
        values.push(Zval::str("input"));
        values.push(Zval::Ref(output.clone()));
        let mut args = Arguments::from(values);
        let view = args.slice(1..);
        view.write_reference(0, Zval::Long(1));
        assert!(args.storage.as_ref().unwrap().borrow().slots.is_empty());
        assert!(matches!(output.get(), Zval::Long(1)));
        args.push(Zval::Null);
        assert!(
            !args
                .storage
                .as_ref()
                .unwrap()
                .borrow()
                .backing
                .is_on_stack()
        );
        let read = args.at(0);
        view.write_reference(0, Zval::Long(2));
        assert!(matches!(output.get(), Zval::Long(2)));
        drop(view);
        assert!(args.clear_for_pool());
        assert_eq!(output.refcount(), 1);
        let mut next = ArgumentValues::try_stack_capacity(2).unwrap();
        next.push(Zval::Null);
        args.refill_from_buffer(crate::value_buffer::ValueBuffer::from_values(next));
        args.write_reference(1, Zval::Long(3));
        assert!(matches!(output.get(), Zval::Long(2)));
        assert!(matches!(&*read, Zval::Str(s) if s.as_bytes() == b"input"));
        assert!(args.clear_for_pool());
    }

    #[test]
    fn literal_defaults_preserve_growth_and_live_slots() {
        use crate::constexpr::CExpr;
        use crate::func::ParamInfo;

        let defaults = [
            Zval::Long(-1),
            Zval::Null,
            Zval::str("text"),
            Zval::Bool(true),
        ];
        let params = defaults.each_ref().map(|value| {
            let mut param = ParamInfo::new("optional");
            param.default = Some(CExpr::Lit(value.clone()));
            param
        });
        for promoted in [false, true] {
            let mut args = Arguments::from([Zval::Long(7)]);
            let mut ordinary = args.clone();
            let read = promoted.then(|| args.at(0));
            let shared = args.share();
            args.push_defaults(&params);
            for value in &defaults {
                ordinary.push(value.clone());
            }
            assert_eq!(args.capacity(), ordinary.capacity());
            assert_eq!(shared.len(), ordinary.len());
            assert!(matches!(shared.copy_value(0), Some(Zval::Long(7))));
            assert!(matches!(shared.copy_value(1), Some(Zval::Long(-1))));
            assert!(matches!(shared.copy_value(2), Some(Zval::Null)));
            assert_eq!(shared.string_value(3).unwrap().as_bytes(), b"text");
            assert!(matches!(shared.copy_value(4), Some(Zval::Bool(true))));
            if let Some(read) = read {
                assert!(matches!(&*read, Zval::Long(7)));
            }
        }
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
