//! `HashTable` (`hash.c`): an insertion-ordered map from int/string keys
//! to zvals, with a packed mode for list-like arrays.
//!
//! Buckets live in `data` in insertion order; deleted entries become
//! tombstones (`Zval::Undef`) until the table is compacted. In packed mode
//! `data[i]` holds key `i` (holes are tombstones) and there is no index.

#![forbid(unsafe_code)]

use std::cell::{Cell, RefCell};
use std::num::NonZeroUsize;
use std::rc::{Rc, Weak};

#[path = "array_index.rs"]
mod index;
use index::HashIndex;

use crate::array_storage::ArraySlot;
use crate::owned_vec::OwnedVec;
use crate::zval::{ZStr, Zval};

pub type BucketSplit = (Vec<(Key, Zval)>, Vec<(Key, Zval)>);

#[derive(PartialEq, Eq, Hash, Debug)]
pub enum Key {
    // As in Zval, keep the string flag range first. An inline string
    // then needs one range check even inside ArraySlot's outer enum.
    Str(ZStr),
    Int(i64),
}

impl Clone for Key {
    #[inline(always)]
    fn clone(&self) -> Self {
        match self {
            Key::Int(i) => Key::Int(*i),
            Key::Str(s) => Key::Str(s.clone()),
        }
    }
}

impl Key {
    /// `HANDLE_NUMERIC_STR`: canonical decimal integer strings become
    /// int keys ("123", "-5"; not "0123", "-0", " 1", "1.0").
    pub fn from_bytes(b: &[u8]) -> Key {
        match numeric_key(b) {
            Some(i) => Key::Int(i),
            None => Key::Str(ZStr::from_slice(b)),
        }
    }
    pub fn from_zstr(s: &ZStr) -> Key {
        match numeric_offset(s) {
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

    /// Index insertion has already cached the string hash. The table owns
    /// the key, so a later string write must detach before changing its bytes.
    #[inline]
    fn indexed_hash(&self) -> u64 {
        match self {
            Key::Int(i) => hash_int(*i),
            Key::Str(s) => s.cached_array_hash(),
        }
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

/// `_handle_numeric_str_ex`.
#[inline]
pub fn numeric_key(b: &[u8]) -> Option<i64> {
    match b.first()? {
        b'-' => numeric_digits(&b[1..], true),
        b'0'..=b'9' => numeric_digits(b, false),
        _ => None,
    }
}

// Keep decimal parsing out of the string probe in each dimension handler.
#[inline(never)]
fn numeric_digits(digits: &[u8], neg: bool) -> Option<i64> {
    if digits.is_empty() || digits.len() > 19 || (digits[0] == b'0' && (neg || digits.len() != 1)) {
        return None;
    }
    // Every 19-digit magnitude fits in u64. Validate each byte while
    // accumulating, then check the asymmetric signed bounds just once.
    let mut magnitude = 0_u64;
    for &byte in digits {
        let digit = byte.wrapping_sub(b'0');
        if digit > 9 {
            return None;
        }
        magnitude = magnitude * 10 + u64::from(digit);
    }
    if magnitude > i64::MAX as u64 + u64::from(neg) {
        return None;
    }
    let value = magnitude as i64;
    Some(if neg { value.wrapping_neg() } else { value })
}

#[inline]
const fn fold_mul(a: u64, b: u64) -> u64 {
    let r = (a as u128).wrapping_mul(b as u128);
    (r as u64) ^ ((r >> 64) as u64)
}

#[inline]
fn hash_int(i: i64) -> u64 {
    fold_mul(i as u64 ^ 0x243f_6a88_85a3_08d3, 0x9e37_79b9_7f4a_7c15)
}

// A short key and its length need only 59 bits. Keep the offset
// classification in the same cached word as the lookup hash.
const EXACT_KEY: u64 = 1 << 63;
const STRING_OFFSET: u64 = 1 << 62;
const HASH_MASK: u64 = STRING_OFFSET - 1;

#[inline(always)]
fn numeric_offset(key: &ZStr) -> Option<i64> {
    // Zero (uncached) and possible decimal prefixes still need the PHP
    // conversion rules. A write invalidates both facts with the hash.
    if key.cached_array_hash() & STRING_OFFSET != 0 {
        return None;
    }
    numeric_key(key)
}

#[inline]
pub(crate) const fn hash_bytes(bytes: &[u8]) -> u64 {
    let kind = match bytes.first() {
        Some(b'-' | b'0'..=b'9') => 0,
        _ => STRING_OFFSET,
    };
    if bytes.len() >= 8 {
        // With a single full word the loop folds away, leaving two
        // bounded loads for a field name with a partial tail.
        let hash = if bytes.len() < 16 {
            hash_word_span(bytes)
        } else {
            hash_words(bytes)
        };
        return kind | (hash & HASH_MASK);
    }
    // The length occupies bits 56..58, so trailing NULs are significant.
    // Odd multiplication modulo 2^62 and xor with a right shift are both
    // permutations. Mix the high bytes into the low index bits without
    // losing any information, then mark the result (also never zero).
    let word = tail_word(bytes) | ((bytes.len() as u64) << 56);
    let mixed = word.wrapping_mul(0x9e37_79b9_7f4a_7c15) & HASH_MASK;
    let mixed = (mixed ^ (mixed >> 31)).wrapping_mul(0xa076_1d64_78bd_642f) & HASH_MASK;
    EXACT_KEY | kind | (mixed ^ (mixed >> 32))
}

#[inline]
const fn tail_word(bytes: &[u8]) -> u64 {
    // The two loads for 4..=7 bytes overlap with identical bits.
    match bytes {
        [] => 0,
        [a] => *a as u64,
        [a, b] => u16::from_le_bytes([*a, *b]) as u64,
        [a, b, c] => u32::from_le_bytes([*a, *b, *c, 0]) as u64,
        _ => {
            let low = u32::from_le_bytes(*bytes.first_chunk().unwrap());
            let high = u32::from_le_bytes(*bytes.last_chunk().unwrap());
            low as u64 | ((high as u64) << ((bytes.len() - 4) * 8))
        }
    }
}

// Keep the full byte loop out of the monomorphized internal map operations.
#[inline(never)]
const fn hash_words(input: &[u8]) -> u64 {
    hash_word_span(input)
}

#[inline(always)]
const fn hash_word_span(input: &[u8]) -> u64 {
    let mut bytes = input;
    let mut h = 0x1319_8a2e_0370_7344 ^ bytes.len() as u64;
    while let Some((chunk, rest)) = bytes.split_first_chunk::<8>() {
        h = fold_mul(h ^ u64::from_le_bytes(*chunk), 0x9e37_79b9_7f4a_7c15);
        bytes = rest;
    }
    if !bytes.is_empty() {
        // After a full word the final eight bytes are in bounds. Shift
        // away the already mixed prefix to zero-pad any partial word.
        let tail = match input.last_chunk::<8>() {
            Some(word) => u64::from_le_bytes(*word) >> ((8 - bytes.len()) * 8),
            None => tail_word(bytes),
        };
        h = fold_mul(h ^ tail, 0xa076_1d64_78bd_642f);
    }
    fold_mul(h, 0xe703_7ed1_a0b4_28db)
}

/// An index tag only filters candidates. For common short field names
/// compare all bytes with two overlapping word loads, even for binary keys.
#[inline]
fn equal_key_bytes(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    match a.len() {
        0 => true,
        1 => a[0] == b[0],
        2 => a.first_chunk::<2>() == b.first_chunk::<2>(),
        3 => a.first_chunk::<2>() == b.first_chunk::<2>() && a[2] == b[2],
        // Both loads are in bounds. Compare them independently so the
        // second load need not wait for the first comparison.
        4..=8 => {
            (a.first_chunk::<4>() == b.first_chunk::<4>())
                & (a.last_chunk::<4>() == b.last_chunk::<4>())
        }
        9..=16 => {
            (a.first_chunk::<8>() == b.first_chunk::<8>())
                & (a.last_chunk::<8>() == b.last_chunk::<8>())
        }
        _ => a == b,
    }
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
        self.0 = fold_mul(self.0 ^ hash_words(bytes), 0x9e37_79b9_7f4a_7c15);
    }

    // str::hash appends a one-byte terminator. Let constant bytes fold
    // away without calling the variable-length word loop.
    #[inline(always)]
    fn write_u8(&mut self, byte: u8) {
        self.0 = fold_mul(self.0 ^ hash_word_span(&[byte]), 0x9e37_79b9_7f4a_7c15);
    }

    #[inline(always)]
    fn write_usize(&mut self, i: usize) {
        self.0 = fold_mul(self.0 ^ (i as u64), 0x9e37_79b9_7f4a_7c15);
    }
}

pub type FastIndexMap<K, V> = indexmap::IndexMap<K, V, FastBuildHasher>;
pub type FastHashMap<K, V> = std::collections::HashMap<K, V, FastBuildHasher>;
pub type FastHashSet<K> = std::collections::HashSet<K, FastBuildHasher>;

#[inline]
fn hash_key(k: &Key) -> u64 {
    match k {
        Key::Int(i) => hash_int(*i),
        Key::Str(s) => s.array_hash(),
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
struct BucketStorage {
    source: RefCell<Option<Weak<RefCell<ArrayBody>>>>,
}

#[derive(Clone)]
pub(crate) struct BucketToken {
    storage: Weak<BucketStorage>,
    position: usize,
}

impl BucketToken {
    fn source(&self) -> Option<Rc<RefCell<ArrayBody>>> {
        let storage = self.storage.upgrade()?;

        storage.source.borrow().as_ref().and_then(Weak::upgrade)
    }

    pub(crate) fn query<R>(&self, query: impl FnOnce(&Zval) -> R) -> Option<R> {
        let source = self.source()?;
        let mut query = Some(query);
        let result = {
            let body = source.borrow();
            body.bucket_value(self)
                .map(|value| query.take().unwrap()(value))
        };
        drop(query);
        result
    }

    pub(crate) fn replace(&self, value: Zval) -> Result<crate::slot::DisplacedValue, Zval> {
        let Some(source) = self.source() else {
            return Err(value);
        };
        let mut pending = Some(value);
        let displaced = {
            let mut body = source.borrow_mut();
            body.token_position(self).map(|position| {
                let v = pending.take().unwrap();
                body.note_val(&v);
                body.val_slot_mut(position).displace(v)
            })
        };
        displaced.ok_or_else(|| pending.take().unwrap())
    }

    pub(crate) fn update<R>(&self, update: impl FnOnce(&mut Zval) -> R) -> Option<R> {
        let source = self.source()?;
        let mut update = Some(update);
        let result = {
            let mut body = source.borrow_mut();
            body.bucket_value_mut(self)
                .map(|value| update.take().unwrap()(value))
        };
        drop(update);
        result
    }
}

pub struct Bucket {
    pub(crate) key: ArraySlot<Key>,
    pub(crate) val: ArraySlot<Zval>,
}

/// Only the array layer can certify that a bucket belongs to an
/// unpromoted table with no owning values. Keep that proof tied to its borrow.
pub(crate) struct ScalarBucket<'a>(&'a Bucket);

impl<'a> ScalarBucket<'a> {
    #[inline(always)]
    pub(crate) fn get(self) -> &'a Bucket {
        self.0
    }
}

impl Bucket {
    #[inline(always)]
    pub(crate) fn hole() -> Self {
        Self {
            key: ArraySlot::new(Key::Int(0)),
            val: ArraySlot::hole(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CopyPurpose {
    PreserveKeys,
    /// A cast owns a private bulk copy even at the probe load limit.
    DeclaredCast,
    Insert,
    #[cfg(all(
        not(target_os = "wasi"),
        any(target_arch = "aarch64", target_arch = "x86_64")
    ))]
    Remove,
}

/// The index describes declaration order, independent of any one object's
/// values. Keeping the names private prevents the two from drifting apart.
pub(crate) struct DeclaredKeyLayout {
    keys: Box<[ZStr]>,
    index: HashIndex,
}

impl DeclaredKeyLayout {
    pub(crate) fn new(keys: Box<[ZStr]>) -> Self {
        // Only the instantiated array owns a PHP table allocation.
        let _metadata = crate::mem::pause();
        let mut index = HashIndex::with_capacity(keys.len());
        for (pos, key) in keys.iter().enumerate() {
            index.insert_unique(key.array_hash(), pos as u32);
        }
        Self { keys, index }
    }

    pub(crate) fn keys(&self) -> &[ZStr] {
        &self.keys
    }
}

enum ArrayData {
    /// True 16-byte packed array: position `i` implicitly has key `Key::Int(i as i64)`.
    Packed(OwnedVec<ArraySlot<Zval>>),
    /// Mixed / associative array: 32-byte buckets + open-addressed hash index.
    Hash(OwnedVec<Bucket>, HashIndex),
}

impl Default for ArrayData {
    #[inline(always)]
    fn default() -> Self {
        Self::Packed(OwnedVec::new())
    }
}

impl ArrayData {
    #[inline(always)]
    fn is_packed(&self) -> bool {
        matches!(self, Self::Packed(_))
    }

    #[inline(always)]
    fn len(&self) -> usize {
        match self {
            Self::Packed(slots) => slots.len(),
            Self::Hash(buckets, _) => buckets.len(),
        }
    }

    #[inline(always)]
    fn val_at(&self, pos: usize) -> Option<&ArraySlot<Zval>> {
        match self {
            Self::Packed(slots) => slots.get(pos),
            Self::Hash(buckets, _) => buckets.get(pos).map(|b| &b.val),
        }
    }

    #[inline(always)]
    fn val_at_mut(&mut self, pos: usize) -> Option<&mut ArraySlot<Zval>> {
        match self {
            Self::Packed(slots) => slots.get_mut(pos),
            Self::Hash(buckets, _) => buckets.get_mut(pos).map(|b| &mut b.val),
        }
    }

    #[inline(always)]
    fn is_undef_at(&self, pos: usize) -> bool {
        match self {
            Self::Packed(slots) => slots[pos].is_undef(),
            Self::Hash(buckets, _) => buckets[pos].val.is_undef(),
        }
    }
}

#[path = "array_api.rs"]
mod api;
pub use api::{ArrayRead, EntryCursor, EntryRead, ZArray};
#[path = "array_owner.rs"]
mod owner;
pub use owner::{ArrayHandle, BoxArray, WeakArray};
/// Extracted entries retain the original bucket allocation and its provenance.
pub type ArrayEntries = OwnedVec<(Key, Zval)>;
/// Owned positions transferred from splice's producer to its rebuilt table.
pub type CursorPositions = OwnedVec<u32>;
/// An owned projection buffer with std's filtered-collection growth policy.
pub type ArraySnapshot<T> = OwnedVec<T>;
#[path = "array_cursor_map.rs"]
mod cursor_map;
use cursor_map::CursorMap;

struct ArrayBody {
    data: ArrayData,
    n_live: u32,
    /// `nNextFreeElement`; the absent state appends at 0. Keep presence
    /// separate so an explicitly stored i64::MIN remains distinguishable.
    next_free: i64,
    next_free_present: bool,
    /// Key layout and callers that depend on physical bucket positions.
    layout_flags: Cell<u8>,
    /// Table properties that can be recorded through a shared borrow.
    flags: Cell<u8>,
    /// `nInternalPointer` (position into `data`).
    ip: u32,
    /// Bumped whenever positions move (compaction / rebuild).
    generation: u32,
    /// Identity of this table (`0` until lazily requested via `iter_id()`).
    /// A COW copy keeps it; a table built by a function (`php_splice`'s output,
    /// a fresh assignment) gets a new one. A foreach cursor re-seeds from `ip`
    /// when it changes, standing in for `hash_iterator_pos_ex` seeing a different HashTable.
    iter_id: Cell<u64>,
    /// Bumped when a trailing delete shrinks `nNumUsed`. Foreach cursors
    /// that sat one past the old end clamp to `shrink_to`, which is where
    /// the next insert lands (`hash_iterators_clamp_max`).
    shrink_gen: u32,
    shrink_to: u32,
    /// Adjustments for active by-reference cursors after a shift or splice.
    cursors: CursorMap,
    /// Allocation this table was duplicated from, if any. A foreach cursor
    /// follows a copy of its table to the same position
    /// (`array_dup_ht_iterators`); a different table re-seeds from `ip`.
    copy_src: Option<NonZeroUsize>,
    /// Rust-only identity of the current logical PHP bucket allocation.
    bucket_storage: Option<Rc<BucketStorage>>,
    /// While this table is being sorted its hash chains are gone
    /// (`HT_HASH_RESET`), so every key lookup misses (hash.c:3231).
    /// Bit 0: hash reset. Bits 1–6: log2 of PHP's bucket capacity.
    /// Bit 7: native bucket storage initialized (independent of Vec reserve).
    /// Capacity is tracked independently of Vec's allocator/realloc behavior.
    storage_flags: Cell<u8>,
}

impl ArrayBody {
    // Add-new property walks can append duplicate names. A raw position
    // can cross one separation (unset), while a by-reference foreach can
    // follow the same table through any number of separating writes.
    const DUPLICATE_KEYS: u8 = 1;
    const EXPORTED_POSITION: u8 = 2;
    const FOREACH_OFFSETS: u8 = 4;

    #[inline]
    fn note_layout(&self, flags: u8) {
        self.layout_flags.set(self.layout_flags.get() | flags);
    }

    #[inline]
    fn has_duplicate_keys(&self) -> bool {
        self.layout_flags.get() & Self::DUPLICATE_KEYS != 0
    }

    /// Compile-time immutable literal array (`IS_ARRAY_IMMUTABLE`).
    const IMMUTABLE: u8 = 1;
    /// A full scan found no direct reference slots. Only valid for inline
    /// storage until a write could introduce a reference or a bucket escapes.
    const NO_DIRECT_REFS: u8 = 2;
    /// An SPL backing table escaped to PHP. Native writes can resize it
    /// even while a by-value iterator owns another handle.
    const NATIVE_ALIAS: u8 = 4;
    /// Conservative flag: set whenever a nested `Zval::Arr` or `Zval::Ref` may
    /// have been stored in this table, or a mutable value slot escaped.
    /// Allows `ArrayBody::drop` to skip checking for deep children.
    const MAY_HAVE_NESTED_ARR: u8 = 8;
    /// A value or promoted slot may need a release. Permanent strings
    /// can use the same bulk copy and clear paths as numbers.
    const MAY_HAVE_OWNED_VAL: u8 = 16;
    /// Set once `ArraySlot::read()` promotes any key or value slot to `Repr::Read(Rc<T>)`.
    /// When clear, every slot is guaranteed `Repr::Inline` or `Repr::Hole`, enabling bulk `memcpy` copy.
    const HAS_PROMOTED_SLOT: u8 = 32;

    /// Nested arrays need ordered destruction, but only direct references
    /// require per-bucket separation during COW. An escaped mutable slot
    /// can acquire any of these value kinds.
    const MAY_HAVE_DIRECT_REFS: u8 = 64;
    /// Strings own storage but releasing them cannot enter PHP or the
    /// object store. Keep that distinction across copies and bulk appends.
    const MAY_HAVE_COMPLEX_VAL: u8 = 128;
    const VALUE_FLAGS: u8 = Self::MAY_HAVE_DIRECT_REFS
        | Self::MAY_HAVE_NESTED_ARR
        | Self::MAY_HAVE_OWNED_VAL
        | Self::MAY_HAVE_COMPLEX_VAL;

    #[inline(always)]
    fn value_flags(v: &Zval) -> u8 {
        match v {
            Zval::Undef | Zval::Null | Zval::Bool(_) | Zval::Long(_) | Zval::Double(_) => 0,
            Zval::Ref(_) => Self::VALUE_FLAGS,
            Zval::Str(text) if text.counted().is_none() => 0,
            Zval::Str(_) => Self::MAY_HAVE_OWNED_VAL,
            Zval::Arr(_) => {
                Self::MAY_HAVE_NESTED_ARR | Self::MAY_HAVE_OWNED_VAL | Self::MAY_HAVE_COMPLEX_VAL
            }
            _ => Self::MAY_HAVE_OWNED_VAL | Self::MAY_HAVE_COMPLEX_VAL,
        }
    }

    #[inline(always)]
    fn note_val(&self, v: &Zval) {
        self.note_value_flags(Self::value_flags(v));
    }

    /// A checked write never exposes a mutable slot. Preserve a cached
    /// negative scan until the first direct reference is actually stored.
    #[inline(always)]
    fn note_value_flags(&self, flags: u8) {
        if flags != 0 {
            let old = self.flags.get();
            let keep = if flags & Self::MAY_HAVE_DIRECT_REFS != 0 {
                old & !Self::NO_DIRECT_REFS
            } else {
                old
            };
            self.flags.set(keep | flags);
        }
    }

    fn has_flag(&self, flag: u8) -> bool {
        self.flags.get() & flag != 0
    }

    fn set_flag(&self, flag: u8) {
        self.flags.set(self.flags.get() | flag);
    }

    fn clear_flag(&self, flag: u8) {
        self.flags.set(self.flags.get() & !flag);
    }

    /// `array_dup`: a reference held only by the table being copied is
    /// unwrapped, unless it points at this table (`$a[] = &$a`). That
    /// self-reference is shared so a later write through it is visible in
    /// every copy (bug #69376).
    #[inline]
    fn copy(&self, source: *const ZArray, purpose: CopyPurpose) -> ArrayBody {
        // array_dup resets an empty copy to uninitialized minimum-size
        // storage, while preserving nNextFreeElement. Keep iterator metadata
        // separate from that new buffer's capacity/lifetime.
        if self.n_live == 0 {
            return self.copy_with_data::<true>(source, ArrayData::default(), 0);
        }
        self.copy_nonempty(source, purpose)
    }

    #[inline(always)]
    fn can_copy_inline(flags: u8) -> bool {
        let no_refs = flags & (Self::NO_DIRECT_REFS | Self::MAY_HAVE_DIRECT_REFS)
            != Self::MAY_HAVE_DIRECT_REFS;
        no_refs && flags & Self::HAS_PROMOTED_SLOT == 0
    }

    // Keep the allocation and partial-copy unwind guards off the empty path.
    #[inline(never)]
    fn copy_nonempty(&self, source: *const ZArray, purpose: CopyPurpose) -> ArrayBody {
        let flags = self.flags.get();
        // A bulk copy has ruled out direct references, including by a
        // cached scan. Slow copies record the owners that actually survive.
        let mut copied_flags = flags & (Self::VALUE_FLAGS & !Self::MAY_HAVE_DIRECT_REFS);
        let data = match &self.data {
            ArrayData::Packed(slots) => {
                let capacity = self.bucket_capacity();
                if flags & Self::MAY_HAVE_OWNED_VAL == 0 {
                    ArrayData::Packed(slots.clone_packed_scalars_memcpy(capacity))
                } else if Self::can_copy_inline(flags) {
                    ArrayData::Packed(slots.clone_packed_no_refs_memcpy(capacity))
                } else {
                    ArrayData::Packed(Self::copy_shared_slots(
                        slots,
                        capacity,
                        source,
                        &mut copied_flags,
                    ))
                }
            }
            ArrayData::Hash(buckets, ix) => {
                if self.should_compact_copy(buckets.len()) {
                    return self.copy_compact_hash(source, buckets, None);
                }
                let capacity = self.hash_copy_capacity(buckets.len(), purpose);
                let copy = if flags & Self::MAY_HAVE_OWNED_VAL == 0 {
                    buckets.clone_hash_scalars(capacity)
                } else if Self::can_copy_inline(flags) {
                    // Reserve from the source slab for object leaves too.
                    buckets.clone_hash_no_refs_memcpy(capacity)
                } else {
                    Self::copy_shared_buckets(buckets, capacity, source, &mut copied_flags)
                };
                ArrayData::Hash(copy, ix.duplicate(purpose))
            }
        };
        self.copy_with_data::<false>(source, data, copied_flags)
    }

    #[inline]
    fn should_compact_copy(&self, used: usize) -> bool {
        used >= 16
            && used - self.len() >= self.len().div_ceil(2)
            && self.layout_flags.get() & (Self::FOREACH_OFFSETS | Self::EXPORTED_POSITION) == 0
    }

    /// Rebuild the index while copying survivors in insertion order. Every
    /// stored string has already been hashed, including promoted keys.
    #[inline(never)]
    fn copy_compact_hash(
        &self,
        source: *const ZArray,
        buckets: &[Bucket],
        remove: Option<usize>,
    ) -> Self {
        let live = self.len() - usize::from(remove.is_some());
        // A short run of moves can append without growing the bucket slab.
        // Retain the original logical PHP capacity in the copied header.
        let capacity = (live + live.clamp(4, 16)).min(buckets.len());
        let mut copy = OwnedVec::with_capacity(capacity);
        let mut index = HashIndex::with_capacity(live + 1);
        let skip = remove.unwrap_or(buckets.len());
        // Exclude the removed bucket once, outside the retain and probe loops.
        // A temporarily extracted Undef is still addressable, unlike a hole.
        let (before, rest) = buckets.split_at(skip);
        let after = rest.get(1..).unwrap_or_default();
        let survivors = before.iter().chain(after).filter(|b| !b.val.is_hole());
        let mut flags = 0;
        if !self.has_flag(Self::MAY_HAVE_OWNED_VAL) {
            index.fill_unique(
                &mut copy,
                survivors.map(|bucket| {
                    let hash = bucket.key.inline_key().indexed_hash();
                    let copy = crate::kernel::vec::clone_scalar_bucket(ScalarBucket(bucket));
                    (hash, copy)
                }),
            );
        } else {
            index.fill_unique(
                &mut copy,
                survivors.map(|bucket| {
                    let hash = bucket.key.indexed_hash();
                    let bucket = Bucket {
                        key: ArraySlot::new(bucket.key.clone()),
                        val: Self::copy_shared_value(&bucket.val, source, &mut flags),
                    };
                    (hash, bucket)
                }),
            );
        }
        debug_assert_eq!(copy.len(), live);
        let mut body = self.copy_with_data::<false>(source, ArrayData::Hash(copy, index), flags);
        body.n_live = live as u32;
        // The usual cursor is at the start. Only an interior cursor needs
        // to count survivors, including when it points into a deleted run.
        let at = self.ip as usize;
        body.ip = if at == 0 || live == 0 {
            0
        } else if at >= buckets.len() {
            live as u32
        } else {
            let prefix = buckets[..at].iter().filter(|b| !b.val.is_hole()).count();
            (prefix - usize::from(skip < at)) as u32
        };
        body.generation = self.generation.wrapping_add(1);
        if skip + 1 == buckets.len() {
            body.record_shrink();
        }
        body
    }

    // Preserve the physical reserve (and its charge) of a full copy
    // followed by the write, including the slack for existing holes.
    #[inline]
    fn hash_copy_capacity(&self, used: usize, purpose: CopyPurpose) -> usize {
        let holes = used - self.n_live as usize;
        if holes == 0 {
            return used
                + usize::from(purpose == CopyPurpose::Insert && used < self.bucket_capacity());
        }
        used + holes
            .min(8)
            .min(self.bucket_capacity().saturating_sub(used))
    }

    /// The probe belongs to the source. Never acquire either owner of the
    /// deleted bucket. Even a singleton retains its initialized hash allocation.
    #[cfg(all(
        not(target_os = "wasi"),
        any(target_arch = "aarch64", target_arch = "x86_64")
    ))]
    #[inline(never)]
    fn copy_removing(&self, source: *const ZArray, pos: usize, slot: Option<usize>) -> Self {
        let ArrayData::Hash(buckets, index) = &self.data else {
            unreachable!("string removal requires hash storage");
        };
        if self.should_compact_copy(buckets.len()) {
            return self.copy_compact_hash(source, buckets, Some(pos));
        }
        let capacity = self.hash_copy_capacity(buckets.len(), CopyPurpose::Remove);
        let flags = self.flags.get();
        let mut copied_flags = flags & (Self::VALUE_FLAGS & !Self::MAY_HAVE_DIRECT_REFS);
        let copy = if flags & Self::MAY_HAVE_OWNED_VAL == 0 {
            if pos + 1 == buckets.len() {
                // A final removal needs neither a copied tail nor a replacement
                // hole. Retain each key as its scalar bucket is copied.
                OwnedVec::from_exact_iter_with_capacity(
                    capacity,
                    buckets[..pos]
                        .iter()
                        .map(|b| crate::kernel::vec::clone_scalar_bucket(ScalarBucket(b))),
                )
            } else {
                buckets.clone_hash_scalars_removing(capacity, pos)
            }
        } else if Self::can_copy_inline(flags) {
            buckets.clone_hash_inline_removing(capacity, pos)
        } else {
            copied_flags = 0;
            Self::copy_except(buckets, capacity, pos, |bucket| {
                Self::copy_shared_bucket(bucket, source, &mut copied_flags)
            })
        };
        let index = if let Some(slot) = slot {
            index.duplicate_removing(slot, pos as u32)
        } else {
            // Duplicate names use a reverse scan and have no saved probe.
            let mut copy = index.duplicate(CopyPurpose::Remove);
            Self::remove_index_entry(&mut copy, buckets, pos, None);
            copy
        };
        let omitted_tail = copy.len() == pos;
        let mut body =
            self.copy_with_data::<false>(source, ArrayData::Hash(copy, index), copied_flags);
        if omitted_tail {
            // The shrink clamps the cursor even when it pointed at the
            // omitted bucket. Earlier holes may now be at the tail too.
            body.n_live -= 1;
            body.trim_deleted_tail();
        } else {
            body.finish_removal(pos);
        }
        body
    }

    #[cfg(all(
        not(target_os = "wasi"),
        any(target_arch = "aarch64", target_arch = "x86_64")
    ))]
    #[inline]
    fn copy_except(
        buckets: &[Bucket],
        capacity: usize,
        pos: usize,
        mut copy: impl FnMut(&Bucket) -> Bucket,
    ) -> OwnedVec<Bucket> {
        let (before, rest) = buckets.split_at(pos);
        let after = &rest[1..];
        let mut out =
            OwnedVec::from_exact_iter_with_capacity(capacity, before.iter().map(&mut copy));
        if !after.is_empty() {
            out.push(Bucket::hole());
            for bucket in after {
                out.push_with(|| copy(bucket));
            }
        }
        out
    }

    // Isolate the partial-copy guard for promoted slots and references
    // from the common bulk copies. A hole must stay distinct from Undef.
    #[inline(never)]
    fn copy_shared_slots(
        slots: &[ArraySlot<Zval>],
        capacity: usize,
        source: *const ZArray,
        flags: &mut u8,
    ) -> OwnedVec<ArraySlot<Zval>> {
        *flags = 0;
        OwnedVec::from_packed_iter(
            capacity,
            slots.iter().map(|slot| {
                if slot.is_hole() {
                    ArraySlot::hole()
                } else {
                    Self::copy_shared_value(slot, source, flags)
                }
            }),
        )
    }

    // The copy owns inline slots again. A promoted read or an unwrapped
    // reference need not force another slow copy or a nested drop.
    #[inline(always)]
    fn copy_shared_value(slot: &Zval, source: *const ZArray, flags: &mut u8) -> ArraySlot<Zval> {
        let value = dup_bucket_val(source, slot);
        *flags |= Self::value_flags(&value);
        ArraySlot::new(value)
    }

    /// Keep read-version resolution and reference separation outside the
    /// inline bucket copy loop. A deleted bucket retains its position only.
    #[inline(never)]
    fn copy_shared_buckets(
        buckets: &[Bucket],
        capacity: usize,
        source: *const ZArray,
        flags: &mut u8,
    ) -> OwnedVec<Bucket> {
        *flags = 0;
        OwnedVec::from_exact_iter_with_capacity(
            capacity,
            buckets
                .iter()
                .map(|bucket| Self::copy_shared_bucket(bucket, source, flags)),
        )
    }

    #[inline(always)]
    fn copy_shared_bucket(bucket: &Bucket, source: *const ZArray, flags: &mut u8) -> Bucket {
        if bucket.val.is_hole() {
            Bucket::hole()
        } else {
            Bucket {
                key: ArraySlot::new(bucket.key.clone()),
                val: Self::copy_shared_value(&bucket.val, source, flags),
            }
        }
    }

    #[inline(always)]
    fn copy_with_data<const EMPTY: bool>(
        &self,
        source: *const ZArray,
        data: ArrayData,
        flags: u8,
    ) -> ArrayBody {
        debug_assert_eq!(EMPTY, self.n_live == 0);
        let layout = self.layout_flags.get() & !Self::EXPORTED_POSITION;
        ArrayBody {
            data,
            n_live: self.n_live,
            next_free: self.next_free,
            next_free_present: self.next_free_present,
            layout_flags: Cell::new(if EMPTY {
                layout & Self::FOREACH_OFFSETS
            } else {
                layout
            }),
            flags: Cell::new(flags),
            // array_dup rewinds an exhausted mutable cursor before the
            // separating write can make the old end position live again.
            ip: if EMPTY
                || (self.ip != 0
                    && self.ip as usize >= self.data.len()
                    && !self.has_flag(Self::IMMUTABLE))
            {
                0
            } else {
                self.ip
            },
            generation: self.generation,
            iter_id: Cell::new(self.iter_id()),
            shrink_gen: self.shrink_gen,
            shrink_to: self.shrink_to,
            cursors: self.cursors.clone(),
            copy_src: NonZeroUsize::new(source as usize),
            bucket_storage: None,
            storage_flags: Cell::new(if EMPTY {
                3 << 1
            } else {
                self.storage_flags.get() & !1
            }),
        }
    }
}

fn unshare_ref(v: &Zval) -> Zval {
    dup_bucket_val(std::ptr::null(), v)
}

/// `array_dup_value`: unwrap a reference only this table holds, but keep
/// one whose value is the table being copied.
#[inline(always)]
fn dup_bucket_val(source: *const ZArray, v: &Zval) -> Zval {
    if let Zval::Ref(r) = v
        && r.refcount() == 1
    {
        let keep = !source.is_null()
            && matches!(&*r.borrow(), Zval::Arr(a) if std::ptr::eq(ArrayHandle::as_ptr(a), source));
        if !keep {
            return r.get();
        }
    }
    v.clone()
}

/// A value copied out of a bucket for a *new* table: a reference the source
/// table alone holds is unwrapped, as `array_dup_value` does
/// (hash.c:2314). The source keeps its reference.
pub fn unref_copy(v: &Zval) -> Zval {
    unshare_ref(v)
}

impl Default for ZArray {
    fn default() -> Self {
        ZArray::new()
    }
}

impl Drop for ArrayBody {
    fn drop(&mut self) {
        self.bucket_storage = None;
        // Scalar clears also handle empty placeholders. Hash holes have
        // integer keys, so only counted string keys require a release.
        if !self.has_flag(Self::MAY_HAVE_OWNED_VAL) {
            match &mut self.data {
                ArrayData::Packed(slots) => slots.clear_scalars_no_drop(),
                ArrayData::Hash(buckets, _) => buckets.clear_keys_only_no_val_drop(),
            }
            return;
        }
        // Iterative descent moves the bucket buffer out of each shell.
        if self.data.len() == 0 {
            return;
        }
        if self.has_flag(Self::MAY_HAVE_NESTED_ARR) {
            self.drop_children();
            return;
        }
        // Promoted leaves use slice drop to release their shared versions.
        if self.has_flag(Self::HAS_PROMOTED_SLOT) {
            return;
        }
        let plain = !self.has_flag(Self::MAY_HAVE_COMPLEX_VAL);
        match &mut self.data {
            ArrayData::Hash(buckets, _) if plain => {
                // Release both owners in one pass without writing holes.
                // The iterator guards the unvisited suffix on unwind.
                for Bucket { key, val } in std::mem::take(buckets) {
                    val.release_plain();
                    key.release_inline_key();
                }
            }
            ArrayData::Hash(buckets, _) => Self::drop_leaf_buckets(buckets),
            ArrayData::Packed(slots) if plain => {
                for slot in &mut *slots {
                    slot.clear_plain_string();
                }
                slots.clear_scalars_no_drop();
            }
            ArrayData::Packed(_) => {}
        }
    }
}

impl ArrayBody {
    // A singleton can leave its allocation with the table. Otherwise the
    // iterator keeps both the allocation and the unvisited suffix on unwind.
    #[inline]
    fn drop_leaf_buckets(buckets: &mut OwnedVec<Bucket>) {
        if buckets.len() == 1 {
            let Bucket { key, val } = buckets.pop().unwrap();
            val.release_with_key(key);
        } else {
            for Bucket { key, val } in std::mem::take(buckets) {
                val.release_with_key(key);
            }
        }
    }

    // Keep suspended cursors and their unwind guards out of leaf destruction.
    #[inline(never)]
    fn drop_children(&mut self) {
        // Most child arrays are shared or leaves. Keep the concrete cursor
        // through that walk and only materialize a suspended parent if a
        // final release actually needs iterative descent.
        let promoted = self.has_flag(Self::HAS_PROMOTED_SLOT);
        match &mut self.data {
            ArrayData::Packed(slots) => {
                // Leave a singleton's backing allocation in the body unless
                // a deep child actually needs a suspended parent.
                if slots.len() == 1 {
                    if let Some(child) = DropIter::release(slots.pop().unwrap()) {
                        DropIter::Packed(std::mem::take(slots).into_iter()).drop_nested(child);
                    }
                    return;
                }
                let mut rest = std::mem::take(slots).into_iter();
                if let Some(child) = DropIter::next_packed(&mut rest) {
                    DropIter::Packed(rest).drop_nested(child);
                }
            }
            // Keep the index alive until the last bucket has been released.
            ArrayData::Hash(buckets, _) => {
                if buckets.len() == 1 {
                    let Bucket { key, val } = buckets.pop().unwrap();
                    key.release_key();
                    if let Some(child) = DropIter::release(val) {
                        DropIter::Hash(std::mem::take(buckets).into_iter()).drop_nested(child);
                    }
                    return;
                }
                let mut rest = std::mem::take(buckets).into_iter();
                let child = if promoted {
                    DropIter::next_hash(&mut rest, ArraySlot::release_key)
                } else {
                    DropIter::next_hash(&mut rest, ArraySlot::release_inline_key)
                };
                if let Some(child) = child {
                    DropIter::Hash(rest).drop_nested(child);
                }
            }
        }
    }
}

/// The unvisited suffix owns its allocation and drops it on unwind.
enum DropIter {
    Packed(crate::owned_vec::IntoIter<ArraySlot<Zval>>),
    Hash(crate::owned_vec::IntoIter<Bucket>),
}

impl DropIter {
    /// Release in bucket order, stopping only at a final, potentially
    /// nested child. Recheck the count for every occurrence of an alias.
    #[inline(always)]
    fn release(slot: ArraySlot<Zval>) -> Option<ArrayHandle> {
        let child = slot.release_except_array()?;
        // Release shared children before inspecting the body. Keep their
        // decrement on the same path as the count check.
        if ArrayHandle::strong_count(&child) > 1 {
            return None;
        }
        (!child.body.is_leaf()).then_some(child)
    }

    #[inline]
    fn next_packed(slots: &mut crate::owned_vec::IntoIter<ArraySlot<Zval>>) -> Option<ArrayHandle> {
        slots.find_map(Self::release)
    }

    #[inline]
    fn next_hash(
        buckets: &mut crate::owned_vec::IntoIter<Bucket>,
        release_key: impl Fn(ArraySlot<Key>),
    ) -> Option<ArrayHandle> {
        for Bucket { key, val } in buckets {
            release_key(key);
            if let Some(child) = Self::release(val) {
                return Some(child);
            }
        }
        None
    }

    fn next_deep_child(&mut self) -> Option<ArrayHandle> {
        match self {
            Self::Packed(slots) => Self::next_packed(slots),
            Self::Hash(buckets) => Self::next_hash(buckets, ArraySlot::release_key),
        }
    }

    fn from_child(child: ArrayHandle) -> Option<Self> {
        let array = ArrayHandle::try_unwrap(child).ok()?;
        let mut body = array.body.into_body().ok()?;
        let data = std::mem::take(&mut body.data);
        drop(body);
        Some(match data {
            ArrayData::Packed(slots) => Self::Packed(slots.into_iter()),
            ArrayData::Hash(buckets, _) => Self::Hash(buckets.into_iter()),
        })
    }

    /// Start the traversal stack only at the first deep child. A worker's
    /// TLS cache can release literals after the PHP heap has retired.
    #[inline(never)]
    fn drop_nested(self, first: ArrayHandle) {
        let mut stack = smallvec::SmallVec::<[Self; 4]>::new();
        stack.push(self);
        if let Some(child) = Self::from_child(first) {
            stack.push(child);
        }
        while let Some(parent) = stack.last_mut() {
            if let Some(child) = parent.next_deep_child() {
                if let Some(child) = Self::from_child(child) {
                    stack.push(child);
                }
            } else {
                stack.pop();
            }
        }
    }
}

/// `hash_iterators_lower_pos` for the single cursor `at`.
fn splice_lower(at: usize, start: usize, n_used: usize) -> usize {
    if at >= start && at < n_used {
        at
    } else {
        n_used
    }
}

/// Delete one bucket the way `_hash_packed_del_val` does, including the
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
    undef: &mut [bool],
    packed: bool,
    start: usize,
    offset: i64,
    length: i64,
    repl: usize,
    ret_used: bool,
) -> u32 {
    let mut n_used = undef.len();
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
                splice_del(undef, idx, &mut n_used, &mut iter_at);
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
                splice_del(undef, idx, &mut n_used, &mut iter_at);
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

impl ArrayBody {
    pub fn new() -> ArrayBody {
        Self::with_identity(0)
    }

    fn placeholder() -> ArrayBody {
        Self::with_identity(0)
    }

    fn with_identity(identity: u64) -> ArrayBody {
        ArrayBody {
            data: ArrayData::Packed(OwnedVec::new()),
            n_live: 0,
            next_free: 0,
            next_free_present: false,
            layout_flags: Cell::new(0),
            flags: Cell::new(0),
            ip: 0,
            generation: 0,
            iter_id: Cell::new(identity),
            shrink_gen: 0,
            shrink_to: 0,
            cursors: CursorMap::default(),
            copy_src: None,
            bucket_storage: None,
            storage_flags: Cell::new(3 << 1),
        }
    }

    pub fn with_capacity(n: usize) -> ArrayBody {
        let mut a = ArrayBody::new();
        a.set_bucket_capacity(n);
        if n != 0 {
            a.data = ArrayData::Packed(OwnedVec::with_packed_capacity(a.bucket_capacity()));
        }
        a
    }

    /// Build an unpublished table in bucket order. Reserve both buffers
    /// before evaluating the entries, even when every property is unset.
    fn from_unique_str_keys(
        capacity: usize,
        entries: impl IntoIterator<Item = (ZStr, Zval)>,
    ) -> Self {
        let shift = Self::capacity_shift(capacity);
        // Use the same first slab as incremental mixed insertion. Physical
        // growth up to PHP's logical capacity preserves bucket tokens.
        let mut buckets = OwnedVec::with_capacity(if capacity <= 4 { 4 } else { 1 << shift });
        // The probe buffer has its own load factor and power-of-two
        // rounding. Size it for the producer's bound, not the rounded
        // PHP bucket allocation.
        let mut index = HashIndex::with_capacity(capacity);
        let mut flags = 0;
        index.fill_unique(
            &mut buckets,
            entries.into_iter().map(|(key, value)| {
                flags |= Self::value_flags(&value);
                (
                    key.array_hash(),
                    Bucket {
                        key: ArraySlot::new(Key::Str(key)),
                        val: ArraySlot::new(value),
                    },
                )
            }),
        );
        let count = buckets.len();
        Self::initialized(ArrayData::Hash(buckets, index), count, shift, flags)
    }

    /// A tag check lets the complete layout write directly into exact-size
    /// storage. Neither path acquires any key or value owner more than once.
    #[inline]
    fn from_declared_unique_str_keys<'a, const SEPARATE: bool>(
        layout: &DeclaredKeyLayout,
        values: impl ExactSizeIterator<Item = &'a Zval> + Clone,
        extra: usize,
    ) -> Self {
        let keys = layout.keys();
        assert_eq!(keys.len(), values.len());
        let capacity = keys.len() + extra;
        let mut flags = 0;
        let mut bucket = |key: &ZStr, value: &Zval| {
            let value = match value {
                Zval::Obj(o) => Zval::Obj(o.clone()),
                v if SEPARATE => crate::kernel::vec::clone_separated_slot(v),
                v => crate::kernel::vec::clone_slot(v),
            };
            flags |= Self::value_flags(&value);
            Bucket {
                key: ArraySlot::new(Key::Str(key.clone())),
                val: ArraySlot::new(value),
            }
        };
        let (buckets, index) = if extra == 0 && values.clone().all(|v| !v.is_undef()) {
            let buckets = OwnedVec::from_exact_iter(
                keys.iter()
                    .zip(values)
                    .map(|(key, value)| bucket(key, value)),
            );
            (buckets, layout.index.duplicate(CopyPurpose::DeclaredCast))
        } else {
            // Omissions change bucket offsets. Dynamic names can also change
            // the probe mask, so size both buffers from the original bound.
            let mut buckets = OwnedVec::with_capacity(capacity);
            let mut index = HashIndex::with_capacity(capacity);
            index.fill_unique(
                &mut buckets,
                keys.iter().zip(values).filter_map(|(key, value)| {
                    if value.is_undef() {
                        return None;
                    }
                    Some((key.cached_array_hash(), bucket(key, value)))
                }),
            );
            (buckets, index)
        };
        let count = buckets.len();
        Self::initialized(
            ArrayData::Hash(buckets, index),
            count,
            Self::capacity_shift(capacity),
            flags,
        )
    }

    /// Build only the tested prefix. Keep the unpublished buffers local so
    /// an unwind drops every retained owner even before flags are committed.
    #[inline]
    fn filter_prefix(
        &self,
        dst: &mut Self,
        mut test: impl FnMut(&Zval) -> Option<bool>,
    ) -> Option<usize> {
        if self.has_duplicate_keys() || dst.used() != 0 {
            return Some(0);
        }
        let reserve = self.len().min(64);
        let dense = self.used() == self.len();
        let mut processed = 0usize;
        let mut flags = 0;
        let mut keep = |value: &Zval| -> Result<bool, usize> {
            if !dense && value.is_undef() {
                return Ok(false);
            }
            let accepted = test(value).ok_or(processed)?;
            processed += 1;
            if accepted {
                flags |= Self::value_flags(value);
            }
            Ok(accepted)
        };
        let mut packed = OwnedVec::new();
        let mut mixed = None;
        let mut max_int = None;
        let result = match &self.data {
            ArrayData::Packed(slots) => slots.iter().enumerate().try_for_each(|(i, value)| {
                if keep(value)? {
                    max_int = Some(i as i64);
                    if i == packed.len() {
                        if i == 0 {
                            packed = OwnedVec::with_packed_capacity(reserve.max(8));
                        }
                        packed.push(ArraySlot::new(crate::kernel::vec::clone_slot(value)));
                    } else {
                        // After the first gap no later key can extend the list.
                        let hash = mixed.get_or_insert_with(|| {
                            Self::filtered_hash(reserve, std::mem::take(&mut packed))
                        });
                        Self::push_filtered_int(hash, i as i64, value);
                    }
                }
                Ok(())
            }),
            ArrayData::Hash(buckets, _) => buckets.iter().try_for_each(|bucket| {
                if keep(&bucket.val)? {
                    let hash =
                        mixed.get_or_insert_with(|| Self::filtered_hash(reserve, OwnedVec::new()));
                    match &*bucket.key {
                        Key::Int(i) => {
                            max_int = Some(max_int.map_or(*i, |old| old.max(*i)));
                            Self::push_filtered_int(hash, *i, &bucket.val);
                        }
                        Key::Str(s) => Self::push_filtered(
                            hash,
                            s.array_hash(),
                            || Key::Str(s.clone()),
                            &bucket.val,
                        ),
                    }
                }
                Ok(())
            }),
        };
        let data = match mixed {
            Some((buckets, index)) => ArrayData::Hash(buckets, index),
            None if packed.is_empty() => return result.err(),
            None => ArrayData::Packed(packed),
        };
        // Physical reserve is speculative. PHP's logical table grows only
        // with the number kept, including when the caller resumes on a miss.
        dst.set_bucket_capacity(dst.bucket_capacity().max(data.len()));
        dst.storage_flags.set(dst.storage_flags.get() | 0x80);
        dst.n_live = data.len() as u32;
        dst.note_value_flags(flags);
        if let Some(i) = max_int {
            dst.bump_next_free(i);
        }
        dst.data = data;
        result.err()
    }

    /// Move the consecutive prefix once and leave room for the first
    /// nonconsecutive key. A mixed source always starts with an empty prefix.
    #[inline(never)]
    fn filtered_hash(
        reserve: usize,
        prefix: OwnedVec<ArraySlot<Zval>>,
    ) -> (OwnedVec<Bucket>, HashIndex) {
        let capacity = reserve.max(prefix.len() + 1).max(4);
        let mut buckets = OwnedVec::with_capacity(capacity);
        let mut index = HashIndex::with_capacity(capacity);
        if !prefix.is_empty() {
            index.fill_unique(
                &mut buckets,
                prefix.into_iter().enumerate().map(|(i, val)| {
                    let key = ArraySlot::new(Key::Int(i as i64));
                    (hash_int(i as i64), Bucket { key, val })
                }),
            );
        }
        (buckets, index)
    }

    #[inline(always)]
    fn push_filtered_int(table: &mut (OwnedVec<Bucket>, HashIndex), i: i64, value: &Zval) {
        Self::push_filtered(table, hash_int(i), || Key::Int(i), value);
    }

    // The caller already knows the key kind. Reserve the bucket before
    // acquiring either owner, including when a filter grows past its hint.
    #[inline(always)]
    fn push_filtered(
        (buckets, index): &mut (OwnedVec<Bucket>, HashIndex),
        hash: u64,
        key: impl FnOnce() -> Key,
        value: &Zval,
    ) {
        let pos = buckets.len();
        buckets.push_with(|| Bucket {
            key: ArraySlot::new(key()),
            val: ArraySlot::new(crate::kernel::vec::clone_slot(value)),
        });
        index.insert_unique(hash, pos as u32);
    }

    /// A packed list `[v0, v1, ...]`.
    pub fn from_list(vals: Vec<Zval>) -> ArrayBody {
        Self::from_values(vals.into_iter())
    }

    /// Dense lists can write straight from the producer, including a
    /// single value, without driving a second iterator for possible holes.
    #[inline]
    fn from_values(mut vals: impl ExactSizeIterator<Item = Zval>) -> ArrayBody {
        let count = vals.len();
        if count == 1 {
            // A single literal has a known reservation and no partial
            // prefix to guard. Keep the allocation before operand transfer.
            let mut flags = 0;
            let slots = OwnedVec::from_packed_fill_with(8, 1, || {
                let value = vals.next().expect("packed value");
                flags = Self::value_flags(&value);
                ArraySlot::new(value)
            });
            assert!(vals.next().is_none(), "packed value count");
            return Self::packed_body(slots, 1, 3, flags);
        }
        let shift = Self::capacity_shift(count);
        let capacity = if count == 0 { 0 } else { 1 << shift };
        let mut flags = 0;
        let slots = OwnedVec::from_packed_iter(
            capacity,
            vals.map(|value| {
                flags |= Self::value_flags(&value);
                ArraySlot::new(value)
            }),
        );
        assert_eq!(slots.len(), count, "packed value count");
        Self::packed_body(slots, count, shift, flags)
    }

    fn from_packed_filled(start: usize, count: usize, value: Zval) -> ArrayBody {
        if start == 0 {
            let used = count;
            let capacity_shift = Self::capacity_shift(used);
            let capacity = if used == 0 { 0 } else { 1 << capacity_shift };
            let data = match value {
                Zval::Bool(b) => OwnedVec::from_packed_fill_with(capacity, used, || {
                    ArraySlot::new(Zval::Bool(b))
                }),
                Zval::Long(n) => OwnedVec::from_packed_fill_with(capacity, used, || {
                    ArraySlot::new(Zval::Long(n))
                }),
                Zval::Double(d) => OwnedVec::from_packed_fill_with(capacity, used, || {
                    ArraySlot::new(Zval::Double(d))
                }),
                Zval::Null => {
                    OwnedVec::from_packed_fill_with(capacity, used, || ArraySlot::new(Zval::Null))
                }
                other => return Self::from_values(std::iter::repeat_n(other, count)),
            };
            return Self::packed_body(data, count, capacity_shift, 0);
        }

        // Only offset fills need an initial run of holes.
        let used = start + count;
        let shift = Self::capacity_shift(used);
        let flags = if count == 0 {
            0
        } else {
            Self::value_flags(&value)
        };
        let mut values = std::iter::repeat_n(value, count);
        let data = OwnedVec::from_packed_iter(
            1 << shift,
            (0..used).map(|i| {
                if i < start {
                    ArraySlot::hole()
                } else {
                    ArraySlot::new(values.next().expect("packed value"))
                }
            }),
        );
        Self::packed_body(data, count, shift, flags)
    }

    #[inline]
    fn packed_body(
        data: OwnedVec<ArraySlot<Zval>>,
        n: usize,
        capacity_shift: u8,
        init_flags: u8,
    ) -> ArrayBody {
        Self::initialized(ArrayData::Packed(data), n, capacity_shift, init_flags)
    }

    /// Publish the final storage directly, with no intermediate empty table.
    #[inline(always)]
    fn initialized(data: ArrayData, n: usize, capacity_shift: u8, init_flags: u8) -> ArrayBody {
        let (next_free, next_free_present) = match &data {
            ArrayData::Packed(slots) => (slots.len() as i64, n > 0),
            ArrayData::Hash(..) => (0, false),
        };
        ArrayBody {
            data,
            n_live: n as u32,
            next_free,
            next_free_present,
            layout_flags: Cell::new(0),
            flags: Cell::new(init_flags),
            ip: 0,
            generation: 0,
            iter_id: Cell::new(0),
            shrink_gen: 0,
            shrink_to: 0,
            cursors: CursorMap::default(),
            copy_src: None,
            bucket_storage: None,
            storage_flags: Cell::new((capacity_shift << 1) | if n > 0 { 0x80 } else { 0 }),
        }
    }

    fn capacity_shift(capacity: usize) -> u8 {
        (usize::BITS - (capacity.max(8) - 1).leading_zeros()) as u8
    }

    fn bucket_capacity(&self) -> usize {
        1usize
            .checked_shl(((self.storage_flags.get() >> 1) & 0x3f) as u32)
            .unwrap_or(usize::MAX)
    }

    fn has_bucket_allocation(&self) -> bool {
        self.storage_flags.get() & 0x80 != 0
    }

    fn set_bucket_capacity(&self, capacity: usize) {
        self.storage_flags
            .set((Self::capacity_shift(capacity) << 1) | (self.storage_flags.get() & 0x81));
    }

    fn grow_bucket_capacity(&mut self, required: usize) {
        if required > self.bucket_capacity() {
            self.bucket_storage = None;
            self.set_bucket_capacity(required);
        }
        let capacity = self.bucket_capacity();
        if let ArrayData::Packed(slots) = &mut self.data {
            if slots.capacity() == 0 {
                *slots = OwnedVec::with_packed_capacity(capacity);
            } else if capacity > slots.capacity() {
                slots.reserve_exact(capacity - slots.len());
            }
        }
    }

    #[inline(always)]
    fn val_slot(&self, position: usize) -> &ArraySlot<Zval> {
        match &self.data {
            ArrayData::Packed(slots) => &slots[position],
            ArrayData::Hash(buckets, _) => &buckets[position].val,
        }
    }

    #[inline(always)]
    fn val_slot_mut(&mut self, position: usize) -> &mut ArraySlot<Zval> {
        self.set_flag(Self::VALUE_FLAGS);
        self.val_slot_mut_known(position)
    }

    #[inline(always)]
    fn val_slot_mut_known(&mut self, position: usize) -> &mut ArraySlot<Zval> {
        match &mut self.data {
            ArrayData::Packed(slots) => &mut slots[position],
            ArrayData::Hash(buckets, _) => &mut buckets[position].val,
        }
    }

    /// Capture storage/offset without adding a PHP value, key or table owner.
    pub(crate) fn bucket_token(&mut self, position: usize) -> BucketToken {
        assert!(self.bucket_is_addressable(position));
        let storage = self.bucket_storage.get_or_insert_with(|| {
            let _metadata = crate::mem::pause();
            Rc::new(BucketStorage {
                source: RefCell::new(None),
            })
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
        let Some(slot) = self.data.val_at(position) else {
            return false;
        };
        // Live Undef slots remain addressable while an owning update holds
        // their payload. Deletion/gaps have a separate tombstone state, in
        // packed tables as well as mixed tables.
        !slot.is_hole()
    }

    pub(crate) fn bucket_value(&self, token: &BucketToken) -> Option<&Zval> {
        let position = self.token_position(token)?;
        Some(self.val_slot(position))
    }

    pub(crate) fn bucket_value_mut(&mut self, token: &BucketToken) -> Option<&mut Zval> {
        let position = self.token_position(token)?;
        Some(self.val_slot_mut(position).exclusive_mut())
    }

    /// `hash_sort_internal`: hash chains are unusable until the sort
    /// finishes and `hash_rehash` runs, so lookups miss meanwhile.
    pub fn set_hash_reset(&self, on: bool) {
        self.storage_flags
            .set((self.storage_flags.get() & !1) | u8::from(on));
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.n_live as usize
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.n_live == 0
    }
    /// The key the next `[]` append would use.
    pub fn next_index(&self) -> i64 {
        if self.next_free_present {
            self.next_free
        } else {
            0
        }
    }
    pub fn generation(&self) -> u32 {
        self.generation
    }
    pub fn foreach_epoch(&self) -> u32 {
        self.cursors.epoch()
    }
    pub fn foreach_offset(&self) -> i64 {
        self.cursors.offset()
    }
    #[inline]
    pub fn iter_id(&self) -> u64 {
        let id = self.iter_id.get();
        if id != 0 {
            return id;
        }
        let fresh = next_table_id();
        self.iter_id.set(fresh);
        fresh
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
        self.cursors.splice_gen()
    }
    pub fn splice_map(&self) -> &[u32] {
        &self.cursors
    }
    /// Keep the table's identity across an in-place rebuild (a sort): the
    /// HashTable stays the same object, only bucket positions move, so a
    /// foreach cursor relocates instead of restarting (hash.c:3250).
    pub fn inherit_identity(&mut self, old: &ArrayBody, reuse_buffer: bool) {
        if matches!(&self.data, ArrayData::Packed(slots) if slots.capacity() != 0) {
            self.grow_bucket_capacity(old.bucket_capacity());
        } else {
            self.set_bucket_capacity(old.bucket_capacity());
        }
        self.bucket_storage = if reuse_buffer && self.is_packed() == old.is_packed() {
            old.bucket_storage.clone()
        } else {
            None
        };
        self.note_layout(old.layout_flags.get() & Self::FOREACH_OFFSETS);
        self.iter_id.set(old.iter_id.get());
        self.generation = old.generation.wrapping_add(1);
        self.shrink_gen = old.shrink_gen;
        self.shrink_to = old.shrink_to;
        self.cursors.clone_from(&old.cursors);
    }
    /// A function replaced the whole table in place: hand out a new identity
    /// and reset the internal pointer, as php_splice does.
    pub fn bump_iter_id(&mut self) {
        self.bucket_storage = None;
        self.iter_id.set(next_table_id());
        self.ip = 0;
    }
    pub fn rebuilt_with_foreach_offset(&self, mut out: ArrayBody, offset: i64) -> ArrayBody {
        out.generation = self.generation.wrapping_add(1);
        // A prepend can separate a shared array just before rebuilding it.
        // Its active iterator must still recognize the copy and apply the
        // offset instead of restarting at the newly prepended elements.
        out.copy_src = self.copy_src;
        out.note_layout(self.layout_flags.get() & Self::FOREACH_OFFSETS);
        out.iter_id.set(self.iter_id());
        out.shrink_gen = self.shrink_gen;
        out.shrink_to = self.shrink_to;
        out.cursors.clone_from(&self.cursors);
        out.cursors.shift(offset);
        out
    }
    #[inline(always)]
    pub fn is_packed(&self) -> bool {
        self.data.is_packed()
    }

    /// Keep this table's identity across `php_splice`'s in-place rebuild and
    /// publish the cursor remap. A reassigned variable is a different table
    /// and does not come through here.
    pub fn note_splice(&mut self, old: &ArrayBody, map: CursorPositions) {
        self.note_layout(old.layout_flags.get() & Self::FOREACH_OFFSETS);
        self.iter_id.set(old.iter_id.get());
        self.generation = old.generation.wrapping_add(1);
        self.shrink_gen = old.shrink_gen;
        self.shrink_to = old.shrink_to;
        self.cursors = old.cursors.after_splice(map);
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
    ) -> CursorPositions {
        let n = self.data.len();
        let packed = self.data.is_packed();
        let mut map = OwnedVec::with_capacity(n + 1);
        // The output cannot grow and these scalar computations cannot call
        // PHP or allocate. Keep one scratch buffer alive across the pure loop;
        // its first birth/last release preserve the old scratch peak/limits.
        let mut undef = OwnedVec::from_exact_iter((0..n).map(|i| self.data.is_undef_at(i)));
        for start in 0..=n {
            if start != 0 {
                for (i, flag) in undef.iter_mut().enumerate() {
                    *flag = self.data.is_undef_at(i);
                }
            }
            map.push(splice_map_one(
                &mut undef, packed, start, offset, length, repl, ret_used,
            ));
        }
        map
    }

    /// Force hash mode: `unserialize()` can never produce a packed array
    /// (var_unserializer.re calls `hash_real_init_mixed`).
    pub fn make_hash(&mut self) {
        self.convert_to_hash();
    }

    // ---- lookup -----------------------------------------------------------

    #[inline]
    pub fn find_pos(&self, k: &Key) -> Option<usize> {
        match k {
            Key::Int(i) => self.find_int_pos(*i),
            Key::Str(s) => self.find_zstr_pos(s),
        }
    }

    #[inline]
    fn find_int_pos(&self, key: i64) -> Option<usize> {
        if self.storage_flags.get() & 1 != 0 {
            return None;
        }
        match &self.data {
            ArrayData::Packed(slots) => {
                let pos = usize::try_from(key).ok()?;
                (!slots.get(pos)?.is_undef()).then_some(pos)
            }
            ArrayData::Hash(buckets, ix) => {
                if self.has_duplicate_keys() {
                    return buckets.iter().rposition(|b| {
                        !b.val.is_undef() && matches!(*b.key, Key::Int(i) if i == key)
                    });
                }
                ix.find(
                    hash_int(key),
                    |&p| matches!(*buckets[p as usize].key, Key::Int(i) if i == key),
                )
                .map(|p| p as usize)
            }
        }
    }

    // Duplicate property names have last-live-bucket semantics. Keep the
    // reverse scan separate from ordinary indexed lookups.
    #[cold]
    fn last_string_position(buckets: &[Bucket], key: &[u8]) -> Option<usize> {
        buckets.iter().rposition(|b| {
            !b.val.is_undef() && matches!(&*b.key, Key::Str(s) if s.as_bytes() == key)
        })
    }

    #[inline]
    pub(crate) fn find_zstr_pos(&self, key: &ZStr) -> Option<usize> {
        self.find_zstr_entry(key).map(|(pos, _, _)| pos)
    }

    #[inline(always)]
    fn string_lookup_table(&self) -> Option<(&[Bucket], &HashIndex)> {
        if self.storage_flags.get() & 1 != 0 {
            return None;
        }
        let ArrayData::Hash(buckets, ix) = &self.data else {
            return None;
        };
        Some((buckets, ix))
    }

    #[inline(always)]
    fn find_zstr_value(&self, key: &ZStr) -> Option<&Zval> {
        let (_, _, bucket) = self.find_nonempty_zstr_entry(key)?;
        Some(bucket.val.indexed_value())
    }

    /// The index slot can be reused by an immediate unset. Duplicate
    /// property names still resolve by reverse bucket order.
    #[inline(always)]
    fn find_zstr_entry(&self, key: &ZStr) -> Option<(usize, Option<usize>, &Bucket)> {
        // Removing the last element can leave a fully allocated hash
        // table. Such misses need neither a key hash nor a probe.
        if self.n_live == 0 {
            return None;
        }
        self.find_nonempty_zstr_entry(key)
    }

    #[inline(always)]
    fn find_nonempty_zstr_entry(&self, key: &ZStr) -> Option<(usize, Option<usize>, &Bucket)> {
        let (buckets, ix) = self.string_lookup_table()?;
        if self.has_duplicate_keys() {
            let pos = Self::last_string_position(buckets, key)?;
            return Some((pos, None, &buckets[pos]));
        }
        let hash = key.array_hash();
        let (slot, p) = ix.first_candidate(hash)?;
        let bucket = &buckets[p as usize];
        if Self::matches_string_key(bucket, key, hash) {
            return Some((p as usize, Some(slot), bucket));
        }
        let (slot, p) = Self::resolve_tag_collision(buckets, ix, key, hash, slot)?;
        Some((p as usize, Some(slot), &buckets[p as usize]))
    }

    #[inline(always)]
    fn matches_string_key(bucket: &Bucket, key: &ZStr, hash: u64) -> bool {
        let Some(stored) = bucket.key.string_key() else {
            return false;
        };
        // A short key is fully identified by its cached word, including
        // the length. Longer keys still require identity or byte equality.
        if hash & EXACT_KEY != 0 {
            return stored.cached_array_hash() == hash;
        }
        ZStr::ptr_eq(stored, key) || Self::matches_long_key(stored, key)
    }

    #[inline(never)]
    fn matches_long_key(stored: &ZStr, key: &ZStr) -> bool {
        let (a, b) = (stored.as_bytes(), key.as_bytes());
        let len = b.len();
        if (8..=16).contains(&len) {
            if a.len() != len {
                return false;
            }
            // Both slices cover two (possibly overlapping) full words.
            let tail = len - 8;
            return (a[..8] == b[..8]) & (a[tail..] == b[tail..]);
        }
        a == b
    }

    /// Only a full 32-bit tag collision needs another key comparison.
    #[cold]
    fn resolve_tag_collision(
        buckets: &[Bucket],
        ix: &HashIndex,
        key: &ZStr,
        hash: u64,
        slot: usize,
    ) -> Option<(usize, u32)> {
        ix.find_from(hash, slot + 1, |p| {
            Self::matches_string_key(&buckets[p as usize], key, hash)
        })
    }

    #[inline]
    pub fn find_str_pos(&self, k: &[u8]) -> Option<usize> {
        if self.n_live == 0 {
            return None;
        }
        let (buckets, ix) = self.string_lookup_table()?;
        if self.has_duplicate_keys() {
            return Self::last_string_position(buckets, k);
        }
        let hash = hash_bytes(k);
        let (slot, pos) = ix.first_candidate(hash)?;
        let matches = |p: u32| {
            let Some(stored) = buckets[p as usize].key.string_key() else {
                return false;
            };
            // As with ZStr probes, the entire short key is in the cached
            // word. Only longer names need a second read of the bytes.
            if hash & EXACT_KEY != 0 {
                stored.cached_array_hash() == hash
            } else {
                equal_key_bytes(stored, k)
            }
        };
        if matches(pos) {
            return Some(pos as usize);
        }
        ix.find_from(hash, slot + 1, matches)
            .map(|(_, p)| p as usize)
    }

    #[inline]
    pub fn get(&self, k: &Key) -> Option<&Zval> {
        self.find_pos(k).map(|p| &**self.val_slot(p))
    }
    #[inline(always)]
    pub fn get_int(&self, i: i64) -> Option<&Zval> {
        if let ArrayData::Packed(slots) = &self.data {
            if self.storage_flags.get() & 1 != 0 {
                return None;
            }
            let value: &Zval = slots.get(usize::try_from(i).ok()?)?;
            return (!value.is_undef()).then_some(value);
        }
        self.find_int_pos(i).map(|p| &**self.val_slot(p))
    }
    /// Exact string-key lookup (no numeric normalization).
    pub fn get_str(&self, k: &[u8]) -> Option<&Zval> {
        self.find_str_pos(k).map(|p| &**self.val_slot(p))
    }

    pub fn contains_key(&self, k: &Key) -> bool {
        self.find_pos(k).is_some()
    }
    #[inline]
    pub fn get_mut(&mut self, k: &Key) -> Option<&mut Zval> {
        let p = self.find_pos(k)?;
        Some(self.val_slot_mut(p).exclusive_mut())
    }
    pub fn get_str_mut(&mut self, k: &[u8]) -> Option<&mut Zval> {
        let p = self.find_str_pos(k)?;
        Some(self.val_slot_mut(p).exclusive_mut())
    }

    // ---- insertion ----------------------------------------------------------

    fn bump_next_free(&mut self, i: i64) {
        let current = if self.next_free_present {
            self.next_free
        } else {
            i64::MIN
        };
        if i >= current {
            self.next_free = if i < i64::MAX { i + 1 } else { i64::MAX };
            self.next_free_present = true;
        }
    }

    fn convert_to_hash(&mut self) {
        if !self.data.is_packed() {
            return;
        }
        self.bucket_storage = None;
        let ArrayData::Packed(slots) = std::mem::take(&mut self.data) else {
            unreachable!();
        };
        let old_ip = self.ip as usize;
        let had_holes = self.n_live as usize != slots.len();
        // Conversion replaces PHP's packed allocation with mixed buckets.
        // Allocate before releasing the source buffer.
        let mut buckets = OwnedVec::with_capacity(slots.capacity().max(self.n_live as usize));
        let mut new_ip = None;
        for (i, slot) in slots.into_iter().enumerate() {
            if !slot.is_undef() {
                if i >= old_ip && new_ip.is_none() {
                    new_ip = Some(buckets.len());
                }
                buckets.push_with(|| Bucket {
                    key: ArraySlot::new(Key::Int(i as i64)),
                    val: slot,
                });
            }
        }
        if had_holes {
            self.generation = self.generation.wrapping_add(1);
            self.ip = new_ip.unwrap_or(buckets.len()) as u32;
        }
        let mut ix = HashIndex::with_capacity(buckets.len().max(8));
        ix.fill_from_buckets(&buckets);
        self.data = ArrayData::Hash(buckets, ix);
        self.storage_flags.set(self.storage_flags.get() | 0x80);
    }

    /// Only compaction invalidates an existing mixed-table probe.
    #[inline]
    fn maybe_compact(&mut self) -> bool {
        // hash_do_fresize: only a full table is compacted/resized. A
        // compaction reuses the buffer; growth allocates another buffer.
        let used = self.data.len();
        if used < self.bucket_capacity() {
            return false;
        }
        self.resize_full_hash(used)
    }

    #[cold]
    #[inline(never)]
    fn resize_full_hash(&mut self, used: usize) -> bool {
        let live = self.n_live as usize;
        if used > live + (live >> 5) {
            self.compact();
            true
        } else {
            self.grow_bucket_capacity(used.saturating_add(1));
            false
        }
    }

    /// Remove tombstones (`hash_rehash`), keeping the internal pointer.
    pub fn compact(&mut self) {
        if self.n_live as usize == self.data.len() {
            return;
        }
        let ip = self.ip as usize;
        match &mut self.data {
            ArrayData::Packed(slots) => {
                // Reuse the packed allocation and preserve the position of the
                // first live bucket at or after the old internal pointer.
                self.ip = slots[..ip.min(slots.len())]
                    .iter()
                    .filter(|s| !s.is_undef())
                    .count() as u32;
                slots.retain(|s| !s.is_undef());
                self.generation = self.generation.wrapping_add(1);
            }
            ArrayData::Hash(buckets, ix) => {
                self.ip = ix.compact(buckets, ip);
                self.generation = self.generation.wrapping_add(1);
            }
        }
    }

    /// Packed tables and reset indexes have no slot to probe. Keep those
    /// misses outside the indexed lookup and its collision handling.
    #[inline(always)]
    fn probe_string_write(&self, key: &ZStr) -> Result<usize, Option<index::Vacancy>> {
        let Some((buckets, index)) = self.string_lookup_table() else {
            return Err(None);
        };
        if self.has_duplicate_keys() {
            return Self::last_string_position(buckets, key).ok_or(None);
        }
        Self::probe_indexed_string(buckets, index, key)
            .map(|pos| pos as usize)
            .map_err(Some)
    }

    #[inline]
    fn probe_indexed_string(
        buckets: &[Bucket],
        index: &HashIndex,
        key: &ZStr,
    ) -> Result<u32, index::Vacancy> {
        let hash = key.array_hash();
        let pos = index.find_or_vacant(hash, |_| true)?;
        if Self::matches_string_key(&buckets[pos as usize], key, hash) {
            Ok(pos)
        } else {
            Self::probe_tag_collision(buckets, index, key, hash)
        }
    }

    // Restart at home to recover a vacancy preceding the false tag hit.
    #[cold]
    fn probe_tag_collision(
        buckets: &[Bucket],
        index: &HashIndex,
        key: &ZStr,
        hash: u64,
    ) -> Result<u32, index::Vacancy> {
        index.find_or_vacant(hash, |p| {
            Self::matches_string_key(&buckets[p as usize], key, hash)
        })
    }

    /// The probe must describe this index or its unchanged COW copy.
    #[inline(always)]
    fn insert_probed(&mut self, key: Key, value: Zval, vacant: Option<index::Vacancy>) -> usize {
        match vacant {
            Some(slot) => self.insert_hash_at(key, value, slot),
            None => self.insert_missing(key, value),
        }
    }

    #[inline(never)]
    fn insert_hash_at(&mut self, key: Key, value: Zval, slot: index::Vacancy) -> usize {
        if let Key::Int(i) = key {
            self.bump_next_free(i);
        }
        self.note_val(&value);
        let compacted = if self.has_bucket_allocation() {
            self.maybe_compact()
        } else {
            // A filtered builder can leave a reserved, empty hash table.
            debug_assert_eq!(self.data.len(), 0);
            self.storage_flags.set(self.storage_flags.get() | 0x80);
            false
        };
        self.append_hash_bucket(key, value, |ix, pos| ix.insert_probed(slot, pos, compacted))
    }

    #[inline]
    fn hash_insert_new(&mut self, key: Key, val: Zval) -> usize {
        self.note_val(&val);
        self.maybe_compact();
        let hash = hash_key(&key);
        self.append_hash_bucket(key, val, |ix, pos| ix.insert_unique(hash, pos))
    }

    #[inline]
    fn append_hash_bucket(
        &mut self,
        key: Key,
        val: Zval,
        insert: impl FnOnce(&mut HashIndex, u32),
    ) -> usize {
        let ArrayData::Hash(buckets, ix) = &mut self.data else {
            unreachable!("hash insertion requires mixed storage");
        };
        let p = buckets.len();
        buckets.push_with(|| Bucket {
            key: ArraySlot::new(key),
            val: ArraySlot::new(val),
        });
        insert(ix, p as u32);
        self.n_live += 1;
        p
    }

    #[inline]
    fn probe_write(&self, key: &Key) -> Result<usize, Option<index::Vacancy>> {
        match key {
            Key::Str(name) => self.probe_string_write(name),
            Key::Int(i) => {
                // Reuse the integer probe across separation just like a string
                // probe. Packed gaps and duplicate keys have no saved slot.
                if let ArrayData::Hash(buckets, index) = &self.data
                    && !self.has_duplicate_keys()
                    && self.storage_flags.get() & 1 == 0
                {
                    return index
                        .find_or_vacant(
                            hash_int(*i),
                            |p| matches!(*buckets[p as usize].key, Key::Int(k) if k == *i),
                        )
                        .map(|pos| pos as usize)
                        .map_err(Some);
                }
                self.find_int_pos(*i).ok_or(None)
            }
        }
    }

    /// Insert or overwrite without exposing a writable slot.
    pub fn set(&mut self, key: Key, value: Zval) {
        match self.probe_write(&key) {
            Ok(p) => {
                drop(key);
                self.note_val(&value);
                *self.val_slot_mut_known(p).exclusive_mut() = value;
            }
            Err(vacant) => {
                self.insert_probed(key, value, vacant);
            }
        }
    }

    /// Append at the physical end only when both the logical bucket storage
    /// and the backing vector have room. Growth retires bucket tokens and
    /// must go through grow_bucket_capacity. A trailing unset can also leave
    /// the next numeric key beyond the physical end.
    #[inline]
    fn push_reserved(&mut self, value: impl FnOnce() -> Zval) -> Option<usize> {
        let index = self.next_index();
        let capacity = self.bucket_capacity();
        let ArrayData::Packed(slots) = &mut self.data else {
            return None;
        };
        let pos = slots.len();
        if index != pos as i64 || pos >= capacity || pos == slots.capacity() {
            return None;
        }
        let v = value();
        let add_flags = Self::value_flags(&v);
        slots.push(ArraySlot::new(v));
        if add_flags != 0 {
            self.set_flag(add_flags);
        }
        self.storage_flags.set(self.storage_flags.get() | 0x80);
        self.n_live += 1;
        self.next_free = index + 1;
        self.next_free_present = true;
        Some(pos)
    }

    // hash.c: index_add_or_update. A packed table grows at most once
    // for an insertion and only while more than half its buckets are live.
    #[inline]
    fn fits_packed(key: u64, capacity: usize, live: usize) -> bool {
        key < capacity as u64 || (key >> 1 < capacity as u64 && live > capacity / 2)
    }

    #[cold]
    #[inline(never)]
    fn grow_packed_for_insert(&mut self, pos: usize) {
        self.grow_bucket_capacity(pos.saturating_add(1));
    }

    /// The caller has checked that the key is absent under this same borrow.
    fn insert_missing(&mut self, k: Key, value: Zval) -> usize {
        self.storage_flags.set(self.storage_flags.get() | 0x80);
        let ArrayData::Packed(slots) = &self.data else {
            if let Key::Int(i) = k {
                self.bump_next_free(i);
            }
            return self.hash_insert_new(k, value);
        };

        let allocated = slots.capacity();
        if let Key::Int(i) = k {
            let capacity = self.bucket_capacity();
            let used = slots.len();
            if i >= used as i64 {
                if Self::fits_packed(i as u64, capacity, self.len()) {
                    self.note_val(&value);
                    let pos = i as usize;
                    if pos >= capacity || pos >= allocated {
                        self.grow_packed_for_insert(pos);
                    }
                    let ArrayData::Packed(slots) = &mut self.data else {
                        unreachable!();
                    };
                    while slots.len() < pos {
                        slots.push(ArraySlot::hole());
                    }
                    slots.push(ArraySlot::new(value));
                    self.n_live += 1;
                    // add_to_packed resets even an inherited append index.
                    self.next_free = i + 1;
                    self.next_free_present = true;
                    return pos;
                }
                // A full packed allocation doubles before conversion,
                // even when conversion will compact holes.
                if used == capacity {
                    self.set_bucket_capacity(used + 1);
                }
            }
            self.bump_next_free(i);
        }
        if allocated == 0 {
            // Start a mixed table directly. The first bucket push would
            // reserve four entries. Size the probe buffer for that batch,
            // independently of PHP's logical capacity and cursor history.
            self.bucket_storage = None;
            self.note_val(&value);
            let index = HashIndex::singleton(hash_key(&k));
            let mut buckets = OwnedVec::with_capacity(4);
            buckets.push_with(|| Bucket {
                key: ArraySlot::new(k),
                val: ArraySlot::new(value),
            });
            self.data = ArrayData::Hash(buckets, index);
            self.n_live = 1;
            return 0;
        }
        self.convert_to_hash();
        self.hash_insert_new(k, value)
    }

    pub fn entry_at_pos_mut(&mut self, p: usize) -> &mut Zval {
        self.val_slot_mut(p).exclusive_mut()
    }

    // ---- removal ------------------------------------------------------------

    /// php_array_shift compacts the packed buffer in place. A mixed table
    /// rehashes only when numeric keys actually change; string-only tables
    /// keep their hole and the original physical bucket positions.
    pub fn shift(&mut self) -> Zval {
        let position = match &self.data {
            ArrayData::Packed(slots) => slots.iter().position(|s| !s.is_undef()),
            ArrayData::Hash(buckets, _) => buckets.iter().position(|b| !b.val.is_undef()),
        };
        let Some(position) = position else {
            return Zval::Null;
        };
        let generation = self.generation;
        let first = self.remove_at(position);
        let packed = self.is_packed();
        let next;
        let mut rehash = false;
        if packed {
            self.compact();
            next = self.data.len() as i64;
        } else {
            let mut n = 0i64;
            if let ArrayData::Hash(buckets, _) = &mut self.data {
                for bucket in buckets.iter_mut() {
                    if bucket.val.is_undef() {
                        continue;
                    }
                    if let Key::Int(index) = &*bucket.key {
                        if *index != n {
                            drop(bucket.key.replace(Key::Int(n)));
                            rehash = true;
                        }
                        n += 1;
                    }
                }
            }
            next = n;
            if rehash {
                self.compact();
            }
        }
        self.set_next_free(next);
        self.reset_ip();
        self.generation = generation.wrapping_add(1);
        if packed || rehash {
            self.cursors.shift(-1);
        }
        first
    }

    pub fn remove(&mut self, k: &Key) -> Option<Zval> {
        Some(self.remove_displaced(k)?.into_value())
    }

    pub fn remove_at(&mut self, p: usize) -> Zval {
        self.remove_at_displaced(p).into_value()
    }

    fn remove_displaced(&mut self, key: &Key) -> Option<crate::slot::DisplacedValue> {
        let (position, slot) = match key {
            Key::Str(name) => {
                let (pos, slot, _) = self.find_zstr_entry(name)?;
                (pos, slot)
            }
            Key::Int(index) => (self.find_int_pos(*index)?, None),
        };
        Some(self.remove_at_indexed(position, slot))
    }

    fn remove_at_displaced(&mut self, p: usize) -> crate::slot::DisplacedValue {
        self.remove_at_indexed(p, None)
    }

    fn remove_at_indexed(
        &mut self,
        p: usize,
        index_slot: Option<usize>,
    ) -> crate::slot::DisplacedValue {
        let old = match &mut self.data {
            ArrayData::Packed(slots) => slots[p].remove(),
            ArrayData::Hash(buckets, ix) => {
                Self::remove_index_entry(ix, buckets, p, index_slot);
                let old = buckets[p].val.remove();
                // PHP releases a deleted string key even when its bucket remains a
                // hole. Retaining that owner until compaction changes refcounts/usage.
                buckets[p].key = ArraySlot::new(Key::Int(0));
                old
            }
        };
        self.finish_removal(p);
        old
    }

    #[inline]
    fn remove_index_entry(ix: &mut HashIndex, buckets: &[Bucket], p: usize, slot: Option<usize>) {
        if let Some(slot) = slot {
            ix.remove_entry(slot, p as u32);
        } else {
            // Duplicate names use a reverse scan and have no saved probe.
            ix.remove(hash_key(&buckets[p].key), |&q| q as usize == p);
        }
    }

    #[inline]
    fn finish_removal(&mut self, p: usize) {
        self.n_live -= 1;
        let len = self.data.len();
        // the internal pointer moves past a deleted current element
        if self.ip as usize == p {
            let mut q = p + 1;
            while q < len && self.data.is_undef_at(q) {
                q += 1;
            }
            self.ip = q as u32;
        }
        // trailing tombstones are trimmed (nNumUsed shrinks)
        if p + 1 == len {
            self.trim_deleted_tail();
        }
    }

    #[inline(never)]
    fn trim_deleted_tail(&mut self) {
        match &mut self.data {
            ArrayData::Packed(slots) => {
                while slots.last().is_some_and(ArraySlot::is_undef) {
                    slots.pop();
                }
            }
            ArrayData::Hash(buckets, _) => {
                while buckets.last().is_some_and(|b| b.val.is_undef()) {
                    buckets.pop();
                }
            }
        }
        self.record_shrink();
    }

    fn record_shrink(&mut self) {
        // `hash_iterators_clamp_max`: a cursor one past the old end
        // follows nNumUsed down, so the element appended next is visited.
        self.shrink_to = self.data.len() as u32;
        self.ip = self.ip.min(self.shrink_to);
        self.shrink_gen = self.shrink_gen.wrapping_add(1);
    }

    // ---- iteration --------------------------------------------------------

    #[inline]
    pub fn for_each_entry(&self, mut visit: impl FnMut(&Key, &Zval)) {
        match &self.data {
            ArrayData::Packed(slots) => {
                if self.n_live as usize == slots.len() {
                    for (i, slot) in slots.iter().enumerate() {
                        let key = Key::Int(i as i64);
                        visit(&key, slot);
                    }
                } else {
                    for (i, slot) in slots.iter().enumerate() {
                        if !slot.is_undef() {
                            let key = Key::Int(i as i64);
                            visit(&key, slot);
                        }
                    }
                }
            }
            ArrayData::Hash(buckets, _) => {
                if self.n_live as usize == buckets.len() {
                    for b in buckets.iter() {
                        visit(&b.key, &b.val);
                    }
                } else {
                    for b in buckets.iter() {
                        if !b.val.is_undef() {
                            visit(&b.key, &b.val);
                        }
                    }
                }
            }
        }
    }

    #[inline]
    pub fn try_for_each_entry<E>(
        &self,
        mut visit: impl FnMut(&Key, &Zval) -> Result<(), E>,
    ) -> Result<(), E> {
        match &self.data {
            ArrayData::Packed(slots) => {
                if self.n_live as usize == slots.len() {
                    for (i, slot) in slots.iter().enumerate() {
                        let key = Key::Int(i as i64);
                        visit(&key, slot)?;
                    }
                } else {
                    for (i, slot) in slots.iter().enumerate() {
                        if !slot.is_undef() {
                            let key = Key::Int(i as i64);
                            visit(&key, slot)?;
                        }
                    }
                }
            }
            ArrayData::Hash(buckets, _) => {
                if self.n_live as usize == buckets.len() {
                    for b in buckets.iter() {
                        visit(&b.key, &b.val)?;
                    }
                } else {
                    for b in buckets.iter() {
                        if !b.val.is_undef() {
                            visit(&b.key, &b.val)?;
                        }
                    }
                }
            }
        }
        Ok(())
    }

    pub fn nth_value(&self, position: usize) -> Option<&Zval> {
        match &self.data {
            ArrayData::Packed(slots) => {
                if self.n_live as usize == slots.len() {
                    slots.get(position).map(|s| &**s)
                } else {
                    slots
                        .iter()
                        .filter(|s| !s.is_undef())
                        .nth(position)
                        .map(|s| &**s)
                }
            }
            ArrayData::Hash(buckets, _) => {
                if self.n_live as usize == buckets.len() {
                    buckets.get(position).map(|b| &*b.val)
                } else {
                    buckets
                        .iter()
                        .filter(|b| !b.val.is_undef())
                        .nth(position)
                        .map(|b| &*b.val)
                }
            }
        }
    }

    #[inline]
    pub fn nth_entry(&self, position: usize) -> Option<(Key, Zval)> {
        match &self.data {
            ArrayData::Packed(slots) => {
                if self.n_live as usize == slots.len() {
                    slots
                        .get(position)
                        .map(|s| (Key::Int(position as i64), (**s).clone()))
                } else {
                    slots
                        .iter()
                        .enumerate()
                        .filter(|(_, s)| !s.is_undef())
                        .nth(position)
                        .map(|(i, s)| (Key::Int(i as i64), (**s).clone()))
                }
            }
            ArrayData::Hash(buckets, _) => {
                if self.n_live as usize == buckets.len() {
                    buckets
                        .get(position)
                        .map(|b| ((*b.key).clone(), (*b.val).clone()))
                } else {
                    buckets
                        .iter()
                        .filter(|b| !b.val.is_undef())
                        .nth(position)
                        .map(|b| ((*b.key).clone(), (*b.val).clone()))
                }
            }
        }
    }

    /// Number of bucket positions (including tombstones): `nNumUsed`.
    #[inline]
    pub fn used(&self) -> usize {
        self.data.len()
    }
    /// Live entries with bucket index `< at`, then the rest, in table order.
    pub fn split_at_bucket(&self, at: usize) -> BucketSplit {
        let mut early = Vec::new();
        let mut late = Vec::new();
        match &self.data {
            ArrayData::Packed(slots) => {
                for (i, slot) in slots.iter().enumerate() {
                    if slot.is_undef() {
                        continue;
                    }
                    let item = (Key::Int(i as i64), (**slot).clone());
                    if i < at {
                        early.push(item);
                    } else {
                        late.push(item);
                    }
                }
            }
            ArrayData::Hash(buckets, _) => {
                for (i, b) in buckets.iter().enumerate() {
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
            }
        }
        (early, late)
    }
    /// First live position at or after `p` (or `used()`).
    #[inline]
    pub fn valid_pos(&self, mut p: usize) -> usize {
        match &self.data {
            ArrayData::Packed(slots) => {
                if self.n_live as usize == slots.len() {
                    return p.min(slots.len());
                }
                while p < slots.len() && slots[p].is_undef() {
                    p += 1;
                }
                p
            }
            ArrayData::Hash(buckets, _) => {
                while p < buckets.len() && buckets[p].val.is_undef() {
                    p += 1;
                }
                p
            }
        }
    }
    /// Last live position strictly before `p`.
    pub fn prev_pos(&self, p: usize) -> Option<usize> {
        let mut q = p.min(self.data.len());
        while q > 0 {
            q -= 1;
            if !self.data.is_undef_at(q) {
                return Some(q);
            }
        }
        None
    }
    #[inline(always)]
    pub fn query_entry_at<R>(&self, p: usize, query: impl FnOnce(&Key, &Zval) -> R) -> Option<R> {
        // Resolve promoted values once and feed both storage kinds through
        // one projection, even when the caller clones both key and value.
        let packed_key;
        let (key, value) = match &self.data {
            ArrayData::Packed(slots) => {
                let value = slots.get(p)?.live_value()?;
                packed_key = Key::Int(p as i64);
                (&packed_key, value)
            }
            ArrayData::Hash(buckets, _) => {
                let bucket = buckets.get(p)?;
                let value = bucket.val.live_value()?;
                (&*bucket.key, value)
            }
        };
        Some(query(key, value))
    }
    #[inline]
    pub fn update_entry_at<R>(
        &mut self,
        p: usize,
        update: impl FnOnce(&Key, &mut Zval) -> R,
    ) -> Option<R> {
        self.set_flag(Self::VALUE_FLAGS);
        match &mut self.data {
            ArrayData::Packed(slots) => {
                let slot = slots.get_mut(p).filter(|s| !s.is_undef())?;
                let key = Key::Int(p as i64);
                Some(update(&key, slot.exclusive_mut()))
            }
            ArrayData::Hash(buckets, _) => {
                let b = buckets.get_mut(p).filter(|b| !b.val.is_undef())?;
                Some(update(&b.key, b.val.exclusive_mut()))
            }
        }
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

    /// `array_is_list`.
    #[inline]
    pub fn is_list(&self) -> bool {
        match &self.data {
            ArrayData::Packed(slots) => self.n_live as usize == slots.len(),
            ArrayData::Hash(buckets, _) => {
                let mut i = 0i64;
                for b in buckets.iter() {
                    if b.val.is_undef() {
                        continue;
                    }
                    if *b.key != Key::Int(i) {
                        return false;
                    }
                    i += 1;
                }
                true
            }
        }
    }

    /// Rebuild from (key, value) pairs in order (sorting helpers).
    pub fn from_entries(entries: Vec<(Key, Zval)>) -> ArrayBody {
        let mut a = ArrayBody::with_capacity(entries.len());
        for (k, v) in entries {
            a.set(k, v);
        }
        a
    }

    /// Take all live entries out, leaving the array empty.
    pub fn take_entries(&mut self) -> ArrayEntries {
        let data = std::mem::take(&mut self.data);
        let generation = self.generation;
        let iter_id = self.iter_id();
        let foreach = self.layout_flags.get() & Self::FOREACH_OFFSETS;
        let copy_src = self.copy_src;
        let shrink_gen = self.shrink_gen;
        let shrink_to = self.shrink_to;
        let cursors = std::mem::take(&mut self.cursors);
        *self = ArrayBody::with_identity(iter_id);
        self.note_layout(foreach);
        self.copy_src = copy_src;
        self.generation = generation;
        self.shrink_gen = shrink_gen;
        self.shrink_to = shrink_to;
        self.cursors = cursors;
        match data {
            ArrayData::Packed(slots) => {
                let mut out = OwnedVec::with_capacity(slots.len());
                for (i, slot) in slots.into_iter().enumerate() {
                    if !slot.is_undef() {
                        out.push((Key::Int(i as i64), slot.into_inner()));
                    }
                }
                out
            }
            ArrayData::Hash(buckets, ix) => {
                drop(ix);
                buckets.filter_map_in_place(|b| {
                    (!b.val.is_undef()).then(|| (b.key.into_inner(), b.val.into_inner()))
                })
            }
        }
    }

    /// Reset `nNextFreeElement` after renumbering (array_values-like ops).
    pub fn set_next_free(&mut self, n: i64) {
        self.next_free = n;
        self.next_free_present = n != 0 || self.n_live != 0;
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
    assert!(size_of::<ZArray>() <= 136);
    assert!(size_of::<ArrayBody>() <= 120);
    assert!(size_of::<Bucket>() == 32);
    assert!(size_of::<std::vec::IntoIter<Bucket>>() == 32);
    assert!(size_of::<ArraySlot<Key>>() == 16);
    assert!(size_of::<ArraySlot<Zval>>() == 16);
};

#[cfg(test)]
fn sparse_hash_fixture() -> (ZArray, Vec<ZStr>) {
    // A wrapped cluster in both the original and the smaller index.
    let keys: Vec<_> = (0..)
        .map(|i| ZStr::from_slice(format!("key-{i}").as_bytes()))
        .filter(|key| key.array_hash() & 63 == 63)
        .take(24)
        .collect();
    let mut table = ZArray::from_unique_str_keys(
        32,
        keys.iter()
            .enumerate()
            .map(|(i, k)| (k.clone(), Zval::Long(i as i64))),
    );
    for key in keys.iter().step_by(2) {
        table.remove(&Key::Str(key.clone()));
    }
    table.set_next_free(91);
    (table, keys)
}

#[cfg(all(
    test,
    not(target_os = "wasi"),
    any(target_arch = "aarch64", target_arch = "x86_64")
))]
mod removal_tests {
    use super::*;
    use crate::zval::ZRef;

    #[test]
    fn sparse_duplicate_removal_keeps_the_previous_owner_and_cursor() {
        let _request = crate::RequestGuard::begin();
        let (table, keys) = sparse_hash_fixture();
        let text = ZStr::from_slice(b"shared value");
        {
            let mut body = table.body.borrow_mut();
            body.note_layout(ArrayBody::DUPLICATE_KEYS);
            body.hash_insert_new(Key::Str(keys[3].clone()), Zval::Str(text.clone()));
            body.hash_insert_new(Key::Str(keys[1].clone()), Zval::Str(text.clone()));
            body.set_ip(24);
        }
        let source = ArrayHandle::new(table);
        let mut copy = source.clone();
        assert!(copy.try_remove_zstr_releasable(&keys[3], |v| matches!(v, Zval::Str(_))));
        assert_eq!((copy.len(), copy.used(), copy.ip()), (13, 13, 12));
        assert_eq!(copy.find_zstr_pos(&keys[3]), Some(1));
        assert_eq!(copy.find_zstr_pos(&keys[1]), Some(12));
        assert_eq!(source.find_zstr_pos(&keys[3]), Some(24));
        assert!(copy.body.borrow().has_duplicate_keys());
        assert_eq!(text.rc_count(), 4);
        drop(source);
        assert_eq!(text.rc_count(), 2);
        drop(copy);
        assert_eq!(text.rc_count(), 1);
        assert!(keys.iter().all(|k| k.rc_count() == 1));
    }

    #[test]
    fn sparse_unset_maps_current_key_next_and_end_across_holes() {
        use crate::builtins::array::pointer_element;

        let _request = crate::RequestGuard::begin();
        let (mut table, keys) = sparse_hash_fixture();
        for removed in [1, 11, 23] {
            let keep: Vec<_> = (1..24).step_by(2).filter(|&i| i != removed).collect();
            for ip in 0..=24 {
                table.set_ip(ip);
                let source = ArrayHandle::new(table);
                let mut copy = source.clone();
                assert!(copy.try_remove_zstr_releasable(&keys[removed], |_| true));
                let at = keep.partition_point(|&i| i < ip);
                assert_eq!((copy.len(), copy.used(), copy.ip()), (11, 11, at));
                assert_eq!(copy.generation(), source.generation() + 1);
                assert_eq!(copy.next_index(), 91);
                assert_eq!(source.used(), 24);
                assert_eq!(source.body.borrow().ip as usize, ip);
                assert_eq!(keys[removed].rc_count(), 2);
                assert_eq!(copy.find_zstr_pos(&keys[removed]), None);
                for (pos, &i) in keep.iter().enumerate() {
                    assert_eq!(copy.find_zstr_pos(&keys[i]), Some(pos));
                    assert_eq!(keys[i].rc_count(), 3);
                }
                let a = ArrayHandle::make_mut(&mut copy);
                let check = |value: Zval, expected: Option<&usize>| match expected {
                    Some(&i) => assert!(matches!(value, Zval::Long(v) if v == i as i64)),
                    None => assert!(matches!(value, Zval::Bool(false))),
                };
                check(pointer_element(a, b'c'), keep.get(at));
                match keep.get(at) {
                    Some(&i) => assert!(matches!(
                        pointer_element(a, b'k'), Zval::Str(k) if k == keys[i]
                    )),
                    None => assert!(matches!(pointer_element(a, b'k'), Zval::Null)),
                }
                check(pointer_element(a, b'n'), keep.get(at + 1));
                check(pointer_element(a, b'e'), keep.last());
                drop(copy);
                table = ArrayHandle::try_unwrap(source).ok().unwrap();
            }
        }
        drop(table);
        assert!(keys.iter().all(|key| key.rc_count() == 1));
    }

    #[test]
    fn sparse_unset_of_last_owner_keeps_initialized_storage_and_append_index() {
        let _request = crate::RequestGuard::begin();
        let (mut table, keys) = sparse_hash_fixture();
        for key in keys[..23].iter().skip(1).step_by(2) {
            table.remove(&Key::Str(key.clone()));
        }
        let text = ZStr::from_slice(b"removed");
        table.set(Key::Str(keys[23].clone()), Zval::Str(text.clone()));
        table.end_ip();
        let source = ArrayHandle::new(table);
        let mut owner = source.clone();
        assert!(owner.try_remove_zstr_releasable(&keys[23], |_| true));
        assert_eq!(text.rc_count(), 2);
        assert_eq!((owner.len(), owner.used(), owner.ip()), (0, 0, 0));
        assert_eq!(owner.shrink_to(), 0);
        assert_eq!(owner.shrink_gen(), source.shrink_gen() + 1);
        assert!(!owner.is_packed());
        assert!(owner.has_bucket_allocation());
        assert_eq!(owner.body.borrow().flags.get(), 0);
        assert_eq!(owner.next_index(), 91);
        assert_eq!(ArrayHandle::make_mut(&mut owner).push(Zval::Null), Some(0));
        assert_eq!(owner.find_pos(&Key::Int(91)), Some(0));
        assert_eq!(source.find_zstr_pos(&keys[23]), Some(23));
    }

    #[test]
    fn sparse_unset_skips_borrowed_reference_and_restores_owners_on_unwind() {
        use std::panic::{AssertUnwindSafe, catch_unwind};

        let _request = crate::RequestGuard::begin();
        let (mut table, keys) = sparse_hash_fixture();
        let text = ZStr::from_slice(b"value");
        let alias = ZRef::new(Zval::Long(7));
        table.set(Key::Str(keys[1].clone()), Zval::Str(text.clone()));
        table.set(Key::Str(keys[3].clone()), Zval::Ref(alias.clone()));
        for i in [5, 17] {
            table.set(Key::Str(keys[i].clone()), Zval::Ref(ZRef::new(Zval::Null)));
        }
        let source = ArrayHandle::new(table);
        let read = source.read_entry_at(17).unwrap();
        let Zval::Ref(reference) = read.value() else {
            unreachable!()
        };
        let _held = reference.borrow_mut();
        let before = crate::mem::usage_now();
        let mut copy = source.clone();
        let result = catch_unwind(AssertUnwindSafe(|| {
            copy.try_remove_zstr_releasable(&keys[23], |_| true)
        }));
        assert!(result.is_err());
        drop(result);
        assert!(ArrayHandle::ptr_eq(&copy, &source));
        assert_eq!(text.rc_count(), 2);
        assert_eq!(alias.refcount(), 2);
        assert_eq!(keys[1].rc_count(), 2);
        assert_eq!(crate::mem::usage_now(), before);
        assert!(copy.try_remove_zstr_releasable(&keys[17], |_| true));
        assert_eq!(copy.used(), 11);
        assert_eq!(text.rc_count(), 3);
        assert_eq!(alias.refcount(), 3);
        assert!(matches!(
            copy.query_zstr(&keys[5], Zval::clone),
            Some(Zval::Null)
        ));
        assert!(!copy.body.borrow().has_flag(ArrayBody::HAS_PROMOTED_SLOT));
        assert!(copy.body.borrow().has_flag(ArrayBody::MAY_HAVE_DIRECT_REFS));
        drop(copy);
        assert_eq!(crate::mem::usage_now(), before);
    }

    #[test]
    fn sparse_shared_writes_refresh_hits_and_vacancies_and_leave_room_to_move() {
        let _request = crate::RequestGuard::begin();
        let (table, keys) = sparse_hash_fixture();
        let source = ArrayHandle::new(table);
        let mut copy = source.clone();
        assert!(!copy.try_set_shared_releasable(
            Key::Str(keys[21].clone()),
            || panic!(),
            |_| false
        ));
        assert!(ArrayHandle::ptr_eq(&source, &copy));
        for i in [21, 2] {
            let mut copy = source.clone();
            assert!(copy.try_set_shared_releasable(
                Key::Str(keys[i].clone()),
                || Zval::Long(99),
                |_| true,
            ));
            assert_eq!(copy.used(), if i == 21 { 12 } else { 13 });
            assert!(matches!(
                copy.query_zstr(&keys[i], Zval::clone),
                Some(Zval::Long(99))
            ));
            assert_eq!(source.find_zstr_pos(&keys[i]), (i == 21).then_some(i));
        }
        assert!(copy.try_remove_zstr_releasable(&keys[1], |_| true));
        let a = ArrayHandle::make_mut(&mut copy);
        {
            let body = a.body.borrow();
            let ArrayData::Hash(buckets, index) = &body.data else {
                unreachable!()
            };
            assert_eq!(index.slot_count(), 16);
            assert!(buckets.capacity() > buckets.len());
        }
        assert!(matches!(a.try_reinsert_zstr(&keys[3]), Some(Zval::Long(3))));
        assert_eq!(keys[3].rc_count(), 3);
        assert_eq!(a.find_zstr_pos(&keys[3]), Some(11));
        a.push(Zval::Null);
        assert_eq!(a.find_pos(&Key::Int(91)), Some(12));
        assert_eq!(source.next_index(), 91);
    }

    #[test]
    fn separating_inline_unset_retains_only_surviving_keys_and_values() {
        use crate::class::ClassEntry;
        use crate::object::ZObj;

        let _request = crate::RequestGuard::begin();
        let keys: Vec<_> = (0..)
            .map(|i| ZStr::from_slice(format!("field-{i}").as_bytes()))
            .filter(|k| k.array_hash() & 7 == 7)
            .take(5)
            .collect();
        let text = ZStr::from_slice(b"payload");
        let child = ArrayHandle::new(ZArray::from_list(vec![Zval::Long(7)]));
        let ce = ClassEntry::shared(ClassEntry::placeholder(0, "test".into()));
        let object = ZObj::from_defaults(&ce);
        let mut table = ZArray::from_unique_str_keys(
            5,
            keys.iter().cloned().zip([
                Zval::Str(text.clone()),
                Zval::Null,
                Zval::Arr(child.clone()),
                Zval::Null,
                Zval::Obj(object.clone()),
            ]),
        );
        for i in [1, 3] {
            table.remove(&Key::Str(keys[i].clone()));
        }
        table.set_next_free(73);
        let source = ArrayHandle::new(table);
        let flags = source.body.borrow().flags.get();
        assert!(ArrayBody::can_copy_inline(flags));
        assert_ne!(flags & ArrayBody::MAY_HAVE_OWNED_VAL, 0);
        for removed in [0, 2, 4] {
            let mut copy = source.clone();
            assert!(copy.try_remove_zstr_releasable(&keys[removed], |_| true));
            let used = if removed == 4 { 3 } else { 5 };
            assert_eq!((copy.len(), copy.used(), copy.next_index()), (2, used, 73));
            assert_eq!(text.rc_count(), 2 + usize::from(removed != 0));
            assert_eq!(
                ArrayHandle::strong_count(&child),
                2 + usize::from(removed != 2)
            );
            assert_eq!(object.refcount(), 2 + usize::from(removed != 4));
            {
                let body = copy.body.borrow();
                for (i, key) in keys.iter().enumerate() {
                    let present = i % 2 == 0;
                    let kept = present && i != removed;
                    assert_eq!(source.find_zstr_pos(key), present.then_some(i));
                    assert_eq!(body.find_zstr_pos(key), kept.then_some(i));
                    assert_eq!(body.find_str_pos(key), kept.then_some(i));
                    assert_eq!(key.rc_count(), 1 + usize::from(present) + usize::from(kept));
                    if i < used {
                        assert_eq!(body.val_slot(i).is_hole(), !kept);
                    }
                    match (i, body.get_str(key)) {
                        (0, Some(Zval::Str(s))) => assert_eq!(s, &text),
                        (2, Some(Zval::Arr(a))) => assert!(ArrayHandle::ptr_eq(a, &child)),
                        (4, Some(Zval::Obj(o))) => assert!(ZObj::ptr_eq(o, &object)),
                        (_, None) if !kept => {}
                        _ => panic!("unexpected value at {i}"),
                    }
                }
            }
            drop(copy);
            assert_eq!(text.rc_count(), 2);
            assert_eq!(ArrayHandle::strong_count(&child), 2);
            assert_eq!(object.refcount(), 2);
        }
        drop(source);
        assert!(keys.iter().all(|k| k.rc_count() == 1));
        assert_eq!(text.rc_count(), 1);
        assert_eq!(ArrayHandle::strong_count(&child), 1);
        assert_eq!(object.refcount(), 1);
    }

    #[test]
    fn separating_inline_unset_preserves_permanent_strings_and_resource_counts() {
        use crate::resource::{Resource, ResourceKind};

        let _request = crate::RequestGuard::begin();
        let permanent = ZStr::one_byte(b'x');
        let count = permanent.rc_count();
        let text = ZStr::from_slice(b"counted");
        let resource = Rc::new(Resource::new(1, ResourceKind::Closed));
        let mut table = ZArray::from_entries(vec![
            (Key::Str(permanent.clone()), Zval::Str(text.clone())),
            (Key::Int(7), Zval::Null),
            (Key::Str(text.clone()), Zval::Resource(resource.clone())),
            (Key::Int(8), Zval::Long(1)),
            (Key::from("last"), Zval::Str(permanent.clone())),
        ]);
        table.remove(&Key::Int(7));
        let source = ArrayHandle::new(table);
        for (pos, key) in [(0, &permanent), (2, &text), (4, &ZStr::from_slice(b"last"))] {
            let mut copy = source.clone();
            assert!(copy.try_remove_zstr_releasable(key, |_| true));
            assert_eq!(copy.find_zstr_pos(key), None);
            assert_eq!(source.find_zstr_pos(key), Some(pos));
            assert_eq!(copy.find_pos(&Key::Int(8)), Some(3));
            assert!(copy.body.borrow().val_slot(1).is_hole());
            assert_eq!(text.rc_count(), 4 + usize::from(pos == 4));
            assert_eq!(Rc::strong_count(&resource), 2 + usize::from(pos != 2));
            assert_eq!(permanent.rc_count(), count);
        }
        drop(source);
        assert_eq!(text.rc_count(), 1);
        assert_eq!(Rc::strong_count(&resource), 1);
        assert_eq!(permanent.rc_count(), count);
    }

    #[test]
    fn separating_unset_keeps_offsets_cursors_and_append_history() {
        let _request = crate::RequestGuard::begin();
        let keys: Vec<_> = (0..8)
            .map(|i| ZStr::from_slice(format!("field{i}").as_bytes()))
            .collect();
        for (count, holes, remove) in [
            (1, &[][..], 0),
            (6, &[], 0),
            (6, &[], 3),
            (6, &[], 5),
            (8, &[0, 2, 3], 1),
            (8, &[0, 5, 6], 7),
        ] {
            let mut table = ZArray::new();
            for (i, key) in keys[..count].iter().enumerate() {
                table.set(Key::Str(key.clone()), Zval::Long(i as i64));
            }
            for &i in holes {
                table.remove(&Key::Str(keys[i].clone()));
            }
            table.set_next_free(91);
            table.note_splice(&ZArray::new(), CursorPositions::from([0, 1, 3, 4]));
            table.set_ip(remove);
            let original = ArrayHandle::new(table);
            original.for_each_direct_ref(|_| unreachable!());
            let mut copy = original.clone();
            assert!(copy.try_remove_zstr_releasable(&keys[remove], |_| true));
            let live: Vec<_> = (0..count)
                .filter(|&i| i != remove && !holes.contains(&i))
                .collect();
            let used = live.last().map_or(0, |last| last + 1);
            assert_eq!((copy.len(), copy.used()), (live.len(), used));
            assert_eq!(
                copy.ip(),
                live.iter().copied().find(|&i| i > remove).unwrap_or(used)
            );
            assert_eq!(copy.iter_id(), original.iter_id());
            assert_eq!(copy.generation(), original.generation());
            assert_eq!(
                copy.copy_src(),
                Some(ArrayHandle::as_ptr(&original) as usize)
            );
            assert_eq!(copy.splice_gen(), original.splice_gen());
            assert_eq!(copy.splice_position(2), Some(3));
            assert_eq!(copy.next_index(), 91);
            assert_eq!(
                copy.shrink_gen(),
                original.shrink_gen() + u32::from(used < count)
            );
            if used < count {
                assert_eq!(copy.shrink_to(), used as u32);
            }
            assert!(original.body.borrow().has_flag(ArrayBody::NO_DIRECT_REFS));
            assert!(!copy.body.borrow().has_flag(ArrayBody::MAY_HAVE_OWNED_VAL));
            assert_eq!(original.find_zstr_pos(&keys[remove]), Some(remove));
            assert_eq!(original.ip(), remove);
            assert_eq!(copy.find_zstr_pos(&keys[remove]), None);
            let mut cursor = 0;
            for i in live {
                let (at, entry) = copy.cursor_entry(cursor, false, true);
                assert_eq!(at, i);
                assert!(
                    matches!(entry, Some((Zval::Str(key), Zval::Long(v))) if key == keys[i] && v == i as i64)
                );
                assert_eq!(copy.find_zstr_pos(&keys[i]), Some(i));
                cursor = at + 1;
            }
            assert!(copy.cursor_entry(cursor, false, true).1.is_none());
            // A full eight-bucket table compacts its holes on the append.
            let append_at = if used == 8 { copy.len() } else { used };
            ArrayHandle::make_mut(&mut copy).push(Zval::Null);
            assert_eq!(copy.find_pos(&Key::Int(91)), Some(append_at));
            assert_eq!(original.len(), count - holes.len());
        }
    }

    #[test]
    fn separating_unset_never_reads_the_removed_reference_payload() {
        let _request = crate::RequestGuard::begin();
        let removed = ZStr::from_slice(b"removed");
        let shared = ZRef::new(Zval::Bool(true));
        let original = ArrayHandle::new(ZArray::from_entries(vec![
            (Key::from("unwrap"), Zval::Ref(ZRef::new(Zval::Long(17)))),
            (Key::Str(removed.clone()), Zval::Ref(ZRef::new(Zval::Null))),
            (Key::from("alias"), Zval::Ref(shared.clone())),
        ]));
        let read = original.read_entry_at(1).unwrap();
        let Zval::Ref(reference) = read.value() else {
            unreachable!()
        };
        // A full COW copy would borrow this unique reference to unwrap it.
        assert_eq!(reference.refcount(), 1);
        let _held = reference.borrow_mut();
        let mut copy = original.clone();
        assert!(copy.try_remove_zstr_releasable(&removed, |_| true));
        assert_eq!(removed.rc_count(), 2);
        assert_eq!(copy.find_zstr_pos(&removed), None);
        assert!(matches!(
            copy.query_str(b"unwrap", Zval::clone),
            Some(Zval::Long(17))
        ));
        assert!(
            matches!(copy.query_str(b"alias", Zval::clone), Some(Zval::Ref(r)) if ZRef::ptr_eq(&shared, &r))
        );
        assert!(copy.body.borrow().has_flag(ArrayBody::MAY_HAVE_DIRECT_REFS));
        assert!(!copy.body.borrow().has_flag(ArrayBody::HAS_PROMOTED_SLOT));
    }

    #[test]
    fn separating_unset_skips_object_retirement_and_retains_other_owners() {
        use crate::class::ClassEntry;
        use crate::object::ZObj;

        let _request = crate::RequestGuard::begin();
        let ce = ClassEntry::shared(ClassEntry::placeholder(0, "test".into()));
        let obj = ZObj::from_defaults(&ce);
        let kept = ZObj::from_defaults(&ce);
        let key = ZStr::from_slice(b"deleted");
        let text = ZStr::from_slice(b"retained");
        let mut table = ZArray::new();
        table.set(Key::from("string"), Zval::Str(text.clone()));
        table.set(Key::Str(key.clone()), Zval::Obj(obj.clone()));
        table.set(Key::from("other"), Zval::Obj(kept.clone()));
        let original = ArrayHandle::new(table);
        let mut copy = original.clone();
        assert_eq!(obj.gc_idx.get(), 0);
        assert!(copy.try_remove_zstr_releasable(&key, |_| true));
        assert_eq!(obj.gc_idx.get(), 0);
        assert_eq!(obj.refcount(), 2);
        assert_eq!(kept.refcount(), 3);
        assert_eq!(original.find_zstr_pos(&key), Some(1));
        assert_eq!(copy.find_zstr_pos(&key), None);
        assert_eq!(text.rc_count(), 3);
        assert!(matches!(
            copy.cursor_entry(0, true, false),
            (2, Some((_, Zval::Obj(_))))
        ));
        let ptr = ArrayHandle::as_ptr(&copy);
        assert!(copy.try_remove_zstr_releasable(&ZStr::from_slice(b"string"), |_| true));
        assert_eq!(ArrayHandle::as_ptr(&copy), ptr);
        assert_eq!(text.rc_count(), 2);
        drop(copy);
        assert_eq!(kept.refcount(), 2);
    }

    #[test]
    fn separating_unset_charges_exactly_the_full_copy_then_delete_usage() {
        use crate::mem;
        let _request = crate::RequestGuard::begin();
        mem::reset_request();
        mem::calibrate();
        for count in [1, 6, 128, 513, 1536] {
            let mut table = ZArray::new();
            for i in 0..count {
                table.set(Key::from(format!("item{i}").as_str()), Zval::Long(i));
            }
            if count > 6 {
                table.remove(&Key::from("item1"));
                table.remove(&Key::from("item2"));
            }
            let original = ArrayHandle::new(table);
            for pos in [0, count / 2, count - 1] {
                let key = ZStr::from_slice(format!("item{pos}").as_bytes());
                let before = mem::usage_now();
                let mut control = original.clone();
                drop(ArrayHandle::make_mut(&mut control).remove(&Key::Str(key.clone())));
                let expected = mem::usage_now();
                assert!(expected > before);
                drop(control);
                assert_eq!(mem::usage_now(), before);
                let mut copy = original.clone();
                assert!(copy.try_remove_zstr_releasable(&key, |_| true));
                assert_eq!(mem::usage_now(), expected, "count={count}, pos={pos}");
                drop(copy);
                assert_eq!(mem::usage_now(), before);
            }
        }
    }
}

#[cfg(test)]
mod entry_read_tests {
    use super::*;
    use crate::zval::ZRef;

    #[test]
    fn sparse_copy_maps_holes_and_eof_and_preserves_live_undefined_slots() {
        let _request = crate::RequestGuard::begin();
        let (mut table, keys) = sparse_hash_fixture();
        table.set(Key::Int(-9), Zval::Long(42));
        table.for_each_direct_ref(|_| unreachable!());
        for ip in 0..=25 {
            table.set_ip(ip);
            let copy = table.clone();
            assert_eq!((copy.len(), copy.used()), (13, 13));
            assert_eq!(copy.ip(), ip / 2 + usize::from(ip == 25));
            assert_eq!(copy.find_pos(&Key::Int(-9)), Some(12));
            assert_eq!(copy.next_index(), 91);
            assert_eq!(copy.body.borrow().flags.get(), 0);
        }
        let token = table.bucket_token(9);
        let held = table.update_bucket(&token, std::mem::take).unwrap();
        let copy = table.clone();
        assert_eq!(copy.find_zstr_pos(&keys[9]), Some(4));
        assert!(copy.body.borrow().bucket_is_addressable(4));
        assert!(matches!(
            copy.query_zstr(&keys[9], Zval::clone),
            Some(Zval::Undef)
        ));
        assert!(copy.query_bucket(&token, |_| ()).is_none());
        table.update_bucket(&token, |v| *v = held).unwrap();
        assert!(matches!(
            table.query_zstr(&keys[9], Zval::clone),
            Some(Zval::Long(9))
        ));
    }

    #[test]
    fn sparse_copy_preserves_offsets_exported_for_unset_and_foreach() {
        let _request = crate::RequestGuard::begin();
        let (table, keys) = sparse_hash_fixture();
        let source = ArrayHandle::new(table);
        let mut owner = source.clone();
        let pos = owner.find_pos(&Key::Str(keys[19].clone())).unwrap();
        assert!(matches!(
            ArrayHandle::make_mut(&mut owner).remove_at(pos),
            Zval::Long(19)
        ));
        assert_eq!(owner.used(), 24);
        assert_eq!(source.find_zstr_pos(&keys[19]), Some(19));
        let id = owner.iter_id();
        let first = (*owner).clone();
        let second = first.clone();
        assert_eq!(second.iter_id(), id);
        assert_eq!(second.find_zstr_pos(&keys[21]), Some(21));
        assert_eq!(second.generation(), owner.generation());
    }

    #[test]
    fn single_packed_value_keeps_its_flags_and_first_reservation() {
        let _request = crate::RequestGuard::begin();
        let text = ZStr::from_slice(b"payload");
        let child = ArrayHandle::new(ZArray::new());
        for value in [
            Zval::Long(9),
            Zval::Str(ZStr::one_byte(b'x')),
            Zval::Str(text.clone()),
            Zval::Arr(child.clone()),
            Zval::Ref(ZRef::new(Zval::Long(2))),
        ] {
            let flags = ArrayBody::value_flags(&value);
            let mut body = ArrayBody::from_values(std::iter::once(value));
            assert_eq!(body.flags.get(), flags);
            assert_eq!((body.len(), body.used(), body.next_index()), (1, 1, 1));
            let ArrayData::Packed(slots) = &body.data else {
                panic!("expected a packed singleton");
            };
            assert_eq!(slots.capacity(), 8);
            assert_eq!(body.push_reserved(|| Zval::Long(2)), Some(1));
        }
        assert_eq!(text.rc_count(), 1);
        assert_eq!(ArrayHandle::strong_count(&child), 1);
    }

    #[test]
    fn leaf_bucket_release_handles_singletons_holes_and_repeated_owners() {
        use crate::class::ClassEntry;
        use crate::object::ZObj;
        use crate::resource::{Resource, ResourceKind};

        let _request = crate::RequestGuard::begin();
        let text = ZStr::from_slice(b"repeated");
        let ce = ClassEntry::shared(ClassEntry::placeholder(0, "test".into()));
        let object = ZObj::from_defaults(&ce);
        let resource = Rc::new(Resource::new(1, ResourceKind::Closed));
        for count in [1, 6] {
            let mut buckets = OwnedVec::with_capacity(count);
            for i in 0..count {
                if i == 1 {
                    buckets.push(Bucket::hole());
                    continue;
                }
                let value = match i {
                    2 => Zval::Long(7),
                    3 => Zval::Str(text.clone()),
                    4 => Zval::Resource(resource.clone()),
                    _ => Zval::Obj(object.clone()),
                };
                buckets.push(Bucket {
                    key: ArraySlot::new(Key::Str(text.clone())),
                    val: ArraySlot::new(value),
                });
            }
            ArrayBody::drop_leaf_buckets(&mut buckets);
            assert!(buckets.is_empty());
            assert_eq!(text.rc_count(), 1);
            assert_eq!(object.refcount(), 1);
            assert_eq!(Rc::strong_count(&resource), 1);
        }
    }

    #[test]
    fn singleton_hash_releases_shared_and_deep_children() {
        let _request = crate::RequestGuard::begin();
        let key = ZStr::from_slice(b"child");
        let leaf = ArrayHandle::new(ZArray::new());
        let wrap = |child| {
            ArrayHandle::new(ZArray::from_unique_str_keys(
                1,
                [(key.clone(), Zval::Arr(child))],
            ))
        };
        drop(wrap(leaf.clone()));
        assert_eq!(ArrayHandle::strong_count(&leaf), 1);
        let mut parent = leaf.clone();
        for _ in 0..64 {
            parent = wrap(parent);
        }
        assert_eq!(key.rc_count(), 65);
        drop(parent);
        assert_eq!(key.rc_count(), 1);
        assert_eq!(ArrayHandle::strong_count(&leaf), 1);
    }

    #[test]
    fn filter_prefix_packed_keeps_dense_lists_and_indexes_sparse_results() {
        let _request = crate::RequestGuard::begin();
        let src = ZArray::from_list((0..8).map(Zval::Long).collect());
        for (keys, miss, packed) in [
            (&[0, 1, 2, 3, 4, 5, 6, 7][..], None, true),
            (&[0, 1, 2], None, true),
            (&[0, 1, 4, 7], None, false),
            (&[1, 3, 6], None, false),
            (&[], None, true),
            (&[0, 1], Some(3), true),
            (&[0, 3], Some(5), false),
        ] {
            let mut out = ZArray::new();
            let stopped = src.filter_prefix(&mut out, |v| {
                let Zval::Long(i) = v else { unreachable!() };
                (Some(*i as usize) != miss).then(|| keys.contains(i))
            });
            assert_eq!(stopped, miss);
            assert_eq!((out.len(), out.used()), (keys.len(), keys.len()));
            assert_eq!(out.is_packed(), packed);
            assert_eq!(out.has_bucket_allocation(), !keys.is_empty());
            for (pos, &key) in keys.iter().enumerate() {
                assert_eq!(out.find_pos(&Key::Int(key)), Some(pos));
                assert!(matches!(out.query_int(key, Zval::clone), Some(Zval::Long(n)) if n == key));
            }
            let next = keys.last().map_or(0, |i| i + 1);
            assert_eq!(out.next_index(), next);
            out.push(Zval::Null);
            assert_eq!(out.find_pos(&Key::Int(next)), Some(keys.len()));
        }
    }

    #[test]
    fn filter_prefix_preserves_promoted_string_keys_and_rolls_back_on_unwind() {
        use std::panic::{AssertUnwindSafe, catch_unwind};

        let _request = crate::RequestGuard::begin();
        let key = ZStr::from_slice(b"01");
        let text = ZStr::from_slice(b"payload");
        let src = ZArray::from_entries(vec![
            (Key::Str(key.clone()), Zval::Str(text.clone())),
            (Key::Int(1), Zval::Long(1)),
            (Key::Str(ZStr::one_byte(b'x')), Zval::Null),
        ]);
        let read = src.read_entry_at(0).unwrap();
        let mut out = ZArray::new();
        let result = catch_unwind(AssertUnwindSafe(|| {
            src.filter_prefix(&mut out, |v| {
                assert!(!matches!(v, Zval::Null));
                Some(true)
            })
        }));
        assert!(result.is_err());
        assert!(out.is_empty());
        assert_eq!((key.rc_count(), text.rc_count()), (2, 2));
        assert_eq!(src.filter_prefix(&mut out, |_| Some(true)), None);
        assert_eq!(out.find_zstr_pos(&key), Some(0));
        assert_eq!(out.find_pos(&Key::Int(1)), Some(1));
        assert_eq!(out.find_str_pos(b"x"), Some(2));
        assert_eq!(out.next_index(), 2);
        assert_eq!((key.rc_count(), text.rc_count()), (3, 3));
        drop((read, out));
        assert_eq!((key.rc_count(), text.rc_count()), (2, 2));
    }

    #[test]
    fn filter_prefix_grows_past_the_initial_reserve_and_skips_holes() {
        let _request = crate::RequestGuard::begin();
        let mut src = ZArray::from_list((0..300).map(Zval::Long).collect());
        src.remove(&Key::Int(99));
        for hash in [false, true] {
            if hash {
                src.make_hash();
                src.remove(&Key::Int(101));
            }
            let mut out = ZArray::new();
            let miss = src.filter_prefix(&mut out, |v| {
                (!matches!(v, Zval::Long(280))).then_some(true)
            });
            let count = 279 - usize::from(hash);
            assert_eq!(miss, Some(count));
            assert_eq!(
                (out.len(), out.used(), out.next_index()),
                (count, count, 280)
            );
            assert_eq!(out.body.borrow().bucket_capacity(), 512);
            for i in 0..300 {
                assert_eq!(
                    out.find_pos(&Key::Int(i)).is_some(),
                    i < 280 && i != 99 && !(hash && i == 101)
                );
            }
        }
    }

    #[test]
    fn filter_prefix_mixed_commits_shared_references_and_integer_history_on_miss() {
        let _request = crate::RequestGuard::begin();
        let alias = ZRef::new(Zval::Long(7));
        let text = ZStr::from_slice(b"kept");
        let mut src = ZArray::from_entries(vec![
            (Key::from("text"), Zval::Str(text.clone())),
            (Key::Int(55), Zval::Null),
            (Key::Int(-7), Zval::Long(2)),
            (Key::from("alias"), Zval::Ref(alias.clone())),
            (Key::Int(-12), Zval::Long(3)),
            (Key::Int(91), Zval::Bool(false)),
            (Key::Int(i64::MAX), Zval::Long(4)),
        ]);
        src.remove(&Key::Int(55));
        for stop in [true, false] {
            let mut out = ZArray::new();
            let miss = src.filter_prefix(&mut out, |v| match v {
                Zval::Bool(_) => Some(false),
                Zval::Long(4) if stop => None,
                _ => Some(true),
            });
            assert_eq!(miss, stop.then_some(5));
            assert_eq!(out.len(), if stop { 4 } else { 5 });
            assert_eq!(out.used(), out.len());
            assert_eq!(out.find_str_pos(b"text"), Some(0));
            assert_eq!(out.find_pos(&Key::Int(-7)), Some(1));
            assert_eq!(out.find_str_pos(b"alias"), Some(2));
            assert_eq!(out.find_pos(&Key::Int(-12)), Some(3));
            assert_eq!(out.find_pos(&Key::Int(91)), None);
            assert_eq!(out.find_pos(&Key::Int(i64::MAX)), (!stop).then_some(4));
            assert_eq!(out.next_index(), if stop { -6 } else { i64::MAX });
            assert_eq!(alias.refcount(), 3);
            assert_eq!(text.rc_count(), 3);
            assert!(out.body.borrow().has_flag(ArrayBody::MAY_HAVE_DIRECT_REFS));
            assert!(
                out.query_str(
                    b"alias",
                    |v| matches!(v, Zval::Ref(r) if ZRef::ptr_eq(r, &alias))
                )
                .unwrap()
            );
            if stop {
                out.push(Zval::Null);
                assert_eq!(out.find_pos(&Key::Int(-6)), Some(4));
            }
        }
        assert_eq!(alias.refcount(), 2);
        assert_eq!(text.rc_count(), 2);
    }

    #[test]
    fn declared_layout_reuses_wrapped_probes_and_reserves_for_omitted_slots() {
        let _request = crate::RequestGuard::begin();
        let layout = DeclaredKeyLayout::new(
            (0..)
                .map(|i| ZStr::from_slice(format!("field-{i}").as_bytes()))
                .filter(|key| key.array_hash() & 15 == 15)
                .take(12)
                .collect(),
        );
        let keys = layout.keys();
        let values: Vec<_> = (0..12).map(Zval::Long).collect();
        let cast = |props: &[Zval], extra| {
            ZArray::from_declared_unique_str_keys::<true>(&layout, props.iter(), extra)
        };
        let mut first = cast(&values, 0);
        first.remove(&Key::Str(keys[0].clone()));
        first.set(Key::from("new"), Zval::Null);
        let mut partial = values.clone();
        partial[0] = Zval::Undef;
        partial[7] = Zval::Undef;
        let empty = vec![Zval::Undef; 12];
        for (props, extra) in [(&values, 0), (&partial, 0), (&empty, 0), (&partial, 5)] {
            let out = cast(props, extra);
            let body = out.body.borrow();
            let ArrayData::Hash(buckets, index) = &body.data else {
                unreachable!()
            };
            assert_eq!(buckets.capacity(), 12 + extra);
            assert_eq!(body.bucket_capacity(), if extra == 0 { 16 } else { 32 });
            assert_eq!(index.slot_count(), if extra == 0 { 16 } else { 32 });
            assert_eq!(body.flags.get(), 0);
            let mut next = 0;
            for (key, value) in keys.iter().zip(props) {
                assert_eq!(body.find_zstr_pos(key), (!value.is_undef()).then_some(next));
                next += usize::from(!value.is_undef());
            }
            assert_eq!(
                (body.len(), body.used(), body.is_list()),
                (next, next, next == 0)
            );
        }
        assert_eq!(first.find_zstr_pos(&keys[0]), None);
        assert_eq!(first.find_zstr_pos(&keys[11]), Some(11));
    }

    #[test]
    fn declared_layout_flags_follow_separation_and_dynamic_reserve() {
        let _request = crate::RequestGuard::begin();
        let text = ZStr::from_slice(b"payload");
        let layout = DeclaredKeyLayout::new(Box::new(["a".into(), "b".into()]));
        let props = [Zval::Ref(ZRef::new(Zval::Str(text.clone()))), Zval::Null];
        let separated = ZArray::from_declared_unique_str_keys::<true>(&layout, props.iter(), 0);
        assert_eq!(
            separated.body.borrow().flags.get(),
            ArrayBody::MAY_HAVE_OWNED_VAL
        );
        assert!(matches!(
            separated.query_zstr(&layout.keys()[0], Zval::clone),
            Some(Zval::Str(_))
        ));
        let mut retained = ZArray::from_declared_unique_str_keys::<false>(&layout, props.iter(), 7);
        assert_eq!(retained.body.borrow().flags.get(), ArrayBody::VALUE_FLAGS);
        assert_eq!(retained.body.borrow().bucket_capacity(), 16);
        assert!(matches!(
            retained.query_zstr(&layout.keys()[0], Zval::clone),
            Some(Zval::Ref(_))
        ));
        for i in 0..7 {
            retained.set(Key::Int(i), Zval::Null);
        }
        assert_eq!(retained.find_pos(&Key::Int(6)), Some(8));
        assert_eq!(retained.next_index(), 7);
        drop((separated, retained, props));
        assert_eq!(text.rc_count(), 1);
    }

    #[test]
    fn unique_string_tables_fill_to_the_probe_limit_before_growing() {
        let _request = crate::RequestGuard::begin();
        for count in [6, 12, 24, 48] {
            let keys: Vec<_> = (0..=count)
                .map(|i| ZStr::from_slice(format!("field-{i}").as_bytes()))
                .collect();
            let mut table = ArrayBody::from_unique_str_keys(
                count,
                keys[..count].iter().map(|k| (k.clone(), Zval::Null)),
            );
            let slots = |body: &ArrayBody| match &body.data {
                ArrayData::Hash(_, index) => index.slot_count(),
                _ => unreachable!(),
            };
            assert_eq!(slots(&table), count * 4 / 3);
            table.set(Key::Str(keys[count].clone()), Zval::Long(1));
            assert_eq!(slots(&table), count * 8 / 3);
            for (i, key) in keys.iter().enumerate() {
                assert_eq!(table.find_zstr_pos(key), Some(i));
            }
        }
    }

    #[test]
    fn empty_next_free_one_is_shared_uncharged_and_separates_across_requests() {
        let mut identity = None;
        for _ in 0..3 {
            let _request = crate::RequestGuard::begin();
            crate::mem::reset_request();
            crate::mem::calibrate();
            let usage = crate::mem::usage_now();
            let original = ArrayHandle::empty_next_free_1();
            let ptr = ArrayHandle::as_ptr(&original);
            assert_eq!(*identity.get_or_insert(ptr), ptr);
            assert!(ArrayHandle::strong_count(&original) >= 2);
            let mut copy = ArrayHandle::empty_next_free_1();
            assert!(ArrayHandle::ptr_eq(&copy, &original));
            assert_eq!((copy.len(), copy.next_index(), copy.ip()), (0, 1, 0));
            copy.for_each_entry(|_, _| panic!("empty table yielded an entry"));
            assert_eq!(crate::mem::usage_now(), usage);

            assert_eq!(
                ArrayHandle::make_mut(&mut copy).push(Zval::Long(42)),
                Some(1)
            );
            assert!(!ArrayHandle::ptr_eq(&copy, &original));
            assert!(copy.query_int(0, |_| ()).is_none());
            assert!(matches!(
                copy.query_int(1, Zval::clone),
                Some(Zval::Long(42))
            ));
            assert_eq!(copy.next_index(), 2);
            assert_eq!((original.len(), original.next_index()), (0, 1));
            assert!(crate::mem::usage_now() > usage);
            drop(copy);
            drop(original);
            assert_eq!(crate::mem::usage_now(), usage);
        }
    }

    #[test]
    fn integer_write_probes_survive_holes_separation_and_compaction() {
        let _request = crate::RequestGuard::begin();
        // Wrap the probe chain, then reuse a tombstone, compact, or rehash.
        let keys: Vec<_> = (0..).filter(|&i| hash_int(i) & 15 == 15).take(13).collect();
        for count in [5, 8, 12] {
            let mut body = ArrayBody::new();
            body.make_hash();
            for &key in &keys[..count] {
                body.set(Key::Int(key), Zval::Long(key));
            }
            body.remove(&Key::Int(keys[1]));
            let key = Key::Int(keys[count]);
            let vacancy = body.probe_write(&key).unwrap_err();
            assert!(vacancy.is_some());
            let mut copy = body.copy(std::ptr::null(), CopyPurpose::Insert);
            copy.insert_probed(key, Zval::Bool(true), vacancy);
            assert_eq!(copy.len(), count);
            assert_eq!(copy.next_index(), keys[count] + 1);
            assert!(matches!(copy.get_int(keys[count]), Some(Zval::Bool(true))));
            assert!(body.find_int_pos(keys[count]).is_none());
            for (i, &k) in keys[..count].iter().enumerate() {
                assert_eq!(copy.find_int_pos(k).is_some(), i != 1);
            }
            copy.set(Key::Int(keys[2]), Zval::Null);
            assert_eq!(copy.len(), count);
            assert!(matches!(copy.get_int(keys[2]), Some(Zval::Null)));
            assert!(matches!(body.get_int(keys[2]), Some(Zval::Long(_))));
        }
    }

    #[test]
    fn unique_string_builder_owns_only_completed_entries_on_unwind() {
        use std::panic::{AssertUnwindSafe, catch_unwind};

        let _request = crate::RequestGuard::begin();
        let keys: Vec<_> = (0..17)
            .map(|i| ZStr::from_slice(format!("property-{i}").as_bytes()))
            .collect();
        let value = ZRef::new(Zval::Long(42));
        for stop in 0..keys.len() {
            let result = catch_unwind(AssertUnwindSafe(|| {
                ArrayBody::from_unique_str_keys(
                    keys.len(),
                    keys.iter().enumerate().filter_map(|(i, key)| {
                        assert_ne!(i, stop);
                        (i % 3 != 1).then(|| (key.clone(), Zval::Ref(value.clone())))
                    }),
                )
            }));
            assert!(result.is_err());
            assert!(keys.iter().all(|key| key.rc_count() == 1));
            assert_eq!(value.refcount(), 1);
        }
        let body = ArrayBody::from_unique_str_keys(
            keys.len(),
            keys.iter()
                .map(|key| (key.clone(), Zval::Ref(value.clone()))),
        );
        assert!(body.has_flag(ArrayBody::MAY_HAVE_DIRECT_REFS));
        assert_eq!(value.refcount(), keys.len() + 1);
        for (pos, key) in keys.iter().enumerate() {
            assert_eq!(body.find_zstr_pos(key), Some(pos));
        }
        drop(body);
        assert_eq!(value.refcount(), 1);
    }

    #[test]
    fn missing_insert_preserves_packed_gaps_and_hash_append_history() {
        let _request = crate::RequestGuard::begin();
        let mut body = ArrayBody::with_capacity(8);
        for i in [0, 1, 3, 4, 5, 7, 9] {
            assert_eq!(body.insert_missing(Key::Int(i), Zval::Long(i)), i as usize);
            assert_eq!(body.next_index(), i + 1);
            assert!(body.data.is_packed());
        }
        assert_eq!(
            (body.len(), body.used(), body.bucket_capacity()),
            (7, 10, 16)
        );
        assert_eq!(body.find_int_pos(2), None);
        // An insertion into an interior gap appends after conversion.
        assert_eq!(body.insert_missing(Key::Int(2), Zval::Null), 7);
        assert!(!body.data.is_packed());
        assert_eq!(body.find_int_pos(9), Some(6));
        assert_eq!(body.next_index(), 10);
        let name = ZStr::from_slice(b"field");
        assert_eq!(
            body.insert_missing(Key::Str(name.clone()), Zval::Str(name.clone())),
            8
        );
        assert!(body.has_flag(ArrayBody::MAY_HAVE_OWNED_VAL));
        for i in 10..42 {
            assert_eq!(
                body.insert_missing(Key::Int(i), Zval::Long(i)),
                i as usize - 1
            );
        }
        assert_eq!(body.find_zstr_pos(&name), Some(8));
        assert_eq!(body.next_index(), 42);
        assert_eq!(body.find_int_pos(41), Some(40));
        drop(body);
        assert_eq!(name.rc_count(), 1);
    }

    #[test]
    fn missing_insert_reuses_probe_holes_and_compacts_only_full_tables() {
        let _request = crate::RequestGuard::begin();
        let mut body = ArrayBody::new();
        let keys: Vec<_> = (0..)
            .map(|i| ZStr::from_slice(format!("collision-{i}").as_bytes()))
            .filter(|key| key.array_hash() & 15 == 15)
            .take(9)
            .collect();
        for (pos, key) in keys[..6].iter().enumerate() {
            assert_eq!(body.insert_missing(Key::Str(key.clone()), Zval::Null), pos);
        }
        body.remove(&Key::Str(keys[2].clone()));
        for (pos, key) in [(6, &keys[6]), (7, &keys[7]), (7, &keys[8])] {
            assert_eq!(body.insert_missing(Key::Str(key.clone()), Zval::Null), pos);
        }
        assert_eq!((body.len(), body.used(), body.bucket_capacity()), (8, 8, 8));
        for (i, key) in keys.iter().enumerate() {
            assert_eq!(
                body.find_zstr_pos(key),
                (i != 2).then_some(i - usize::from(i > 2))
            );
        }
        assert_eq!(body.insert_missing(Key::Int(-5), Zval::Long(1)), 8);
        assert_eq!(body.next_index(), -4);
        body.insert_missing(Key::Int(i64::MAX), Zval::Long(2));
        assert_eq!(body.next_index(), i64::MAX);
    }

    #[test]
    fn small_literal_growth_keeps_logical_offsets_and_cow_probes() {
        let _request = crate::RequestGuard::begin();
        let keys: Vec<_> = (0..)
            .map(|i| ZStr::from_slice(format!("field-{i}").as_bytes()))
            .filter(|key| key.array_hash() & 7 == 7)
            .take(9)
            .collect();
        for count in 1..=6 {
            let mut table = ZArray::from_unique_str_keys(
                count,
                keys[..count]
                    .iter()
                    .map(|k| (k.clone(), Zval::Str(k.clone()))),
            );
            {
                let body = table.body.borrow();
                let ArrayData::Hash(buckets, index) = &body.data else {
                    unreachable!()
                };
                assert_eq!(body.bucket_capacity(), 8);
                assert_eq!(buckets.capacity(), if count <= 4 { 4 } else { 8 });
                assert_eq!(index.slot_count(), 8);
                assert_eq!(body.next_index(), 0);
            }
            let snapshot = table.clone();
            let token = table.bucket_token(0);
            for key in &keys[count..8] {
                table.set(Key::Str(key.clone()), Zval::Null);
            }
            assert!(
                table
                    .query_bucket(&token, |v| matches!(v, Zval::Str(_)))
                    .unwrap()
            );
            table.set(Key::from("0"), Zval::Long(5));
            assert!(table.query_bucket(&token, |_| ()).is_none());
            assert_eq!(table.find_pos(&Key::Int(0)), Some(8));
            for (i, key) in keys.iter().enumerate() {
                assert_eq!(table.find_zstr_pos(key), (i < 8).then_some(i));
                assert_eq!(snapshot.find_zstr_pos(key), (i < count).then_some(i));
            }
        }
    }

    #[test]
    fn singleton_copy_tracks_the_separated_value_while_a_read_survives() {
        let _request = crate::RequestGuard::begin();
        for mixed in [false, true] {
            let mut table =
                ZArray::from_exact_values(std::iter::once(Zval::Ref(ZRef::new(Zval::Long(17)))));
            if mixed {
                table.make_hash();
            }
            let read = table.read_entry_at(0).unwrap();
            let copy = table.clone();
            assert_eq!(copy.next_index(), 1);
            assert_eq!(copy.body.borrow().flags.get() & ArrayBody::VALUE_FLAGS, 0);
            assert!(matches!(copy.get_int(0).as_deref(), Some(Zval::Long(17))));
            assert!(matches!(read.value(), Zval::Ref(_)));
            let alias = ZRef::new(Zval::str("retained"));
            drop(copy.native_replace_at(0, Zval::Ref(alias.clone())));
            let separated = copy.clone();
            assert!(
                matches!(separated.get_int(0).as_deref(), Some(Zval::Ref(r)) if ZRef::ptr_eq(r, &alias))
            );
            assert_eq!(alias.refcount(), 3);
        }
    }

    #[test]
    fn filtered_string_tables_preserve_capacity_and_probe_order() {
        let _request = crate::RequestGuard::begin();
        let keys: Vec<_> = (0..)
            .map(|i| ZStr::from_slice(format!("field-{i}").as_bytes()))
            .filter(|key| key.array_hash() & 31 == 31)
            .take(13)
            .collect();
        for count in [0, 1, 7, keys.len()] {
            let entries = keys
                .iter()
                .enumerate()
                .filter(|(i, _)| *i < count)
                .map(|(i, key)| (key.clone(), Zval::Long(i as i64)));
            let mut table = ZArray::from_unique_str_keys(keys.len(), entries);
            assert_eq!(table.body.borrow().bucket_capacity(), 16);
            assert_eq!(table.has_bucket_allocation(), count != 0);
            assert_eq!((table.len(), table.used()), (count, count));
            for (i, key) in keys.iter().enumerate() {
                assert_eq!(table.find_str_pos(key), (i < count).then_some(i));
            }
            if count > 0 {
                table.remove(&Key::Str(keys[0].clone()));
            }
            table.set(Key::from("new"), Zval::Long(42));
            for (i, key) in keys[..count].iter().enumerate().skip(1) {
                assert_eq!(table.find_zstr_pos(key), Some(i));
            }
        }
    }

    #[test]
    fn exact_key_words_preserve_length_and_every_byte_across_storage_kinds() {
        let _request = crate::RequestGuard::begin();
        let mut table = ZArray::new();
        for len in 0..=8 {
            for bit in 0..=len * 8 {
                let mut bytes = vec![0; len];
                if bit < len * 8 {
                    bytes[bit / 8] = 1 << (bit % 8);
                }
                let key = ZStr::from_slice_fast(&bytes);
                assert_eq!(key.array_hash() & EXACT_KEY != 0, len < 8);
                let pos = table.len();
                table.set(Key::Str(key), Zval::Long(pos as i64));
                assert_eq!(table.len(), pos + 1);
                assert_eq!(table.find_str_pos(&bytes), Some(pos));
                let buffered = ZStr::new(bytes);
                assert_eq!(table.find_zstr_pos(&buffered), Some(pos));
            }
        }
    }

    #[test]
    fn decimal_keys_require_canonical_signed_integers() {
        for n in [i64::MIN, i64::MIN + 1, -1, 0, 1, i64::MAX - 1, i64::MAX] {
            assert_eq!(numeric_key(n.to_string().as_bytes()), Some(n));
        }
        for invalid in [
            b"".as_slice(),
            b"-",
            b"-0",
            b"+1",
            b"00",
            b"-01",
            b"1 ",
            b"2\0",
            b"9\xff",
            b"9223372036854775808",
            b"-9223372036854775809",
            b"9999999999999999999",
            b"10000000000000000000",
        ] {
            assert_eq!(numeric_key(invalid), None);
        }
    }

    #[test]
    fn contains_string_offset_handles_packed_holes_and_mixed_numeric_keys() {
        let _request = crate::RequestGuard::begin();
        let mut table = ZArray::new();
        let missing = ZStr::from_slice(b"missing");
        assert!(!table.contains_string_offset(&missing));
        assert_eq!(missing.cached_array_hash(), 0);
        table.push(Zval::Null);
        table.push(Zval::Long(1));
        table.push(Zval::Bool(false));
        table.remove(&Key::Int(1));
        assert!(table.is_packed());
        for mixed in [false, true] {
            if mixed {
                for key in ["01", "-1", "-0", "name", "", "9223372036854775808"] {
                    table.set(Key::from(key), Zval::Null);
                }
                assert!(!table.is_packed());
            }
            for (name, expected) in [
                ("0", true),
                ("1", false),
                ("2", true),
                ("00", false),
                ("01", mixed),
                ("-1", mixed),
                ("-0", mixed),
                ("-2", false),
                ("name", mixed),
                ("", mixed),
                ("9223372036854775808", mixed),
                ("missing", false),
            ] {
                let key = ZStr::from_slice(name.as_bytes());
                assert_eq!(table.contains_string_offset(&key), expected, "{name:?}");
                let _ = key.array_hash();
                assert_eq!(
                    table.contains_string_offset(&key),
                    expected,
                    "cached {name:?}"
                );
            }
        }
    }

    #[test]
    fn cached_offset_classification_follows_string_mutation_and_separation() {
        let _request = crate::RequestGuard::begin();
        for bytes in [
            b"".as_slice(),
            b"0",
            b"01",
            b"-0",
            b"-1",
            b"+1",
            b"7\0",
            b"\xff7",
            b"1234567",
            b"12345678",
            b"-9223372036854775808",
            b"9223372036854775808",
        ] {
            for key in [ZStr::from_slice_fast(bytes), ZStr::new(bytes.to_vec())] {
                let expected = Key::from_bytes(bytes);
                assert_eq!(Key::from_zstr(&key), expected);
                let _ = key.array_hash();
                assert_eq!(Key::from_zstr(&key), expected);
            }
        }
        let mut table = ZArray::new();
        table.set(Key::Int(123), Zval::Long(1));
        table.set(Key::from("x23"), Zval::Long(2));
        for mut key in [ZStr::from_slice(b"x23"), ZStr::new(b"x23".to_vec())] {
            assert!(table.contains_string_offset(&key));
            assert_ne!(key.cached_array_hash() & STRING_OFFSET, 0);
            let saved = key.clone();
            key.set_byte_padded(0, b'1', b' ');
            assert!(matches!(
                table.query_string_offset(&key, Zval::clone),
                Some(Zval::Long(1))
            ));
            assert!(matches!(
                table.query_string_offset(&saved, Zval::clone),
                Some(Zval::Long(2))
            ));
            drop(saved);
            key.set_byte_padded(0, b'x', b' ');
            assert!(table.contains_string_offset(&key));
            key.set_byte_padded(0, b'1', b' ');
            assert_eq!(Key::from_zstr(&key), Key::Int(123));
        }
    }

    #[test]
    fn string_probe_checks_promoted_keys_and_keeps_searching_after_tag_collisions() {
        let mut table = ZArray::new();
        let key = ZStr::from_slice(b"find\0me");
        table.set(Key::Int(-1), Zval::Long(1));
        table.set(Key::from("find\0mE"), Zval::Long(2));
        table.set(Key::from("find\0me\0"), Zval::Long(4));
        table.set(Key::Str(key.clone()), Zval::Long(3));
        let query = ZStr::from_slice(key.as_bytes());
        // Force the same tag for an integer, a short key, a long key and the hit.
        {
            let mut body = table.body.borrow_mut();
            let ArrayData::Hash(_, index) = &mut body.data else {
                unreachable!()
            };
            index.clear();
            for pos in 0..4 {
                index.insert_unique(query.array_hash(), pos);
            }
        }
        assert_eq!(table.find_zstr_pos(&query), Some(3));
        assert_eq!(table.find_str_pos(&query), Some(3));
        let reads = [0, 1, 2, 3].map(|p| table.read_entry_at(p).unwrap());
        assert_eq!(table.find_zstr_pos(&query), Some(3));
        assert_eq!(table.find_str_pos(&query), Some(3));
        assert!(matches!(
            table.query_zstr(&key, Zval::clone),
            Some(Zval::Long(3))
        ));
        drop(reads);
        table.set(Key::Str(query.clone()), Zval::Long(5));
        assert_eq!(table.len(), 4);
        assert!(matches!(
            table.query_zstr(&key, Zval::clone),
            Some(Zval::Long(5))
        ));
        table.remove(&Key::Str(query.clone()));
        table.set(Key::Str(query), Zval::Long(6));
        assert_eq!(table.len(), 4);
        assert!(matches!(
            table.query_zstr(&key, Zval::clone),
            Some(Zval::Long(6))
        ));
    }

    #[test]
    fn string_write_recovers_the_tombstone_before_a_false_tag_hit() {
        let _request = crate::RequestGuard::begin();
        let key = ZStr::from_slice(b"target");
        let hash = key.array_hash();
        let mut table = ZArray::new();
        table.set(Key::Int(-1), Zval::Null);
        table.set(Key::from("other"), Zval::Null);
        table.set(Key::Str(key.clone()), Zval::Long(1));
        let mut body = table.body.borrow_mut();
        let ArrayData::Hash(buckets, index) = &mut body.data else {
            unreachable!()
        };
        index.clear();
        for pos in 0..3 {
            index.insert_unique(hash, pos);
        }
        index.remove(hash, |&pos| pos == 0);
        assert_eq!(
            ArrayBody::probe_indexed_string(buckets, index, &key).ok(),
            Some(2)
        );
        index.remove(hash, |&pos| pos == 2);
        let vacant = ArrayBody::probe_indexed_string(buckets, index, &key).unwrap_err();
        index.insert_probed(vacant, 2, false);
        assert_eq!(index.first_candidate(hash).unwrap().1, 2);
    }

    #[test]
    fn indexed_value_reads_check_the_first_bucket_and_later_collisions() {
        let _request = crate::RequestGuard::begin();
        for bytes in [b"key\0".as_slice(), b"long\0key", b"longer than two words"] {
            let key = ZStr::from_slice(bytes);
            let other = ZStr::from_slice(b"unrelated");
            let mut table = ZArray::new();
            table.set(Key::Str(other), Zval::Long(1));
            table.set(Key::Str(key.clone()), Zval::Long(2));
            let query = ZStr::new(bytes.to_vec());
            let check = |table: &ZArray| {
                for name in [&key, &query] {
                    assert!(matches!(
                        table.query_zstr(name, Zval::clone),
                        Some(Zval::Long(2))
                    ));
                }
            };
            check(&table);
            {
                let mut body = table.body.borrow_mut();
                let ArrayData::Hash(_, index) = &mut body.data else {
                    unreachable!()
                };
                index.clear();
                index.insert_unique(key.array_hash(), 0);
                index.insert_unique(key.array_hash(), 1);
            }
            check(&table);
            let held = table.read_entry_at(1).unwrap();
            check(&table);
            drop(held);
            table.set_hash_reset(true);
            assert!(table.query_zstr(&query, Zval::clone).is_none());
        }
    }

    #[test]
    fn indexed_string_reads_follow_replacement_while_a_snapshot_is_held() {
        let _request = crate::RequestGuard::begin();
        let key = ZStr::from_slice(b"field\0name");
        let text = ZStr::from_slice(b"original");
        let mut table = ZArray::new();
        table.set(Key::Str(key.clone()), Zval::Str(text.clone()));
        let held = table.read_entry_at(0).unwrap();
        let query = ZStr::from_slice(key.as_bytes());
        assert_eq!(
            table.query_zstr(
                &query,
                |v| matches!(v, Zval::Str(s) if ZStr::ptr_eq(s, &text))
            ),
            Some(true)
        );
        assert_eq!(text.rc_count(), 2);
        drop(table.native_replace(Key::Str(query.clone()), Zval::Long(42)));
        assert!(matches!(
            table.query_zstr(&query, Zval::clone),
            Some(Zval::Long(42))
        ));
        assert!(matches!(held.value(), Zval::Str(s) if ZStr::ptr_eq(s, &text)));
        drop(held);
        assert_eq!(text.rc_count(), 1);
    }

    #[test]
    fn rebuilding_mixed_indices_preserves_colliding_keys_and_snapshot_positions() {
        let _request = crate::RequestGuard::begin();
        // The first probe wraps at the end of a 16-slot index.
        let keys: Vec<_> = (0..)
            .map(|i| ZStr::from_slice(format!("field-{i}").as_bytes()))
            .filter(|key| key.array_hash() & 15 == 15)
            .take(8)
            .collect();
        let mut table = ZArray::from_list(vec![Zval::Long(10), Zval::Long(20)]);
        for (i, key) in keys.iter().take(6).enumerate() {
            table.set(Key::Str(key.clone()), Zval::Long(i as i64));
        }
        let snapshot = table.clone();
        drop(table.remove(&Key::Int(0)));
        drop(table.remove(&Key::Str(keys[1].clone())));
        // The ninth insertion compacts the full bucket buffer.
        for key in &keys[6..] {
            table.set(Key::Str(key.clone()), Zval::Null);
        }
        assert_eq!(table.find_pos(&Key::Int(1)), Some(0));
        assert_eq!(table.find_zstr_pos(&keys[1]), None);
        for (pos, i) in [0, 2, 3, 4, 5, 6, 7].into_iter().enumerate() {
            assert_eq!(table.find_zstr_pos(&keys[i]), Some(pos + 1));
        }
        for (i, key) in keys.iter().take(6).enumerate() {
            assert_eq!(snapshot.find_zstr_pos(key), Some(i + 2));
        }
        drop(table);
        drop(snapshot);
        assert!(keys.iter().all(|key| key.rc_count() == 1));
    }

    #[test]
    fn short_key_equality_checks_every_byte_and_the_length() {
        let data = b"\0a\xffbc\0d\x80efghijklmno";
        for len in 0..=data.len() {
            let key = &data[..len];
            let mut other = key.to_vec();
            assert!(equal_key_bytes(key, &other));
            for byte in 0..len {
                other[byte] ^= 1;
                assert!(!equal_key_bytes(key, &other));
                other[byte] ^= 1;
            }
            other.push(0);
            assert!(!equal_key_bytes(key, &other));
        }
    }

    #[test]
    fn byte_writes_match_single_byte_hash_spans() {
        use std::hash::{BuildHasher, Hasher};
        let mut bytes = FastBuildHasher.build_hasher();
        let mut spans = FastBuildHasher.build_hasher();
        for byte in 0..=u8::MAX {
            bytes.write_u8(byte);
            spans.write(&[byte]);
            assert_eq!(bytes.finish(), spans.finish());
        }
    }

    #[test]
    fn hash_words_match_zero_padded_bytes_at_every_alignment() {
        let input: Vec<u8> = (0..=255).map(|i| (i as u8).wrapping_mul(157)).collect();
        for offset in 0..8 {
            for len in 0..=input.len() - offset {
                let bytes = &input[offset..offset + len];
                let mut h = 0x1319_8a2e_0370_7344 ^ len as u64;
                for chunk in bytes.chunks(8) {
                    let mut padded = [0u8; 8];
                    padded[..chunk.len()].copy_from_slice(chunk);
                    let factor = if chunk.len() == 8 {
                        0x9e37_79b9_7f4a_7c15
                    } else {
                        0xa076_1d64_78bd_642f
                    };
                    h = fold_mul(h ^ u64::from_le_bytes(padded), factor);
                }
                let expected = fold_mul(h, 0xe703_7ed1_a0b4_28db);
                assert_eq!(hash_words(bytes), expected);
                if len >= 8 {
                    assert_eq!(hash_bytes(bytes) & HASH_MASK, expected & HASH_MASK);
                }
            }
        }
    }

    #[test]
    fn scalar_reads_keep_inline_slots_and_snapshot_the_old_value() {
        let _request = crate::RequestGuard::begin();
        let mut table = ZArray::from_list(vec![Zval::Long(7), Zval::Bool(false)]);
        for hash in [false, true] {
            if hash {
                table.make_hash();
            }
            let (entry, bytes) = crate::mem::measure_untracked(|| table.read_entry_at(0).unwrap());
            assert_eq!(bytes, 0);
            assert!(matches!(entry.key(), Key::Int(0)));
            assert!(matches!(entry.value(), Zval::Long(7)));
            drop(table.native_replace(Key::Int(0), Zval::Long(8)));
            assert!(matches!(entry.value(), Zval::Long(7)));
            assert!(table.has_only_scalars());
            let copy = table.clone();
            assert!(matches!(copy.get_int(0).as_deref(), Some(Zval::Long(8))));
            assert!(copy.has_only_scalars());
            drop(table.native_replace(Key::Int(0), Zval::Long(7)));
        }
        table.set(Key::from("field"), Zval::Double(1.5));
        let read = table.get_str(b"field").unwrap();
        assert!(matches!(&*read, Zval::Double(v) if *v == 1.5));
        assert!(table.has_only_scalars());
    }

    #[test]
    fn nested_copies_retain_children_and_separate_later_direct_references() {
        let _request = crate::RequestGuard::begin();
        let child = ArrayHandle::new(ZArray::new());
        for hash in [false, true] {
            let mut table = ZArray::from_list(vec![Zval::Arr(child.clone()), Zval::Null]);
            if hash {
                table.set(Key::from("field"), Zval::Long(3));
            }
            assert!(
                !table
                    .body
                    .borrow()
                    .has_flag(ArrayBody::MAY_HAVE_DIRECT_REFS)
            );
            let copy = table.clone();
            assert_eq!(ArrayHandle::strong_count(&child), 3);
            drop(copy);
            assert_eq!(ArrayHandle::strong_count(&child), 2);
            let token = table.escaping_bucket_token(1);
            token
                .update(|slot| *slot = Zval::Ref(ZRef::new(Zval::Long(23))))
                .unwrap();
            let copy = table.clone();
            assert!(matches!(copy.get_int(1).as_deref(), Some(Zval::Long(23))));
            assert!(matches!(table.get_int(1).as_deref(), Some(Zval::Ref(_))));
        }
        assert_eq!(ArrayHandle::strong_count(&child), 1);
    }

    #[test]
    fn promotion_does_not_charge_php_heap_or_copy_nested_array_owner() {
        crate::mem::calibrate();
        let base = crate::mem::usage_now();
        let child = ArrayHandle::new(ZArray::from_list(vec![Zval::Long(1)]));
        let array = ZArray::from_list(vec![Zval::Arr(child.clone())]);
        let before = crate::mem::usage_now();
        assert!(before > base);
        let entry = array.read_entry_at(0).unwrap();
        assert_eq!(crate::mem::usage_now(), before);
        assert_eq!(ArrayHandle::strong_count(&child), 2);
        assert!(matches!(entry.value(), Zval::Arr(a) if ArrayHandle::ptr_eq(a, &child)));
        drop(entry);
        drop(array);
        assert_eq!(ArrayHandle::strong_count(&child), 1);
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
        let mut array = ZArray::from_list(vec![Zval::str("owned")]);
        drop(array.read_entry_at(0).unwrap());
        drop(array.replace_at(0, Zval::Long(2)));
        assert!(matches!(array.get_int(0).as_deref(), Some(Zval::Long(2))));
        assert!(matches!(array.remove(&Key::Int(0)), Some(Zval::Long(2))));
        assert!(array.read_entry_at(0).is_none());
    }

    #[test]
    fn promoted_nested_arrays_keep_iterative_cleanup() {
        let leaf = ZRef::new(Zval::Long(1));
        let mut value = Zval::Ref(leaf.clone());
        for _ in 0..16_384 {
            let array = ZArray::from_list(vec![value]);
            drop(array.read_entry_at(0).unwrap());
            value = Zval::arr(array);
        }
        assert_eq!(leaf.refcount(), 2);
        drop(value);
        assert_eq!(leaf.refcount(), 1);
    }

    #[test]
    fn final_repeated_child_resumes_each_packed_and_hash_suffix() {
        let marker = ZStr::from_slice(b"held after child");
        let mut child = ArrayHandle::new(ZArray::from_list(vec![Zval::Str(marker.clone())]));
        let leaf = ArrayHandle::downgrade(&child);
        for level in 0..4096 {
            let mut parent = ZArray::from_list(vec![
                Zval::Arr(child.clone()),
                Zval::Long(1),
                Zval::Arr(child),
                Zval::Str(marker.clone()),
            ]);
            if level % 2 == 0 {
                parent.set(Key::from("suffix"), Zval::Str(marker.clone()));
            }
            parent.remove(&Key::Int(1));
            drop(parent.read_entry_at(2).unwrap());
            child = ArrayHandle::new(parent);
        }
        assert!(leaf.upgrade().is_some());
        drop(child);
        assert!(leaf.upgrade().is_none());
        assert_eq!(marker.rc_count(), 1);
    }

    #[test]
    fn shared_reads_survive_detachment_without_copying_or_buffering_php_owners() {
        let key = ZStr::from_slice(b"held-reference");
        let reference = ZRef::new(Zval::new_arr());
        let mut array = ZArray::new();
        array.set(Key::Str(key.clone()), Zval::Ref(reference.clone()));
        // Force the iterative destruction path, including the aliased first
        // value. Copying that Ref merely to destroy it would buffer a GC root.
        array.push(Zval::arr(ZArray::from_list(vec![Zval::new_arr()])));
        let array = ArrayHandle::new(array);
        let entry = array.read_entry_at(0).unwrap();
        let value = array.get_str(b"held-reference").unwrap();
        assert_eq!(ArrayHandle::strong_count(&array), 1);
        assert_eq!(reference.refcount(), 2);
        assert_eq!(reference.0.gc_idx.get(), 0);
        let roots = crate::vm::gc::status().3;
        drop(array.detach_for_gc());
        assert!(array.is_empty());
        assert_eq!(key.rc_count(), 2);
        assert_eq!(reference.refcount(), 2);
        assert_eq!(reference.0.gc_idx.get(), 0);
        assert_eq!(crate::vm::gc::status().3, roots);
        assert!(matches!(&*value, Zval::Ref(r) if ZRef::ptr_eq(r, &reference)));
        drop(entry);
        assert_eq!(key.rc_count(), 1);
        assert_eq!(reference.refcount(), 2);
        drop(value);
        assert_eq!(reference.refcount(), 1);
        assert_ne!(reference.0.gc_idx.get(), 0);
    }

    #[test]
    fn minimum_next_index_is_distinct_from_absence() {
        let mut array = ZArray::new();
        assert_eq!(array.next_index(), 0);
        array.set_next_free(i64::MIN);
        assert_eq!(array.next_index(), i64::MIN);
        let mut copy = array.clone();
        copy.push(Zval::Long(1)).unwrap();
        assert!(copy.contains_key(&Key::Int(i64::MIN)));
        assert_eq!(copy.next_index(), i64::MIN + 1);
        array.clear();
        assert_eq!(array.next_index(), 0);
    }

    #[test]
    fn cursors_observe_current_values_and_reject_retired_storage() {
        let array = ZArray::from_list(vec![Zval::Long(1)]);
        let cursor = array.entry_cursors().next().unwrap();
        assert_eq!(
            cursor.query(|_, value| matches!(value, Zval::Long(1))),
            Some(true)
        );
        // Model a pending location's short write without holding any body
        // borrow through the subsequent observation.
        array.body.borrow_mut().set(Key::Int(0), Zval::Long(2));
        assert_eq!(
            cursor.query(|_, value| matches!(value, Zval::Long(2))),
            Some(true)
        );
        drop(array.detach_for_gc());
        assert!(cursor.query(|_, _| ()).is_none());
    }

    #[test]
    fn php_dereferencing_stays_owned_with_rust_deref_in_scope() {
        use std::ops::Deref;

        let reference = ZRef::new(Zval::Long(7));
        let array = ZArray::from_list(vec![Zval::Ref(reference.clone())]);
        let read = array.get_int(0).unwrap();
        let borrowed: &Zval = Deref::deref(&read);
        assert!(matches!(borrowed, Zval::Ref(_)));
        let dereferenced: Zval = read.deref();
        assert!(matches!(dereferenced, Zval::Long(7)));
        let snapshot = read.to_value();
        assert!(matches!(&snapshot, Zval::Ref(r) if ZRef::ptr_eq(r, &reference)));
        assert_eq!(reference.refcount(), 3);
        drop(snapshot);
        assert_eq!(reference.refcount(), 2);
    }
}

#[cfg(test)]
mod bucket_token_tests {
    use super::*;

    #[test]
    fn tokens_follow_bucket_growth_not_vec_reallocation() {
        let mut table = ZArray::new();
        table.set(Key::from("x"), Zval::Long(1));
        let token = table.bucket_token(0);
        for i in 0..7 {
            table.set(Key::from_bytes(format!("k{i}").as_bytes()), Zval::Long(i));
        }
        assert_eq!(
            table.query_bucket(&token, |value| matches!(value, Zval::Long(1))),
            Some(true)
        );
        table.set(Key::from("grow"), Zval::Long(8));
        assert!(table.query_bucket(&token, |_| ()).is_none());
        assert!(table.update_bucket(&token, |_| ()).is_none());
    }

    #[test]
    fn deleted_tail_offsets_can_be_reused_without_resurrection() {
        let mut table = ZArray::new();
        table.set(Key::from("x"), Zval::Long(1));
        let token = table.bucket_token(0);
        drop(table.remove(&Key::from("x")));
        assert!(table.query_bucket(&token, |_| ()).is_none());
        table.set(Key::from("replacement"), Zval::Long(2));
        assert_eq!(
            table.query_bucket(&token, |value| matches!(value, Zval::Long(2))),
            Some(true)
        );
        drop(table.update_bucket(&token, |slot| std::mem::replace(slot, Zval::Long(3))));
        assert!(matches!(
            table.get_str(b"replacement").as_deref(),
            Some(Zval::Long(3))
        ));
    }

    #[test]
    fn taking_a_mixed_value_does_not_delete_its_bucket() {
        let mut table = ZArray::new();
        table.set(Key::from("x"), Zval::Long(1));
        table.set(Key::from("next"), Zval::Long(2));
        let token = table.bucket_token(0);
        let taken = table.update_bucket(&token, std::mem::take).unwrap();
        assert_eq!(
            table.query_bucket(&token, |value| matches!(value, Zval::Undef)),
            Some(true)
        );
        drop(table.update_bucket(&token, |slot| std::mem::replace(slot, taken)));
        assert!(matches!(
            table.get_str(b"x").as_deref(),
            Some(Zval::Long(1))
        ));
        drop(table.remove(&Key::from("x")));
        assert!(table.query_bucket(&token, |_| ()).is_none());
        assert!(table.update_bucket(&token, |_| ()).is_none());
    }

    #[test]
    fn mixed_compaction_rebuilds_wrapped_probes_and_maps_the_cursor() {
        let _request = crate::RequestGuard::begin();
        let keys: Vec<_> = (0..)
            .map(|i| ZStr::from_slice(format!("key-{i}").as_bytes()))
            .filter(|key| key.array_hash() & 127 == 127)
            .take(12)
            .collect();
        for capacity in [16, 64] {
            for ip in 0..=13 {
                let mut body = ArrayBody::from_unique_str_keys(
                    capacity,
                    keys.iter()
                        .enumerate()
                        .map(|(i, k)| (k.clone(), Zval::Long(i as i64))),
                );
                let keep = [1, 4, 5, 9, 11];
                for (i, key) in keys.iter().enumerate() {
                    if !keep.contains(&i) {
                        drop(body.remove(&Key::Str(key.clone())));
                    }
                }
                body.set_ip(ip);
                let snapshot = body.copy(std::ptr::null(), CopyPurpose::PreserveKeys);
                body.compact();
                assert_eq!(body.ip(), keep.iter().filter(|&&i| i < ip).count());
                let ArrayData::Hash(_, index) = &body.data else {
                    unreachable!()
                };
                assert_eq!(index.slot_count(), if capacity == 16 { 32 } else { 16 });
                for (i, key) in keys.iter().enumerate() {
                    assert_eq!(body.find_zstr_pos(key), keep.iter().position(|&p| p == i));
                    assert_eq!(snapshot.find_zstr_pos(key), keep.contains(&i).then_some(i));
                }
                body.set(Key::Int(-1), Zval::Bool(true));
                assert_eq!(body.find_int_pos(-1), Some(keep.len()));
            }
        }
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
        assert!(table.query_bucket(&token, |_| ()).is_none());
        table.set(Key::from("new"), Zval::Long(8));
        assert_eq!(table.find_str_pos(b"k4"), Some(0));
        assert_eq!(
            table.query_bucket(&token, |value| matches!(value, Zval::Long(4))),
            Some(true)
        );
    }

    #[test]
    fn copies_and_representation_changes_have_distinct_storage() {
        let mut table = ZArray::from_list(vec![Zval::Long(1)]);
        let token = table.bucket_token(0);
        let copy = table.clone();
        assert!(copy.query_bucket(&token, |_| ()).is_none());
        assert_eq!(
            table.query_bucket(&token, |value| matches!(value, Zval::Long(1))),
            Some(true)
        );
        assert_eq!(copy.copy_src(), Some(std::ptr::from_ref(&table) as usize));
        table.set(Key::from("mixed"), Zval::Long(2));
        assert!(table.query_bucket(&token, |_| ()).is_none());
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
        assert!(table.query_bucket(&token, |_| ()).is_none());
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
        assert_eq!(
            sorted.query_bucket(&token, |value| matches!(value, Zval::Long(2))),
            Some(true)
        );
        drop(sorted.take_entries());
        assert!(sorted.query_bucket(&token, |_| ()).is_none());
    }
}

#[cfg(test)]
mod escaping_bucket_tests {
    use super::*;

    #[cfg(all(
        not(target_os = "wasi"),
        any(target_arch = "aarch64", target_arch = "x86_64")
    ))]
    #[test]
    fn removing_the_last_duplicate_keeps_the_earlier_bucket_and_splice_history() {
        let _request = crate::RequestGuard::begin();
        let key = ZStr::from_slice(b"duplicate");
        let mut table = ZArray::new();
        table.set(Key::Str(key.clone()), Zval::Long(1));
        table.set(Key::Int(40), Zval::Bool(true));
        {
            let mut body = table.body.borrow_mut();
            body.note_layout(ArrayBody::DUPLICATE_KEYS);
            body.hash_insert_new(Key::Str(key.clone()), Zval::Long(2));
            body.cursors.shift(-1);
            body.cursors = body.cursors.after_splice([0, 2, 3].into());
        }
        table.end_ip();
        let source = ArrayHandle::new(table);
        let mut copy = source.clone();
        assert!(copy.try_remove_zstr_releasable(&key, |v| matches!(v, Zval::Long(2))));
        assert_eq!(source.find_zstr_pos(&key), Some(2));
        assert_eq!(copy.find_zstr_pos(&key), Some(0));
        assert_eq!(copy.foreach_epoch(), source.foreach_epoch());
        assert_eq!(copy.foreach_offset(), -1);
        assert_eq!(copy.splice_gen(), source.splice_gen());
        assert_eq!(copy.splice_position(1), Some(2));
        assert_eq!(copy.copy_src(), Some(ArrayHandle::as_ptr(&source) as usize));
        assert_eq!(copy.shrink_to(), 2);
        assert_eq!(copy.next_index(), 41);
        ArrayHandle::make_mut(&mut copy).push(Zval::Long(3));
        assert_eq!(copy.ip(), 2);
        assert!(matches!(
            copy.cursor_entry(2, false, true),
            (2, Some((Zval::Long(41), Zval::Long(3))))
        ));
        assert!(copy.try_remove_zstr_releasable(&key, |v| matches!(v, Zval::Long(1))));
        assert_eq!(copy.find_zstr_pos(&key), None);
        assert_eq!(source.len(), 3);
    }

    #[test]
    fn body_promotion_keeps_php_header_counts_and_allocation_charge() {
        crate::mem::calibrate();
        let reference = crate::zval::ZRef::new(Zval::Long(1));
        let table = ArrayHandle::new(ZArray::from_list(vec![Zval::Ref(reference.clone())]));
        let charged = crate::mem::usage_now();
        let token = table.escaping_bucket_token(0);
        assert_eq!(crate::mem::usage_now(), charged);
        assert_eq!(ArrayHandle::strong_count(&table), 1);
        assert_eq!(ArrayHandle::weak_count(&table), 0);
        assert_eq!(reference.refcount(), 2);
        assert_eq!(token.query(|v| matches!(v, Zval::Ref(_))), Some(true));
        drop(table);
        assert_eq!(reference.refcount(), 1);
        assert!(token.query(|_| ()).is_none());
    }

    #[test]
    fn unpinned_location_addresses_original_body_after_header_cow() {
        let mut current = ArrayHandle::new(ZArray::from_list(vec![Zval::Long(1)]));
        let token = current.escaping_bucket_token(0);
        let original = current.clone();
        ArrayHandle::make_mut(&mut current).set(Key::Int(0), Zval::Long(9));
        drop(token.update(|value| std::mem::replace(value, Zval::Long(2))));
        assert_eq!(
            original.query(&Key::Int(0), |v| matches!(v, Zval::Long(2))),
            Some(true)
        );
        assert_eq!(
            current.query(&Key::Int(0), |v| matches!(v, Zval::Long(9))),
            Some(true)
        );
        assert_eq!(ArrayHandle::strong_count(&original), 1);
        drop(original);
        assert!(token.query(|_| ()).is_none());
    }

    #[test]
    fn native_writes_are_visible_without_header_cow_and_reads_keep_old_versions() {
        let table = ArrayHandle::new(ZArray::from_list(vec![Zval::Long(1)]));
        let alias = table.clone();
        let read = table.get_int(0).unwrap();
        let token = table.escaping_bucket_token(0);
        drop(table.native_replace(Key::Int(0), Zval::Long(2)));
        assert!(matches!(&*read, Zval::Long(1)));
        assert_eq!(
            alias.query(&Key::Int(0), |v| matches!(v, Zval::Long(2))),
            Some(true)
        );
        assert_eq!(token.query(|v| matches!(v, Zval::Long(2))), Some(true));
        drop(read);
        drop(table.native_remove(&Key::Int(0)));
        assert!(token.query(|_| ()).is_none());
        assert_eq!(table.native_push(Zval::Long(3)).unwrap(), 1);
    }

    #[test]
    fn reserved_append_leaves_the_operand_and_bucket_tokens_intact_on_miss() {
        let mut table = ZArray::with_capacity(8);
        assert!(table.push_reserved(|| Zval::Long(0)));
        assert!(table.has_bucket_allocation());
        let token = table.escaping_bucket_token(0);
        for i in 1..8 {
            assert!(table.push_reserved(|| Zval::Long(i)));
        }
        assert!(!table.push_reserved(|| panic!("full buffer consumed the operand")));
        assert_eq!(token.query(|v| matches!(v, Zval::Long(0))), Some(true));
        assert_eq!(table.push(Zval::Long(8)), Some(8));
        assert!(token.query(|_| ()).is_none());
        drop(table.remove(&Key::Int(8)));
        assert!(!table.push_reserved(|| panic!("skipped key consumed the operand")));
        assert_eq!(table.push(Zval::Long(9)), Some(9));
        assert!(table.get_int(8).is_none());
    }

    #[test]
    fn packed_unpack_keeps_shared_references_and_skips_deleted_buckets() {
        let shared = crate::zval::ZRef::new(Zval::Long(11));
        let mut source = ZArray::from_list(vec![
            Zval::Ref(shared.clone()),
            Zval::Long(12),
            Zval::Ref(crate::zval::ZRef::new(Zval::Long(13))),
        ]);
        drop(source.remove(&Key::Int(1)));
        let read = source.get_int(0).unwrap();
        let mut dest = ZArray::from_list(vec![Zval::Null; 7]);
        let token = dest.escaping_bucket_token(0);
        assert!(dest.unpack_packed(&source));
        assert!(token.query(|_| ()).is_none());
        assert_eq!(dest.next_index(), 9);
        assert_eq!(dest.len(), 9);
        assert!(matches!(&*read, Zval::Ref(r) if crate::zval::ZRef::ptr_eq(r, &shared)));
        assert!(
            matches!(&*dest.get_int(7).unwrap(), Zval::Ref(r) if crate::zval::ZRef::ptr_eq(r, &shared))
        );
        assert!(matches!(&*dest.get_int(8).unwrap(), Zval::Long(13)));
    }

    #[test]
    fn scalar_overwrites_preserve_only_proven_negative_root_scans() {
        let cached = |a: &ZArray| a.body.borrow().has_flag(ArrayBody::NO_DIRECT_REFS);
        let prime = |a: &ZArray| a.for_each_direct_ref(|_| panic!("unexpected reference"));
        let mut table = ZArray::from_list(vec![Zval::Long(1), Zval::Null]);
        assert!(table.overwrite_int_scalar(0, Zval::Long(2)));
        assert!(!cached(&table));
        {
            let old = table.get_int(0).unwrap();
            prime(&table);
            assert!(table.overwrite_packed_scalar(0, Zval::Bool(true)));
            assert!(matches!(&*old, Zval::Long(2)));
            assert!(cached(&table));
        }
        let key = ZStr::from_slice(b"key");
        table.set(Key::Str(key.clone()), Zval::Long(3));
        assert!(!cached(&table));
        prime(&table);
        assert!(table.overwrite_int_scalar(1, Zval::Double(2.5)));
        assert!(table.overwrite_string_scalar(&key, Zval::Null));
        assert!(!table.overwrite_int_scalar(99, Zval::Long(4)));
        let reference = crate::zval::ZRef::new(Zval::Long(5));
        assert!(!table.overwrite_string_scalar(&key, Zval::Ref(reference.clone())));
        assert!(cached(&table));
        let mut copy = table.clone();
        assert!(!cached(&copy));
        prime(&copy);
        copy.set(Key::Int(1), Zval::Ref(reference.clone()));
        assert!(!copy.overwrite_int_scalar(1, Zval::Long(6)));
        assert!(!cached(&copy));
        assert!(cached(&table));
        let token = table.escaping_bucket_token(1);
        assert!(table.overwrite_int_scalar(0, Zval::Null));
        prime(&table);
        assert!(!cached(&table));
        drop(token.replace(Zval::Ref(reference)).unwrap());
        for array in [&table, &copy] {
            let mut count = 0;
            array.for_each_direct_ref(|_| count += 1);
            assert_eq!(count, 1);
            assert!(!cached(array));
        }
    }

    #[test]
    fn direct_reference_scan_invalidates_on_writes_and_escaping_slots() {
        let mut table = ZArray::from_list(vec![Zval::Long(1), Zval::Long(2)]);
        let count = |a: &ZArray| {
            let mut n = 0;
            a.for_each_direct_ref(|_| n += 1);
            n
        };
        assert_eq!(count(&table), 0);
        assert!(table.body.borrow().has_flag(ArrayBody::NO_DIRECT_REFS));
        let reference = crate::zval::ZRef::new(Zval::Long(3));
        table.set(Key::Int(1), Zval::Ref(reference.clone()));
        assert_eq!(count(&table), 1);
        assert_eq!(count(&table), 1);
        assert_eq!(count(&table.clone()), 1);
        table.remove(&Key::Int(1));
        assert_eq!(count(&table), 0);
        let token = table.escaping_bucket_token(0);
        assert_eq!(count(&table), 0);
        assert!(!table.body.borrow().has_flag(ArrayBody::NO_DIRECT_REFS));
        drop(token.replace(Zval::Ref(reference)).unwrap());
        assert_eq!(count(&table), 1);
    }

    #[test]
    fn packed_temporary_undef_is_live_but_deleted_gaps_stay_retired() {
        let mut table = ZArray::from_list(vec![Zval::Long(1), Zval::Long(2)]);
        let token = table.escaping_bucket_token(0);
        let taken = token.update(std::mem::take).unwrap();
        assert_eq!(token.query(Zval::is_undef), Some(true));
        drop(token.update(|slot| std::mem::replace(slot, taken)));
        drop(table.remove(&Key::Int(0)));
        assert!(token.update(|_| ()).is_none());
        let mut copy = table.clone();
        assert!(copy.query_entry_at(0, |_, _| ()).is_none());
        assert!(copy.body.borrow_mut().bucket_value_mut(&token).is_none());
        copy.set(Key::Int(3), Zval::Long(3));
        assert!(copy.query_entry_at(2, |_, _| ()).is_none());
    }

    #[test]
    fn escaping_tokens_follow_rebound_sort_and_retire_on_detach() {
        let table = ZArray::from_entries(vec![
            (Key::from("a"), Zval::Long(1)),
            (Key::from("b"), Zval::Long(2)),
        ]);
        let token = table.escaping_bucket_token(0);
        let mut sorted = ZArray::from_entries(vec![
            (Key::from("b"), Zval::Long(2)),
            (Key::from("a"), Zval::Long(1)),
        ]);
        sorted.inherit_identity(&table);
        drop(table);
        assert_eq!(token.query(|v| matches!(v, Zval::Long(2))), Some(true));
        let detached = sorted.detach_for_gc();
        assert!(token.query(|_| ()).is_none());
        drop(detached);
    }

    #[test]
    fn shift_reuses_offsets_with_native_packed_and_mixed_compaction_rules() {
        let mut packed = ZArray::from_list(vec![Zval::Long(1), Zval::Long(2)]);
        let first = packed.escaping_bucket_token(0);
        assert!(matches!(packed.shift(), Zval::Long(1)));
        assert_eq!(first.query(|v| matches!(v, Zval::Long(2))), Some(true));
        let mut mixed = ZArray::from_entries(vec![
            (Key::from("a"), Zval::Long(1)),
            (Key::from("b"), Zval::Long(2)),
        ]);
        let first = mixed.escaping_bucket_token(0);
        let second = mixed.escaping_bucket_token(1);
        let epoch = mixed.foreach_epoch();
        assert!(matches!(mixed.shift(), Zval::Long(1)));
        assert_eq!(
            mixed.foreach_epoch(),
            epoch,
            "string-only shift keeps physical cursor offsets"
        );
        assert!(first.query(|_| ()).is_none());
        assert_eq!(second.query(|v| matches!(v, Zval::Long(2))), Some(true));
        assert_eq!(mixed.find_str_pos(b"b"), Some(1));
        let mut numeric = ZArray::from_entries(vec![
            (Key::from("a"), Zval::Long(1)),
            (Key::Int(7), Zval::Long(2)),
        ]);
        let first = numeric.escaping_bucket_token(0);
        assert!(matches!(numeric.shift(), Zval::Long(1)));
        assert_eq!(first.query(|v| matches!(v, Zval::Long(2))), Some(true));
        assert_eq!(numeric.find_pos(&Key::Int(0)), Some(0));
        assert!(!numeric.is_packed());
    }

    #[test]
    fn unused_queries_and_visitors_release_captures_after_body_borrow() {
        struct Reenter(BucketToken);
        impl Drop for Reenter {
            fn drop(&mut self) {
                self.0
                    .update(|value| {
                        let Zval::Long(n) = value else {
                            panic!("live counter")
                        };
                        *n += 1;
                    })
                    .unwrap();
            }
        }
        let table = ZArray::from_list(vec![Zval::Long(0)]);
        let token = table.escaping_bucket_token(0);
        let cleanup = Reenter(token.clone());
        assert!(
            table
                .query(&Key::Int(99), move |_| {
                    let _keep = &cleanup;
                })
                .is_none()
        );
        let cleanup = Reenter(token.clone());
        assert!(
            table
                .query_int(99, move |_| {
                    let _keep = &cleanup;
                })
                .is_none()
        );
        let cleanup = Reenter(token.clone());
        assert!(
            table
                .query_str(b"missing", move |_| {
                    let _keep = &cleanup;
                })
                .is_none()
        );
        let cleanup = Reenter(token.clone());
        assert!(
            table
                .query_zstr(&ZStr::from_slice(b"missing"), move |_| {
                    let _keep = &cleanup;
                })
                .is_none()
        );
        let cleanup = Reenter(token.clone());
        assert!(
            table
                .query_entry_at(99, move |_, _| {
                    let _keep = &cleanup;
                })
                .is_none()
        );
        let cleanup = Reenter(token.clone());
        assert!(
            table
                .query_nth_value(99, move |_| {
                    let _keep = &cleanup;
                })
                .is_none()
        );
        let cleanup = Reenter(token.clone());
        assert_eq!(
            table.map_entries(move |_, _| {
                let _keep = &cleanup;
                1
            }),
            [1]
        );
        let cleanup = Reenter(token.clone());
        assert!(
            table
                .map_entry_prefix_owned(0, move |_, _| {
                    let _keep = &cleanup;
                    1
                })
                .is_empty()
        );
        let cleanup = Reenter(token.clone());
        assert_eq!(
            &*table.map_entry_prefix_owned(1, move |_, _| {
                let _keep = &cleanup;
                1
            }),
            &[1]
        );
        let cleanup = Reenter(token.clone());
        table.for_each_entry(move |_, _| {
            let _keep = &cleanup;
        });
        assert_eq!(token.query(|v| matches!(v, Zval::Long(10))), Some(true));
    }

    #[test]
    fn whole_slot_displacement_neither_copies_php_owners_nor_buffers_false_roots() {
        for operation in 0..3 {
            let reference = crate::zval::ZRef::new(Zval::new_arr());
            let table = ZArray::from_list(vec![Zval::Ref(reference.clone())]);
            let read = table.get_int(0).unwrap();
            let token = table.escaping_bucket_token(0);
            assert_eq!(reference.refcount(), 2);
            assert_eq!(reference.0.gc_idx.get(), 0);
            let (old, allocated) = crate::mem::measure_untracked(|| match operation {
                0 => table.native_replace(Key::Int(0), Zval::Long(2)),
                1 => token.replace(Zval::Long(2)).unwrap(),
                _ => table.native_remove(&Key::Int(0)).unwrap(),
            });
            assert_eq!(allocated, 0, "replacement reuses the old immutable version");
            assert_eq!(reference.refcount(), 2);
            drop(old);
            assert_eq!(reference.refcount(), 2);
            assert_eq!(reference.0.gc_idx.get(), 0);
            drop(read);
            assert_eq!(reference.refcount(), 1);
            assert_ne!(reference.0.gc_idx.get(), 0);
        }
    }

    #[test]
    fn native_initialization_is_independent_of_vec_reservation_and_capacity_bits() {
        let mut table = ZArray::with_capacity(64);
        assert!(!table.has_bucket_allocation());
        table.set(Key::Int(0), Zval::Long(1));
        assert!(table.has_bucket_allocation());
        table.set_hash_reset(true);
        assert!(table.find_pos(&Key::Int(0)).is_none());
        table.body.borrow_mut().set_bucket_capacity(1024);
        assert_eq!(table.body.borrow().bucket_capacity(), 1024);
        assert!(table.has_bucket_allocation());
        table.set_hash_reset(false);
        assert_eq!(table.find_pos(&Key::Int(0)), Some(0));
        drop(table.remove(&Key::Int(0)));
        assert!(table.has_bucket_allocation());
        table.clear();
        assert!(!table.has_bucket_allocation());
    }

    #[test]
    fn replacing_sort_buffer_does_not_retarget_original_even_with_same_packedness() {
        for packed in [false, true] {
            let entries = if packed {
                vec![(Key::Int(0), Zval::Long(1))]
            } else {
                vec![(Key::from("x"), Zval::Long(1))]
            };
            let table = ZArray::from_entries(entries);
            let token = table.escaping_bucket_token(0);
            let mut sorted = table.clone();
            sorted.inherit_rebuilt_identity(&table, false);
            assert_eq!(sorted.iter_id(), table.iter_id());
            assert!(sorted.query_bucket(&token, |_| ()).is_none());
            assert_eq!(token.query(|v| matches!(v, Zval::Long(1))), Some(true));
            drop(table);
            assert!(token.query(|_| ()).is_none());
        }
    }

    #[test]
    fn unpack_before_sort_retires_old_tokens_and_rebinds_new_mixed_tokens() {
        let mut table = ZArray::from_list(vec![Zval::Long(1), Zval::Long(2)]);
        let before = table.escaping_bucket_token(0);
        table.make_hash();
        assert!(before.query(|_| ()).is_none());
        let during = table.escaping_bucket_token(0);
        let mut sorted = ZArray::from_list(vec![Zval::Long(2), Zval::Long(1)]);
        sorted.make_hash();
        sorted.inherit_rebuilt_identity(&table, true);
        drop(table);
        assert_eq!(during.query(|v| matches!(v, Zval::Long(2))), Some(true));
        assert!(before.query(|_| ()).is_none());
    }

    #[cfg(all(
        not(target_os = "wasi"),
        any(target_arch = "aarch64", target_arch = "x86_64")
    ))]
    #[test]
    fn checked_assignment_separates_once_and_preserves_failed_operands() {
        let mut table = ZArray::new();
        for i in 0..3 {
            table.set(Key::from(format!("key{i}").as_str()), Zval::Long(i));
        }
        let mut owner = ArrayHandle::new(table);
        let snapshot = owner.clone();
        let key = Key::from("key1");
        assert!(!owner.try_set_shared_releasable(key.clone(), || panic!(), |_| false));
        owner.set_hash_reset(true);
        assert!(!owner.try_set_shared_releasable(key.clone(), || panic!(), |_| true));
        owner.set_hash_reset(false);
        assert!(ArrayHandle::ptr_eq(&owner, &snapshot));
        assert!(owner.try_set_shared_releasable(Key::from("new"), || Zval::Long(3), |_| panic!()));
        assert_eq!(snapshot.find_str_pos(b"new"), None);
        assert_eq!(owner.find_str_pos(b"new"), Some(3));
        {
            let body = owner.body.borrow();
            let ArrayData::Hash(buckets, _) = &body.data else {
                unreachable!()
            };
            assert_eq!(buckets.capacity(), 4);
        }
        let before_update = owner.clone();
        assert!(owner.try_set_shared_releasable(key, || Zval::Long(10), |_| true));
        assert_eq!(owner.find_str_pos(b"key1"), Some(1));
        assert!(matches!(
            owner.get_str(b"key1").as_deref(),
            Some(Zval::Long(10))
        ));
        assert!(matches!(
            before_update.get_str(b"key1").as_deref(),
            Some(Zval::Long(1))
        ));
        let weak = ArrayHandle::downgrade(&owner);
        assert!(owner.try_set_shared_releasable(Key::Int(9), || Zval::Null, |_| panic!()));
        assert!(weak.upgrade().is_none());
        assert_eq!(owner.next_index(), 10);
    }

    #[cfg(all(
        not(target_os = "wasi"),
        any(target_arch = "aarch64", target_arch = "x86_64")
    ))]
    #[test]
    fn shared_writes_preserve_probe_chains_across_holes_and_compaction() {
        let _request = crate::RequestGuard::begin();
        // Force a cluster wrapping past slot zero in the initial index.
        let keys: Vec<_> = (0..)
            .map(|i| ZStr::from_slice(format!("field{i}").as_bytes()))
            .filter(|key| key.array_hash() & 15 == 15)
            .take(10)
            .collect();
        for count in [1, 5, 8] {
            let mut table = ZArray::new();
            for (i, key) in keys[..count].iter().enumerate() {
                table.set(Key::Str(key.clone()), Zval::Long(i as i64));
            }
            table.remove(&Key::Str(keys[0].clone()));
            let original = ArrayHandle::new(table);
            for i in [0, count - 1, count] {
                let mut owner = original.clone();
                assert!(owner.try_set_shared_releasable(
                    Key::Str(keys[i].clone()),
                    || Zval::Long(99),
                    |_| true,
                ));
                assert_eq!(original.len(), count - 1);
                assert!(original.find_zstr_pos(&keys[0]).is_none());
                let replace = i > 0 && i < count;
                assert_eq!(owner.len(), count - usize::from(replace));
                for (j, key) in keys[..=count].iter().enumerate() {
                    let expected = if j == i {
                        Some(99)
                    } else if j > 0 && j < count {
                        Some(j as i64)
                    } else {
                        None
                    };
                    assert_eq!(
                        owner.query_str(key.as_bytes(), |v| match v {
                            Zval::Long(n) => *n,
                            _ => unreachable!(),
                        }),
                        expected
                    );
                }
            }
        }
    }

    #[cfg(all(
        not(target_os = "wasi"),
        any(target_arch = "aarch64", target_arch = "x86_64")
    ))]
    #[test]
    fn checked_string_unset_preserves_cow_buckets_and_reinsertion_order() {
        let mut table = ZArray::new();
        for i in 0..20 {
            table.set(Key::from(format!("key{i}").as_str()), Zval::Long(i));
        }
        for i in 0..6 {
            table.remove(&Key::from(format!("key{i}").as_str()));
        }
        let mut owner = ArrayHandle::new(table);
        let snapshot = owner.clone();
        let key = ZStr::from_slice(b"key6");
        assert!(owner.try_remove_zstr_releasable(&ZStr::from_slice(b"missing"), |_| panic!()));
        assert!(!owner.try_remove_zstr_releasable(&key, |_| false));
        assert!(ArrayHandle::ptr_eq(&owner, &snapshot));
        assert!(owner.try_remove_zstr_releasable(&key, |v| matches!(v, Zval::Long(6))));
        assert_eq!(snapshot.find_zstr_pos(&key), Some(6));
        assert_eq!(owner.find_zstr_pos(&key), None);
        assert_eq!(owner.find_str_pos(b"key7"), Some(7));
        let capacity = || {
            let body = owner.body.borrow();
            let ArrayData::Hash(buckets, _) = &body.data else {
                unreachable!()
            };
            buckets.capacity()
        };
        assert!(capacity() >= 22);
        ArrayHandle::make_mut(&mut owner).set(Key::Str(key.clone()), Zval::Long(60));
        assert_eq!(owner.find_zstr_pos(&key), Some(20));
        assert!(owner.try_remove_zstr_releasable(&key, |_| true));
        assert_eq!(owner.used(), 20);
        assert_eq!(snapshot.len(), 14);
    }

    #[test]
    fn permanent_strings_copy_inline_until_a_counted_write() {
        let _request = crate::RequestGuard::begin();
        let owned = ZStr::from_slice(b"owned");
        for mixed in [false, true] {
            let mut table = ZArray::from_list(vec![
                Zval::Str(ZStr::one_byte(0xff)),
                Zval::Null,
                Zval::Str(ZStr::empty()),
            ]);
            let position = if mixed {
                let key = ZStr::one_byte(b'k');
                table.set(Key::Str(key.clone()), Zval::Str(ZStr::interned_empty()));
                table.find_zstr_pos(&key).unwrap()
            } else {
                0
            };
            table.remove(&Key::Int(1));
            let read = table.read_entry_at(position).unwrap();
            assert!(!table.body.borrow().has_flag(ArrayBody::MAY_HAVE_OWNED_VAL));
            let mut copy = table.clone();
            copy.set(Key::Int(0), Zval::Str(ZStr::interned(owned.rc())));
            assert!(copy.body.borrow().has_flag(ArrayBody::MAY_HAVE_OWNED_VAL));
            assert_eq!(owned.rc_count(), 2);
            drop(copy);
            assert_eq!(owned.rc_count(), 1);
            assert!(matches!(read.value(), Zval::Str(s) if s.counted().is_none()));
        }
    }

    #[test]
    fn plain_string_tables_release_keys_values_and_copies_across_holes() {
        let _request = crate::RequestGuard::begin();
        let text = ZStr::from_slice(b"shared");
        for mixed in [false, true] {
            let mut table = ZArray::from_list(vec![
                Zval::Str(text.clone()),
                Zval::Null,
                Zval::Str(ZStr::one_byte(b'x')),
                Zval::Str(ZStr::interned(text.rc())),
            ]);
            if mixed {
                table.set(Key::Str(text.clone()), Zval::Str(text.clone()));
            }
            table.remove(&Key::Int(1));
            assert!(table.has_only_scalars());
            let copy = table.clone();
            let owners = if mixed { 4 } else { 2 };
            assert_eq!(text.rc_count(), 1 + 2 * owners);
            let read = table.get_int(0).unwrap();
            assert!(!table.has_only_scalars());
            drop(copy);
            assert_eq!(text.rc_count(), 1 + owners);
            drop(read);
            drop(table);
            assert_eq!(text.rc_count(), 1);
        }
    }

    #[test]
    fn scalar_hash_copies_retain_live_keys_across_holes_and_promotion() {
        let _request = crate::RequestGuard::begin();
        let key = ZStr::from_slice(b"shared\0string");
        let mut table = ZArray::new();
        table.set(Key::from("deleted"), Zval::Null);
        table.set(Key::Str(key.clone()), Zval::Long(17));
        table.set(Key::Int(-4), Zval::Bool(false));
        table.set(Key::from("x"), Zval::Double(1.5));
        table.remove(&Key::from("deleted"));
        assert!(!table.body.borrow().has_flag(ArrayBody::MAY_HAVE_OWNED_VAL));
        for promoted in [false, true] {
            let read = promoted.then(|| table.read_entry_at(1).unwrap());
            let copy = table.clone();
            assert_eq!(key.rc_count(), 3);
            assert_eq!(copy.find_zstr_pos(&key), Some(1));
            assert!(matches!(
                copy.query(&Key::Int(-4), Zval::clone),
                Some(Zval::Bool(false))
            ));
            assert_eq!((copy.len(), copy.used()), (3, 4));
            drop(copy);
            drop(read);
            assert_eq!(key.rc_count(), 2);
        }
        drop(table);
        assert_eq!(key.rc_count(), 1);
    }

    #[test]
    fn scalar_hash_copy_distinguishes_static_keys_from_counted_views() {
        let _request = crate::RequestGuard::begin();
        let owned = ZStr::from_slice(b"counted key");
        let interned = ZStr::interned(owned.rc());
        let keys = [ZStr::empty(), ZStr::one_byte(b'x'), owned, interned];
        let mut table = ZArray::new();
        table.set(Key::Str(keys[0].clone()), Zval::Null);
        table.set(Key::Str(keys[1].clone()), Zval::Long(1));
        table.set(Key::Int(-1), Zval::Long(2));
        table.set(Key::Str(keys[3].clone()), Zval::Long(3));
        let before = keys.each_ref().map(ZStr::rc_count);
        let copy = table.clone();
        assert_eq!(keys[0].rc_count(), before[0]);
        assert_eq!(keys[1].rc_count(), before[1]);
        assert_eq!(keys[2].rc_count(), before[2] + 1);
        drop(table);
        assert_eq!(keys.each_ref().map(ZStr::rc_count), before);
        assert_eq!(copy.find_str_pos(b""), Some(0));
        assert_eq!(copy.find_str_pos(b"x"), Some(1));
        assert_eq!(copy.find_zstr_pos(&keys[2]), Some(3));
        drop(copy);
        assert_eq!(keys[2].rc_count(), 2);
    }

    #[test]
    fn scalar_hash_copy_keeps_key_owners_in_complete_groups_and_tails() {
        let _request = crate::RequestGuard::begin();
        let mut table = ZArray::new();
        let keys: Vec<_> = (0..19)
            .map(|i| ZStr::from_slice(format!("entry-{i}").as_bytes()))
            .collect();
        for (i, key) in keys.iter().enumerate() {
            table.set(Key::Str(key.clone()), Zval::Long(i as i64));
            if i % 3 == 2 {
                table.remove(&Key::Str(keys[i - 1].clone()));
            }
            let copy = table.clone();
            assert_eq!(copy.used(), table.used());
            for (p, k) in keys[..=i].iter().enumerate() {
                let deleted = p % 3 == 1 && p < i;
                assert_eq!(k.rc_count(), if deleted { 1 } else { 3 });
                assert_eq!(copy.find_zstr_pos(k), table.find_zstr_pos(k));
            }
        }
        drop(table);
        assert!(keys.iter().all(|k| k.rc_count() == 1));
    }

    #[test]
    fn deleting_an_interior_bucket_releases_its_key_owner_immediately() {
        let key = ZStr::from_slice(b"non-interned-deleted-key");
        let mut table = ZArray::from_entries(vec![
            (Key::Str(key.clone()), Zval::Long(1)),
            (Key::from("tail"), Zval::Long(2)),
        ]);
        assert_eq!(key.rc_count(), 2);
        assert!(matches!(table.shift(), Zval::Long(1)));
        assert_eq!(table.find_str_pos(b"tail"), Some(1));
        assert_eq!(key.rc_count(), 1);
    }

    #[test]
    fn empty_copy_resets_native_storage_and_growth_capacity_but_keeps_next_index() {
        crate::mem::calibrate();
        let mut source = ZArray::with_capacity(64);
        source.set(Key::Int(99), Zval::Long(1));
        drop(source.remove(&Key::Int(99)));
        source.set_ip(17);
        assert!(source.has_bucket_allocation());
        let charged = crate::mem::usage_now();
        let mut copy = source.clone();
        assert_eq!(
            crate::mem::usage_now(),
            charged,
            "empty copy has no bucket/index allocation"
        );
        assert!(!copy.has_bucket_allocation());
        assert!(copy.is_packed());
        assert_eq!(copy.ip(), 0);
        assert_eq!(copy.next_index(), 100);
        assert_eq!(copy.body.borrow().bucket_capacity(), 8);
        assert_eq!(copy.iter_id(), source.iter_id());
        assert_eq!(copy.copy_src(), Some(std::ptr::from_ref(&source) as usize));
        copy.push(Zval::Long(1)).unwrap();
        let token = copy.escaping_bucket_token(0);
        for i in 0..7 {
            copy.push(Zval::Long(i)).unwrap();
        }
        assert_eq!(token.query(|v| matches!(v, Zval::Long(1))), Some(true));
        copy.push(Zval::Long(9)).unwrap();
        assert!(token.query(|_| ()).is_none());
    }

    #[test]
    fn private_editor_restores_payload_when_recursion_unwinds() {
        let mut table = ZArray::from_list(vec![Zval::Long(1), Zval::Long(2)]);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            table.edit_private_values(|v| {
                *v = Zval::Long(7);
                panic!("editor stopped")
            });
        }));
        assert!(result.is_err());
        assert_eq!(
            table.query(&Key::Int(0), |v| matches!(v, Zval::Long(7))),
            Some(true)
        );
        assert_eq!(
            table.query(&Key::Int(1), |v| matches!(v, Zval::Long(2))),
            Some(true)
        );
    }
}

#[cfg(test)]
mod splice_scratch_tests {
    use super::*;

    #[test]
    fn resetting_shared_scratch_matches_an_independent_fresh_buffer_for_every_cursor() {
        for n in 0..=6 {
            for mask in 0..1usize << n {
                let original: Vec<bool> = (0..n).map(|i| mask & (1 << i) != 0).collect();
                for packed in [false, true] {
                    for ret_used in [false, true] {
                        for offset in 0..=n as i64 {
                            for length in 0..=n as i64 - offset {
                                for repl in [0, 1, 3] {
                                    let mut shared =
                                        OwnedVec::from_exact_iter(original.iter().copied());
                                    for start in 0..=n {
                                        if start != 0 {
                                            for (flag, original) in shared.iter_mut().zip(&original)
                                            {
                                                *flag = *original;
                                            }
                                        }
                                        let mut fresh = original.clone();
                                        let expected = splice_map_one(
                                            &mut fresh, packed, start, offset, length, repl,
                                            ret_used,
                                        );
                                        let actual = splice_map_one(
                                            &mut shared,
                                            packed,
                                            start,
                                            offset,
                                            length,
                                            repl,
                                            ret_used,
                                        );
                                        assert_eq!(
                                            actual, expected,
                                            "n={n} mask={mask} start={start} offset={offset} length={length} repl={repl} packed={packed} used={ret_used}"
                                        );
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod snapshot_tests {
    use super::*;
    use std::cell::Cell;

    fn check_width<const N: usize>() {
        for count in [0, 1, 3, 5, 9, 65, 129] {
            let mut source = ZArray::from_list((0..count).map(Zval::Long).collect());
            for n in (1..count - 1).step_by(3) {
                drop(source.remove(&Key::Int(n)));
            }
            let legacy = source.map_entries(|_, value| {
                [if let Zval::Long(n) = value {
                    *n as u8
                } else {
                    0
                }; N]
            });
            let owned = source.map_entries_owned(|_, value| {
                [if let Zval::Long(n) = value {
                    *n as u8
                } else {
                    0
                }; N]
            });
            assert_eq!(&*owned, legacy.as_slice());
            assert_eq!(owned.capacity(), legacy.capacity());
        }
    }

    #[test]
    fn filtered_snapshot_matches_std_capacity_for_zst_byte_word_and_large_items() {
        check_width::<0>();
        check_width::<1>();
        check_width::<32>();
        check_width::<2048>();
    }

    #[test]
    fn snapshot_and_consuming_iterator_keep_only_the_original_php_copies() {
        let child = ArrayHandle::new(ZArray::new());
        let reference = crate::zval::ZRef::new(Zval::Long(7));
        let source =
            ZArray::from_list(vec![Zval::Arr(child.clone()), Zval::Ref(reference.clone())]);
        let before_child = ArrayHandle::strong_count(&child);
        let before_ref = reference.refcount();
        let snapshot = source.map_entries_owned(|_, value| value.clone());
        assert_eq!(ArrayHandle::strong_count(&child), before_child + 1);
        assert_eq!(reference.refcount(), before_ref + 1);
        let iterator = snapshot.into_iter();
        assert_eq!(ArrayHandle::strong_count(&child), before_child + 1);
        assert_eq!(reference.refcount(), before_ref + 1);
        drop(iterator);
        assert_eq!(ArrayHandle::strong_count(&child), before_child);
        assert_eq!(reference.refcount(), before_ref);
    }

    fn check_prefix_width<const N: usize>() {
        for count in [0, 1, 3, 5, 17, 129] {
            let mut source = ZArray::from_list((0..count).map(Zval::Long).collect());
            for n in (1..count - 1).step_by(3) {
                drop(source.remove(&Key::Int(n)));
            }
            for limit in [0, 1, 2, 4, 5, 17, 128, usize::MAX] {
                let project = |_: &Key, value: &Zval| {
                    [if let Zval::Long(n) = value {
                        *n as u8
                    } else {
                        0
                    }; N]
                };
                let legacy: Vec<_> = source
                    .iter()
                    .take(limit)
                    .map(|(key, value)| project(&key, &value))
                    .collect();
                let calls = Cell::new(0);
                let owned = source.map_entry_prefix_owned(limit, |key, value| {
                    calls.set(calls.get() + 1);
                    project(key, value)
                });
                assert_eq!(calls.get(), source.len().min(limit));
                assert_eq!(&*owned, legacy.as_slice());
                assert_eq!(owned.capacity(), legacy.capacity());
            }
        }
    }

    #[test]
    fn bounded_snapshot_stops_projection_and_matches_std_capacities() {
        check_prefix_width::<0>();
        check_prefix_width::<1>();
        check_prefix_width::<32>();
        check_prefix_width::<2048>();
    }

    struct Probe(Rc<Cell<usize>>);
    impl Drop for Probe {
        fn drop(&mut self) {
            self.0.set(self.0.get() + 1);
        }
    }

    #[test]
    fn panicking_projection_releases_every_completed_snapshot_item() {
        crate::mem::reset_request();
        crate::mem::calibrate();
        let source = ZArray::from_list((0..9).map(Zval::Long).collect());
        let drops = Rc::new(Cell::new(0));
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            source.map_entries_owned(|_, value| {
                assert!(!matches!(value, Zval::Long(5)), "projection stopped");
                Probe(drops.clone())
            })
        }));
        assert!(result.is_err());
        drop(result);
        assert_eq!(drops.get(), 5);
        #[cfg(feature = "heap-accounting-shadow")]
        {
            let (owned, observed) = crate::mem::accounting_comparison();
            assert_eq!(owned, observed);
        }
    }

    #[test]
    fn bounded_projection_panic_drops_completed_items_after_body_borrow() {
        crate::mem::reset_request();
        crate::mem::calibrate();
        let source = ZArray::from_list((0..9).map(Zval::Long).collect());
        let token = source.escaping_bucket_token(0);
        struct ReenterOnDrop(BucketToken, Rc<Cell<usize>>);
        impl Drop for ReenterOnDrop {
            fn drop(&mut self) {
                self.0.update(|value| *value = Zval::Long(0)).unwrap();
                self.1.set(self.1.get() + 1);
            }
        }
        let drops = Rc::new(Cell::new(0));
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            source.map_entry_prefix_owned(4, |_, value| {
                assert!(!matches!(value, Zval::Long(3)), "projection stopped");
                ReenterOnDrop(token.clone(), drops.clone())
            })
        }));
        assert!(result.is_err());
        drop(result);
        assert_eq!(drops.get(), 3);
        #[cfg(feature = "heap-accounting-shadow")]
        {
            let (owned, observed) = crate::mem::accounting_comparison();
            assert_eq!(owned, observed);
        }
    }

    #[cfg(feature = "heap-accounting-shadow")]
    #[test]
    fn bounded_allocating_projection_trace_matches_std_at_every_step() {
        use crate::mem::{self, AccountingState};
        use crate::zval::ZStr;
        fn record(trace: &mut Vec<AccountingState>) {
            let (owned, observed) = mem::accounting_comparison();
            assert_eq!(owned, observed);
            let _metadata = mem::pause();
            trace.push(owned);
        }
        fn trace(
            count: i64,
            limit: usize,
            raw: bool,
            owned: bool,
        ) -> (Vec<AccountingState>, usize) {
            let source = {
                let _compiler = mem::pause();
                let mut source = ZArray::from_list((0..count).map(Zval::Long).collect());
                for n in (1..count - 1).step_by(3) {
                    drop(source.remove(&Key::Int(n)));
                }
                source
            };
            mem::reset_request();
            mem::calibrate();
            let mut trace = Vec::new();
            if raw {
                mem::raw_next();
            }
            let mut project = |_: &Key, value: &Zval| {
                let n = if let Zval::Long(n) = value {
                    *n as usize
                } else {
                    0
                };
                let payload = ZStr::from_slice(&[b'x'; 4096][..[0, 1, 17, 4096][n % 4]]);
                record(&mut trace);
                payload
            };
            let capacity;
            if owned {
                let values = source.map_entry_prefix_owned(limit, &mut project);
                capacity = values.capacity();
                record(&mut trace);
                drop(values);
            } else {
                let values: Vec<_> = source
                    .iter()
                    .take(limit)
                    .map(|(key, value)| project(&key, &value))
                    .collect();
                capacity = values.capacity();
                record(&mut trace);
                drop(values);
            }
            record(&mut trace);
            (trace, capacity)
        }
        for raw in [false, true] {
            for count in [0, 1, 5, 17, 129] {
                for limit in [0, 1, 4, 5, 17, 128, usize::MAX] {
                    assert_eq!(
                        trace(count, limit, raw, true),
                        trace(count, limit, raw, false),
                        "count={count} limit={limit} raw={raw}"
                    );
                }
            }
        }
    }

    #[cfg(feature = "heap-accounting-shadow")]
    #[test]
    fn bounded_snapshot_owns_current_buffer_from_paused_or_retired_source() {
        use crate::mem;
        let source = ZArray::from_list((0..129).map(Zval::Long).collect());
        mem::reset_request();
        mem::calibrate();
        let baseline = mem::usage_now();
        let paused = {
            let _compiler = mem::pause();
            source.map_entry_prefix_owned(5, |_, value| value.clone())
        };
        assert_eq!(mem::usage_now(), baseline);
        drop(paused);
        mem::raw_next();
        let current = source.map_entry_prefix_owned(5, |_, value| value.clone());
        assert!(mem::usage_now() > baseline);
        let (owned, observed) = mem::accounting_comparison();
        assert_eq!(owned, observed);
        drop(current);
        assert_eq!(mem::usage_now(), baseline);
        let (owned, observed) = mem::accounting_comparison();
        assert_eq!(owned, observed);
        drop(source);
        assert_eq!(mem::usage_now(), baseline);
    }
}
