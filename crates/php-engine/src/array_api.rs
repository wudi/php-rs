//! Owner-bound array reads and the short interior-storage boundary.

#![forbid(unsafe_code)]

use std::cell::{OnceCell, Ref, RefCell, RefMut};
use std::marker::PhantomData;
use std::ops::Deref;
use std::rc::Rc;

use super::{ArrayBody, ArrayData, ArrayEntries, ArraySnapshot, BucketToken, CursorPositions, Key};
use crate::array_storage::SlotRead;
use crate::zval::{ZStr, Zval};

#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
pub(crate) struct PackedArrayProbeInfo {
    pub(crate) shared_off: usize,
    pub(crate) inline_base: usize,
    pub(crate) inline_size: usize,
    pub(crate) flags_off: usize,
    pub(crate) n_live_off: usize,
    pub(crate) data_off: usize,
    pub(crate) data_size: usize,
    pub(crate) slots_ptr: usize,
    pub(crate) slots_len: usize,
}

#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
pub(crate) struct HashArrayProbeInfo {
    pub(crate) has_dup_off: usize,
    pub(crate) buckets_ptr: usize,
    pub(crate) slots_ptr: usize,
    pub(crate) slots_len: u32,
    pub(crate) bucket_size: usize,
    pub(crate) bucket_key_off: usize,
    pub(crate) bucket_val_off: usize,
}

pub struct ZArray {
    pub(super) body: ArrayStorage,
}

pub(super) struct ArrayStorage {
    inline: RefCell<ArrayBody>,
    shared: OnceCell<Rc<RefCell<ArrayBody>>>,
}

impl ArrayStorage {
    fn new(body: ArrayBody) -> Self {
        Self {
            inline: RefCell::new(body),
            shared: OnceCell::new(),
        }
    }

    pub(super) fn borrow(&self) -> Ref<'_, ArrayBody> {
        match self.shared.get() {
            Some(body) => body.borrow(),
            None => self.inline.borrow(),
        }
    }

    pub(super) fn borrow_mut(&self) -> RefMut<'_, ArrayBody> {
        match self.shared.get() {
            Some(body) => body.borrow_mut(),
            None => self.inline.borrow_mut(),
        }
    }

    fn share(&self) -> Rc<RefCell<ArrayBody>> {
        self.shared
            .get_or_init(|| {
                // An active inline borrow prevents the move before any state is
                // changed. Allocation invokes no PHP; std Rc allocation failure
                // aborts. Once published, the shared body never moves again.
                let body = self.inline.replace(ArrayBody::placeholder());
                let _metadata = crate::mem::pause();
                Rc::new(RefCell::new(body))
            })
            .clone()
    }

    pub(super) fn into_body(self) -> Result<ArrayBody, Rc<RefCell<ArrayBody>>> {
        match self.shared.into_inner() {
            Some(body) => Rc::try_unwrap(body).map(RefCell::into_inner),
            None => Ok(self.inline.into_inner()),
        }
    }
}

#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<ArrayStorage>() == 152);

/// An immutable payload version, borrowing its existing containing owner.
/// Sharing this metadata does not copy a PHP value or key. No storage guard
/// crosses the caller's operations, including PHP callbacks.
pub struct ArrayRead<'a, T = Zval> {
    value: SlotRead<T>,
    owner: PhantomData<&'a ZArray>,
}

// Drop checking must keep the containing owner alive even when the read is
// only dropped, never inspected again. Its last metadata release can destroy
// a PHP payload; PhantomData alone does not impose that drop-time constraint.
impl<T> Drop for ArrayRead<'_, T> {
    fn drop(&mut self) {}
}

impl<T> Deref for ArrayRead<'_, T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.value
    }
}

impl ArrayRead<'_, Zval> {
    /// Copy the PHP payload, preserving a PHP reference wrapper.
    pub fn to_value(&self) -> Zval {
        Zval::clone(&self.value)
    }

    /// PHP dereferencing is an owned operation. Keep it inherent so importing
    /// Rust's Deref trait cannot silently turn it into a borrowed projection.
    pub fn deref(&self) -> Zval {
        Zval::deref(&self.value)
    }
}

pub struct EntryRead<'a> {
    key: ArrayRead<'a, Key>,
    value: ArrayRead<'a>,
}

/// A native bucket position bound to an existing array owner. Unlike an
/// immutable value version, each query observes the bucket at that moment.
/// This matters when a suspended callback permits another pending write.
pub struct EntryCursor<'a> {
    owner: &'a ZArray,
    bucket: BucketToken,
}

impl EntryCursor<'_> {
    /// Cache the native foreach key without cloning its PHP string owner.
    pub fn key_read(&self) -> Option<ArrayRead<'_, Key>> {
        let mut body = self.owner.body.borrow_mut();
        let position = body.token_position(&self.bucket)?;
        let value = match &mut body.data {
            ArrayData::Packed(_) => SlotRead::inline(Key::Int(position as i64)),
            ArrayData::Hash(buckets, _) => buckets[position].key.read(),
        };
        Some(ArrayRead {
            value,
            owner: PhantomData,
        })
    }

    /// The projection must not invoke PHP or release displaced values. Its
    /// result cannot export references into the current body.
    ///
    /// ```compile_fail
    /// use php_engine::array::ZArray;
    /// let array = ZArray::new();
    /// let cursor = array.entry_cursors().next().unwrap();
    /// let escaped = cursor.query(|_, value| value);
    /// ```
    pub fn query<R>(&self, query: impl FnOnce(&Key, &Zval) -> R) -> Option<R> {
        let body = self.owner.body.borrow();
        let position = body.token_position(&self.bucket)?;
        match &body.data {
            ArrayData::Packed(slots) => {
                let key = Key::Int(position as i64);
                Some(query(&key, &slots[position]))
            }
            ArrayData::Hash(buckets, _) => {
                let bucket = &buckets[position];
                Some(query(&bucket.key, &bucket.val))
            }
        }
    }
}

impl EntryRead<'_> {
    pub fn key(&self) -> &Key {
        &self.key
    }

    pub fn value(&self) -> &Zval {
        &self.value
    }
}

impl Clone for ZArray {
    fn clone(&self) -> Self {
        Self::from_body(self.body.borrow().copy(std::ptr::from_ref(self)))
    }
}

macro_rules! scalar_queries {
    ($($name:ident -> $result:ty),* $(,)?) => {
        $(#[inline]
        pub fn $name(&self) -> $result { self.body.borrow().$name() })*
    };
}

macro_rules! exclusive_operations {
    ($($name:ident($($arg:ident: $ty:ty),*)),* $(,)?) => {
        $(pub fn $name(&mut self, $($arg: $ty),*) {
            self.body.borrow_mut().$name($($arg),*);
        })*
    };
}

impl ZArray {
    fn from_body(body: ArrayBody) -> Self {
        Self {
            body: ArrayStorage::new(body),
        }
    }
    scalar_queries! {
        len -> usize, is_empty -> bool, next_index -> i64,
        generation -> u32, foreach_epoch -> u32, foreach_offset -> i64,
        iter_id -> u64, copy_src -> Option<usize>, shrink_gen -> u32,
        shrink_to -> u32, splice_gen -> u32, is_packed -> bool,
        used -> usize, ip -> usize, is_list -> bool,
    }

    exclusive_operations! {
        compact(), make_hash(), bump_iter_id(),
        set_ip(position: usize), reset_ip(), end_ip(), set_next_free(next: i64),
    }

    pub fn contains_key(&self, key: &Key) -> bool {
        self.body.borrow().contains_key(key)
    }
    pub fn find_pos(&self, key: &Key) -> Option<usize> {
        self.body.borrow().find_pos(key)
    }
    pub fn find_str_pos(&self, key: &[u8]) -> Option<usize> {
        self.body.borrow().find_str_pos(key)
    }
    pub(crate) fn find_zstr_pos(&self, key: &ZStr) -> Option<usize> {
        self.body.borrow().find_zstr_pos(key)
    }
    pub fn valid_pos(&self, position: usize) -> usize {
        self.body.borrow().valid_pos(position)
    }
    pub fn prev_pos(&self, position: usize) -> Option<usize> {
        self.body.borrow().prev_pos(position)
    }

    pub fn new() -> Self {
        Self::from_body(ArrayBody::new())
    }

    pub fn with_capacity(n: usize) -> Self {
        Self::from_body(ArrayBody::with_capacity(n))
    }

    pub fn from_list(values: Vec<Zval>) -> Self {
        Self::from_body(ArrayBody::from_list(values))
    }

    /// Write fixed-size results directly into their final packed buckets.
    pub(crate) fn from_exact_values(values: impl ExactSizeIterator<Item = Zval>) -> Self {
        Self::from_body(ArrayBody::from_values(values))
    }

    pub(crate) fn filled_packed(start: usize, count: usize, value: Zval) -> Self {
        Self::from_body(ArrayBody::from_packed_values(
            start,
            std::iter::repeat_n(value, count),
        ))
    }

    pub(crate) fn from_owned_list(values: crate::owned_vec::OwnedVec<Zval>) -> Self {
        Self::from_body(ArrayBody::from_values(values.into_iter()))
    }

    pub fn from_entries(entries: Vec<(Key, Zval)>) -> Self {
        Self::from_body(ArrayBody::from_entries(entries))
    }

    #[cfg(all(unix, feature = "ext-ev"))]
    pub(crate) fn from_property_buckets(entries: impl IntoIterator<Item = (Key, Zval)>) -> Self {
        let entries = entries.into_iter();
        let mut body = ArrayBody::with_capacity(entries.size_hint().0);
        for (key, value) in entries {
            // Like Zend's add-new, an existing key ends up in two buckets
            // and ordinary lookup finds the one appended last.
            if body.find_pos(&key).is_some() {
                body.convert_to_hash();
                body.has_duplicate_keys = true;
                body.hash_insert_new(key, value);
            } else {
                body.set(key, value);
            }
        }
        Self::from_body(body)
    }

    pub fn get(&self, key: &Key) -> Option<ArrayRead<'_>> {
        let mut body = self.body.borrow_mut();
        let position = body.find_pos(key)?;
        Some(ArrayRead {
            value: body.val_slot_mut(position).read(),
            owner: PhantomData,
        })
    }

    pub fn get_int(&self, key: i64) -> Option<ArrayRead<'_>> {
        self.get(&Key::Int(key))
    }

    pub fn get_str(&self, key: &[u8]) -> Option<ArrayRead<'_>> {
        let mut body = self.body.borrow_mut();
        let position = body.find_str_pos(key)?;
        Some(ArrayRead {
            value: body.val_slot_mut(position).read(),
            owner: PhantomData,
        })
    }

    /// Inspect a value without exporting a bucket borrow. The projection must
    /// not invoke PHP or run displaced-value cleanup.
    ///
    /// ```compile_fail
    /// use php_engine::array::{Key, ZArray};
    /// let array = ZArray::new();
    /// let escaped = array.query(&Key::Int(0), |value| value);
    /// ```
    pub fn query<R>(&self, key: &Key, query: impl FnOnce(&Zval) -> R) -> Option<R> {
        let mut query = Some(query);
        let result = self
            .body
            .borrow()
            .query(key, |value| query.take().unwrap()(value));
        drop(query);
        result
    }

    #[inline]
    pub fn query_int<R>(&self, key: i64, query: impl FnOnce(&Zval) -> R) -> Option<R> {
        // On a miss, release this local borrow before dropping the unused
        // projection. Its captures may reenter the same array.
        let body = self.body.borrow();
        let value = body.get_int(key)?;
        Some(query(value))
    }

    /// Dense packed iteration requires every used position to be live.
    #[cfg(feature = "jit")]
    pub(crate) fn is_dense_packed(&self) -> bool {
        self.body.borrow().is_dense_packed()
    }

    #[cfg(feature = "jit")]
    pub(crate) fn jit_hash_bytes(key: &[u8]) -> u64 {
        ArrayBody::jit_hash_bytes(key)
    }

    /// Return an owned value; no hash-table or slot borrow crosses a helper.
    #[cfg(feature = "jit")]
    pub(crate) fn jit_get_str_hashed(&self, key: &[u8], hash: u64) -> Option<Zval> {
        let body = self.body.borrow();
        let position = body.jit_str_pos(key, hash)?;
        match &**body.val_slot(position) {
            value @ (Zval::Long(_) | Zval::Double(_) | Zval::Bool(_) | Zval::Str(_)) => {
                Some(value.clone())
            }
            _ => None,
        }
    }

    /// Inspect presence without manufacturing PHP owners or GC roots.
    #[cfg(feature = "jit")]
    pub(crate) fn jit_assoc_isset(&self, key: &[u8], hash: u64) -> bool {
        let body = self.body.borrow();
        let Some(position) = body.jit_str_pos(key, hash) else {
            return false;
        };
        match &**body.val_slot(position) {
            Zval::Ref(reference) => !reference.borrow().is_null(),
            value => !value.is_null(),
        }
    }

    #[cfg(feature = "jit")]
    pub(crate) fn jit_assoc_set_scalar(&self, key: &[u8], hash: u64, value: Zval) -> bool {
        if !matches!(value, Zval::Long(_) | Zval::Double(_) | Zval::Bool(_)) {
            return false;
        }
        let mut body = self.body.borrow_mut();
        let Some(position) = body.jit_str_pos(key, hash) else {
            return false;
        };
        let slot = body.val_slot_mut(position);
        if !matches!(
            &**slot,
            Zval::Long(_) | Zval::Double(_) | Zval::Bool(_) | Zval::Null
        ) {
            return false;
        }
        *slot.exclusive_mut() = value;
        true
    }

    /// Copy a plain scalar without exporting a bucket borrow or PHP owner.
    #[cfg(feature = "jit")]
    pub(crate) fn jit_packed_get(&self, idx: usize) -> Option<Zval> {
        let body = self.body.borrow();
        let ArrayData::Packed(slots) = &body.data else {
            return None;
        };
        match &**slots.get(idx)? {
            Zval::Long(n) => Some(Zval::Long(*n)),
            Zval::Double(d) => Some(Zval::Double(*d)),
            Zval::Bool(b) => Some(Zval::Bool(*b)),
            _ => None,
        }
    }

    /// Update only a live bucket without a retained read version. The
    /// callback cannot invoke PHP and must leave the value intact on a miss.
    #[inline]
    pub(crate) fn try_update_unshared<R>(
        &mut self,
        key: &Key,
        update: impl FnOnce(&mut Zval) -> Option<R>,
    ) -> Option<R> {
        let mut body = self.body.borrow_mut();
        let position = body.find_pos(key)?;
        update(body.val_slot_mut(position).unshared_mut()?)
    }

    /// The caller has exclusive access or has separated the array owner.
    /// Only plain scalar/null slots can be replaced. Immutable read versions
    /// remain unchanged and no PHP payload is dropped under this borrow.
    #[inline]
    fn overwrite_scalar(slot: &mut crate::array_storage::ArraySlot<Zval>, value: Zval) -> bool {
        if !matches!(
            value,
            Zval::Long(_) | Zval::Double(_) | Zval::Bool(_) | Zval::Null
        ) || !matches!(
            &**slot,
            Zval::Long(_) | Zval::Double(_) | Zval::Bool(_) | Zval::Null
        ) {
            return false;
        }
        if let Some(current) = slot.unshared_mut() {
            // Both values are scalars. There is no displaced owner to retire.
            std::mem::forget(std::mem::replace(current, value));
        } else {
            drop(slot.displace(value));
        }
        true
    }

    #[inline]
    pub(crate) fn overwrite_packed_scalar(&self, idx: usize, value: Zval) -> bool {
        let mut body = self.body.borrow_mut();
        if body.storage_flags.get() & 1 != 0 {
            return false;
        }
        let ArrayData::Packed(slots) = &mut body.data else {
            return false;
        };
        slots
            .get_mut(idx)
            .is_some_and(|slot| Self::overwrite_scalar(slot, value))
    }

    /// Integer keys can remain live after a string key converts the table
    /// to hash storage. Do not insert missing keys or replace references.
    #[inline]
    pub(crate) fn overwrite_int_scalar(&mut self, index: i64, value: Zval) -> bool {
        let mut body = self.body.borrow_mut();
        let Some(pos) = body.find_int_pos(index) else {
            return false;
        };
        Self::overwrite_scalar(body.val_slot_mut(pos), value)
    }

    /// Produce the replacement only after finding a live bucket. The
    /// callback may copy or move a value but must not invoke PHP. Release
    /// the displaced owner after leaving the containing property borrow.
    #[inline]
    pub(crate) fn replace_existing_int(
        &mut self,
        index: i64,
        replacement: impl FnOnce(&Zval) -> Option<Zval>,
    ) -> Option<crate::slot::DisplacedValue> {
        let mut body = self.body.borrow_mut();
        let position = body.find_int_pos(index)?;
        let slot = body.val_slot_mut(position);
        let value = replacement(slot)?;
        Some(slot.displace(value))
    }

    /// Look up an exact property name. Leave the source untouched if the
    /// bucket is absent or the caller needs the general assignment path.
    #[inline]
    pub(crate) fn replace_existing_zstr(
        &mut self,
        name: &ZStr,
        replacement: impl FnOnce(&Zval) -> Option<Zval>,
    ) -> Option<crate::slot::DisplacedValue> {
        let mut body = self.body.borrow_mut();
        let position = body.find_zstr_pos(name)?;
        let slot = body.val_slot_mut(position);
        let value = replacement(slot)?;
        Some(slot.displace(value))
    }

    /// Raw string key, including numeric property names. Array callers
    /// must apply PHP's numeric key conversion before reaching this point.
    #[inline]
    pub(crate) fn overwrite_string_scalar(&mut self, name: &ZStr, value: Zval) -> bool {
        let mut body = self.body.borrow_mut();
        let Some(position) = body.find_zstr_pos(name) else {
            return false;
        };
        Self::overwrite_scalar(body.val_slot_mut(position), value)
    }

    #[cfg(feature = "jit")]
    fn jit_packed_push_key(body: &ArrayBody) -> Option<i64> {
        let key = body.next_index();
        (body.is_dense_packed()
            && usize::try_from(key).ok() == Some(body.data.len())
            && key < i64::MAX)
            .then_some(key)
    }

    #[cfg(feature = "jit")]
    pub(crate) fn jit_can_push_packed(&self) -> bool {
        Self::jit_packed_push_key(&self.body.borrow()).is_some()
    }

    #[cfg(feature = "jit")]
    pub(crate) fn jit_push_packed(&self, value: Zval) -> bool {
        let mut body = self.body.borrow_mut();
        let Some(key) = Self::jit_packed_push_key(&body) else {
            return false;
        };
        body.lookup_or_insert(Key::Int(key), value).1
    }

    #[cfg(feature = "jit")]
    pub(crate) fn jit_packed_sample_scalar(&self) -> Option<crate::jit::ScalarTy> {
        let body = self.body.borrow();
        let ArrayData::Packed(slots) = &body.data else {
            return None;
        };
        if body.n_live == 0 {
            return None;
        }
        let slot = slots.iter().find(|s| !s.is_undef())?;
        crate::jit::ScalarTy::from_zval(slot)
    }

    pub fn query_str<R>(&self, key: &[u8], query: impl FnOnce(&Zval) -> R) -> Option<R> {
        let mut query = Some(query);
        let result = self
            .body
            .borrow()
            .query_str(key, |value| query.take().unwrap()(value));
        drop(query);
        result
    }

    #[inline]
    pub(crate) fn query_zstr<R>(&self, key: &ZStr, query: impl FnOnce(&Zval) -> R) -> Option<R> {
        let body = self.body.borrow();
        let position = body.find_zstr_pos(key)?;
        Some(query(body.val_slot(position)))
    }

    /// Collect explicit PHP copies/scalar projections without exporting
    /// references or promoting entries. The projection must not invoke PHP.
    ///
    /// ```compile_fail
    /// use php_engine::array::ZArray;
    /// let array = ZArray::new();
    /// let escaped = array.map_entries(|key, value| (key, value));
    /// ```
    pub fn map_entries<R>(&self, mut project: impl FnMut(&Key, &Zval) -> R) -> Vec<R> {
        let mut out = Vec::new();
        {
            let body = self.body.borrow();
            out.reserve(body.len());
            body.for_each_entry(|key, value| out.push(project(key, value)));
        }
        out
    }

    /// An owned projection with the same short, callback-free contract. Its
    /// buffer owns allocation provenance through mutation and consuming iteration.
    ///
    /// ```compile_fail
    /// use php_engine::array::ZArray;
    /// let array = ZArray::new();
    /// let escaped = array.map_entries_owned(|key, value| (key, value));
    /// ```
    pub fn map_entries_owned<R>(
        &self,
        mut project: impl FnMut(&Key, &Zval) -> R,
    ) -> ArraySnapshot<R> {
        let mut out = ArraySnapshot::default();
        let body = self.body.borrow();
        out.reserve(body.len());
        body.for_each_entry(|key, value| out.push(project(key, value)));
        out
    }

    /// A bounded owned projection with the same short, callback-free contract.
    /// Limit zero neither invokes the projection nor allocates a buffer.
    ///
    /// ```compile_fail
    /// use php_engine::array::ZArray;
    /// let array = ZArray::new();
    /// let escaped = array.map_entry_prefix_owned(1, |key, value| (key, value));
    /// ```
    pub fn map_entry_prefix_owned<R>(
        &self,
        limit: usize,
        mut project: impl FnMut(&Key, &Zval) -> R,
    ) -> ArraySnapshot<R> {
        let mut out = ArraySnapshot::default();
        if limit == 0 {
            return out;
        }
        let mut count = 0usize;
        let _ = self.body.borrow().try_for_each_entry(|key, value| {
            out.push(project(key, value));
            count += 1;
            if count >= limit { Err(()) } else { Ok(()) }
        });
        out
    }

    /// Visit entries without allocating read metadata. The visitor must not
    /// invoke PHP or release displaced PHP values; use versioned iteration
    /// when a callback can reenter the engine.
    ///
    /// ```compile_fail
    /// use php_engine::array::ZArray;
    /// let array = ZArray::new();
    /// let mut escaped = Vec::new();
    /// array.for_each_entry(|key, value| escaped.push((key, value)));
    /// ```
    #[inline]
    pub fn for_each_entry(&self, mut visit: impl FnMut(&Key, &Zval)) {
        self.body
            .borrow()
            .for_each_entry(|key, value| visit(key, value));
        drop(visit);
    }

    pub fn query_entry_at<R>(
        &self,
        position: usize,
        query: impl FnOnce(&Key, &Zval) -> R,
    ) -> Option<R> {
        let mut query = Some(query);
        let result = self
            .body
            .borrow()
            .query_entry_at(position, |key, value| query.take().unwrap()(key, value));
        drop(query);
        result
    }

    /// Query the nth live value, rather than a physical bucket offset.
    pub fn query_nth_value<R>(&self, position: usize, query: impl FnOnce(&Zval) -> R) -> Option<R> {
        let mut query = Some(query);
        let result = self
            .body
            .borrow()
            .nth_value(position)
            .map(|value| query.take().unwrap()(value));
        drop(query);
        result
    }

    /// Stable key/value versions bound to the existing array owner.
    ///
    /// ```compile_fail
    /// use php_engine::{array::ZArray, zval::Zval};
    /// let array = ZArray::from_list(vec![Zval::Long(1)]);
    /// let entry = array.read_entry_at(0).unwrap();
    /// drop(array);
    /// assert!(matches!(entry.value(), Zval::Long(1)));
    /// ```
    ///
    /// ```compile_fail
    /// use php_engine::{array::ZArray, zval::Zval};
    /// let mut array = ZArray::from_list(vec![Zval::Long(1)]);
    /// let entry = array.read_entry_at(0).unwrap();
    /// array.take_entries();
    /// assert!(matches!(entry.value(), Zval::Long(1)));
    /// ```
    ///
    /// ```compile_fail
    /// use php_engine::{array::ZArray, zval::Zval};
    /// let array = ZArray::from_list(vec![Zval::Long(1)]);
    /// let entry = array.read_entry_at(0).unwrap();
    /// drop(array);
    /// drop(entry); // dropping a read can release its PHP payload
    /// ```
    pub fn read_entry_at(&self, position: usize) -> Option<EntryRead<'_>> {
        let mut body = self.body.borrow_mut();
        match &mut body.data {
            ArrayData::Packed(slots) => {
                let slot = slots.get_mut(position).filter(|s| !s.is_undef())?;
                Some(EntryRead {
                    key: ArrayRead {
                        value: SlotRead::inline(Key::Int(position as i64)),
                        owner: PhantomData,
                    },
                    value: ArrayRead {
                        value: slot.read(),
                        owner: PhantomData,
                    },
                })
            }
            ArrayData::Hash(buckets, _) => {
                let bucket = buckets.get_mut(position).filter(|b| !b.val.is_undef())?;
                Some(EntryRead {
                    key: ArrayRead {
                        value: bucket.key.read(),
                        owner: PhantomData,
                    },
                    value: ArrayRead {
                        value: bucket.val.read(),
                        owner: PhantomData,
                    },
                })
            }
        }
    }

    pub fn entry_at(&self, position: usize) -> Option<(ArrayRead<'_, Key>, ArrayRead<'_>)> {
        self.read_entry_at(position)
            .map(|entry| (entry.key, entry.value))
    }

    /// Preserve a map key across the callback without adding a PHP string
    /// owner. Only the argument value is copied, and no bucket is needed
    /// after the callback returns.
    #[inline]
    pub(crate) fn map_input_at(&self, position: usize) -> Option<(ArrayRead<'_, Key>, Zval)> {
        self.callback_input(&mut self.body.borrow_mut(), position, true)
    }

    /// Capture the arguments and the bucket token under one borrow. Only
    /// the key and the callback argument are snapshots. The accepted value
    /// must be read through the cursor after the callback has returned.
    pub(crate) fn filter_inputs(
        &self,
        with_value: bool,
    ) -> impl Iterator<Item = (EntryCursor<'_>, ArrayRead<'_, Key>, Zval)> {
        (0..self.used()).filter_map(move |position| {
            let mut body = self.body.borrow_mut();
            let (key, value) = self.callback_input(&mut body, position, with_value)?;
            let entry = EntryCursor {
                owner: self,
                bucket: body.bucket_token(position),
            };
            Some((entry, key, value))
        })
    }

    #[inline]
    fn callback_input(
        &self,
        body: &mut ArrayBody,
        position: usize,
        with_value: bool,
    ) -> Option<(ArrayRead<'_, Key>, Zval)> {
        let (key, value) = match &mut body.data {
            ArrayData::Packed(slots) => {
                let slot = slots.get(position).filter(|s| !s.is_undef())?;
                (SlotRead::inline(Key::Int(position as i64)), slot)
            }
            ArrayData::Hash(buckets, _) => {
                let bucket = buckets.get_mut(position).filter(|b| !b.val.is_undef())?;
                (bucket.key.read(), &bucket.val)
            }
        };
        Some((
            ArrayRead {
                value: key,
                owner: PhantomData,
            },
            if with_value {
                Zval::deref(value)
            } else {
                Zval::Undef
            },
        ))
    }

    /// Single-borrow iteration step for by-value `foreach` (`FeFetchR`).
    #[inline(always)]
    pub(crate) fn next_valid_entry(
        &self,
        mut position: usize,
        need_key: bool,
    ) -> Option<(usize, Zval, Zval)> {
        // Inspect the payload once while skipping holes. The snapshot can
        // contain promoted slots as well as inline values.
        let body = self.body.borrow();
        match &body.data {
            ArrayData::Packed(slots) => loop {
                let value: &Zval = slots.get(position)?;
                if !value.is_undef() {
                    let key = if need_key {
                        Zval::Long(position as i64)
                    } else {
                        Zval::Undef
                    };
                    return Some((position + 1, key, value.deref()));
                }
                position += 1;
            },
            ArrayData::Hash(buckets, _) => loop {
                let bucket = buckets.get(position)?;
                let value: &Zval = &bucket.val;
                if !value.is_undef() {
                    let key = if need_key {
                        bucket.key.to_zval()
                    } else {
                        Zval::Undef
                    };
                    return Some((position + 1, key, value.deref()));
                }
                position += 1;
            },
        }
    }

    pub fn iter(&self) -> impl DoubleEndedIterator<Item = (ArrayRead<'_, Key>, ArrayRead<'_>)> {
        (0..self.used()).filter_map(|position| self.entry_at(position))
    }

    /// Fallible variant of `for_each_entry` that short-circuits on `Err`.
    #[inline]
    pub fn try_for_each_entry<E>(
        &self,
        mut visit: impl FnMut(&Key, &Zval) -> Result<(), E>,
    ) -> Result<(), E> {
        let result = self
            .body
            .borrow()
            .try_for_each_entry(|key, value| visit(key, value));
        drop(visit);
        result
    }

    /// Iterate positions without freezing payloads across callbacks. Perform
    /// pure queries before and after reentry at the native observation points.
    pub fn entry_cursors(&self) -> impl DoubleEndedIterator<Item = EntryCursor<'_>> {
        (0..self.used()).filter_map(|position| {
            let mut body = self.body.borrow_mut();
            if body.data.val_at(position)?.is_undef() {
                return None;
            }
            Some(EntryCursor {
                owner: self,
                bucket: body.bucket_token(position),
            })
        })
    }

    pub fn keys(&self) -> impl Iterator<Item = ArrayRead<'_, Key>> {
        (0..self.used()).filter_map(|position| {
            let mut body = self.body.borrow_mut();
            match &mut body.data {
                ArrayData::Packed(slots) => {
                    slots.get(position).filter(|s| !s.is_undef())?;
                    Some(ArrayRead {
                        value: SlotRead::inline(Key::Int(position as i64)),
                        owner: PhantomData,
                    })
                }
                ArrayData::Hash(buckets, _) => {
                    let bucket = buckets.get_mut(position).filter(|b| !b.val.is_undef())?;
                    Some(ArrayRead {
                        value: bucket.key.read(),
                        owner: PhantomData,
                    })
                }
            }
        })
    }

    pub fn values(&self) -> impl DoubleEndedIterator<Item = ArrayRead<'_>> {
        (0..self.used()).filter_map(|position| self.value_at(position))
    }

    pub fn value_at(&self, position: usize) -> Option<ArrayRead<'_>> {
        let mut body = self.body.borrow_mut();
        let slot = body.data.val_at_mut(position).filter(|s| !s.is_undef())?;
        Some(ArrayRead {
            value: slot.read(),
            owner: PhantomData,
        })
    }

    pub fn first(&self) -> Option<(ArrayRead<'_, Key>, ArrayRead<'_>)> {
        self.iter().next()
    }
    pub fn last(&self) -> Option<(ArrayRead<'_, Key>, ArrayRead<'_>)> {
        self.iter().next_back()
    }

    pub(crate) fn bucket_token(&mut self, position: usize) -> BucketToken {
        self.body.borrow_mut().bucket_token(position)
    }

    /// Address an original buffer without adding a PHP array owner. Only
    /// locations that outlive the short mutation need a shared Rust body.
    pub(crate) fn escaping_bucket_token(&self, position: usize) -> BucketToken {
        let source = self.body.share();
        let token = source.borrow_mut().bucket_token(position);
        let storage = token.storage.upgrade().expect("live array buffer");
        *storage.source.borrow_mut() = Some(Rc::downgrade(&source));
        token
    }

    fn rebind_storage(&mut self) {
        let has_source = self
            .body
            .borrow()
            .bucket_storage
            .as_ref()
            .is_some_and(|storage| storage.source.borrow().is_some());
        if has_source {
            let source = self.body.share();
            let body = source.borrow();
            let storage = body.bucket_storage.as_ref().unwrap();
            *storage.source.borrow_mut() = Some(Rc::downgrade(&source));
        }
    }

    pub(crate) fn query_bucket<R>(
        &self,
        token: &BucketToken,
        query: impl FnOnce(&Zval) -> R,
    ) -> Option<R> {
        let mut query = Some(query);
        let result = self
            .body
            .borrow()
            .bucket_value(token)
            .map(|value| query.take().unwrap()(value));
        drop(query);
        result
    }

    pub(crate) fn query_bucket_or<R>(
        &self,
        token: &BucketToken,
        fallback: &Zval,
        query: impl FnOnce(&Zval) -> R,
    ) -> R {
        let body = self.body.borrow();
        query(body.bucket_value(token).unwrap_or(fallback))
    }

    pub(crate) fn update_bucket<R>(
        &mut self,
        token: &BucketToken,
        update: impl FnOnce(&mut Zval) -> R,
    ) -> Option<R> {
        let mut update = Some(update);
        let result = self
            .body
            .borrow_mut()
            .bucket_value_mut(token)
            .map(|value| update.take().unwrap()(value));
        drop(update);
        result
    }

    /// Only the collector calls this after deciding this array is garbage.
    /// Return detached ownership so release/callbacks happen after the short
    /// mutable borrow. Existing read versions never dangle.
    pub(crate) fn detach_for_gc(&self) -> Self {
        let body = std::mem::replace(&mut *self.body.borrow_mut(), ArrayBody::new());
        Self::from_body(body)
    }

    pub fn splice_position(&self, position: usize) -> Option<u32> {
        self.body.borrow().splice_map().get(position).copied()
    }

    pub fn inherit_identity(&mut self, old: &ZArray) {
        self.inherit_rebuilt_identity(old, true);
    }

    /// Foreach identity and buffer identity are independent: a renumbering
    /// or user sort can retain cursor bookkeeping while allocating new data.
    pub(crate) fn inherit_rebuilt_identity(&mut self, old: &ZArray, reuse_buffer: bool) {
        self.body
            .borrow_mut()
            .inherit_identity(&old.body.borrow(), reuse_buffer);
        if reuse_buffer {
            self.rebind_storage();
        }
    }

    pub(crate) fn has_bucket_allocation(&self) -> bool {
        self.body.borrow().has_bucket_allocation()
    }

    pub fn rebuilt_with_foreach_offset(&self, out: ZArray, offset: i64) -> ZArray {
        let out = match out.body.into_body() {
            Ok(body) => body,
            Err(_) => panic!("array rebuild still has an active body operation"),
        };
        let body = self.body.borrow().rebuilt_with_foreach_offset(out, offset);
        Self::from_body(body)
    }

    pub fn note_splice(&mut self, old: &ZArray, map: CursorPositions) {
        self.body.borrow_mut().note_splice(&old.body.borrow(), map);
    }

    pub fn splice_cursor_map(
        &self,
        offset: i64,
        length: i64,
        repl: usize,
        ret_used: bool,
    ) -> CursorPositions {
        self.body
            .borrow()
            .splice_cursor_map(offset, length, repl, ret_used)
    }

    pub fn split_at_bucket(&self, position: usize) -> crate::array::BucketSplit {
        self.body.borrow().split_at_bucket(position)
    }

    /// The closure is a short operation: it must not call PHP or destroy
    /// displaced PHP values. Return displaced ownership for cleanup afterwards.
    pub fn update<R>(&mut self, key: &Key, update: impl FnOnce(&mut Zval) -> R) -> Option<R> {
        let mut update = Some(update);
        let result = self
            .body
            .borrow_mut()
            .get_mut(key)
            .map(|value| update.take().unwrap()(value));
        drop(update);
        result
    }

    pub fn update_str<R>(&mut self, key: &[u8], update: impl FnOnce(&mut Zval) -> R) -> Option<R> {
        let mut update = Some(update);
        let result = self
            .body
            .borrow_mut()
            .get_str_mut(key)
            .map(|value| update.take().unwrap()(value));
        drop(update);
        result
    }

    pub fn update_at<R>(&mut self, position: usize, update: impl FnOnce(&mut Zval) -> R) -> R {
        self.native_update_at(position, update)
    }

    pub(crate) fn native_update_at<R>(
        &self,
        position: usize,
        update: impl FnOnce(&mut Zval) -> R,
    ) -> R {
        let mut update = Some(update);
        let result = {
            let mut body = self.body.borrow_mut();
            let value = body.entry_at_pos_mut(position);
            update.take().unwrap()(value)
        };
        drop(update);
        result
    }

    pub fn update_entry_at<R>(
        &mut self,
        position: usize,
        update: impl FnOnce(&Key, &mut Zval) -> R,
    ) -> Option<R> {
        let mut update = Some(update);
        let result = self
            .body
            .borrow_mut()
            .update_entry_at(position, |key, value| update.take().unwrap()(key, value));
        drop(update);
        result
    }

    pub fn replace_at(&mut self, position: usize, value: Zval) -> crate::slot::DisplacedValue {
        self.native_replace_at(position, value)
    }

    pub(crate) fn native_replace_at(
        &self,
        position: usize,
        value: Zval,
    ) -> crate::slot::DisplacedValue {
        self.body
            .borrow_mut()
            .val_slot_mut(position)
            .displace(value)
    }

    pub(crate) fn replace_bucket(
        &self,
        token: &BucketToken,
        value: Zval,
    ) -> Result<crate::slot::DisplacedValue, Zval> {
        let mut pending = Some(value);
        let displaced = {
            let mut body = self.body.borrow_mut();
            body.token_position(token).map(|position| {
                body.val_slot_mut(position)
                    .displace(pending.take().unwrap())
            })
        };
        displaced.ok_or_else(|| pending.take().unwrap())
    }

    /// Native ArrayObject writes address the actual backing table, even if a
    /// PHP snapshot still shares its header. They must not introduce COW from
    /// a temporary Rust Rc. Displaced ownership leaves the borrow first.
    pub(crate) fn native_replace(&self, key: Key, value: Zval) -> crate::slot::DisplacedValue {
        let mut body = self.body.borrow_mut();
        if let Some(position) = body.find_pos(&key) {
            return body.val_slot_mut(position).displace(value);
        }
        body.insert_missing(key, value);
        crate::slot::DisplacedValue::from_value(Zval::Null)
    }

    /// The producer may only copy or move an operand. It runs after the
    /// capacity check and cannot reenter PHP or release a displaced owner.
    #[inline]
    pub(crate) fn push_reserved(&mut self, value: impl FnOnce() -> Zval) -> bool {
        self.body.borrow_mut().push_reserved(value).is_some()
    }

    pub(crate) fn native_push(&self, mut value: Zval) -> Result<usize, Zval> {
        let mut body = self.body.borrow_mut();
        if let Some(pos) = body.push_reserved(|| std::mem::take(&mut value)) {
            return Ok(pos);
        }
        let key = Key::Int(body.next_index());
        if body.find_pos(&key).is_some() {
            return Err(value);
        }
        Ok(body.insert_missing(key, value))
    }

    /// Unpack into a private literal. No bucket is displaced and no PHP
    /// callback runs while both arrays are borrowed. Holes do not contribute
    /// a value or consume a numeric key in the result.
    pub(crate) fn unpack_packed(&mut self, source: &ZArray) -> bool {
        let source = source.body.borrow();
        let ArrayData::Packed(input) = &source.data else {
            return false;
        };
        if source.is_empty() {
            return true;
        }
        let mut dest = self.body.borrow_mut();
        if !dest.is_packed() || dest.next_index() != dest.data.len() as i64 {
            return false;
        }
        let Some(end) = dest.data.len().checked_add(source.len()) else {
            return false;
        };
        if end > u32::MAX as usize {
            return false;
        }
        dest.grow_bucket_capacity(end);
        let ArrayData::Packed(output) = &mut dest.data else {
            unreachable!();
        };
        for slot in input.iter() {
            if !slot.is_hole() {
                output.push(crate::array_storage::ArraySlot::new(super::unref_copy(
                    slot,
                )));
            }
        }
        debug_assert_eq!(output.len(), end);
        dest.storage_flags.set(dest.storage_flags.get() | 0x80);
        dest.n_live += source.n_live;
        dest.set_next_free(end as i64);
        true
    }

    pub(crate) fn native_remove(&self, key: &Key) -> Option<crate::slot::DisplacedValue> {
        self.body.borrow_mut().remove_displaced(key)
    }

    /// Edit an unpublished result value without holding a body borrow across
    /// recursion or PHP callbacks. The live slot temporarily contains UNDEF;
    /// callers must own a private result, not a PHP-observable native table.
    /// Restore ownership even if the editor unwinds.
    pub(crate) fn edit_private_values(&mut self, mut edit: impl FnMut(&mut Zval) -> bool) -> bool {
        struct Restore<'a> {
            array: &'a mut ZArray,
            position: usize,
            value: Zval,
        }
        impl Drop for Restore<'_> {
            fn drop(&mut self) {
                let value = std::mem::take(&mut self.value);
                drop(self.array.replace_at(self.position, value));
            }
        }
        for position in 0..self.used() {
            if self.query_entry_at(position, |_, _| ()).is_none() {
                continue;
            }
            let value = self.replace_at(position, Zval::Undef).into_value();
            let mut restore = Restore {
                array: self,
                position,
                value,
            };
            let stop = edit(&mut restore.value);
            drop(restore);
            if stop {
                return true;
            }
        }
        false
    }

    pub fn set(&mut self, key: Key, value: Zval) {
        drop(self.native_replace(key, value));
    }

    pub fn push(&mut self, value: Zval) -> Option<usize> {
        self.native_push(value).ok()
    }
    pub fn lookup_or_insert(&mut self, key: Key, default: Zval) -> (usize, bool) {
        self.native_lookup_or_insert(key, default)
    }

    pub(crate) fn native_lookup_or_insert(&self, key: Key, default: Zval) -> (usize, bool) {
        // Keep an unused default outside the storage operation: its destructor
        // may reenter the engine even when no insertion was needed.
        let mut body = self.body.borrow_mut();
        if let Some(position) = body.find_pos(&key) {
            drop(body);
            return (position, false);
        }
        (body.insert_missing(key, default), true)
    }
    pub(crate) fn shift(&mut self) -> Zval {
        self.body.borrow_mut().shift()
    }
    pub fn remove(&mut self, key: &Key) -> Option<Zval> {
        self.body.borrow_mut().remove(key)
    }
    pub fn remove_at(&mut self, position: usize) -> Zval {
        self.body.borrow_mut().remove_at(position)
    }
    pub fn take_entries(&mut self) -> ArrayEntries {
        self.body.borrow_mut().take_entries()
    }
    #[inline]
    pub fn nth_entry(&self, position: usize) -> Option<(Key, Zval)> {
        self.body.borrow().nth_entry(position)
    }

    pub fn clear(&mut self) {
        let old = std::mem::replace(&mut *self.body.borrow_mut(), ArrayBody::new());
        drop(old);
    }
    #[cfg(all(target_arch = "aarch64", target_os = "macos"))]
    pub(crate) fn probe_packed_info(&self) -> Option<PackedArrayProbeInfo> {
        let base = std::ptr::from_ref(self) as usize;
        let shared_off = std::ptr::from_ref(&self.body.shared) as usize - base;
        let inline_base = std::ptr::from_ref(&self.body.inline) as usize - base;
        let inline_size = size_of_val(&self.body.inline);
        let body = self.body.inline.borrow();
        let super::ArrayData::Packed(slots) = &body.data else {
            return None;
        };
        let flags_off = std::ptr::from_ref(&body.storage_flags) as usize - base;
        let n_live_off = std::ptr::from_ref(&body.n_live) as usize - base;
        let data_off = std::ptr::from_ref(&body.data) as usize - base;
        let data_size = size_of_val(&body.data);
        Some(PackedArrayProbeInfo {
            shared_off,
            inline_base,
            inline_size,
            flags_off,
            n_live_off,
            data_off,
            data_size,
            slots_ptr: slots.as_ptr() as usize,
            slots_len: slots.len(),
        })
    }

    #[cfg(all(target_arch = "aarch64", target_os = "macos"))]
    pub(crate) fn probe_hash_info(&self) -> Option<HashArrayProbeInfo> {
        let base = std::ptr::from_ref(self) as usize;
        let body = self.body.inline.borrow();
        let super::ArrayData::Hash(buckets, ix) = &body.data else {
            return None;
        };
        let b0 = buckets.first()?;
        let b_base = std::ptr::from_ref(b0) as usize;
        let (slots_ptr, slots_len) = ix.slots_ptr_and_len();
        Some(HashArrayProbeInfo {
            has_dup_off: std::ptr::from_ref(&body.has_duplicate_keys) as usize - base,
            buckets_ptr: buckets.as_ptr() as usize,
            slots_ptr,
            slots_len,
            bucket_size: size_of::<super::Bucket>(),
            bucket_key_off: std::ptr::from_ref(&b0.key) as usize - b_base,
            bucket_val_off: std::ptr::from_ref(&b0.val) as usize - b_base,
        })
    }

    #[cfg(all(target_arch = "aarch64", target_os = "macos"))]
    pub(crate) fn with_inline_borrow<R>(&self, f: impl FnOnce() -> R) -> R {
        let _g = self.body.inline.borrow();
        f()
    }

    pub fn set_hash_reset(&self, on: bool) {
        self.body.borrow().set_hash_reset(on);
    }
}

#[cfg(test)]
mod scalar_tests {
    use super::*;
    use crate::zval::ZRef;

    #[test]
    fn property_replacement_consumes_the_source_only_on_a_live_hit() {
        let _request = crate::RequestGuard::begin();
        let name = ZStr::from("1");
        let mut table = ZArray::from_entries(vec![
            (Key::Int(1), Zval::Long(1)),
            (Key::Str(name.clone()), Zval::Long(2)),
        ]);
        let mut source = Some(Zval::str("new"));
        assert!(
            table
                .replace_existing_zstr(&"absent".into(), |_| source.take())
                .is_none()
        );
        assert!(table.replace_existing_zstr(&name, |_| None).is_none());
        let old = table.replace_existing_zstr(&name, |value| {
            assert!(matches!(value, Zval::Long(2)));
            source.take()
        });
        assert!(old.is_some());
        assert!(source.is_none());
        assert!(matches!(&*table.get_int(1).unwrap(), Zval::Long(1)));
        assert!(matches!(&*table.get_str(b"1").unwrap(), Zval::Str(s) if s.as_bytes() == b"new"));
        table.remove(&Key::Str(name.clone()));
        assert!(
            table
                .replace_existing_zstr(&name, |_| panic!("deleted bucket"))
                .is_none()
        );
    }

    #[test]
    fn string_overwrites_require_live_plain_buckets_and_keep_numeric_names() {
        let _request = crate::RequestGuard::begin();
        let name = ZStr::from("1");
        let reference = ZRef::new(Zval::Long(4));
        let mut table = ZArray::from_entries(vec![
            (Key::Int(1), Zval::Long(10)),
            (Key::Str(name.clone()), Zval::Long(20)),
            (Key::Str("ref".into()), Zval::Ref(reference.clone())),
            (Key::Str("text".into()), Zval::Str("abc".into())),
        ]);
        assert!(table.overwrite_string_scalar(&name, Zval::Bool(true)));
        assert!(matches!(&*table.get_int(1).unwrap(), Zval::Long(10)));
        assert!(matches!(&*table.get_str(b"1").unwrap(), Zval::Bool(true)));
        assert!(!table.overwrite_string_scalar(&"ref".into(), Zval::Null));
        assert!(!table.overwrite_string_scalar(&"text".into(), Zval::Long(1)));
        assert!(!table.overwrite_string_scalar(&name, Zval::Ref(reference.clone())));
        assert_eq!(reference.refcount(), 2);
        table.set_hash_reset(true);
        assert!(!table.overwrite_string_scalar(&name, Zval::Long(1)));
        table.set_hash_reset(false);
        table.remove(&Key::Str(name.clone()));
        assert!(!table.overwrite_string_scalar(&name, Zval::Long(2)));
    }
}

#[cfg(all(test, feature = "jit"))]
mod jit_tests {
    use super::*;
    use crate::jit::ScalarTy;
    use crate::zval::ZRef;

    #[test]
    fn associative_scalar_updates_preserve_read_versions_and_owned_strings() {
        let _request = crate::RequestGuard::begin();
        let text = crate::zval::ZStr::from("retained payload");
        let reference = ZRef::new(Zval::Long(7));
        let array = ZArray::from_entries(vec![
            (Key::Str("number".into()), Zval::Long(1)),
            (Key::Str("text".into()), Zval::Str(text.clone())),
            (Key::Str("reference".into()), Zval::Ref(reference.clone())),
        ]);
        let hash = ZArray::jit_hash_bytes;
        let old = array.get_str(b"number").unwrap();
        assert!(array.jit_assoc_set_scalar(b"number", hash(b"number"), Zval::Long(2)));
        assert!(matches!(&*old, Zval::Long(1)));
        assert!(matches!(
            array.jit_get_str_hashed(b"number", hash(b"number")),
            Some(Zval::Long(2))
        ));
        let owned = array.jit_get_str_hashed(b"text", hash(b"text")).unwrap();
        let Zval::Str(owned) = owned else {
            panic!("string owner expected")
        };
        assert!(crate::zval::ZStr::ptr_eq(&owned, &text));
        assert!(!array.jit_assoc_set_scalar(b"text", hash(b"text"), Zval::Long(3)));
        assert!(!array.jit_assoc_set_scalar(b"reference", hash(b"reference"), Zval::Long(3)));
        assert!(!array.jit_assoc_set_scalar(b"missing", hash(b"missing"), Zval::Long(3)));
        assert!(!array.jit_assoc_set_scalar(b"number", hash(b"number"), Zval::Str(text.clone())));
        array.set_hash_reset(true);
        assert!(array.jit_get_str_hashed(b"text", hash(b"text")).is_none());
        assert!(!array.jit_assoc_set_scalar(b"number", hash(b"number"), Zval::Long(3)));
        assert_eq!(owned.as_bytes(), text.as_bytes());
        array.set_hash_reset(false);
        assert!(array.jit_assoc_isset(b"reference", hash(b"reference")));
        assert!(
            array
                .jit_get_str_hashed(b"reference", hash(b"reference"))
                .is_none()
        );
        drop(reference.set(Zval::Null));
        assert!(!array.jit_assoc_isset(b"reference", hash(b"reference")));
        assert_eq!(reference.refcount(), 2);
    }

    #[test]
    fn packed_scalar_updates_preserve_reads_and_reject_non_plain_slots() {
        let _request = crate::RequestGuard::begin();
        let reference = ZRef::new(Zval::Long(7));
        let mut array = ZArray::from_list(vec![
            Zval::Long(1),
            Zval::Null,
            Zval::Ref(reference.clone()),
            Zval::Str(crate::zval::ZStr::from("held")),
            Zval::Bool(true),
        ]);
        assert_eq!(array.jit_packed_sample_scalar(), Some(ScalarTy::Int));
        assert!(array.is_dense_packed());
        let old = array.get_int(0).unwrap();
        assert!(array.overwrite_packed_scalar(0, Zval::Long(2)));
        assert!(matches!(&*old, Zval::Long(1)));
        assert!(matches!(array.jit_packed_get(0), Some(Zval::Long(2))));
        assert!(array.overwrite_packed_scalar(1, Zval::Double(1.5)));
        assert!(!array.overwrite_packed_scalar(2, Zval::Long(8)));
        assert!(!array.overwrite_packed_scalar(3, Zval::Bool(false)));
        assert!(!array.overwrite_packed_scalar(5, Zval::Long(8)));
        assert!(array.jit_packed_get(2).is_none());
        assert_eq!(reference.refcount(), 2);
        drop(old);
        array.remove(&Key::Int(1));
        assert!(!array.is_dense_packed());
        assert!(!array.overwrite_packed_scalar(1, Zval::Long(9)));
        array.remove(&Key::Int(4));
        assert!(!array.overwrite_packed_scalar(4, Zval::Bool(false)));
        assert!(array.jit_packed_get(4).is_none());
        array.set(Key::Str(crate::zval::ZStr::from("mixed")), Zval::Long(1));
        assert!(array.jit_packed_get(0).is_none());
        assert!(!array.overwrite_packed_scalar(0, Zval::Long(3)));
        assert!(array.jit_packed_sample_scalar().is_none());
        #[cfg(feature = "heap-accounting-shadow")]
        {
            let (owned, observed) = crate::mem::accounting_comparison();
            assert_eq!(owned, observed);
        }
    }
}
