//! `HashTable` (`zend_hash.c`): an insertion-ordered map from int/string keys
//! to zvals, with a packed mode for list-like arrays.
//!
//! Buckets live in `data` in insertion order; deleted entries become
//! tombstones (`Zval::Undef`) until the table is compacted. In packed mode
//! `data[i]` holds key `i` (holes are tombstones) and there is no index.

#![forbid(unsafe_code)]

use std::cell::Cell;
use std::marker::PhantomData;
use std::num::NonZeroUsize;
use std::rc::{Rc, Weak};

use hashbrown::HashTable;

use crate::array_storage::{ArraySlot, SlotRead};
use crate::zval::{ZStr, Zval};

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum Key {
    Int(i64),
    Str(ZStr),
}

impl Key {
    /// `ZEND_HANDLE_NUMERIC_STR`: canonical decimal integer strings become
    /// int keys ("123", "-5"; not "0123", "-0", " 1", "1.0").
    pub fn from_bytes(b: &[u8]) -> Key {
        match numeric_key(b) {
            Some(i) => Key::Int(i),
            None => Key::Str(ZStr::from_slice(b)),
        }
    }
    pub fn from_zstr(s: &ZStr) -> Key {
        match numeric_key(s) {
            Some(i) => Key::Int(i),
            None => Key::Str(s.clone()),
        }
    }
    pub fn to_zval(&self) -> Zval {
        match self {
            Key::Int(i) => Zval::Long(*i),
            Key::Str(s) => Zval::Str(s.clone()),
        }
    }
    pub fn is_int(&self) -> bool {
        matches!(self, Key::Int(_))
    }
}

impl From<i64> for Key {
    fn from(i: i64) -> Key {
        Key::Int(i)
    }
}
impl From<&str> for Key {
    fn from(s: &str) -> Key {
        Key::from_bytes(s.as_bytes())
    }
}

/// `_zend_handle_numeric_str_ex`.
pub fn numeric_key(b: &[u8]) -> Option<i64> {
    let (neg, digits) = match b.first()? {
        b'-' => (true, &b[1..]),
        b'0'..=b'9' => (false, b),
        _ => return None,
    };
    if digits.is_empty() || digits.len() > 19 || !digits.iter().all(|c| c.is_ascii_digit()) {
        return None;
    }
    if digits[0] == b'0' && (digits.len() > 1 || neg) {
        return None;
    }
    let mut v: i64 = 0;
    for &c in digits {
        let d = (c - b'0') as i64;
        v = if neg {
            v.checked_mul(10)?.checked_sub(d)?
        } else {
            v.checked_mul(10)?.checked_add(d)?
        };
    }
    Some(v)
}

#[inline]
fn fold_mul(a: u64, b: u64) -> u64 {
    let r = (a as u128).wrapping_mul(b as u128);
    (r as u64) ^ ((r >> 64) as u64)
}

#[inline]
fn hash_int(i: i64) -> u64 {
    fold_mul(i as u64 ^ 0x243f_6a88_85a3_08d3, 0x9e37_79b9_7f4a_7c15)
}

#[inline]
fn hash_bytes(b: &[u8]) -> u64 {
    let mut h: u64 = 0x1319_8a2e_0370_7344 ^ b.len() as u64;
    let mut chunks = b.chunks_exact(8);
    for c in &mut chunks {
        h = fold_mul(
            h ^ u64::from_le_bytes(c.try_into().unwrap()),
            0x9e37_79b9_7f4a_7c15,
        );
    }
    let rest = chunks.remainder();
    if !rest.is_empty() {
        let mut buf = [0u8; 8];
        buf[..rest.len()].copy_from_slice(rest);
        h = fold_mul(h ^ u64::from_le_bytes(buf), 0xa076_1d64_78bd_642f);
    }
    fold_mul(h, 0xe703_7ed1_a0b4_28db)
}

/// Fast non-cryptographic hasher for internal VM/class/PCRE tables (replaces SipHash-1-3).
#[derive(Default, Clone, Copy, Debug)]
pub struct FastBuildHasher;

pub struct FastHasher(u64);

impl std::hash::BuildHasher for FastBuildHasher {
    type Hasher = FastHasher;

    #[inline(always)]
    fn build_hasher(&self) -> Self::Hasher {
        FastHasher(0x1319_8a2e_0370_7344)
    }
}

impl std::hash::Hasher for FastHasher {
    #[inline(always)]
    fn finish(&self) -> u64 {
        fold_mul(self.0, 0xe703_7ed1_a0b4_28db)
    }

    #[inline(always)]
    fn write(&mut self, bytes: &[u8]) {
        self.0 = fold_mul(self.0 ^ hash_bytes(bytes), 0x9e37_79b9_7f4a_7c15);
    }

    #[inline(always)]
    fn write_usize(&mut self, i: usize) {
        self.0 = fold_mul(self.0 ^ (i as u64), 0x9e37_79b9_7f4a_7c15);
    }
}

pub type FastIndexMap<K, V> = indexmap::IndexMap<K, V, FastBuildHasher>;
pub type FastHashMap<K, V> = std::collections::HashMap<K, V, FastBuildHasher>;

#[inline]
fn hash_key(k: &Key) -> u64 {
    match k {
        Key::Int(i) => hash_int(*i),
        Key::Str(s) => hash_bytes(s),
    }
}

thread_local! {
    static TABLE_ID: std::cell::Cell<u64> = const { std::cell::Cell::new(1) };
}

fn next_table_id() -> u64 {
    TABLE_ID.with(|c| {
        let v = c.get();
        c.set(v.wrapping_add(1));
        v
    })
}

/// A HashTable bucket address is a buffer lifetime plus an offset. In-place
/// compaction/reuse may put another key at that offset; growth retires it.
struct BucketStorage;

#[derive(Clone)]
pub(crate) struct BucketToken {
    storage: Weak<BucketStorage>,
    position: usize,
}

pub struct Bucket {
    key: ArraySlot<Key>,
    val: ArraySlot<Zval>,
}

/// Stable key/value versions tied to the existing containing array owner.
/// No PHP owner is added and no storage borrow guard escapes.
pub struct EntryRead<'a> {
    key: SlotRead<Key>,
    value: SlotRead<Zval>,
    owner: PhantomData<&'a ZArray>,
}

impl EntryRead<'_> {
    pub fn key(&self) -> &Key {
        &self.key
    }

    pub fn value(&self) -> &Zval {
        &self.value
    }
}

pub struct ZArray {
    pub(crate) data: Vec<Bucket>,
    /// `None` = packed.
    index: Option<HashTable<u32>>,
    pub(crate) n_live: u32,
    /// `1` when `index.is_none()` (packed mode), `0` when hashed (read directly by Hybrid JIT).
    pub(crate) packed: u8,
    /// `nNextFreeElement`; `None` is ZEND_LONG_MIN (next append uses 0).
    next_free: Option<i64>,
    /// `nInternalPointer` (position into `data`).
    ip: u32,
    /// Bumped whenever positions move (compaction / rebuild).
    generation: u32,
    /// Cursor adjustment for foreach-by-reference rebuilds.
    foreach_offset: i64,
    /// Bumped when `foreach_offset` gains a new adjustment.
    foreach_epoch: u32,
    /// Identity of this table. A COW copy keeps it; a table built by a
    /// function (php_splice's output, a fresh assignment) gets a new one. A
    /// foreach cursor re-seeds from `ip` when it changes, standing in for
    /// `zend_hash_iterator_pos_ex` seeing a different HashTable.
    iter_id: u64,
    /// Bumped when a trailing delete shrinks `nNumUsed`. Foreach cursors
    /// that sat one past the old end clamp to `shrink_to`, which is where
    /// the next insert lands (`zend_hash_iterators_clamp_max`).
    shrink_gen: u32,
    shrink_to: u32,
    /// Bumped by `array_splice`. `splice_map[old_pos]` is the cursor's bucket
    /// index in the rebuilt table (`php_splice`'s `zend_hash_iterators_update`).
    splice_gen: u32,
    splice_map: Vec<u32>,
    /// Allocation this table was duplicated from, if any. A foreach cursor
    /// follows a copy of its table to the same position
    /// (`zend_array_dup_ht_iterators`); a different table re-seeds from `ip`.
    copy_src: Option<NonZeroUsize>,
    /// Rust-only identity of the current logical Zend bucket allocation.
    bucket_storage: Option<Rc<BucketStorage>>,
    /// While this table is being sorted its hash chains are gone
    /// (`HT_HASH_RESET`), so every key lookup misses (zend_hash.c:3231).
    /// Low bit: hash reset. Remaining bits: log2 of Zend's bucket capacity.
    /// Capacity is tracked independently of Vec's allocator/realloc behavior.
    storage_flags: Cell<u8>,
}

impl Clone for ZArray {
    /// `zend_array_dup`: a reference held only by the table being copied is
    /// unwrapped, unless it points at this table (`$a[] = &$a`). That
    /// self-reference is shared so a later write through it is visible in
    /// every copy (bug #69376).
    fn clone(&self) -> ZArray {
        let source = self as *const ZArray;
        ZArray {
            data: self
                .data
                .iter()
                .map(|b| Bucket {
                    key: ArraySlot::new(b.key.clone()),
                    val: ArraySlot::new(dup_bucket_val(source, &b.val)),
                })
                .collect(),
            index: self.index.clone(),
            n_live: self.n_live,
            packed: self.packed,
            next_free: self.next_free,
            ip: self.ip,
            generation: self.generation,
            foreach_offset: self.foreach_offset,
            foreach_epoch: self.foreach_epoch,
            iter_id: self.iter_id,
            shrink_gen: self.shrink_gen,
            shrink_to: self.shrink_to,
            splice_gen: self.splice_gen,
            splice_map: self.splice_map.clone(),
            copy_src: NonZeroUsize::new(source as usize),
            bucket_storage: None,
            storage_flags: Cell::new(self.storage_flags.get() & !1),
        }
    }
}

fn unshare_ref(v: &Zval) -> Zval {
    dup_bucket_val(std::ptr::null(), v)
}

/// `zend_array_dup_value`: unwrap a reference only this table holds, but keep
/// one whose value is the table being copied.
fn dup_bucket_val(source: *const ZArray, v: &Zval) -> Zval {
    if let Zval::Ref(r) = v
        && r.refcount() == 1
    {
        let keep = !source.is_null()
            && matches!(&*r.borrow(), Zval::Arr(a) if std::ptr::eq(Rc::as_ptr(a), source));
        if !keep {
            return r.get();
        }
    }
    v.clone()
}

/// A value copied out of a bucket for a *new* table: a reference the source
/// table alone holds is unwrapped, as `zend_array_dup_value` does
/// (zend_hash.c:2314). The source keeps its reference.
pub fn unref_copy(v: &Zval) -> Zval {
    unshare_ref(v)
}

impl Default for ZArray {
    fn default() -> Self {
        ZArray::new()
    }
}

impl Drop for ZArray {
    /// Nested tables would otherwise be freed by recursive drop glue, whose
    /// per-level frame overflows the 8 MB main stack around 50k-100k nest
    /// levels (`for (...) $a = [$a];` at shutdown). Unwrap the chain
    /// iteratively instead, in the glue's order: forward within a table, a
    /// child's whole subtree before the next bucket (`zend_hash_destroy`).
    fn drop(&mut self) {
        use crate::zval::Zval as Z;
        use std::rc::Rc;
        self.bucket_storage = None;
        // no nested table: the default glue is one frame deep, so skip the
        // stack allocation (the common case)
        if !self.data.iter().any(|b| matches!(&*b.val, Z::Arr(_))) {
            return;
        }
        let mut stack: Vec<std::vec::IntoIter<Bucket>> =
            vec![std::mem::take(&mut self.data).into_iter()];
        while let Some(it) = stack.last_mut() {
            match it.next() {
                // key drops before the value, as the glue drops fields
                Some(Bucket { key: _, val }) => match val.into_inner() {
                    Z::Arr(rc) => match Rc::try_unwrap(rc) {
                        Ok(mut a) => {
                            a.index = None; // the table dies before its buckets
                            let data = std::mem::take(&mut a.data);
                            drop(a);
                            stack.push(data.into_iter());
                        }
                        Err(rc2) => drop(rc2), // shared: cannot recurse
                    },
                    v => drop(v),
                },
                None => {
                    stack.pop();
                }
            }
        }
    }
}

/// `zend_hash_iterators_lower_pos` for the single cursor `at`.
fn splice_lower(at: usize, start: usize, n_used: usize) -> usize {
    if at >= start && at < n_used {
        at
    } else {
        n_used
    }
}

/// Delete one bucket the way `_zend_hash_packed_del_val` does, including the
/// tail clamp of a cursor that sat on the discarded end.
fn splice_del(undef: &mut [bool], idx: usize, n_used: &mut usize, iter_at: &mut usize) {
    undef[idx] = true;
    if *n_used > 0 && *n_used - 1 == idx {
        *n_used -= 1;
        while *n_used > 0 && undef[*n_used - 1] {
            *n_used -= 1;
        }
        if *iter_at > *n_used {
            *iter_at = *n_used;
        }
    }
}

fn splice_map_one(
    data: &[Bucket],
    packed: bool,
    start: usize,
    offset: i64,
    length: i64,
    repl: usize,
    ret_used: bool,
) -> u32 {
    let orig_n = data.len();
    let mut undef: Vec<bool> = data.iter().map(|b| b.val.is_undef()).collect();
    let mut n_used = orig_n;
    let mut iter_at = start;
    let mut local = splice_lower(iter_at, 0, n_used);
    let mut pos: i64 = 0;
    let mut idx = 0;

    while pos < offset && idx < n_used {
        if !undef[idx] {
            if idx == local {
                if idx as i64 != pos {
                    iter_at = pos as usize;
                }
                local = splice_lower(iter_at, local + 1, n_used);
            }
            pos += 1;
        }
        idx += 1;
    }

    if ret_used {
        while pos - offset < length && idx < n_used {
            if !undef[idx] {
                pos += 1;
                splice_del(&mut undef, idx, &mut n_used, &mut iter_at);
                if packed && idx == local {
                    iter_at = (offset + length) as usize;
                    local = splice_lower(iter_at, local + 1, n_used);
                }
            }
            idx += 1;
        }
    } else {
        let mut pos2 = pos;
        while pos2 - offset < length && idx < n_used {
            if !undef[idx] {
                pos2 += 1;
                splice_del(&mut undef, idx, &mut n_used, &mut iter_at);
                if packed && idx == local {
                    iter_at = (offset + length) as usize;
                    local = splice_lower(iter_at, local + 1, n_used);
                }
            }
            idx += 1;
        }
    }
    if !packed {
        local = splice_lower(iter_at, local, n_used);
    }

    pos += repl as i64;

    while idx < n_used {
        if !undef[idx] {
            if idx == local {
                if idx as i64 != pos {
                    iter_at = pos as usize;
                }
                local = splice_lower(iter_at, local + 1, n_used);
            }
            pos += 1;
        }
        idx += 1;
    }
    iter_at as u32
}

impl ZArray {
    pub fn new() -> ZArray {
        ZArray {
            data: Vec::new(),
            index: None,
            n_live: 0,
            packed: 1,
            next_free: None,
            ip: 0,
            generation: 0,
            foreach_offset: 0,
            foreach_epoch: 0,
            iter_id: next_table_id(),
            shrink_gen: 0,
            shrink_to: 0,
            splice_gen: 0,
            splice_map: Vec::new(),
            copy_src: None,
            bucket_storage: None,
            storage_flags: Cell::new(3 << 1),
        }
    }

    pub fn with_capacity(n: usize) -> ZArray {
        let mut a = ZArray::new();
        a.data = Vec::with_capacity(n);
        a.set_bucket_capacity(n.max(8));
        a
    }

    /// A packed list `[v0, v1, ...]`.
    pub fn from_list(vals: Vec<Zval>) -> ZArray {
        let n = vals.len();
        let data: Vec<Bucket> = vals
            .into_iter()
            .enumerate()
            .map(|(i, v)| Bucket {
                key: ArraySlot::new(Key::Int(i as i64)),
                val: ArraySlot::new(v),
            })
            .collect();
        ZArray {
            data,
            index: None,
            n_live: n as u32,
            packed: 1,
            next_free: if n > 0 { Some(n as i64) } else { None },
            ip: 0,
            generation: 0,
            foreach_offset: 0,
            foreach_epoch: 0,
            iter_id: next_table_id(),
            shrink_gen: 0,
            shrink_to: 0,
            splice_gen: 0,
            splice_map: Vec::new(),
            copy_src: None,
            bucket_storage: None,
            storage_flags: Cell::new(Self::capacity_shift(n.max(8)) << 1),
        }
    }

    fn capacity_shift(capacity: usize) -> u8 {
        (usize::BITS - (capacity.max(8) - 1).leading_zeros()) as u8
    }

    fn bucket_capacity(&self) -> usize {
        1usize
            .checked_shl((self.storage_flags.get() >> 1) as u32)
            .unwrap_or(usize::MAX)
    }

    fn set_bucket_capacity(&self, capacity: usize) {
        self.storage_flags
            .set((Self::capacity_shift(capacity) << 1) | (self.storage_flags.get() & 1));
    }

    fn grow_bucket_capacity(&mut self, required: usize) {
        if required > self.bucket_capacity() {
            self.bucket_storage = None;
            self.set_bucket_capacity(required);
        }
    }

    /// Capture storage/offset without adding a PHP value, key or table owner.
    pub(crate) fn bucket_token(&mut self, position: usize) -> BucketToken {
        assert!(self.bucket_is_addressable(position));
        let storage = self.bucket_storage.get_or_insert_with(|| {
            let _metadata = crate::mem::pause();
            Rc::new(BucketStorage)
        });
        BucketToken {
            storage: Rc::downgrade(storage),
            position,
        }
    }

    fn token_position(&self, token: &BucketToken) -> Option<usize> {
        let current = self.bucket_storage.as_ref()?;
        let captured = token.storage.upgrade()?;
        (Rc::ptr_eq(current, &captured) && self.bucket_is_addressable(token.position))
            .then_some(token.position)
    }

    fn bucket_is_addressable(&self, position: usize) -> bool {
        let Some(bucket) = self.data.get(position) else {
            return false;
        };
        // A mixed bucket temporarily taken for mutation still belongs to its
        // hash chain even while its value is Undef. Actual deletion removes
        // that chain entry. Restoring a taken value must not look like writing
        // a deleted bucket, or every nested dynamic-property write is lost.
        !bucket.val.is_undef()
            || self.index.as_ref().is_some_and(|index| {
                index
                    .find(hash_key(&bucket.key), |&p| p as usize == position)
                    .is_some()
            })
    }

    pub(crate) fn bucket_value(&self, token: &BucketToken) -> Option<&Zval> {
        let position = self.token_position(token)?;
        Some(&self.data[position].val)
    }

    pub(crate) fn bucket_value_mut(&mut self, token: &BucketToken) -> Option<&mut Zval> {
        let position = self.token_position(token)?;
        Some(self.data[position].val.exclusive_mut())
    }

    /// `zend_hash_sort_internal`: hash chains are unusable until the sort
    /// finishes and `zend_hash_rehash` runs, so lookups miss meanwhile.
    pub fn set_hash_reset(&self, on: bool) {
        self.storage_flags
            .set((self.storage_flags.get() & !1) | u8::from(on));
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.n_live as usize
    }

    /// Fast packed-array element read without key hashing or refcounting.
    #[cfg(feature = "jit")]
    #[inline]
    pub(crate) fn jit_packed_get(&self, idx: usize) -> Option<&Zval> {
        if self.index.is_none() {
            self.data.get(idx).map(|b| &b.val)
        } else {
            None
        }
    }

    /// Fast packed-array element mutable slot for in-place scalar overwrite.
    #[cfg(feature = "jit")]
    #[inline]
    pub(crate) fn jit_packed_get_mut(&mut self, idx: usize) -> Option<&mut Zval> {
        if self.index.is_none() {
            self.data.get_mut(idx).map(|b| &mut b.val)
        } else {
            None
        }
    }

    /// Fast dense-packed `$arr[] = v` append without hash lookup or conversion.
    /// Returns `false` if the array is not dense-packed or `next_free` would overflow `i64::MAX`.
    #[cfg(feature = "jit")]
    #[inline]
    pub(crate) fn jit_packed_push(&mut self, v: Zval) -> bool {
        let k = self.next_free.unwrap_or(0);
        if self.index.is_none() && k >= 0 && (k as usize) == self.data.len() && k < i64::MAX {
            self.data.push(Bucket {
                key: Key::Int(k),
                val: v,
            });
            self.next_free = Some(k + 1);
            self.n_live += 1;
            true
        } else {
            false
        }
    }

    /// Checked integer sum over a packed `ZArray` (`array_sum`).
    /// Returns `None` on non-packed array, non-int element, or signed `i64` overflow.
    #[cfg(feature = "jit")]
    #[inline]
    pub(crate) fn jit_packed_sum_int(&self) -> Option<i64> {
        if self.index.is_some() {
            return None;
        }
        let mut acc = 0i64;
        for b in &self.data {
            match &b.val {
                Zval::Long(n) => acc = acc.checked_add(*n)?,
                Zval::Undef => {}
                _ => return None,
            }
        }
        Some(acc)
    }

    /// Float sum over a non-empty packed `ZArray` (`array_sum`).
    /// Empty arrays return `None` so the interpreter returns PHP's `int(0)`.
    #[cfg(feature = "jit")]
    #[inline]
    pub(crate) fn jit_packed_sum_float(&self) -> Option<f64> {
        if self.index.is_some() || self.n_live == 0 {
            return None;
        }
        let mut acc = 0.0f64;
        for b in &self.data {
            match &b.val {
                Zval::Double(d) => acc += *d,
                Zval::Undef => {}
                _ => return None,
            }
        }
        Some(acc)
    }

    /// Precompute the internal string-key hash at JIT compile time.
    #[cfg(feature = "jit")]
    #[inline]
    pub(crate) fn jit_hash_bytes(k: &[u8]) -> u64 {
        hash_bytes(k)
    }

    /// Fast associative-array lookup using a compile-time precomputed key hash.
    #[cfg(feature = "jit")]
    #[inline]
    pub(crate) fn jit_get_str_hashed(&self, k: &[u8], h: u64) -> Option<&Zval> {
        if self.hash_reset.get() {
            return None;
        }
        let ix = self.index.as_ref()?;
        let data = &self.data;
        ix.find(
            h,
            |&p| matches!(&data[p as usize].key, Key::Str(s) if s.as_bytes() == k),
        )
        .map(|&p| &data[p as usize].val)
    }

    /// Fast mutable associative-array lookup using a compile-time precomputed key hash.
    #[cfg(feature = "jit")]
    #[inline]
    pub(crate) fn jit_get_str_hashed_mut(&mut self, k: &[u8], h: u64) -> Option<&mut Zval> {
        if self.hash_reset.get() {
            return None;
        }
        let ix = self.index.as_ref()?;
        let data = &self.data;
        let pos = ix
            .find(
                h,
                |&p| matches!(&data[p as usize].key, Key::Str(s) if s.as_bytes() == k),
            )
            .copied()? as usize;
        Some(&mut self.data[pos].val)
    }

    /// True when the array is packed with no tombstone holes (`data[0..len]` maps keys `0..len`).
    #[cfg(feature = "jit")]
    #[inline]
    pub(crate) fn is_dense_packed(&self) -> bool {
        self.index.is_none() && (self.n_live as usize) == self.data.len()
    }

    /// Infer the scalar element type of a non-empty packed array from its first live slot.
    #[cfg(feature = "jit")]
    pub(crate) fn jit_packed_sample_scalar(&self) -> Option<crate::jit::ScalarTy> {
        if self.index.is_some() || self.n_live == 0 {
            return None;
        }
        for b in &self.data {
            if !b.val.is_undef() {
                return crate::jit::ScalarTy::from_zval(&b.val);
            }
        }
        None
    }
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.n_live == 0
    }
    /// The key the next `[]` append would use.
    pub fn next_index(&self) -> i64 {
        self.next_free.unwrap_or(0)
    }
    pub fn generation(&self) -> u32 {
        self.generation
    }
    pub fn foreach_epoch(&self) -> u32 {
        self.foreach_epoch
    }
    pub fn foreach_offset(&self) -> i64 {
        self.foreach_offset
    }
    pub fn iter_id(&self) -> u64 {
        self.iter_id
    }
    pub fn copy_src(&self) -> Option<usize> {
        self.copy_src.map(NonZeroUsize::get)
    }
    pub fn shrink_gen(&self) -> u32 {
        self.shrink_gen
    }
    pub fn shrink_to(&self) -> u32 {
        self.shrink_to
    }
    pub fn splice_gen(&self) -> u32 {
        self.splice_gen
    }
    pub fn splice_map(&self) -> &[u32] {
        &self.splice_map
    }
    /// Keep the table's identity across an in-place rebuild (a sort): the
    /// HashTable stays the same object, only bucket positions move, so a
    /// foreach cursor relocates instead of restarting (Zend/zend_hash.c:3250).
    pub fn inherit_identity(&mut self, old: &ZArray) {
        if self.is_packed() == old.is_packed() {
            self.bucket_storage = old.bucket_storage.clone();
        } else {
            self.bucket_storage = None;
        }
        self.set_bucket_capacity(old.bucket_capacity());
        self.iter_id = old.iter_id;
        self.generation = old.generation.wrapping_add(1);
        self.foreach_offset = old.foreach_offset;
        self.foreach_epoch = old.foreach_epoch;
        self.shrink_gen = old.shrink_gen;
        self.shrink_to = old.shrink_to;
        self.splice_gen = old.splice_gen;
        self.splice_map.clone_from(&old.splice_map);
    }
    /// A function replaced the whole table in place: hand out a new identity
    /// and reset the internal pointer, as php_splice does.
    pub fn bump_iter_id(&mut self) {
        self.bucket_storage = None;
        self.iter_id = next_table_id();
        self.ip = 0;
    }
    pub fn rebuilt_with_foreach_offset(&self, mut out: ZArray, offset: i64) -> ZArray {
        out.generation = self.generation.wrapping_add(1);
        out.foreach_offset = self.foreach_offset + offset;
        out.foreach_epoch = self.foreach_epoch.wrapping_add(1);
        out.iter_id = self.iter_id;
        out.shrink_gen = self.shrink_gen;
        out.shrink_to = self.shrink_to;
        out.splice_gen = self.splice_gen;
        out.splice_map.clone_from(&self.splice_map);
        out
    }
    pub fn is_packed(&self) -> bool {
        self.index.is_none()
    }

    /// Keep this table's identity across `php_splice`'s in-place rebuild and
    /// publish the cursor remap. A reassigned variable is a different table
    /// and does not come through here.
    pub fn note_splice(&mut self, old: &ZArray, map: Vec<u32>) {
        self.iter_id = old.iter_id;
        self.generation = old.generation.wrapping_add(1);
        self.foreach_offset = old.foreach_offset;
        self.foreach_epoch = old.foreach_epoch;
        self.shrink_gen = old.shrink_gen;
        self.shrink_to = old.shrink_to;
        self.splice_gen = old.splice_gen.wrapping_add(1);
        self.splice_map = map;
        self.ip = 0;
    }

    /// Where each foreach cursor bucket index lands after `php_splice`
    /// (ext/standard/array.c). `offset`/`length` are already clamped to the
    /// live-element count. One cursor: a second cursor on the same table can
    /// be rewritten again when the first lands on its index, which this map
    /// does not model.
    pub fn splice_cursor_map(
        &self,
        offset: i64,
        length: i64,
        repl: usize,
        ret_used: bool,
    ) -> Vec<u32> {
        let n = self.data.len();
        let packed = self.index.is_none();
        let mut map = Vec::with_capacity(n + 1);
        for start in 0..=n {
            map.push(splice_map_one(
                &self.data, packed, start, offset, length, repl, ret_used,
            ));
        }
        map
    }

    /// Force hash mode: `unserialize()` can never produce a packed array
    /// (var_unserializer.re calls `zend_hash_real_init_mixed`).
    pub fn make_hash(&mut self) {
        self.to_hash();
    }

    // ---- lookup -----------------------------------------------------------

    #[inline]
    pub fn find_pos(&self, k: &Key) -> Option<usize> {
        if self.storage_flags.get() & 1 != 0 {
            return None;
        }
        match &self.index {
            None => match k {
                Key::Int(i) if *i >= 0 && (*i as usize) < self.data.len() => {
                    let p = *i as usize;
                    if self.data[p].val.is_undef() {
                        None
                    } else {
                        Some(p)
                    }
                }
                _ => None,
            },
            Some(ix) => {
                let h = hash_key(k);
                let data = &self.data;
                ix.find(h, |&p| *data[p as usize].key == *k)
                    .map(|&p| p as usize)
            }
        }
    }

    pub fn find_str_pos(&self, k: &[u8]) -> Option<usize> {
        if self.storage_flags.get() & 1 != 0 {
            return None;
        }
        let ix = self.index.as_ref()?;
        let h = hash_bytes(k);
        let data = &self.data;
        ix.find(
            h,
            |&p| matches!(&*data[p as usize].key, Key::Str(s) if s.as_bytes() == k),
        )
        .map(|&p| p as usize)
    }

    #[inline]
    pub fn get(&self, k: &Key) -> Option<&Zval> {
        self.find_pos(k).map(|p| &*self.data[p].val)
    }
    #[inline]
    pub fn get_int(&self, i: i64) -> Option<&Zval> {
        self.get(&Key::Int(i))
    }
    /// Exact string-key lookup (no numeric normalization).
    pub fn get_str(&self, k: &[u8]) -> Option<&Zval> {
        self.find_str_pos(k).map(|p| &*self.data[p].val)
    }

    /// Inspect a value without exporting a borrow of the bucket. Only return
    /// copied queries or explicitly owned values. The closure must not invoke
    /// PHP or run displaced-value cleanup; cleanup belongs after the query returns.
    ///
    /// A bucket reference cannot escape, even while this array is immutable:
    /// ```compile_fail
    /// use php_engine::array::{Key, ZArray};
    /// let array = ZArray::new();
    /// let escaped = array.query(&Key::Int(0), |value| value);
    /// ```
    #[inline]
    pub fn query<R>(&self, key: &Key, query: impl FnOnce(&Zval) -> R) -> Option<R> {
        self.get(key).map(query)
    }

    #[inline]
    pub fn query_int<R>(&self, key: i64, query: impl FnOnce(&Zval) -> R) -> Option<R> {
        self.query(&Key::Int(key), query)
    }

    /// Exact string-key query (no numeric normalization); see `Self::query`.
    #[inline]
    pub fn query_str<R>(&self, key: &[u8], query: impl FnOnce(&Zval) -> R) -> Option<R> {
        self.get_str(key).map(query)
    }

    pub fn contains_key(&self, k: &Key) -> bool {
        self.find_pos(k).is_some()
    }
    #[inline]
    pub fn get_mut(&mut self, k: &Key) -> Option<&mut Zval> {
        let p = self.find_pos(k)?;
        Some(self.data[p].val.exclusive_mut())
    }
    pub fn get_str_mut(&mut self, k: &[u8]) -> Option<&mut Zval> {
        let p = self.find_str_pos(k)?;
        Some(self.data[p].val.exclusive_mut())
    }

    // ---- insertion ----------------------------------------------------------

    fn bump_next_free(&mut self, i: i64) {
        if i >= self.next_free.unwrap_or(i64::MIN) {
            self.next_free = Some(if i < i64::MAX { i + 1 } else { i64::MAX });
        }
    }

    fn to_hash(&mut self) {
        if self.index.is_some() {
            return;
        }
        self.bucket_storage = None;
        // drop holes while converting (zend_hash_packed_to_hash keeps
        // them, but positions of live elements keep their relative order)
        let had_holes = self.n_live as usize != self.data.len();
        if had_holes {
            // the pointer denotes a live element, not the hole it may sit on
            let ip_key = self
                .data
                .get(self.valid_pos(self.ip as usize))
                .map(|b| b.key.clone());
            self.data.retain(|b| !b.val.is_undef());
            self.generation = self.generation.wrapping_add(1);
            self.ip = match ip_key {
                Some(k) => self
                    .data
                    .iter()
                    .position(|b| *b.key == k)
                    .unwrap_or(self.data.len()) as u32,
                None => self.data.len() as u32,
            };
        }
        let mut ix = HashTable::with_capacity(self.data.len().max(8));
        for (p, b) in self.data.iter().enumerate() {
            ix.insert_unique(hash_key(&b.key), p as u32, |_| 0);
        }
        // rehash closure above is never called because capacity suffices
        self.index = Some(ix);
        self.packed = 0;
    }

    fn maybe_compact(&mut self) {
        // zend_hash_do_fresize: only a full table is compacted/resized. A
        // compaction reuses the buffer; growth allocates another buffer.
        if self.data.len() >= self.bucket_capacity() {
            let live = self.n_live as usize;
            if self.data.len() > live + (live >> 5) {
                self.compact();
            } else {
                self.grow_bucket_capacity(self.data.len().saturating_add(1));
            }
        }
    }

    /// Remove tombstones (`zend_hash_rehash`), keeping the internal pointer.
    pub fn compact(&mut self) {
        if self.n_live as usize == self.data.len() {
            return;
        }
        let ip = self.ip as usize;
        let mut new_ip = None;
        let mut out = Vec::with_capacity(self.n_live as usize);
        for (p, b) in std::mem::take(&mut self.data).into_iter().enumerate() {
            if p >= ip && new_ip.is_none() && !b.val.is_undef() {
                new_ip = Some(out.len());
            }
            if !b.val.is_undef() {
                out.push(b);
            }
        }
        self.ip = new_ip.unwrap_or(out.len()) as u32;
        self.data = out;
        self.generation = self.generation.wrapping_add(1);
        if self.index.is_some() {
            let storage = self.bucket_storage.take();
            self.index = None;
            self.to_hash();
            self.bucket_storage = storage;
        }
    }

    fn hash_insert_new(&mut self, key: Key, val: Zval) -> usize {
        self.maybe_compact();
        let p = self.data.len();
        let h = hash_key(&key);
        self.data.push(Bucket {
            key: ArraySlot::new(key),
            val: ArraySlot::new(val),
        });
        let data = &self.data;
        self.index
            .as_mut()
            .unwrap()
            .insert_unique(h, p as u32, |&q| hash_key(&data[q as usize].key));
        self.n_live += 1;
        p
    }

    /// Insert or overwrite; returns the slot.
    pub fn set(&mut self, k: Key, v: Zval) -> &mut Zval {
        let p = self.lookup_or_insert(k, Zval::Null).0;
        let slot = self.data[p].val.exclusive_mut();
        *slot = v;
        slot
    }

    /// Find `k`, inserting `default` at the end when missing. Returns the
    /// position and whether it was inserted.
    pub fn lookup_or_insert(&mut self, k: Key, default: Zval) -> (usize, bool) {
        if let Some(p) = self.find_pos(&k) {
            return (p, false);
        }
        if let Key::Int(i) = k {
            self.bump_next_free(i);
            if self.index.is_none() && i >= 0 {
                let len = self.data.len() as i64;
                if i == len || (i > len && i - len <= 8 && i <= 2 * len + 8) {
                    self.grow_bucket_capacity((i as usize).saturating_add(1));
                    while (self.data.len() as i64) < i {
                        let hole = self.data.len() as i64;
                        self.data.push(Bucket {
                            key: ArraySlot::new(Key::Int(hole)),
                            val: ArraySlot::new(Zval::Undef),
                        });
                    }
                    self.data.push(Bucket {
                        key: ArraySlot::new(Key::Int(i)),
                        val: ArraySlot::new(default),
                    });
                    self.n_live += 1;
                    return (self.data.len() - 1, true);
                }
            }
        }
        self.to_hash();
        (self.hash_insert_new(k, default), true)
    }

    /// `$a[] = v` (`zend_hash_next_index_insert`). `None` when the next
    /// index is already occupied (ZEND_LONG_MAX was used).
    pub fn push(&mut self, v: Zval) -> Option<&mut Zval> {
        let k = self.next_index();
        let (p, inserted) = self.lookup_or_insert(Key::Int(k), Zval::Null);
        if !inserted {
            return None;
        }
        let slot = self.data[p].val.exclusive_mut();
        *slot = v;
        Some(slot)
    }

    pub fn entry_at_pos_mut(&mut self, p: usize) -> &mut Zval {
        self.data[p].val.exclusive_mut()
    }

    // ---- removal ------------------------------------------------------------

    pub fn remove(&mut self, k: &Key) -> Option<Zval> {
        let p = self.find_pos(k)?;
        Some(self.remove_at(p))
    }

    pub fn remove_at(&mut self, p: usize) -> Zval {
        if let Some(ix) = &mut self.index {
            let h = hash_key(&self.data[p].key);
            if let Ok(e) = ix.find_entry(h, |&q| q as usize == p) {
                e.remove();
            }
        }
        let old = self.data[p].val.replace(Zval::Undef);
        self.n_live -= 1;
        // the internal pointer moves past a deleted current element
        if self.ip as usize == p {
            let mut q = p + 1;
            while q < self.data.len() && self.data[q].val.is_undef() {
                q += 1;
            }
            self.ip = q as u32;
        }
        // trailing tombstones are trimmed (nNumUsed shrinks)
        if p + 1 == self.data.len() {
            while let Some(b) = self.data.last() {
                if !b.val.is_undef() {
                    break;
                }
                self.data.pop();
            }
            if self.ip as usize > self.data.len() {
                self.ip = self.data.len() as u32;
            }
            // `zend_hash_iterators_clamp_max`: a cursor one past the old end
            // follows nNumUsed down, so the element appended next is visited
            self.shrink_to = self.data.len() as u32;
            self.shrink_gen = self.shrink_gen.wrapping_add(1);
        }
        old
    }

    pub fn clear(&mut self) {
        *self = ZArray::new();
    }

    // ---- iteration --------------------------------------------------------

    /// Collect owned/scalar entry projections in table order without exporting
    /// bucket or key borrows. This keeps existing snapshot allocation and PHP
    /// copies explicit. As with `Self::query`, the projection must not call PHP
    /// or run displaced-value cleanup.
    ///
    /// ```compile_fail
    /// use php_engine::array::ZArray;
    /// let array = ZArray::new();
    /// let escaped = array.map_entries(|key, value| (key, value));
    /// ```
    #[inline]
    pub fn map_entries<R>(&self, mut project: impl FnMut(&Key, &Zval) -> R) -> Vec<R> {
        self.iter()
            .map(|(key, value)| project(key, value))
            .collect()
    }

    pub fn iter(&self) -> impl DoubleEndedIterator<Item = (&Key, &Zval)> {
        self.data
            .iter()
            .filter(|b| !b.val.is_undef())
            .map(|b| (&*b.key, &*b.val))
    }
    pub fn iter_mut(&mut self) -> impl Iterator<Item = (&Key, &mut Zval)> {
        self.data
            .iter_mut()
            .filter(|b| !b.val.is_undef())
            .map(|b| (&*b.key, b.val.exclusive_mut()))
    }
    pub fn keys(&self) -> impl Iterator<Item = &Key> {
        self.iter().map(|(k, _)| k)
    }
    pub fn values(&self) -> impl DoubleEndedIterator<Item = &Zval> {
        self.iter().map(|(_, v)| v)
    }
    pub fn values_mut(&mut self) -> impl Iterator<Item = &mut Zval> {
        self.iter_mut().map(|(_, v)| v)
    }
    pub fn first(&self) -> Option<(&Key, &Zval)> {
        self.iter().next()
    }
    pub fn last(&self) -> Option<(&Key, &Zval)> {
        self.iter().next_back()
    }

    /// Number of bucket positions (including tombstones): `nNumUsed`.
    #[inline]
    pub fn used(&self) -> usize {
        self.data.len()
    }
    /// Live entries with bucket index `< at`, then the rest, in table order.
    pub fn split_at_bucket(&self, at: usize) -> (Vec<(Key, Zval)>, Vec<(Key, Zval)>) {
        let mut early = Vec::new();
        let mut late = Vec::new();
        for (i, b) in self.data.iter().enumerate() {
            if b.val.is_undef() {
                continue;
            }
            let item = (b.key.clone(), b.val.clone());
            if i < at {
                early.push(item);
            } else {
                late.push(item);
            }
        }
        (early, late)
    }
    /// First live position at or after `p` (or `used()`).
    #[inline]
    pub fn valid_pos(&self, mut p: usize) -> usize {
        while p < self.data.len() && self.data[p].val.is_undef() {
            p += 1;
        }
        p
    }
    /// Last live position strictly before `p`.
    pub fn prev_pos(&self, p: usize) -> Option<usize> {
        let mut q = p.min(self.data.len());
        while q > 0 {
            q -= 1;
            if !self.data[q].val.is_undef() {
                return Some(q);
            }
        }
        None
    }
    #[inline]
    pub fn entry_at(&self, p: usize) -> Option<(&Key, &Zval)> {
        self.data
            .get(p)
            .filter(|b| !b.val.is_undef())
            .map(|b| (&*b.key, &*b.val))
    }
    #[inline]
    pub fn entry_at_mut(&mut self, p: usize) -> Option<(&Key, &mut Zval)> {
        self.data
            .get_mut(p)
            .filter(|b| !b.val.is_undef())
            .map(|b| (&*b.key, b.val.exclusive_mut()))
    }

    /// Read stable versions without copying PHP owners. The containing array
    /// must remain alive and exclusively borrowed for this transitional API.
    ///
    /// ```compile_fail
    /// use php_engine::{array::ZArray, zval::Zval};
    /// let mut array = ZArray::from_list(vec![Zval::Long(1)]);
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
    pub fn read_entry_at(&mut self, p: usize) -> Option<EntryRead<'_>> {
        let bucket = self.data.get_mut(p).filter(|b| !b.val.is_undef())?;
        Some(EntryRead {
            key: bucket.key.read(),
            value: bucket.val.read(),
            owner: PhantomData,
        })
    }

    // ---- internal pointer (current/next/reset/end) --------------------------

    pub fn ip(&self) -> usize {
        self.valid_pos(self.ip as usize)
    }
    pub fn set_ip(&mut self, p: usize) {
        self.ip = p as u32;
    }
    pub fn reset_ip(&mut self) {
        self.ip = self.valid_pos(0) as u32;
    }
    pub fn end_ip(&mut self) {
        self.ip = self.prev_pos(self.data.len()).unwrap_or(self.data.len()) as u32;
    }

    // ---- misc ---------------------------------------------------------------

    /// `zend_array_is_list`.
    pub fn is_list(&self) -> bool {
        let mut i = 0i64;
        for (k, _) in self.iter() {
            if *k != Key::Int(i) {
                return false;
            }
            i += 1;
        }
        true
    }

    /// Rebuild from (key, value) pairs in order (sorting helpers).
    pub fn from_entries(entries: Vec<(Key, Zval)>) -> ZArray {
        let mut a = ZArray::with_capacity(entries.len());
        for (k, v) in entries {
            a.set(k, v);
        }
        a
    }

    /// Take all live entries out, leaving the array empty.
    pub fn take_entries(&mut self) -> Vec<(Key, Zval)> {
        let data = std::mem::take(&mut self.data);
        let (
            generation,
            foreach_offset,
            foreach_epoch,
            iter_id,
            shrink_gen,
            shrink_to,
            splice_gen,
            splice_map,
        ) = (
            self.generation,
            self.foreach_offset,
            self.foreach_epoch,
            self.iter_id,
            self.shrink_gen,
            self.shrink_to,
            self.splice_gen,
            std::mem::take(&mut self.splice_map),
        );
        *self = ZArray::new();
        self.generation = generation;
        self.foreach_offset = foreach_offset;
        self.foreach_epoch = foreach_epoch;
        self.iter_id = iter_id;
        self.shrink_gen = shrink_gen;
        self.shrink_to = shrink_to;
        self.splice_gen = splice_gen;
        self.splice_map = splice_map;
        data.into_iter()
            .filter(|b| !b.val.is_undef())
            .map(|b| (b.key.into_inner(), b.val.into_inner()))
            .collect()
    }

    /// Reset `nNextFreeElement` after renumbering (array_values-like ops).
    pub fn set_next_free(&mut self, n: i64) {
        self.next_free = if n == 0 && self.n_live == 0 {
            None
        } else {
            Some(n)
        };
    }
}

impl std::iter::FromIterator<Zval> for ZArray {
    fn from_iter<I: IntoIterator<Item = Zval>>(it: I) -> Self {
        ZArray::from_list(it.into_iter().collect())
    }
}

impl std::iter::FromIterator<(Key, Zval)> for ZArray {
    fn from_iter<I: IntoIterator<Item = (Key, Zval)>>(it: I) -> Self {
        let mut a = ZArray::new();
        for (k, v) in it {
            a.set(k, v);
        }
        a
    }
}

#[cfg(target_pointer_width = "64")]
const _: () = {
    assert!(size_of::<ZArray>() == 160);
    assert!(size_of::<Bucket>() == 32);
    assert!(size_of::<ArraySlot<Key>>() == 16);
    assert!(size_of::<ArraySlot<Zval>>() == 16);
};

#[cfg(test)]
mod entry_read_tests {
    use super::*;
    use crate::zval::ZRef;

    #[test]
    fn promotion_does_not_charge_php_heap_or_copy_nested_array_owner() {
        crate::mem::calibrate();
        let base = crate::mem::usage_now();
        let child = Rc::new(ZArray::from_list(vec![Zval::Long(1)]));
        let mut array = ZArray::from_list(vec![Zval::Arr(child.clone())]);
        let before = crate::mem::usage_now();
        assert!(before > base);
        let entry = array.read_entry_at(0).unwrap();
        assert_eq!(crate::mem::usage_now(), before);
        assert_eq!(Rc::strong_count(&child), 2);
        assert!(matches!(entry.value(), Zval::Arr(a) if Rc::ptr_eq(a, &child)));
        drop(entry);
        drop(array);
        assert_eq!(Rc::strong_count(&child), 1);
    }

    #[test]
    fn versions_preserve_php_owners_and_reuse_metadata() {
        let key = ZStr::from_slice(b"owned-key");
        let reference = ZRef::new(Zval::Long(1));
        let mut array = ZArray::new();
        array.set(Key::Str(key.clone()), Zval::Ref(reference.clone()));
        let (entry, allocated) = crate::mem::measure_untracked(|| array.read_entry_at(0).unwrap());
        assert!(allocated > 0);
        assert_eq!(key.rc_count(), 2);
        assert_eq!(reference.refcount(), 2);
        assert!(matches!(entry.key(), Key::Str(k) if ZStr::ptr_eq(k, &key)));
        assert!(matches!(entry.value(), Zval::Ref(r) if ZRef::ptr_eq(r, &reference)));
        drop(entry);
        let (entry, allocated) = crate::mem::measure_untracked(|| array.read_entry_at(0).unwrap());
        assert_eq!(allocated, 0);
        drop(entry);
        assert_eq!(key.rc_count(), 2);
        assert_eq!(reference.refcount(), 2);

        // A PHP array copy duplicates the payload owners, even if the source
        // has already promoted its storage for a Rust read.
        let copy = array.clone();
        assert_eq!(key.rc_count(), 3);
        assert_eq!(reference.refcount(), 3);
        drop(copy);
        let entries = array.take_entries();
        assert_eq!(key.rc_count(), 2);
        assert_eq!(reference.refcount(), 2);
        drop(entries);
        assert_eq!(key.rc_count(), 1);
        assert_eq!(reference.refcount(), 1);
    }

    #[test]
    fn promoted_entries_remain_mutable_after_read_ends() {
        let mut array = ZArray::from_list(vec![Zval::Long(1)]);
        drop(array.read_entry_at(0).unwrap());
        *array.get_mut(&Key::Int(0)).unwrap() = Zval::Long(2);
        assert!(matches!(array.get_int(0), Some(Zval::Long(2))));
        assert!(matches!(array.remove(&Key::Int(0)), Some(Zval::Long(2))));
        assert!(array.read_entry_at(0).is_none());
    }

    #[test]
    fn promoted_nested_arrays_keep_iterative_cleanup() {
        let leaf = ZRef::new(Zval::Long(1));
        let mut value = Zval::Ref(leaf.clone());
        for _ in 0..16_384 {
            let mut array = ZArray::from_list(vec![value]);
            drop(array.read_entry_at(0).unwrap());
            value = Zval::arr(array);
        }
        assert_eq!(leaf.refcount(), 2);
        drop(value);
        assert_eq!(leaf.refcount(), 1);
    }
}

#[cfg(test)]
mod bucket_token_tests {
    use super::*;

    #[test]
    fn tokens_follow_zend_buffer_growth_not_vec_reallocation() {
        let mut table = ZArray::new();
        table.set(Key::from("x"), Zval::Long(1));
        let token = table.bucket_token(0);
        for i in 0..7 {
            table.set(Key::from_bytes(format!("k{i}").as_bytes()), Zval::Long(i));
        }
        assert!(matches!(table.bucket_value(&token), Some(Zval::Long(1))));
        table.set(Key::from("grow"), Zval::Long(8));
        assert!(table.bucket_value(&token).is_none());
        assert!(table.bucket_value_mut(&token).is_none());
    }

    #[test]
    fn deleted_tail_offsets_can_be_reused_without_resurrection() {
        let mut table = ZArray::new();
        table.set(Key::from("x"), Zval::Long(1));
        let token = table.bucket_token(0);
        drop(table.remove(&Key::from("x")));
        assert!(table.bucket_value(&token).is_none());
        table.set(Key::from("replacement"), Zval::Long(2));
        assert!(matches!(table.bucket_value(&token), Some(Zval::Long(2))));
        *table.bucket_value_mut(&token).unwrap() = Zval::Long(3);
        assert!(matches!(table.get_str(b"replacement"), Some(Zval::Long(3))));
    }

    #[test]
    fn taking_a_mixed_value_does_not_delete_its_bucket() {
        let mut table = ZArray::new();
        table.set(Key::from("x"), Zval::Long(1));
        table.set(Key::from("next"), Zval::Long(2));
        let token = table.bucket_token(0);
        let taken = std::mem::replace(table.bucket_value_mut(&token).unwrap(), Zval::Undef);
        assert!(matches!(table.bucket_value(&token), Some(Zval::Undef)));
        *table.bucket_value_mut(&token).unwrap() = taken;
        assert!(matches!(table.get_str(b"x"), Some(Zval::Long(1))));
        drop(table.remove(&Key::from("x")));
        assert!(table.bucket_value(&token).is_none());
        assert!(table.bucket_value_mut(&token).is_none());
    }

    #[test]
    fn in_place_compaction_keeps_offsets_while_moving_values() {
        let mut table = ZArray::new();
        for i in 0..8 {
            table.set(Key::from_bytes(format!("k{i}").as_bytes()), Zval::Long(i));
        }
        let token = table.bucket_token(0);
        for i in 0..4 {
            drop(table.remove(&Key::from_bytes(format!("k{i}").as_bytes())));
        }
        assert!(table.bucket_value(&token).is_none());
        table.set(Key::from("new"), Zval::Long(8));
        assert_eq!(table.find_str_pos(b"k4"), Some(0));
        assert!(matches!(table.bucket_value(&token), Some(Zval::Long(4))));
    }

    #[test]
    fn copies_and_representation_changes_have_distinct_storage() {
        let mut table = ZArray::from_list(vec![Zval::Long(1)]);
        let token = table.bucket_token(0);
        let copy = table.clone();
        assert!(copy.bucket_value(&token).is_none());
        assert!(matches!(table.bucket_value(&token), Some(Zval::Long(1))));
        assert_eq!(copy.copy_src(), Some(std::ptr::from_ref(&table) as usize));
        table.set(Key::from("mixed"), Zval::Long(2));
        assert!(table.bucket_value(&token).is_none());
    }

    #[test]
    fn token_metadata_preserves_php_owners_and_charges() {
        let reference = crate::zval::ZRef::new(Zval::Long(1));
        crate::mem::calibrate();
        let mut table = ZArray::new();
        table.set(Key::from("x"), Zval::Ref(reference.clone()));
        let charged = crate::mem::usage_now();
        assert!(charged > 0);
        let token = table.bucket_token(0);
        assert_eq!(crate::mem::usage_now(), charged);
        assert_eq!(reference.refcount(), 2);
        table.clear();
        assert_eq!(reference.refcount(), 1);
        assert!(table.bucket_value(&token).is_none());
        assert!(crate::mem::usage_now() < charged);
    }

    #[test]
    fn same_representation_sort_reuses_storage_but_clear_retires_it() {
        let mut table = ZArray::new();
        table.set(Key::from("a"), Zval::Long(1));
        table.set(Key::from("b"), Zval::Long(2));
        let token = table.bucket_token(0);
        let mut sorted = ZArray::from_entries(vec![
            (Key::from("b"), Zval::Long(2)),
            (Key::from("a"), Zval::Long(1)),
        ]);
        sorted.inherit_identity(&table);
        drop(table);
        assert!(matches!(sorted.bucket_value(&token), Some(Zval::Long(2))));
        drop(sorted.take_entries());
        assert!(sorted.bucket_value(&token).is_none());
    }
}
