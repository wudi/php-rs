//! Owner-bound array reads and the short interior-storage boundary.

#![forbid(unsafe_code)]

use std::cell::{OnceCell, Ref, RefCell, RefMut};
use std::marker::PhantomData;
use std::ops::Deref;
use std::rc::Rc;

use super::{
    ArrayBody, ArrayData, ArrayEntries, ArraySnapshot, BucketToken, CopyPurpose, CursorPositions,
    Key,
};
use crate::array_storage::{ArraySlot, SlotRead};
use crate::zval::{ZStr, Zval};

impl ArrayBody {
    #[inline(always)]
    fn get_string_offset(&self, key: &ZStr) -> Option<&Zval> {
        if self.n_live == 0 {
            return None;
        }
        match super::numeric_offset(key) {
            Some(index) => self.get_int(index),
            None => self.find_zstr_value(key),
        }
    }

    /// Resolve an iterator step against one concrete bucket slice. A
    /// deletion may have left the cursor on a hole. In that case advancing
    /// skips the first live entry as well as any intervening holes.
    #[inline(always)]
    fn cursor_value<'a, T>(
        &self,
        entries: &'a [T],
        mut position: usize,
        advance: bool,
        value: impl Fn(&T) -> &ArraySlot<Zval>,
    ) -> Option<(usize, &'a T, &'a Zval)> {
        if advance {
            if self.len() != entries.len() {
                while value(entries.get(position)?).is_undef() {
                    position += 1;
                }
            }
            position = position.checked_add(1)?;
        }
        loop {
            let entry = entries.get(position)?;
            if let Some(live) = value(entry).live_value() {
                return Some((position, entry, live));
            }
            position += 1;
        }
    }

    /// Select the storage once for both cursor movement and the read.
    /// Only the returned bucket needs a key owner.
    #[inline(always)]
    fn entry_from(
        &self,
        position: usize,
        advance: bool,
        need_key: bool,
    ) -> Option<(usize, Zval, &Zval)> {
        match &self.data {
            ArrayData::Packed(slots) => {
                let (at, _, value) = self.cursor_value(slots, position, advance, |slot| slot)?;
                let key = if need_key {
                    Zval::Long(at as i64)
                } else {
                    Zval::Undef
                };
                Some((at, key, value))
            }
            ArrayData::Hash(buckets, _) => {
                let (at, bucket, value) =
                    self.cursor_value(buckets, position, advance, |bucket| &bucket.val)?;
                let key = if need_key {
                    bucket.key.to_zval()
                } else {
                    Zval::Undef
                };
                Some((at, key, value))
            }
        }
    }

    #[inline(never)]
    fn scan_cursor_entry(
        &self,
        position: usize,
        advance: bool,
        need_key: bool,
    ) -> (usize, Option<(Zval, Zval)>) {
        match self.entry_from(position, advance, need_key) {
            Some((at, key, value)) => (at, Some((key, crate::kernel::vec::clone_slot(value)))),
            None if !advance && position > self.used() => (self.valid_pos(position), None),
            None => (self.used(), None),
        }
    }

    #[inline(always)]
    fn note_read<T>(&self, read: &SlotRead<T>) {
        if read.is_shared() {
            self.set_flag(Self::MAY_HAVE_OWNED_VAL | Self::HAS_PROMOTED_SLOT);
        }
    }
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

    /// A shared body leaves an empty inline placeholder. Never borrow
    /// externally writable storage just to find the allocator.
    #[inline(always)]
    pub(super) fn index_heap(&mut self) -> Option<crate::kernel::vec::IndexHeap> {
        match &self.inline.get_mut().data {
            ArrayData::Hash(_, index) => index.slab_heap(),
            ArrayData::Packed(slots) => crate::kernel::vec::IndexHeap::from_packed(slots),
        }
    }

    pub(super) fn borrow(&self) -> Ref<'_, ArrayBody> {
        match self.shared.get() {
            Some(body) => body.borrow(),
            None => self.inline.borrow(),
        }
    }

    /// Moving the body out of line is permanent, even after the last
    /// writable location expires. Only the table may still own the cell.
    #[inline]
    fn local_cell(&self) -> Option<&RefCell<ArrayBody>> {
        let Some(cell) = self.shared.get() else {
            return Some(&self.inline);
        };
        if Rc::strong_count(cell) != 1 {
            return None;
        }
        match Rc::weak_count(cell) {
            0 => Some(cell),
            1 => {
                // Bucket tokens hold weak links to the storage, which in
                // turn keeps one weak link to the body. Discount that link
                // only if the storage is private and no token survives.
                let body = cell.try_borrow().ok()?;
                let storage = body.bucket_storage.as_ref()?;
                if Rc::strong_count(storage) != 1 || Rc::weak_count(storage) != 0 {
                    return None;
                }
                let source = storage.source.try_borrow().ok()?;
                (source.as_ref()?.as_ptr() == Rc::as_ptr(cell)).then_some(cell)
            }
            _ => None,
        }
    }

    /// Destruction may run while another owner is editing this table.
    /// Treat a busy or externally writable body as potentially nested.
    #[inline]
    pub(super) fn is_leaf(&self) -> bool {
        self.local_without(ArrayBody::MAY_HAVE_NESTED_ARR)
    }

    #[inline]
    fn local_without(&self, flags: u8) -> bool {
        self.local_cell()
            .and_then(|cell| cell.try_borrow().ok())
            .is_some_and(|body| !body.has_flag(flags))
    }

    pub(super) fn borrow_mut(&self) -> RefMut<'_, ArrayBody> {
        match self.shared.get() {
            Some(body) => body.borrow_mut(),
            None => {
                let body = self.inline.borrow_mut();
                body.clear_flag(ArrayBody::NO_DIRECT_REFS);
                body
            }
        }
    }

    /// For writes that exclude references or record the incoming value
    /// with note_val. No mutable slot may escape this borrow.
    #[inline]
    fn borrow_for_known_write(&self) -> RefMut<'_, ArrayBody> {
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
                // Escaped bucket tokens can write without borrow_mut above.
                body.clear_flag(ArrayBody::NO_DIRECT_REFS);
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
const _: () = assert!(size_of::<ArrayStorage>() == 136);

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
            ArrayData::Hash(buckets, _) => {
                let k = buckets[position].key.snapshot();
                body.note_read(&k);
                k
            }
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

impl super::ArrayHandle {
    /// Export the backing table of a native container that bypasses COW.
    pub(crate) fn native_alias(&self) -> Self {
        self.body.borrow().set_flag(ArrayBody::NATIVE_ALIAS);
        self.clone()
    }

    /// Probe before consuming the RHS, then replace or insert while copying.
    /// The producer can only copy or move a plain operand.
    #[cfg(all(
        not(target_os = "wasi"),
        any(target_arch = "aarch64", target_arch = "x86_64")
    ))]
    #[inline]
    pub(crate) fn try_set_shared_releasable(
        &mut self,
        key: Key,
        produce: impl FnOnce() -> Zval,
        can_release: impl FnOnce(&Zval) -> bool,
    ) -> bool {
        let body = self.body.borrow();
        // A copy restores lookup during a sort, invalidating a miss.
        if body.storage_flags.get() & 1 != 0 {
            return false;
        }
        // An empty copy becomes packed even if the source still has an index.
        let probe = if body.n_live == 0 {
            Err(None)
        } else {
            body.probe_write(&key)
        };
        if let Ok(pos) = probe
            && !can_release(body.val_slot(pos))
        {
            return false;
        }
        let purpose = if probe.is_err() {
            CopyPurpose::Insert
        } else {
            CopyPurpose::PreserveKeys
        };
        let value = produce();
        let generation = body.generation;
        let assign = |table: &mut ArrayBody| {
            // A compact copy has new bucket offsets and probe chains.
            let probe = if table.generation == generation {
                probe
            } else {
                table.probe_write(&key)
            };
            match probe {
                Ok(pos) => {
                    table.note_val(&value);
                    Some(table.val_slot_mut_known(pos).replace_live(value))
                }
                Err(vacant) => {
                    table.insert_probed(key, value, vacant);
                    None
                }
            }
        };
        let displaced = if Self::strong_count(self) > 1 {
            // Keep the source borrowed until its buckets and index have been
            // duplicated. An unchanged layout can reuse the original probe.
            let mut old = None;
            let copy = self.copy_with(|| {
                let mut copy = body.copy(Self::as_ptr(self), purpose);
                old = assign(&mut copy);
                ZArray::from_body(copy)
            });
            drop(body);
            *self = copy;
            old
        } else {
            // Detaching weak handles moves the table without duplicating it.
            drop(body);
            assign(&mut Self::make_mut(self).body.borrow_mut())
        };
        if let Some(old) = displaced {
            old.release_replaced();
        }
        true
    }

    /// Validate before separating. No PHP code runs between
    /// this probe and the removal, including when detaching weak handles.
    #[cfg(all(
        not(target_os = "wasi"),
        any(target_arch = "aarch64", target_arch = "x86_64")
    ))]
    #[inline]
    pub(crate) fn try_remove_zstr_releasable(
        &mut self,
        key: &ZStr,
        can_release: impl FnOnce(&Zval) -> bool,
    ) -> bool {
        let body = self.body.borrow();
        let Some((pos, slot, bucket)) = body.find_zstr_entry(key) else {
            return true;
        };
        if !can_release(&bucket.val) {
            return false;
        }
        if Self::strong_count(self) > 1 {
            let copy = self
                .copy_with(|| ZArray::from_body(body.copy_removing(Self::as_ptr(self), pos, slot)));
            drop(body);
            *self = copy;
            return true;
        }
        drop(body);
        let displaced = Self::make_mut(self)
            .body
            .borrow_mut()
            .remove_at_indexed(pos, slot);
        drop(displaced);
        true
    }

    /// Separate a shared packed table for unset($a[0]) without acquiring
    /// and immediately releasing its sole scalar. The original still owns
    /// that value. Keep the normal header/bucket charges and cursor history.
    pub(crate) fn try_unset_shared_singleton(&mut self) -> bool {
        if Self::strong_count(self) == 1 {
            return false;
        }
        let body = self.body.borrow();
        let ArrayData::Packed(slots) = &body.data else {
            return false;
        };
        if slots.len() != 1
            || body.storage_flags.get() & 1 != 0
            || !matches!(
                &*slots[0],
                Zval::Null | Zval::Bool(_) | Zval::Long(_) | Zval::Double(_) | Zval::Str(_)
            )
        {
            return false;
        }
        if body.next_free == 1
            && body.next_free_present
            && body.ip == 0
            && !body.has_duplicate_keys()
        {
            drop(body);
            *self = Self::empty_next_free_1();
            return true;
        }
        let copy = self.copy_with(|| {
            let buckets = crate::owned_vec::OwnedVec::with_packed_capacity(body.bucket_capacity());
            let mut copy =
                body.copy_with_data::<false>(Self::as_ptr(self), ArrayData::Packed(buckets), 0);
            copy.n_live = 0;
            copy.record_shrink();
            ZArray::from_body(copy)
        });
        drop(body);
        *self = copy;
        true
    }

    #[inline]
    pub(crate) fn empty_next_free_1() -> Self {
        thread_local! {
            static EMPTY_NEXT1: std::cell::OnceCell<super::owner::ArrayHandle> =
                const { std::cell::OnceCell::new() };
        }
        EMPTY_NEXT1.with(|cell| {
            cell.get_or_init(|| {
                let _pause = crate::mem::pause();
                let arr = ZArray::new();
                {
                    let mut b = arr.body.borrow_mut();
                    b.next_free = 1;
                    b.next_free_present = true;
                }
                Self::new(arr)
            })
            .clone()
        })
    }
}

impl Clone for ZArray {
    fn clone(&self) -> Self {
        Self::from_body(
            self.body
                .borrow()
                .copy(std::ptr::from_ref(self), CopyPurpose::PreserveKeys),
        )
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

    #[inline]
    pub(crate) fn set_immutable(&self) {
        self.body.borrow().set_flag(ArrayBody::IMMUTABLE);
    }

    #[inline]
    pub(crate) fn is_immutable(&self) -> bool {
        self.body.borrow().has_flag(ArrayBody::IMMUTABLE)
    }

    /// A final release can only free strings and table storage. A leaf
    /// alone could still contain objects, resources or indirect properties.
    #[inline]
    pub(crate) fn has_only_scalars(&self) -> bool {
        self.body
            .local_without(ArrayBody::MAY_HAVE_COMPLEX_VAL | ArrayBody::HAS_PROMOTED_SLOT)
    }

    scalar_queries! {
        len -> usize, is_empty -> bool, next_index -> i64,
        generation -> u32, foreach_epoch -> u32, foreach_offset -> i64,
        copy_src -> Option<usize>, shrink_gen -> u32,
        shrink_to -> u32, splice_gen -> u32, is_packed -> bool,
        used -> usize, ip -> usize, is_list -> bool,
    }

    exclusive_operations! {
        compact(), make_hash(), bump_iter_id(),
        set_ip(position: usize), reset_ip(), end_ip(), set_next_free(next: i64),
    }

    /// Can replaying the live keys reconstruct this literal's bucket positions?
    /// The raw cursor starts at zero even when the first bucket is a hole.
    pub(crate) fn can_replay_literal(&self) -> bool {
        let body = self.body.borrow();
        if body.ip != 0
            || body.generation != 0
            || body.foreach_epoch() != 0
            || body.shrink_gen != 0
            || body.splice_gen() != 0
            || body.copy_src.is_some()
        {
            return false;
        }
        let used = body.used();
        let mut capacity = body.len().max(8).next_power_of_two();
        if used == body.len() {
            // Repeated keys can leave a larger initial table than the
            // live-entry count would reserve on a cache hit.
            return !body.is_packed() || capacity == body.bucket_capacity();
        }
        if !body.is_packed()
            || !body.has_flag(ArrayBody::IMMUTABLE)
            || body.next_index() != used as i64
        {
            return false;
        }
        // Hash tombstones have no key to replay. For packed tables every gap
        // must be followed by an integer key that keeps insertion packed.
        let mut end = 0;
        for live in 0..body.len() {
            let key = body.valid_pos(end);
            if key == used || !ArrayBody::fits_packed(key as u64, capacity, live) {
                return false;
            }
            if key >= capacity {
                capacity *= 2;
            }
            end = key + 1;
        }
        end == used && capacity == body.bucket_capacity()
    }

    pub fn contains_key(&self, key: &Key) -> bool {
        self.body.borrow().contains_key(key)
    }

    /// A by-reference foreach can keep its offset through later separations,
    /// even when the last visited key has since been deleted.
    #[inline]
    pub fn iter_id(&self) -> u64 {
        let body = self.body.borrow();
        body.note_layout(ArrayBody::FOREACH_OFFSETS);
        body.iter_id()
    }

    pub fn find_pos(&self, key: &Key) -> Option<usize> {
        let body = self.body.borrow();
        let pos = body.find_pos(key)?;
        // unset can carry this offset through make_mut to remove_at.
        if body.len() != body.used() && !body.is_packed() {
            body.note_layout(ArrayBody::EXPORTED_POSITION);
        }
        Some(pos)
    }
    pub fn find_str_pos(&self, key: &[u8]) -> Option<usize> {
        self.body.borrow().find_str_pos(key)
    }
    #[cfg(test)]
    pub(crate) fn find_zstr_pos(&self, key: &ZStr) -> Option<usize> {
        self.body.borrow().find_zstr_pos(key)
    }
    pub fn valid_pos(&self, position: usize) -> usize {
        self.body.borrow().valid_pos(position)
    }
    pub(crate) fn next_live_bucket(&self, position: usize) -> usize {
        let body = self.body.borrow();
        let used = body.used();
        if body.len() == used {
            return position.saturating_add(1).min(used);
        }
        body.entry_from(position, true, false)
            .map_or(used, |(at, _, _)| at)
    }

    /// Read the live entry and its physical position under one borrow.
    /// Preserve reference wrappers until the foreach destination is known.
    #[inline(always)]
    pub(crate) fn cursor_entry(
        &self,
        position: usize,
        advance: bool,
        need_key: bool,
    ) -> (usize, Option<(Zval, Zval)>) {
        let body = self.body.borrow();
        // A dense object map can resolve the complete step from the two
        // inline tags. A hole at the current position would change the
        // meaning of advance, so leave sparse tables to the scanner.
        if let ArrayData::Hash(buckets, _) = &body.data
            && body.len() == buckets.len()
        {
            let at = position.saturating_add(usize::from(advance));
            let Some(bucket) = buckets.get(at) else {
                // A non-advancing read preserves an out-of-range hash cursor.
                return (if advance { buckets.len() } else { position }, None);
            };
            if let Some(object) = bucket.val.inline_object() {
                let key = if !need_key {
                    Zval::Undef
                } else if let Some(name) = bucket.key.inline_string_key() {
                    Zval::Str(name.clone())
                } else {
                    bucket.key.to_zval()
                };
                return (at, Some((key, Zval::Obj(object.clone()))));
            }
        }
        body.scan_cursor_entry(position, advance, need_key)
    }

    pub fn prev_pos(&self, position: usize) -> Option<usize> {
        self.body.borrow().prev_pos(position)
    }

    pub fn new() -> Self {
        Self::from_body(ArrayBody::new())
    }

    /// Set the literal's initial table size without allocating storage
    /// during a speculative constant fold that may fail.
    pub(crate) fn for_literal(elements: usize) -> Self {
        let body = ArrayBody::new();
        body.set_bucket_capacity(elements);
        Self::from_body(body)
    }

    pub fn with_capacity(n: usize) -> Self {
        Self::from_body(ArrayBody::with_capacity(n))
    }

    /// Build an unpublished table of at most `capacity` distinct, nonnumeric
    /// string keys. No storage borrow is needed while filling its buckets.
    pub(crate) fn from_unique_str_keys(
        capacity: usize,
        entries: impl IntoIterator<Item = (ZStr, Zval)>,
    ) -> Self {
        Self::from_body(ArrayBody::from_unique_str_keys(capacity, entries))
    }

    /// Values must follow the layout's declaration order, including unset slots.
    #[inline]
    pub(crate) fn from_declared_unique_str_keys<'a, const SEPARATE: bool>(
        layout: &super::DeclaredKeyLayout,
        values: impl ExactSizeIterator<Item = &'a Zval> + Clone,
        extra: usize,
    ) -> Self {
        Self::from_body(ArrayBody::from_declared_unique_str_keys::<SEPARATE>(
            layout, values, extra,
        ))
    }

    pub fn from_list(values: Vec<Zval>) -> Self {
        Self::from_body(ArrayBody::from_list(values))
    }

    /// Write fixed-size results directly into their final packed buckets.
    pub(crate) fn from_exact_values(values: impl ExactSizeIterator<Item = Zval>) -> Self {
        Self::from_body(ArrayBody::from_values(values))
    }

    pub(crate) fn filled_packed(start: usize, count: usize, value: Zval) -> Self {
        Self::from_body(ArrayBody::from_packed_filled(start, count, value))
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
            // Like PHP's add-new, an existing key ends up in two buckets
            // and ordinary lookup finds the one appended last.
            if body.find_pos(&key).is_some() {
                body.convert_to_hash();
                body.note_layout(ArrayBody::DUPLICATE_KEYS);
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
        let value = body.val_slot_mut_known(position).snapshot();
        body.note_read(&value);
        Some(ArrayRead {
            value,
            owner: PhantomData,
        })
    }

    pub fn get_int(&self, key: i64) -> Option<ArrayRead<'_>> {
        self.get(&Key::Int(key))
    }

    pub fn get_str(&self, key: &[u8]) -> Option<ArrayRead<'_>> {
        let mut body = self.body.borrow_mut();
        let position = body.find_str_pos(key)?;
        let value = body.val_slot_mut_known(position).snapshot();
        body.note_read(&value);
        Some(ArrayRead {
            value,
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
        let body = self.body.borrow();
        let value = body.get(key)?;
        Some(query(value))
    }

    #[inline]
    pub fn query_int<R>(&self, key: i64, query: impl FnOnce(&Zval) -> R) -> Option<R> {
        // On a miss, release this local borrow before dropping the unused
        // projection. Its captures may reenter the same array.
        let body = self.body.borrow();
        let value = body.get_int(key)?;
        Some(query(value))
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
        let mut body = self.body.borrow_for_known_write();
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

    #[inline(always)]
    pub(crate) fn overwrite_packed_long(&self, idx: usize, value: i64) -> bool {
        let mut body = self.body.borrow_for_known_write();
        if body.storage_flags.get() & 1 != 0 {
            return false;
        }
        let ArrayData::Packed(slots) = &mut body.data else {
            return false;
        };
        let Some(slot) = slots.get_mut(idx) else {
            return false;
        };
        let Some(current) = slot.unshared_mut() else {
            return false;
        };
        if !matches!(current, Zval::Long(_)) {
            return false;
        }
        *current = Zval::Long(value);
        true
    }

    /// Expose the raw packed `ArraySlot<Zval>` slice pointer for a JIT loop
    /// pre-header. Returns `None` if storage is shared, hash-reset, borrowed,
    /// or not packed.
    #[cfg(all(
        not(target_os = "wasi"),
        any(target_arch = "aarch64", target_arch = "x86_64")
    ))]
    #[inline]
    pub(crate) fn jit_packed_slice_ptr(
        &self,
    ) -> Option<(*mut crate::array_storage::ArraySlot<Zval>, usize)> {
        let mut body = self.body.local_cell()?.try_borrow_mut().ok()?;
        if body.storage_flags.get() & 1 != 0 || body.has_flag(ArrayBody::NATIVE_ALIAS) {
            return None;
        }
        let ArrayData::Packed(slots) = &mut body.data else {
            return None;
        };
        let len = slots.len();
        if len == 0 {
            return None;
        }
        Some((slots.as_mut_ptr(), len))
    }

    /// Expose a read-only raw `ArraySlot<Zval>` slice pointer for a JIT
    /// `foreach` (by-value) loop. The iterator retains the handle even when
    /// it consumes a temporary. Other PHP owners must separate before a
    /// write, so only escaped locations and native aliases can bypass COW.
    /// Returns `(data_ptr, len, is_hash)`:
    /// - `is_hash == false`: `Packed`, stride = 16 bytes (`<< 4`), `data_ptr = &slots[0]`
    /// - `is_hash == true`: `Hash`, stride = 32 bytes (`<< 5`), `data_ptr = &buckets[0].val`
    #[cfg(all(
        not(target_os = "wasi"),
        any(target_arch = "aarch64", target_arch = "x86_64")
    ))]
    #[inline]
    pub(crate) fn jit_fe_read_slice_ptr(&self) -> Option<(*const u8, usize, bool)> {
        let body = self.body.local_cell()?.try_borrow().ok()?;
        if body.has_flag(ArrayBody::NATIVE_ALIAS) {
            return None;
        }
        match &body.data {
            ArrayData::Packed(slots) => {
                let len = slots.len();
                if len == 0 {
                    return None;
                }
                Some((slots.as_ptr() as *const u8, len, false))
            }
            ArrayData::Hash(buckets, _) => {
                let len = buckets.len();
                if len == 0 || std::mem::size_of::<super::Bucket>() != 32 {
                    return None;
                }
                Some((std::ptr::addr_of!(buckets[0].val).cast(), len, true))
            }
        }
    }

    /// Expose the raw `ArraySlot<Zval>` pointer for an existing string-keyed
    /// bucket in private storage (for loop-invariant dynamic property overwrites).
    #[cfg(all(
        not(target_os = "wasi"),
        any(target_arch = "aarch64", target_arch = "x86_64")
    ))]
    #[inline]
    pub(crate) fn jit_string_bucket_ptr(
        &mut self,
        name: &ZStr,
    ) -> Option<*mut crate::array_storage::ArraySlot<Zval>> {
        let mut body = self.body.local_cell()?.try_borrow_mut().ok()?;
        if body.storage_flags.get() & 1 != 0 || body.has_flag(ArrayBody::NATIVE_ALIAS) {
            return None;
        }
        let pos = body.find_zstr_pos(name)?;
        let slot = body.val_slot_mut(pos);
        slot.unshared_mut()?;
        Some(slot as *mut _)
    }

    /// Integer keys can remain live after a string key converts the table
    /// to hash storage. Do not insert missing keys or replace references.
    #[inline]
    pub(crate) fn overwrite_int_scalar(&mut self, index: i64, value: Zval) -> bool {
        let mut body = self.body.borrow_for_known_write();
        let Some(pos) = body.find_int_pos(index) else {
            return false;
        };
        Self::overwrite_scalar(body.val_slot_mut_known(pos), value)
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
        let value = replacement(body.val_slot(position))?;
        body.note_val(&value);
        Some(body.val_slot_mut_known(position).displace(value))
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
        let value = replacement(body.val_slot(position))?;
        body.note_val(&value);
        Some(body.val_slot_mut_known(position).displace(value))
    }

    /// Raw string key, including numeric property names. Array callers
    /// must apply PHP's numeric key conversion before reaching this point.
    #[inline]
    pub(crate) fn overwrite_string_scalar(&mut self, name: &ZStr, value: Zval) -> bool {
        let mut body = self.body.borrow_for_known_write();
        let Some(position) = body.find_zstr_pos(name) else {
            return false;
        };
        Self::overwrite_scalar(body.val_slot_mut_known(position), value)
    }

    /// Read a plain value, unset its string key, then append it under the
    /// same bytes. Only an interior bucket with spare space can move without
    /// shrinking, compacting or growing the table.
    #[cfg(all(
        not(target_os = "wasi"),
        any(target_arch = "aarch64", target_arch = "x86_64")
    ))]
    #[inline]
    pub(crate) fn try_reinsert_zstr(&mut self, key: &ZStr) -> Option<Zval> {
        let mut shared;
        let body = if self.body.shared.get().is_some() {
            shared = self.body.local_cell()?.try_borrow_mut().ok()?;
            &mut *shared
        } else {
            self.body.inline.get_mut()
        };
        if body
            .has_flag(ArrayBody::NATIVE_ALIAS | ArrayBody::HAS_PROMOTED_SLOT | ArrayBody::IMMUTABLE)
        {
            return None;
        }
        let ArrayData::Hash(buckets, _) = &body.data else {
            return None;
        };
        let end = buckets.len();
        if end < 2 || end >= body.bucket_capacity() || end == buckets.capacity() {
            return None;
        }
        let (pos, Some(slot), bucket) = body.find_nonempty_zstr_entry(key)? else {
            return None;
        };
        if pos + 1 == end {
            return None;
        }
        let value = match bucket.val.indexed_value() {
            v @ (Zval::Long(_) | Zval::Double(_) | Zval::Bool(_) | Zval::Null | Zval::Str(_)) => {
                v.clone()
            }
            _ => return None,
        };
        // Move the key owner too when the caller has the same string view.
        // Interning and UTF-8 flags can differ even on the same allocation.
        let stored = bucket.key.inline_string_key()?;
        let same_view = ZStr::ptr_eq(stored, key)
            && stored.is_interned() == key.is_interned()
            && stored.is_valid_utf8() == key.is_valid_utf8();
        let replacement = (!same_view).then(|| key.clone());
        let ArrayData::Hash(buckets, index) = &mut body.data else {
            unreachable!()
        };
        // Detach shared probe storage before moving either owner.
        index.relocate(slot, pos as u32, end as u32);
        let mut moved = std::mem::replace(&mut buckets[pos], super::Bucket::hole());
        if let Some(key) = replacement {
            moved.key = ArraySlot::new(Key::Str(key));
        }
        buckets.push(moved);
        if body.ip as usize == pos {
            // Unsetting the current bucket advances past any following
            // holes. The appended bucket is also the old end position.
            body.ip = body.valid_pos(pos + 1) as u32;
        }
        Some(value)
    }

    /// Single-lookup assign for a non-numeric string key on a uniquely-owned array.
    /// Avoids cloning `key` when updating an existing bucket, and returns `false`
    /// without mutating if the existing value fails `can_release`.
    #[cfg(all(
        not(target_os = "wasi"),
        any(target_arch = "aarch64", target_arch = "x86_64")
    ))]
    #[inline]
    pub(crate) fn try_set_zstr_releasable(
        &mut self,
        key: &ZStr,
        val: impl FnOnce() -> Zval,
        can_release: impl FnOnce(&Zval) -> bool,
    ) -> bool {
        let displaced = {
            // Exclusive access covers inline storage. Escaped bucket
            // tokens can still borrow a shared body independently.
            let mut shared;
            let body = if let Some(cell) = self.body.shared.get() {
                shared = cell.borrow_mut();
                &mut *shared
            } else {
                self.body.inline.get_mut()
            };
            let pos = match body.probe_string_write(key) {
                Ok(pos) => pos,
                Err(vacant) => {
                    let v = val();
                    body.insert_probed(Key::Str(key.clone()), v, vacant);
                    return true;
                }
            };
            // A string hit always identifies a mixed bucket. Keep its
            // slot through the release check and the operand transfer.
            let ArrayData::Hash(buckets, _) = &mut body.data else {
                unreachable!("string key in packed storage");
            };
            let slot = &mut buckets[pos].val;
            if !can_release(slot.indexed_value()) {
                return false;
            }
            let value = val();
            let flags = ArrayBody::value_flags(&value);
            let old = slot.replace_live(value);
            body.note_value_flags(flags);
            old
        };
        displaced.release_replaced();
        true
    }

    /// Single-lookup assign for an int key on a uniquely-owned array.
    #[cfg(all(
        not(target_os = "wasi"),
        any(target_arch = "aarch64", target_arch = "x86_64")
    ))]
    #[inline]
    pub(crate) fn try_set_int_releasable(
        &mut self,
        key: i64,
        val: impl FnOnce() -> Zval,
        can_release: impl FnOnce(&Zval) -> bool,
    ) -> bool {
        let displaced = {
            let mut body = self.body.borrow_mut();
            if let Some(pos) = body.find_int_pos(key) {
                if !can_release(body.val_slot(pos)) {
                    return false;
                }
                let v = val();
                body.note_val(&v);
                Some(body.val_slot_mut_known(pos).replace_live(v))
            } else {
                let v = val();
                body.insert_missing(Key::Int(key), v);
                None
            }
        };
        if let Some(old) = displaced {
            old.release_replaced();
        }
        true
    }

    /// Single-lookup unset for an int key on a uniquely-owned array.
    /// Returns `true` if absent or removed, `false` if present and not releasable.
    #[cfg(all(
        not(target_os = "wasi"),
        any(target_arch = "aarch64", target_arch = "x86_64")
    ))]
    #[inline]
    pub(crate) fn try_remove_int_releasable(
        &mut self,
        key: i64,
        can_release: impl FnOnce(&Zval) -> bool,
    ) -> bool {
        let displaced = {
            let mut body = self.body.borrow_mut();
            let Some(pos) = body.find_int_pos(key) else {
                return true;
            };
            if !can_release(body.val_slot(pos)) {
                return false;
            }
            Some(body.remove_at_displaced(pos))
        };
        drop(displaced);
        true
    }

    /// Single-probe update or insertion for `$arr[$key] = ($arr[$key] ?? default) + delta`
    /// where `key` is a non-numeric string key and the array is uniquely owned.
    #[inline]
    pub(crate) fn update_or_insert_str_int(
        &mut self,
        key: &ZStr,
        default: i64,
        delta: i64,
    ) -> bool {
        let mut body = self.body.borrow_for_known_write();
        if let Some(position) = body.find_zstr_pos(key) {
            let slot = body.val_slot_mut_known(position);
            return match &**slot {
                Zval::Long(cur) => match cur.checked_add(delta) {
                    Some(next) => Self::overwrite_scalar(slot, Zval::Long(next)),
                    None => false,
                },
                Zval::Null => match default.checked_add(delta) {
                    Some(next) => Self::overwrite_scalar(slot, Zval::Long(next)),
                    None => false,
                },
                _ => false,
            };
        }
        drop(body);
        let Some(next) = default.checked_add(delta) else {
            return false;
        };
        let _infallible = crate::mem::infallible();
        let mut body = self.body.borrow_mut();
        body.insert_missing(Key::Str(key.clone()), Zval::Long(next));
        true
    }

    /// Single-probe update or insertion for `$arr[$key] = ($arr[$key] ?? default) + delta`
    /// where `key` is a non-numeric string byte slice and the array is uniquely owned.
    /// Zero heap allocation on cache hit.
    /// Returns `1` on in-place hit, `2` on new key insertion, `0` on bailout.
    #[cfg(all(
        not(target_os = "wasi"),
        any(target_arch = "aarch64", target_arch = "x86_64")
    ))]
    #[inline]
    pub(crate) fn update_or_insert_bytes_int(
        &mut self,
        key: &[u8],
        key_utf8: bool,
        default: i64,
        delta: i64,
    ) -> u8 {
        let mut body = self.body.borrow_for_known_write();
        if let Some(position) = body.find_str_pos(key) {
            let slot = body.val_slot_mut_known(position);
            return match &**slot {
                Zval::Long(cur) => match cur.checked_add(delta) {
                    Some(next) => u8::from(Self::overwrite_scalar(slot, Zval::Long(next))),
                    None => 0,
                },
                Zval::Null => match default.checked_add(delta) {
                    Some(next) => u8::from(Self::overwrite_scalar(slot, Zval::Long(next))),
                    None => 0,
                },
                _ => 0,
            };
        }
        drop(body);
        if crate::safepoint::test(crate::safepoint::OVERFLOW) {
            return 0;
        }
        let Some(next) = default.checked_add(delta) else {
            return 0;
        };
        let key_str = ZStr::concat_bytes(key, b"", key_utf8);
        let _infallible = crate::mem::infallible();
        let mut body = self.body.borrow_mut();
        body.insert_missing(Key::Str(key_str), Zval::Long(next));
        2
    }

    pub fn query_str<R>(&self, key: &[u8], query: impl FnOnce(&Zval) -> R) -> Option<R> {
        let body = self.body.borrow();
        let value = body.get_str(key)?;
        Some(query(value))
    }

    #[inline(always)]
    pub(crate) fn query_zstr<R>(&self, key: &ZStr, query: impl FnOnce(&Zval) -> R) -> Option<R> {
        let body = self.body.borrow();
        // Keep empty-table misses in the caller, outside the hash probe.
        if body.n_live == 0 {
            return None;
        }
        let value = body.find_zstr_value(key)?;
        Some(query(value))
    }

    /// Existence tests need only the bucket position. In particular a
    /// promoted value can stay behind its read handle even on a hit.
    #[inline]
    pub(crate) fn contains_int(&self, key: i64) -> bool {
        self.body.borrow().find_int_pos(key).is_some()
    }

    #[inline(always)]
    pub(crate) fn contains_string_offset(&self, key: &ZStr) -> bool {
        let body = self.body.borrow();
        if body.n_live == 0 {
            return false;
        }
        match super::numeric_offset(key) {
            Some(index) => body.find_int_pos(index).is_some(),
            None => body.find_nonempty_zstr_entry(key).is_some(),
        }
    }

    /// A string dimension, unlike a property name, can denote an integer.
    /// Check the table first so empty reads need no string data at all.
    #[inline(always)]
    pub(crate) fn query_string_offset<R>(
        &self,
        key: &ZStr,
        query: impl FnOnce(&Zval) -> R,
    ) -> Option<R> {
        let body = self.body.borrow();
        Some(query(body.get_string_offset(key)?))
    }

    /// Read a dimension under one borrow. An unsupported key needs the VM's
    /// conversion path, while a supported key can be absent. Keep the copy
    /// directly after the lookup so both key kinds share the same value path.
    #[inline(always)]
    pub(crate) fn read_dimension(&self, key: &Zval) -> Option<Option<Zval>> {
        let body;
        let value = match key {
            Zval::Str(name) => {
                body = self.body.borrow();
                body.get_string_offset(name)
            }
            Zval::Long(index) => {
                body = self.body.borrow();
                body.get_int(*index)
            }
            _ => return None,
        };
        let Some(value) = value else {
            return Some(None);
        };
        Some(Some(match value {
            Zval::Long(n) => Zval::Long(*n),
            Zval::Str(text) => Zval::Str(text.clone()),
            other => other.deref(),
        }))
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

    /// GC still counts the array itself. Only its outgoing edges can be
    /// skipped when no slot could hold an object, array or reference.
    /// Holes project to Undef, which the GC visitor already ignores.
    #[inline]
    pub(crate) fn for_each_gc_value(&self, mut visit: impl FnMut(&Zval)) {
        let body = self.body.borrow();
        if !body.has_flag(ArrayBody::MAY_HAVE_COMPLEX_VAL) {
            return;
        }
        match &body.data {
            ArrayData::Packed(slots) => {
                for slot in slots {
                    visit(slot);
                }
            }
            ArrayData::Hash(buckets, _) => {
                for bucket in buckets {
                    visit(&bucket.val);
                }
            }
        }
    }

    /// A reference's contents can change independently of the table. Only
    /// cache the absence of references, never their current GC eligibility.
    /// As for for_each_entry, the visitor must not reenter PHP.
    pub(crate) fn for_each_direct_ref(&self, mut visit: impl FnMut(&crate::zval::ZRef)) {
        let body = self.body.borrow();
        if body.has_flag(ArrayBody::NO_DIRECT_REFS) {
            return;
        }
        let mut found = false;
        if body.has_flag(ArrayBody::MAY_HAVE_DIRECT_REFS) {
            body.for_each_entry(|_, value| {
                if let Zval::Ref(r) = value {
                    found = true;
                    visit(r);
                }
            });
        }
        if !found && self.body.shared.get().is_none() {
            body.set_flag(ArrayBody::NO_DIRECT_REFS);
        }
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
                let value = slot.snapshot();
                body.note_read(&value);
                Some(EntryRead {
                    key: ArrayRead {
                        value: SlotRead::inline(Key::Int(position as i64)),
                        owner: PhantomData,
                    },
                    value: ArrayRead {
                        value,
                        owner: PhantomData,
                    },
                })
            }
            ArrayData::Hash(buckets, _) => {
                let bucket = buckets.get_mut(position).filter(|b| !b.val.is_undef())?;
                let key = bucket.key.snapshot();
                let value = bucket.val.snapshot();
                body.note_read(&key);
                body.note_read(&value);
                Some(EntryRead {
                    key: ArrayRead {
                        value: key,
                        owner: PhantomData,
                    },
                    value: ArrayRead {
                        value,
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

    /// Copy the matching prefix into a fresh result without a second key
    /// lookup. Each key occurs only once and is copied without conversion.
    /// The predicate cannot call PHP. On a miss return the number of live
    /// entries already tested so the caller can resume outside the borrows.
    #[inline]
    pub(crate) fn filter_prefix(
        &self,
        out: &mut ZArray,
        test: impl FnMut(&Zval) -> Option<bool>,
    ) -> Option<usize> {
        let src = self.body.borrow();
        let mut dst = out.body.borrow_mut();
        src.filter_prefix(&mut dst, test)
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
                let key = bucket.key.snapshot();
                let val = if with_value {
                    Zval::deref(&bucket.val)
                } else {
                    Zval::Undef
                };
                body.note_read(&key);
                return Some((
                    ArrayRead {
                        value: key,
                        owner: PhantomData,
                    },
                    val,
                ));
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
        position: usize,
        need_key: bool,
    ) -> Option<(usize, Zval, Zval)> {
        let body = self.body.borrow();
        let (at, key, value) = body.entry_from(position, false, need_key)?;
        Some((at + 1, key, value.deref()))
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
                    let key = bucket.key.snapshot();
                    body.note_read(&key);
                    Some(ArrayRead {
                        value: key,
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
        let value = body
            .data
            .val_at_mut(position)
            .filter(|s| !s.is_undef())?
            .snapshot();
        body.note_read(&value);
        Some(ArrayRead {
            value,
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
        let mut body = self.body.borrow_mut();
        body.note_val(&value);
        body.val_slot_mut_known(position).displace(value)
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
                let v = pending.take().unwrap();
                body.note_val(&v);
                body.val_slot_mut_known(position).displace(v)
            })
        };
        displaced.ok_or_else(|| pending.take().unwrap())
    }

    /// Save iterator keys when inserting a missing bucket could compact
    /// the table, including an append to a full sparse packed table.
    pub(crate) fn native_insert_may_move(&self, key: Option<&Key>) -> bool {
        let body = self.body.borrow();
        let used = body.used();
        if used == body.len() {
            return false;
        }
        let append = Key::Int(body.next_index());
        let key = key.unwrap_or(&append);
        if body.is_packed() {
            if matches!(key, Key::Int(i) if *i >= used as i64
                && ArrayBody::fits_packed(*i as u64, body.bucket_capacity(), body.len()))
            {
                return false;
            }
        } else if used < body.bucket_capacity() {
            return false;
        }
        body.find_pos(key).is_none()
    }

    /// Native ArrayObject writes address the actual backing table, even if a
    /// PHP snapshot still shares its header. They must not introduce COW from
    /// a temporary Rust Rc. Displaced ownership leaves the borrow first.
    pub(crate) fn native_replace(&self, key: Key, value: Zval) -> crate::slot::DisplacedValue {
        let mut body = self.body.borrow_mut();
        match body.probe_write(&key) {
            Ok(position) => {
                body.note_val(&value);
                body.val_slot_mut_known(position).displace(value)
            }
            Err(vacant) => {
                body.insert_probed(key, value, vacant);
                crate::slot::DisplacedValue::from_value(Zval::Null)
            }
        }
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
        let propagate = source.flags.get() & ArrayBody::VALUE_FLAGS;
        if propagate != 0 {
            dest.set_flag(propagate);
        }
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
    #[inline]
    pub fn lookup_or_insert(&mut self, key: Key, default: Zval) -> (usize, bool) {
        if self.body.shared.get().is_some() {
            return self.native_lookup_or_insert(key, default);
        }
        let body = self.body.inline.get_mut();
        match body.probe_write(&key) {
            Ok(position) => (position, false),
            Err(vacant) => (body.insert_probed(key, default, vacant), true),
        }
    }

    pub(crate) fn native_lookup_or_insert(&self, key: Key, default: Zval) -> (usize, bool) {
        // Keep an unused default outside the storage operation: its destructor
        // may reenter the engine even when no insertion was needed.
        let mut body = self.body.borrow_for_known_write();
        match body.probe_write(&key) {
            Ok(position) => {
                drop(body);
                (position, false)
            }
            Err(vacant) => (body.insert_probed(key, default, vacant), true),
        }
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

    pub fn set_hash_reset(&self, on: bool) {
        self.body.borrow().set_hash_reset(on);
    }
}

#[cfg(test)]
mod scalar_tests {
    use super::*;
    use crate::zval::ZRef;

    #[cfg(all(
        not(target_os = "wasi"),
        any(target_arch = "aarch64", target_arch = "x86_64")
    ))]
    #[test]
    fn checked_write_retires_a_promoted_version_only_after_its_last_read() {
        use crate::array::ArrayHandle;

        let _request = crate::RequestGuard::begin();
        let text = ZStr::from_slice(b"old value");
        let key = Key::from("field");
        let table = ZArray::from_entries(vec![(key.clone(), Zval::Str(text.clone()))]);
        // Keep the immutable slot version across weak-header detachment.
        let read = {
            let mut body = table.body.borrow_mut();
            let read = body.val_slot_mut_known(0).snapshot();
            body.note_read(&read);
            read
        };
        let mut owner = ArrayHandle::new(table);
        let weak = ArrayHandle::downgrade(&owner);
        assert!(owner.try_set_shared_releasable(key.clone(), || Zval::Long(42), |_| true));
        assert!(weak.upgrade().is_none());
        assert!(matches!(owner.get(&key).as_deref(), Some(Zval::Long(42))));
        assert!(matches!(&*read, Zval::Str(s) if ZStr::ptr_eq(s, &text)));
        assert_eq!(text.rc_count(), 2);
        drop(read);
        assert_eq!(text.rc_count(), 1);
    }

    #[cfg(all(
        not(target_os = "wasi"),
        any(target_arch = "aarch64", target_arch = "x86_64")
    ))]
    #[test]
    fn checked_writes_retire_inline_strings_once_across_separation() {
        use crate::array::ArrayHandle;

        let _request = crate::RequestGuard::begin();
        let text = ZStr::from_slice(b"key and value");
        let mut table = ZArray::from_list(vec![Zval::Str(text.clone())]);
        assert!(table.try_set_int_releasable(0, || Zval::Bool(false), |_| true));
        assert_eq!(text.rc_count(), 1);
        assert!(table.try_set_zstr_releasable(&text, || Zval::Str(text.clone()), |_| true));
        assert_eq!(text.rc_count(), 3);
        assert!(!table.try_set_zstr_releasable(&text, || panic!(), |_| false));
        assert_eq!(text.rc_count(), 3);
        let source = ArrayHandle::new(table);
        let mut copy = source.clone();
        assert!(copy.try_set_shared_releasable(Key::Str(text.clone()), || Zval::Null, |_| true));
        assert_eq!(text.rc_count(), 4);
        let writer = ArrayHandle::make_mut(&mut copy);
        assert!(writer.try_set_zstr_releasable(&text, || Zval::Str(text.clone()), |_| true));
        assert_eq!(text.rc_count(), 5);
        assert!(writer.try_set_zstr_releasable(&text, || Zval::Double(1.5), |_| true));
        assert_eq!(text.rc_count(), 4);
        drop(source);
        assert_eq!(text.rc_count(), 2);
        drop(copy);
        assert_eq!(text.rc_count(), 1);
    }

    #[test]
    fn escaped_leaf_requires_private_storage_and_an_available_borrow() {
        let _request = crate::RequestGuard::begin();
        let mut table = ZArray::from_list(vec![Zval::Long(1)]);
        let token = table.escaping_bucket_token(0);
        let second = token.clone();
        drop(token);
        assert!(!table.body.is_leaf());
        assert!(!table.has_only_scalars());
        drop(second);
        let cell = table.body.shared.get().unwrap();
        assert_eq!(Rc::weak_count(cell), 1);
        assert!(table.has_only_scalars());
        let other = cell.clone();
        assert!(!table.body.is_leaf());
        drop(other);
        let weak = Rc::downgrade(cell);
        assert!(!table.body.is_leaf());
        drop(weak);
        let edit = cell.borrow_mut();
        assert!(!table.body.is_leaf());
        drop(edit);
        assert!(table.body.is_leaf());
        table.push(Zval::new_arr());
        assert!(!table.body.is_leaf());
    }

    #[cfg(all(
        not(target_os = "wasi"),
        any(target_arch = "aarch64", target_arch = "x86_64")
    ))]
    #[test]
    fn foreach_views_survive_separation_after_the_last_location_expires() {
        let _request = crate::RequestGuard::begin();
        for hash in [false, true] {
            let reference = ZRef::new(Zval::Long(1));
            let mut table = ZArray::from_list(vec![Zval::Ref(reference.clone()), Zval::Long(2)]);
            if hash {
                table.make_hash();
            }
            let mut owner = crate::array::ArrayHandle::new(table);
            let token = owner.escaping_bucket_token(0);
            assert!(owner.jit_fe_read_slice_ptr().is_none());
            assert!(owner.jit_packed_slice_ptr().is_none());
            drop(token);
            let view = owner.jit_fe_read_slice_ptr().unwrap();
            assert_eq!((view.1, view.2), (2, hash));
            assert_eq!(owner.jit_packed_slice_ptr().is_some(), !hash);
            let snapshot = owner.clone();
            let writer = crate::array::ArrayHandle::make_mut(&mut owner);
            writer.remove(&Key::Int(1));
            for n in 0..32 {
                writer.push(Zval::Long(n));
            }
            drop(reference.set(Zval::Long(9)));
            assert_eq!(snapshot.jit_fe_read_slice_ptr(), Some(view));
            assert!(matches!(
                snapshot.next_valid_entry(0, false),
                Some((1, _, Zval::Long(9)))
            ));
            assert!(matches!(
                snapshot.get_int(1).as_deref(),
                Some(Zval::Long(2))
            ));
            let alias = snapshot.native_alias();
            assert!(alias.jit_fe_read_slice_ptr().is_none());
            assert!(alias.jit_packed_slice_ptr().is_none());
        }
    }

    #[cfg(all(
        not(target_os = "wasi"),
        any(target_arch = "aarch64", target_arch = "x86_64")
    ))]
    #[test]
    fn retired_bucket_allocation_no_longer_blocks_views() {
        let _request = crate::RequestGuard::begin();
        let mut table = ZArray::from_list(vec![Zval::Long(1)]);
        let retired = table.escaping_bucket_token(0);
        for n in 1..=8 {
            table.push(Zval::Long(n));
        }
        assert_eq!(Rc::weak_count(table.body.shared.get().unwrap()), 0);
        assert!(retired.query(|_| ()).is_none());
        assert_eq!(table.jit_packed_slice_ptr().unwrap().1, 9);
        let cell = table.body.shared.get().unwrap();
        let weak = Rc::downgrade(cell);
        assert!(table.jit_fe_read_slice_ptr().is_none());
        drop(weak);
        let edit = cell.borrow_mut();
        assert!(table.jit_fe_read_slice_ptr().is_none());
        drop(edit);
        assert_eq!(table.jit_fe_read_slice_ptr().unwrap().1, 9);
    }

    #[cfg(all(
        not(target_os = "wasi"),
        any(target_arch = "aarch64", target_arch = "x86_64")
    ))]
    #[test]
    fn checked_writes_invalidate_negative_scans_only_for_references() {
        let _request = crate::RequestGuard::begin();
        let key = ZStr::from_slice(b"field");
        for replace in [false, true] {
            let mut table = ZArray::new();
            table.for_each_direct_ref(|_| unreachable!());
            if replace {
                assert!(table.try_set_zstr_releasable(&key, || Zval::Long(1), |_| true));
                assert!(!table.try_set_zstr_releasable(&key, || panic!(), |_| false));
                assert!(table.try_set_zstr_releasable(&key, || Zval::Null, |_| true));
                assert!(table.body.borrow().has_flag(ArrayBody::NO_DIRECT_REFS));
            }
            let r = ZRef::new(Zval::Long(2));
            assert!(table.try_set_zstr_releasable(&key, || Zval::Ref(r.clone()), |_| true));
            let mut seen = false;
            table.for_each_direct_ref(|found| seen = ZRef::ptr_eq(&r, found));
            assert!(seen);
        }
    }

    #[test]
    fn lookup_or_insert_only_invalidates_a_negative_scan_for_a_new_reference() {
        let _request = crate::RequestGuard::begin();
        for native in [false, true] {
            for key in [Key::Int(0), Key::from("field")] {
                let mut table = ZArray::new();
                table.for_each_direct_ref(|_| unreachable!());
                let mut insert = |key, default| {
                    let result = if native {
                        table.native_lookup_or_insert(key, default)
                    } else {
                        table.lookup_or_insert(key, default)
                    };
                    (
                        result,
                        table.body.borrow().has_flag(ArrayBody::NO_DIRECT_REFS),
                    )
                };
                let r = ZRef::new(Zval::Long(2));
                assert_eq!(insert(key.clone(), Zval::Null), ((0, true), true));
                assert_eq!(insert(key, Zval::Ref(r.clone())), ((0, false), true));
                assert_eq!(
                    insert(Key::from("new"), Zval::Ref(r.clone())),
                    ((1, true), false)
                );
                let mut seen = false;
                table.for_each_direct_ref(|found| seen = ZRef::ptr_eq(&r, found));
                assert!(seen);
            }
        }
    }

    #[test]
    fn dense_hash_cursor_preserves_a_read_past_the_end_and_clamps_an_advance() {
        let mut table = ZArray::new();
        table.set(Key::from("field"), Zval::Long(1));
        for position in [1, 2, usize::MAX] {
            for advance in [false, true] {
                let (at, value) = table.cursor_entry(position, advance, true);
                assert!(value.is_none());
                assert_eq!(at, if advance { 1 } else { position });
            }
        }
    }

    #[test]
    fn cursor_steps_skip_deleted_current_and_preserve_reference_owners() {
        let _request = crate::RequestGuard::begin();
        for mixed in [false, true] {
            let mut table = ZArray::from_list((0..8).map(Zval::Long).collect());
            if mixed {
                table.make_hash();
            }
            let reference = ZRef::new(Zval::Long(7));
            table.set(Key::Int(7), Zval::Ref(reference.clone()));
            for pos in [1, 2, 4, 5, 6] {
                table.remove(&Key::Int(pos));
            }
            let read = table.read_entry_at(7).unwrap();
            for (position, expected) in [
                (0, 3),
                (1, 7),
                (2, 7),
                (3, 7),
                (4, 8),
                (7, 8),
                (usize::MAX, 8),
            ] {
                assert_eq!(table.next_live_bucket(position), expected);
                let (at, entry) = table.cursor_entry(position, true, true);
                assert_eq!(at, expected);
                match expected {
                    3 => assert!(matches!(entry, Some((Zval::Long(3), Zval::Long(3))))),
                    7 => assert!(matches!(entry, Some((Zval::Long(7), Zval::Ref(_))))),
                    _ => assert!(entry.is_none()),
                }
            }
            assert!(matches!(
                table.cursor_entry(4, false, false),
                (7, Some((Zval::Undef, Zval::Ref(_))))
            ));
            assert!(matches!(
                table.next_valid_entry(4, false),
                Some((8, Zval::Undef, Zval::Long(7)))
            ));
            drop(read);
            assert_eq!(reference.refcount(), 2);
        }
    }

    #[cfg(all(
        not(target_os = "wasi"),
        any(target_arch = "aarch64", target_arch = "x86_64")
    ))]
    #[test]
    fn checked_string_writes_preserve_tokens_until_bucket_growth() {
        let _request = crate::RequestGuard::begin();
        for escaped in [false, true] {
            let key = ZStr::from_slice(b"field\0name");
            let mut table = ZArray::from_unique_str_keys(1, [(key.clone(), Zval::Long(1))]);
            let token = if escaped {
                table.escaping_bucket_token(0)
            } else {
                table.bucket_token(0)
            };
            assert!(!table.try_set_zstr_releasable(&key, || panic!(), |_| false));
            assert!(table.try_set_zstr_releasable(
                &key,
                || Zval::Str(key.clone()),
                |v| matches!(v, Zval::Long(1))
            ));
            // The smaller index rehashes before the eight PHP buckets grow.
            for i in 1..=8 {
                let name = ZStr::from(format!("field{i}"));
                assert!(table.try_set_zstr_releasable(&name, || Zval::Long(i), |_| panic!()));
                let read = |v: &Zval| matches!(v, Zval::Str(s) if s == &key);
                assert_eq!(table.query_bucket(&token, read), (i < 8).then_some(true));
                assert_eq!(table.query_zstr(&key, read), Some(true));
            }
            assert_eq!(table.len(), 9);
        }
    }

    #[cfg(all(
        not(target_os = "wasi"),
        any(target_arch = "aarch64", target_arch = "x86_64")
    ))]
    #[test]
    fn reinsert_keeps_holes_and_replaces_the_key_owner() {
        let _request = crate::RequestGuard::begin();
        let old = ZStr::from_slice(b"non-interned key");
        let new = ZStr::from_slice(old.as_bytes());
        let mut table = ZArray::from_unique_str_keys(
            8,
            [
                ("first".into(), Zval::Null),
                (old.clone(), Zval::Long(42)),
                ("ref".into(), Zval::Ref(ZRef::new(Zval::Long(3)))),
                ("last".into(), Zval::Bool(true)),
            ],
        );
        let token = table.escaping_bucket_token(1);
        assert!(table.jit_string_bucket_ptr(&new).is_none());
        assert!(table.try_reinsert_zstr(&new).is_none());
        drop(token);
        assert!(table.jit_string_bucket_ptr(&new).is_some());
        assert!(table.try_reinsert_zstr(&"last".into()).is_none());
        assert!(table.try_reinsert_zstr(&"ref".into()).is_none());
        assert!(matches!(
            table.try_reinsert_zstr(&new),
            Some(Zval::Long(42))
        ));
        assert_eq!((table.len(), table.used(), table.ip()), (4, 5, 0));
        assert_eq!(table.find_zstr_pos(&old), Some(4));
        assert_eq!(table.find_str_pos(b"ref"), Some(2));
        assert!(
            matches!(&*table.iter().next_back().unwrap().0, Key::Str(s) if ZStr::ptr_eq(s, &new))
        );
        assert!(matches!(table.remove(&Key::Str(old)), Some(Zval::Long(42))));
        assert_eq!(table.find_zstr_pos(&new), None);
        // Inspecting the last key above promoted it. Separate before
        // moving the cursor's bucket across the hole left at position one.
        let mut copy = table.clone();
        assert!(matches!(
            copy.try_reinsert_zstr(&"first".into()),
            Some(Zval::Null)
        ));
        assert_eq!((copy.ip(), copy.find_str_pos(b"first")), (2, Some(4)));
        assert_eq!(table.ip(), 0);
    }

    #[cfg(all(
        not(target_os = "wasi"),
        any(target_arch = "aarch64", target_arch = "x86_64")
    ))]
    #[test]
    fn reinsert_preserves_the_callers_view_and_rejects_full_storage() {
        let _request = crate::RequestGuard::begin();
        let key = ZStr::new_valid_utf8(b"shared key".to_vec());
        let view = ZStr::interned(key.rc());
        let mut table = ZArray::from_unique_str_keys(4, []);
        assert!(!table.has_bucket_allocation());
        table.set(Key::Str(key.clone()), Zval::Str(key.clone()));
        assert!(table.has_bucket_allocation());
        table.set(Key::Int(7), Zval::Null);
        table.set(Key::from("tail"), Zval::Bool(true));
        assert!(table.try_reinsert_zstr(&"missing".into()).is_none());
        let count = key.rc_count();
        let value = table.try_reinsert_zstr(&view);
        assert!(matches!(&value, Some(Zval::Str(s)) if ZStr::ptr_eq(s, &key)));
        assert_eq!(key.rc_count(), count + 1);
        drop(value);
        assert_eq!(key.rc_count(), count);
        assert_eq!(table.find_zstr_pos(&key), Some(3));
        assert_eq!(
            table.query_entry_at(3, |k, _| matches!(k, Key::Str(s)
                if s.is_interned() && !s.is_valid_utf8())),
            Some(true)
        );
        assert!(table.try_reinsert_zstr(&"tail".into()).is_none());
        assert_eq!(table.find_str_pos(b"tail"), Some(2));
        assert_eq!((table.ip(), table.used(), table.len()), (1, 4, 3));
    }

    #[test]
    fn dimension_read_distinguishes_missing_offsets_and_dereferences_promoted_slots() {
        let _request = crate::RequestGuard::begin();
        let text = ZStr::from_slice(b"payload");
        let reference = ZRef::new(Zval::Str(text.clone()));
        let mut table = ZArray::from_list(vec![Zval::Ref(reference.clone()), Zval::Null]);
        let read = |a: &ZArray| {
            let entry = a.read_entry_at(0).unwrap();
            for key in [Zval::Long(0), Zval::str("0")] {
                let value = a.read_dimension(&key).unwrap().unwrap();
                assert!(matches!(&value, Zval::Str(s) if ZStr::ptr_eq(s, &text)));
                assert_eq!(text.rc_count(), 3);
            }
            assert!(matches!(entry.value(), Zval::Ref(r) if ZRef::ptr_eq(r, &reference)));
            assert!(matches!(
                a.read_dimension(&Zval::str("1")),
                Some(Some(Zval::Null))
            ));
            assert!(matches!(a.read_dimension(&Zval::str("00")), Some(None)));
            assert!(a.read_dimension(&Zval::Bool(false)).is_none());
        };
        read(&table);
        table.set(Key::from("name"), Zval::Long(42));
        read(&table);
        assert!(matches!(
            table.read_dimension(&Zval::str("name")),
            Some(Some(Zval::Long(42)))
        ));
        assert_eq!(text.rc_count(), 2);
    }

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
    #[test]
    fn sparse_replay_requires_fresh_positions_and_reproducible_gaps() {
        let mut a = ZArray::filled_packed(1, 2, Zval::Null);
        assert!(!a.can_replay_literal());
        a.set_immutable();
        assert!(a.can_replay_literal());
        a.reset_ip();
        assert_eq!(a.ip(), 1);
        assert!(!a.can_replay_literal());
        a.set_ip(0);
        a.set_next_free(7);
        assert!(!a.can_replay_literal());
        let wide = ZArray::filled_packed(9, 1, Zval::Null);
        wide.set_immutable();
        assert!(!wide.can_replay_literal());
        let mut hash = ZArray::from_list(vec![Zval::Null; 3]);
        hash.make_hash();
        hash.remove(&Key::Int(1));
        hash.set_immutable();
        assert!(!hash.can_replay_literal());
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
        let old = array.get_int(0).unwrap();
        assert!(array.overwrite_packed_scalar(0, Zval::Long(2)));
        assert!(matches!(&*old, Zval::Long(1)));
        assert!(matches!(&*array.get_int(0).unwrap(), Zval::Long(2)));
        assert!(array.overwrite_packed_scalar(1, Zval::Double(1.5)));
        assert!(!array.overwrite_packed_scalar(2, Zval::Long(8)));
        assert!(!array.overwrite_packed_scalar(3, Zval::Bool(false)));
        assert!(!array.overwrite_packed_scalar(5, Zval::Long(8)));
        assert_eq!(reference.refcount(), 2);
        drop(old);
        array.remove(&Key::Int(1));
        assert!(!array.overwrite_packed_scalar(1, Zval::Long(9)));
        array.remove(&Key::Int(4));
        assert!(!array.overwrite_packed_scalar(4, Zval::Bool(false)));
        array.set(Key::Str(crate::zval::ZStr::from("mixed")), Zval::Long(1));
        assert!(!array.overwrite_packed_scalar(0, Zval::Long(3)));
        #[cfg(feature = "heap-accounting-shadow")]
        {
            let (owned, observed) = crate::mem::accounting_comparison();
            assert_eq!(owned, observed);
        }
    }
}
