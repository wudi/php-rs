//! Reference-counted copy-on-write PHP byte strings.
//!
//! Inline strings store their bytes immediately after the 24-byte header.
//! Only allocations too large for slabs keep a capacity word before it.
//! Transferred buffers retain their capacity and original request ownership.
//! Both handles point at the same header layout. Shared bytes detach on write.
//!
//! `StringHandle` is 16 bytes (`#[repr(C)]`): a 16-variant `StringViewFlags`
//!   niche byte at offset 0 and `NonNull<PhpStringHeader>` at offset 8, keeping
//!   `size_of::<Zval>() == 16`.

use std::cell::Cell;
use std::marker::PhantomData;
use std::ptr::{self, NonNull};
use std::rc::Rc;
use std::slice;

use super::heap::{
    LARGE_BIN, MAX_SMALL_SIZE, NUM_BINS, alloc_bytes, alloc_storage_from, free_bytes,
    slab_accounting,
};
use crate::byte_buffer::ByteBuffer;
use crate::heap_allocation::{FixedHeader, STRING_HEADER_REQUEST};

pub(crate) const BUFFER_BIN: u8 = LARGE_BIN - 1;
const STATIC_BIN: u8 = BUFFER_BIN - 1;
// Keep the header and payload 8-byte aligned on both native and WASI.
const LARGE_PREFIX: usize = 8;

/// Only BUFFER_BIN headers have this layout. The header must stay first.
#[repr(C)]
struct BufferedString {
    header: PhpStringHeader,
    bytes: ByteBuffer,
    _allocation: FixedHeader<STRING_HEADER_REQUEST>,
}

pub(crate) const HEADER_SIZE: usize = size_of::<PhpStringHeader>();

#[repr(C)]
pub(crate) struct PhpStringHeader {
    /// Reference count at offset 0 (`usize`).
    pub(crate) rc: Cell<usize>,
    /// Cached array hash (`0` means uncached).
    pub(crate) hash: Cell<u64>,
    /// Current byte length.
    pub(crate) len: u32,
    /// Slab or static capacity. Large allocations store their full size
    /// before this header. Transferred buffers track their own capacity.
    cap: u16,
    /// Slab index, LARGE_BIN, BUFFER_BIN or STATIC_BIN.
    pub(crate) bin: u8,
    /// Shared result of successful UTF-8 validation of these exact bytes.
    checked_utf8: Cell<bool>,
}

impl PhpStringHeader {
    #[inline]
    fn invalidate_content(&self) {
        self.hash.set(0);
        self.checked_utf8.set(false);
    }
}

const _: () = {
    assert!(size_of::<PhpStringHeader>() == 24);
    assert!(std::mem::offset_of!(PhpStringHeader, len) == 16);
    assert!(MAX_SMALL_SIZE - HEADER_SIZE <= u16::MAX as usize);
    assert!(super::heap::NUM_BINS <= STATIC_BIN as usize);
    assert!(LARGE_PREFIX >= size_of::<usize>());
    assert!(align_of::<PhpStringHeader>() == 8);
};

/// Bit 2 of `StringViewFlags`: immortal/static string whose refcount is never modified.
const NO_RC_BIT: u8 = 4;

/// 16-variant niche byte (`0x00..=0x0F`) keeping `Zval::Str` tags in `0..=0x0F`
/// and all other `Zval` variants at `>= 0x10`, preserving `size_of::<Zval>() == 16`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
#[allow(dead_code)]
pub(crate) enum StringViewFlags {
    Plain = 0,
    ValidUtf8 = 1,
    Interned = 2,
    InternedUtf8 = 3,
    Immortal = 4,
    ImmortalUtf8 = 5,
    ImmortalInterned = 6,
    ImmortalInternedUtf8 = 7,
    R8 = 8,
    R9 = 9,
    R10 = 10,
    R11 = 11,
    R12 = 12,
    R13 = 13,
    R14 = 14,
    R15 = 15,
}

impl StringViewFlags {
    #[inline(always)]
    pub(crate) const fn from_bits(bits: u8) -> Self {
        match bits & 7 {
            0 => Self::Plain,
            1 => Self::ValidUtf8,
            2 => Self::Interned,
            3 => Self::InternedUtf8,
            4 => Self::Immortal,
            5 => Self::ImmortalUtf8,
            6 => Self::ImmortalInterned,
            _ => Self::ImmortalInternedUtf8,
        }
    }

    #[inline(always)]
    pub(crate) const fn bits(self) -> u8 {
        self as u8
    }
}

#[repr(C)]
struct StaticString<const N: usize> {
    header: PhpStringHeader,
    bytes: [u8; N],
}

// SAFETY: `StaticString` instances carry `NO_RC_BIT`, have compile-time
// precomputed non-zero hashes, and are never mutated through any `StringHandle`.
unsafe impl<const N: usize> Sync for StaticString<N> {}

const fn make_static_header(len: u32, hash: u64, valid_utf8: bool) -> PhpStringHeader {
    PhpStringHeader {
        rc: Cell::new(usize::MAX / 2),
        hash: Cell::new(hash),
        len,
        cap: len as u16,
        bin: STATIC_BIN,
        checked_utf8: Cell::new(valid_utf8),
    }
}

static STATIC_EMPTY: StaticString<0> = StaticString {
    header: make_static_header(0, crate::array::hash_bytes(&[]), true),
    bytes: [],
};

const fn make_static_bytes() -> [StaticString<1>; 256] {
    let mut table = [const {
        StaticString {
            header: make_static_header(1, 1, true),
            bytes: [0],
        }
    }; 256];
    let mut i = 0usize;
    while i < 256 {
        let b = i as u8;
        table[i] = StaticString {
            header: make_static_header(1, crate::array::hash_bytes(&[b]), b < 128),
            bytes: [b],
        };
        i += 1;
    }
    table
}

static STATIC_BYTES: [StaticString<1>; 256] = make_static_bytes();

/// Initialize a string span without a variable-size memcpy call for short
/// inputs. Two fixed-width copies cover the span, possibly writing the same
/// bytes twice in the middle. Neither copy reads beyond the source slice.
///
/// SAFETY: dst must be writable for src.len() bytes and disjoint from src.
#[inline(always)]
unsafe fn copy_span(src: &[u8], dst: *mut u8) {
    let len = src.len();
    // SAFETY: each width is at most len, and the last copy ends at len.
    // The two destinations may overlap each other, never the source.
    unsafe {
        if len < 4 {
            if len != 0 {
                *dst = src[0];
                if len >= 2 {
                    ptr::copy_nonoverlapping(src.as_ptr().add(len - 2), dst.add(len - 2), 2);
                }
            }
        } else if len <= 8 {
            ptr::copy_nonoverlapping(src.as_ptr(), dst, 4);
            ptr::copy_nonoverlapping(src.as_ptr().add(len - 4), dst.add(len - 4), 4);
        } else if len <= 16 {
            ptr::copy_nonoverlapping(src.as_ptr(), dst, 8);
            ptr::copy_nonoverlapping(src.as_ptr().add(len - 8), dst.add(len - 8), 8);
        } else if len <= 32 {
            ptr::copy_nonoverlapping(src.as_ptr(), dst, 16);
            ptr::copy_nonoverlapping(src.as_ptr().add(len - 16), dst.add(len - 16), 16);
        } else if len <= 64 {
            ptr::copy_nonoverlapping(src.as_ptr(), dst, 32);
            ptr::copy_nonoverlapping(src.as_ptr().add(len - 32), dst.add(len - 32), 32);
        } else {
            ptr::copy_nonoverlapping(src.as_ptr(), dst, len);
        }
    }
}

/// Keep a one-byte separator and short spans inline. For larger inputs
/// let the platform copy routine select the width.
///
/// SAFETY: dst must be writable for src.len() bytes and disjoint from src.
#[inline(always)]
unsafe fn copy_concat_span(src: &[u8], dst: *mut u8) {
    unsafe {
        if let [byte] = src {
            dst.write(*byte);
        } else if src.len() <= 16 {
            copy_span(src, dst);
        } else {
            ptr::copy_nonoverlapping(src.as_ptr(), dst, src.len());
        }
    }
}

/// An opaque strong owner of shared PHP string bytes.
#[repr(C)]
pub struct StringHandle {
    flags: StringViewFlags,
    ptr: NonNull<PhpStringHeader>,
    _not_send: PhantomData<Rc<()>>,
}

#[cfg(target_pointer_width = "64")]
const _: () = {
    assert!(size_of::<StringHandle>() == 16);
    assert!(std::mem::offset_of!(StringHandle, ptr) == 8);
};

/// A borrowed handle whose tag has already ruled out permanent storage.
/// Groups of array keys can test the tags together before accessing counts.
pub(crate) struct CountedString<'a>(&'a StringHandle);

impl CountedString<'_> {
    #[inline(always)]
    pub(super) fn retain(self) {
        #[cfg(feature = "vm-profile")]
        crate::vm_profile::count(|c| &c.string_clones);
        let header = self.0.header();
        header.rc.set(header.rc.get().wrapping_add(1));
    }

    /// SAFETY: retire exactly one owned count. On the last count the
    /// caller must free the allocation without running handle drop again.
    #[inline(always)]
    unsafe fn release_shared(&self) -> bool {
        #[cfg(feature = "vm-profile")]
        crate::vm_profile::count(|c| &c.string_drops);
        let rc = &self.0.header().rc;
        let count = rc.get();
        if count > 1 {
            rc.set(count - 1);
            true
        } else {
            debug_assert_eq!(count, 1);
            false
        }
    }

    /// SAFETY: the detached key or stack slot owns one count and will not be dropped.
    #[inline(always)]
    pub(super) unsafe fn release_key(self) {
        // Keep slab and buffer finalizers out of both shared-owner loops.
        #[inline(never)]
        unsafe fn free_last_string(key: CountedString<'_>) {
            unsafe { key.free_last() };
        }

        if !unsafe { self.release_shared() } {
            unsafe { free_last_string(self) };
        }
    }

    /// SAFETY: this is the last counted handle. No weak observers exist.
    #[inline(always)]
    unsafe fn free_last(self) {
        // Keep the slab free-list update independent of the Box destructor
        // and large allocation accounting, including their unwind paths.
        #[inline(never)]
        unsafe fn free_non_slab(ptr: NonNull<PhpStringHeader>, bin: u8) {
            if bin == BUFFER_BIN {
                // SAFETY: from_buffer stored the Box pointer with the header
                // at offset zero. This is its last strong owner.
                unsafe { drop(Box::from_raw(ptr.cast::<BufferedString>().as_ptr())) };
            } else {
                debug_assert_eq!(bin, LARGE_BIN);
                // SAFETY: only alloc_large_string produces this tag. Its
                // prefix records the complete aligned allocation size.
                let base = unsafe { ptr.cast::<u8>().sub(LARGE_PREFIX) };
                let total = unsafe { base.cast::<usize>().read() };
                unsafe { free_bytes(base, LARGE_BIN, total) };
            }
        }

        let ptr = self.0.ptr;
        let bin = self.0.header().bin;
        if (bin as usize) < NUM_BINS {
            // SAFETY: the bin identifies the physical slot. Slab strings
            // have no individual request charge or size prefix.
            unsafe { super::heap::free_slab(ptr.cast(), bin) };
        } else {
            // SAFETY: permanent strings never enter release.
            unsafe { free_non_slab(ptr, bin) };
        }
    }
}

impl Clone for StringHandle {
    #[inline(always)]
    fn clone(&self) -> Self {
        if let Some(counted) = self.counted() {
            counted.retain();
        }
        Self {
            flags: self.flags,
            ptr: self.ptr,
            _not_send: PhantomData,
        }
    }
}

impl Drop for StringHandle {
    #[inline(always)]
    fn drop(&mut self) {
        // SAFETY: this is the sole release of the retiring handle.
        if let Some(counted) = self.counted()
            && !unsafe { counted.release_shared() }
        {
            unsafe { counted.free_last() };
        }
    }
}

impl StringHandle {
    #[inline(always)]
    pub(crate) fn counted(&self) -> Option<CountedString<'_>> {
        (!self.is_immortal()).then_some(CountedString(self))
    }

    #[inline(always)]
    pub(crate) fn is_immortal(&self) -> bool {
        // Constructors and from_bits only produce 0..=7. Testing the
        // range lets a caller combine the inline string tag and the
        // refcount check into one comparison, including for array keys.
        self.flags.bits() >= NO_RC_BIT
    }

    #[inline(always)]
    pub(crate) fn static_empty(interned: bool) -> Self {
        let ptr = NonNull::from(&STATIC_EMPTY.header);
        Self {
            flags: if interned {
                StringViewFlags::ImmortalInternedUtf8
            } else {
                StringViewFlags::ImmortalUtf8
            },
            ptr,
            _not_send: PhantomData,
        }
    }

    #[inline(always)]
    pub(crate) fn static_byte(byte: u8) -> Self {
        let ptr = NonNull::from(&STATIC_BYTES[usize::from(byte)].header);
        Self {
            flags: if byte < 128 {
                StringViewFlags::ImmortalInternedUtf8
            } else {
                StringViewFlags::ImmortalInterned
            },
            ptr,
            _not_send: PhantomData,
        }
    }

    /// Keep the same header-to-data offset for both allocation sizes.
    #[cold]
    #[inline(never)]
    fn alloc_large_string(need_cap: usize) -> NonNull<PhpStringHeader> {
        // Round before adding the prefix so even a near-usize::MAX
        // request on a 32-bit target cannot wrap in the allocator.
        let capacity = need_cap
            .checked_next_multiple_of(8)
            .filter(|&n| u32::try_from(n).is_ok())
            .expect("string capacity exceeds u32::MAX");
        let total = capacity
            .checked_add(HEADER_SIZE + LARGE_PREFIX)
            .expect("string allocation overflow");
        // SAFETY: the request exceeds the largest slab. The aligned
        // prefix and the header both fit before the requested payload.
        let (base, bin, actual) = unsafe { alloc_bytes(total) };
        debug_assert_eq!(bin, LARGE_BIN);
        unsafe {
            base.cast::<usize>().write(actual);
            base.add(LARGE_PREFIX).cast()
        }
    }

    #[inline(always)]
    fn inline_capacity(&self) -> usize {
        let header = self.header();
        if header.bin == LARGE_BIN {
            // SAFETY: the handle retains the allocation and its prefix.
            let base = unsafe { self.ptr.cast::<u8>().sub(LARGE_PREFIX) };
            unsafe { base.cast::<usize>().read() - LARGE_PREFIX - HEADER_SIZE }
        } else {
            header.cap as usize
        }
    }

    /// Copy the initial bytes into a new inline string.
    #[inline]
    fn alloc_with_bytes(src: &[u8], min_cap: usize) -> Self {
        Self::alloc_with_spans(src, &[], min_cap, || None)
    }

    /// Both spans may borrow the same input. Initialize the final header
    /// once, and copy directly into the disjoint result before publishing it.
    #[inline(always)]
    fn alloc_with_spans<'a>(
        left: &[u8],
        right: &[u8],
        min_cap: usize,
        source: impl FnOnce() -> Option<&'a crate::mem::HeapAccounting>,
    ) -> Self {
        // Each slice is at most isize::MAX bytes, so their sum fits usize.
        let len = left.len() + right.len();
        let ptr = Self::alloc_inline(len, min_cap, source);
        // SAFETY: the new payload covers both spans and cannot alias either.
        unsafe {
            let data = ptr.as_ptr().cast::<u8>().add(HEADER_SIZE);
            copy_span(left, data);
            copy_span(right, data.add(left.len()));
        }
        Self {
            flags: StringViewFlags::Plain,
            ptr,
            _not_send: PhantomData,
        }
    }

    /// Initialize the header only. Fill the payload before exposing a handle.
    #[inline(always)]
    fn alloc_inline<'a>(
        len: usize,
        min_cap: usize,
        source: impl FnOnce() -> Option<&'a crate::mem::HeapAccounting>,
    ) -> NonNull<PhpStringHeader> {
        let need_cap = min_cap.max(len);
        // Bound the lookup in the allocator's eight-byte units before
        // adding the header, even for a near-usize::MAX capacity.
        const HEADER_UNITS: usize = HEADER_SIZE / 8;
        let units = need_cap.div_ceil(8);
        let (header_ptr, bin, cap) = if units <= MAX_SMALL_SIZE / 8 - HEADER_UNITS {
            let size = (HEADER_UNITS + units) * 8;
            // SAFETY: the rounded header and payload fit a single slab.
            let (raw, bin, actual) = unsafe { alloc_storage_from::<true>(size, source()) };
            (
                raw.cast::<PhpStringHeader>(),
                bin,
                (actual - HEADER_SIZE) as u16,
            )
        } else {
            (Self::alloc_large_string(need_cap), LARGE_BIN, 0)
        };
        // SAFETY: both paths reserved an aligned header and at least len
        // bytes of disjoint payload. The capacity bound also covers len.
        unsafe {
            ptr::write(
                header_ptr.as_ptr(),
                PhpStringHeader {
                    rc: Cell::new(1),
                    hash: Cell::new(0),
                    len: len as u32,
                    cap,
                    bin,
                    checked_utf8: Cell::new(false),
                },
            );
        }
        header_ptr
    }

    #[inline]
    pub(crate) fn new(bytes: Vec<u8>) -> Self {
        Self::from_buffer(bytes.into())
    }

    #[inline]
    pub(crate) fn from_slice(bytes: &[u8]) -> Self {
        Self::alloc_with_bytes(bytes, bytes.len())
    }

    /// Allocate a single inline slab string copying `src[..prefix]` verbatim
    /// and mapping `src[prefix..]` through `map` (zero intermediate `Vec` / OS `malloc`).
    #[inline]
    pub(crate) fn from_mapped_bytes(src: &[u8], prefix: usize, map: &[u8; 256]) -> Self {
        let len = src.len();
        let out = Self::alloc_with_bytes(&src[..prefix], len);
        // SAFETY: `out` is fresh, uniquely owned, and has capacity >= `len`.
        unsafe {
            let data = out.ptr.as_ptr().cast::<u8>().add(HEADER_SIZE);
            for (i, &b) in src[prefix..].iter().enumerate() {
                *data.add(prefix + i) = map[b as usize];
            }
            (*out.ptr.as_ptr()).len = u32::try_from(len).expect("string length exceeds u32::MAX");
        }
        out
    }

    #[inline]
    pub(crate) fn concat(left: &[u8], right: &[u8]) -> Self {
        Self::alloc_with_spans(left, right, 0, || None)
    }

    #[inline(always)]
    fn slab_heap(&self) -> Option<&crate::mem::HeapAccounting> {
        // SAFETY: this handle keeps the slot live. Static, buffered and
        // large strings have tags that exclude a chunk header lookup.
        unsafe { slab_accounting(&self.ptr, self.header().bin) }
    }

    // Only slab results consult the inputs. Resolve the allocator directly
    // so the selected handle needs no second storage tag check.
    #[inline(always)]
    fn concat_source<'a>(
        &'a self,
        suffix: Option<&'a Self>,
    ) -> Option<&'a crate::mem::HeapAccounting> {
        self.slab_heap()
            .or_else(|| suffix.and_then(Self::slab_heap))
    }

    #[inline(always)]
    fn concat_flags(&self, suffix: &Self) -> StringViewFlags {
        // The bytes change, so only the common UTF-8 view bit survives.
        StringViewFlags::from_bits(self.flags.bits() & suffix.flags.bits() & 1)
    }

    #[inline]
    pub(crate) fn concat_handles(left: &Self, right: &Self) -> Self {
        if left.byte_len() == 0 {
            return right.clone();
        }
        let suffix = right.as_bytes();
        if suffix.is_empty() {
            return left.clone();
        }
        left.alloc_concat(suffix, 0, Some(right), left.concat_flags(right))
    }

    // Detached append and fresh concatenation initialize the same header.
    #[inline]
    fn alloc_concat(
        &self,
        suffix: &[u8],
        min_cap: usize,
        owner: Option<&Self>,
        flags: StringViewFlags,
    ) -> Self {
        let prefix = self.as_bytes();
        let ptr = Self::alloc_inline(prefix.len() + suffix.len(), min_cap, || {
            self.concat_source(owner)
        });
        // SAFETY: the fresh allocation covers both spans and is disjoint
        // from the inputs. The handles can share their source allocation.
        unsafe {
            let data = ptr.as_ptr().cast::<u8>().add(HEADER_SIZE);
            copy_concat_span(prefix, data);
            copy_concat_span(suffix, data.add(prefix.len()));
        }
        Self {
            flags,
            ptr,
            _not_send: PhantomData,
        }
    }

    /// Overwrite a uniquely owned, non-interned slab string in place with `left ++ right`
    /// when it already has enough capacity (zero slab alloc/free!).
    #[inline]
    pub(crate) fn try_overwrite_concat(
        &mut self,
        left: &[u8],
        right: &[u8],
        valid_utf8: bool,
    ) -> bool {
        if !matches!(
            self.flags,
            StringViewFlags::Plain | StringViewFlags::ValidUtf8
        ) {
            return false;
        }
        let Some(total) = left.len().checked_add(right.len()) else {
            return false;
        };
        let header = self.header();
        if header.bin == BUFFER_BIN || header.rc.get() != 1 || self.inline_capacity() < total {
            return false;
        }
        // SAFETY: `self` is uniquely owned (`rc == 1`), slab-backed with `cap >= total`,
        // and neither `left` nor `right` borrows `self` (enforced by caller).
        unsafe {
            let data = self.ptr.as_ptr().cast::<u8>().add(HEADER_SIZE);
            copy_span(left, data);
            copy_span(right, data.add(left.len()));
            (*self.ptr.as_ptr()).len = total as u32;
        }
        header.hash.set(0);
        header.checked_utf8.set(valid_utf8);
        self.flags = if valid_utf8 {
            StringViewFlags::ValidUtf8
        } else {
            StringViewFlags::Plain
        };
        true
    }

    #[inline]
    pub(crate) fn with_capacity(capacity: usize) -> Self {
        Self::alloc_with_bytes(&[], capacity)
    }

    #[inline]
    pub(crate) fn from_buffer(bytes: ByteBuffer) -> Self {
        let len = u32::try_from(bytes.len()).expect("string length exceeds u32::MAX");
        let allocation = FixedHeader::new();
        let _physical = allocation.physical_scope();
        let owner = Box::new(BufferedString {
            header: PhpStringHeader {
                rc: Cell::new(1),
                hash: Cell::new(0),
                len,
                cap: 0,
                bin: BUFFER_BIN,
                checked_utf8: Cell::new(false),
            },
            bytes,
            _allocation: allocation,
        });
        Self {
            flags: StringViewFlags::Plain,
            ptr: NonNull::from(Box::leak(owner)).cast(),
            _not_send: PhantomData,
        }
    }

    #[inline(always)]
    fn header(&self) -> &PhpStringHeader {
        // SAFETY: `self.ptr` points to a live `PhpStringHeader` while `rc >= 1`.
        unsafe { self.ptr.as_ref() }
    }

    #[inline(always)]
    pub(crate) fn metadata(&self) -> u8 {
        self.flags.bits() & 3
    }

    #[inline(always)]
    pub(crate) fn set_metadata(&mut self, bits: u8) {
        self.flags = StringViewFlags::from_bits((self.flags.bits() & NO_RC_BIT) | (bits & 3));
    }

    #[inline(always)]
    pub fn identity(&self) -> usize {
        self.ptr.as_ptr() as usize
    }

    #[inline(always)]
    pub fn rc_count(&self) -> usize {
        self.header().rc.get()
    }

    #[inline(always)]
    pub fn ptr_eq(a: &Self, b: &Self) -> bool {
        a.ptr == b.ptr
    }

    // Both representations publish their initialized length here.
    #[inline(always)]
    pub(crate) fn byte_len(&self) -> usize {
        self.header().len as usize
    }

    #[inline(always)]
    pub fn as_bytes(&self) -> &[u8] {
        let h = self.header();
        if h.bin == BUFFER_BIN {
            // SAFETY: this handle keeps the tagged BufferedString alive.
            return &unsafe { self.ptr.cast::<BufferedString>().as_ref() }.bytes;
        }
        // SAFETY: `h.len` bytes were initialized at `self.ptr + HEADER_SIZE`.
        unsafe {
            slice::from_raw_parts(
                self.ptr.as_ptr().cast::<u8>().add(HEADER_SIZE),
                h.len as usize,
            )
        }
    }

    #[inline]
    pub(crate) fn checked_utf8(&self) -> bool {
        self.header().checked_utf8.get()
    }

    #[inline]
    pub(crate) fn mark_checked_utf8(&self) {
        if !self.is_immortal() {
            self.header().checked_utf8.set(true);
        }
    }

    #[inline(always)]
    pub(crate) fn cached_hash(&self) -> u64 {
        self.header().hash.get()
    }

    #[inline(always)]
    pub(crate) fn set_cached_hash(&self, hash: u64) {
        if !self.is_immortal() {
            self.header().hash.set(hash);
        }
    }

    /// Return the required replacement capacity if this write must detach.
    /// A unique transferred buffer handles its own growth.
    #[inline]
    fn prepare_in_place(
        &mut self,
        min_cap: usize,
        exact: bool,
        flags: StringViewFlags,
    ) -> Result<Option<&mut BufferedString>, usize> {
        let h = self.header();
        // Static headers keep the sentinel count from make_static_header
        // for their entire lifetime. Only counted owners can reach one.
        let unique = h.rc.get() == 1;
        debug_assert!(!unique || !self.is_immortal());
        // An exact detach never needs the source allocation's capacity
        // (stored before the header for large strings).
        if exact && !unique {
            return Err(min_cap);
        }
        let capacity = self.inline_capacity();
        let buffered = h.bin == BUFFER_BIN;
        if unique & (buffered | (capacity >= min_cap)) {
            h.invalidate_content();
            self.flags = flags;
            // SAFETY: only a unique BUFFER_BIN owner can expose its buffer.
            return Ok(buffered.then(|| unsafe { self.ptr.cast::<BufferedString>().as_mut() }));
        }
        let grown = if !exact && min_cap > capacity {
            min_cap.max(capacity.saturating_mul(2))
        } else {
            min_cap
        };
        Err(grown)
    }

    #[inline]
    fn prepare_write(&mut self, min_cap: usize) {
        if let Err(capacity) = self.prepare_in_place(min_cap, false, StringViewFlags::Plain) {
            *self = Self::alloc_with_spans(self.as_bytes(), &[], capacity, || self.slab_heap());
        }
    }

    #[inline]
    fn exclusive_buffer(&mut self) -> Option<&mut BufferedString> {
        if self.header().bin != BUFFER_BIN || self.rc_count() != 1 {
            return None;
        }
        // SAFETY: from_buffer stores the header at offset zero. Only this
        // handle can access its bytes during the mutable borrow.
        Some(unsafe { self.ptr.cast::<BufferedString>().as_mut() })
    }

    #[inline]
    pub(crate) fn extend_from_slice(&mut self, suffix: &[u8]) {
        self.append(suffix, false, None);
    }

    #[inline]
    pub(crate) fn append_handle(&mut self, suffix: &Self) {
        if self.byte_len() == 0 {
            *self = suffix.clone();
            return;
        }
        self.append(suffix.as_bytes(), false, Some(suffix));
    }

    /// Concat requests exact growth for memory-limit accounting.
    #[inline]
    pub(crate) fn extend_exact(&mut self, suffix: &[u8]) {
        self.append(suffix, true, None);
    }

    #[inline]
    fn append(&mut self, suffix: &[u8], exact: bool, owner: Option<&Self>) {
        if suffix.is_empty() {
            return;
        }
        let old_len = self.header().len as usize;
        // Both byte spans fit isize, so their sum fits usize.
        let new_len = old_len + suffix.len();
        let len = u32::try_from(new_len).expect("string length exceeds u32::MAX");
        let flags = owner.map_or(StringViewFlags::Plain, |s| self.concat_flags(s));
        match self.prepare_in_place(new_len, exact, flags) {
            Ok(None) => {}
            Ok(Some(buffer)) => {
                if exact && new_len > buffer.bytes.capacity() {
                    buffer.bytes.reserve_exact(suffix.len());
                }
                buffer.bytes.extend_from_slice(suffix);
                buffer.header.len = len;
                return;
            }
            Err(capacity) => {
                // Initialize both spans before releasing the old owner. The
                // suffix may borrow another view of the same string.
                *self = self.alloc_concat(suffix, capacity, owner, flags);
                return;
            }
        }
        // SAFETY: prepare_in_place verified this inline allocation is unique and
        // reserved space for the suffix. Publish the length after the copy.
        unsafe {
            let data = self.ptr.as_ptr().cast::<u8>().add(HEADER_SIZE);
            copy_concat_span(suffix, data.add(old_len));
            (*self.ptr.as_ptr()).len = len;
        }
    }

    /// Set byte at `index`, padding any gap with `pad`.
    #[inline]
    pub(crate) fn set_byte_padded(&mut self, index: usize, byte: u8, pad: u8) {
        let old_len = self.header().len as usize;
        let new_len = old_len.max(index.checked_add(1).expect("string length overflow"));
        let len = u32::try_from(new_len).expect("string length exceeds u32::MAX");
        self.prepare_write(new_len);
        if let Some(owner) = self.exclusive_buffer() {
            if new_len > old_len {
                owner.bytes.resize(new_len, pad);
                owner.header.len = len;
            }
            owner.bytes[index] = byte;
            return;
        }
        // SAFETY: the inline allocation has room for the gap and final byte.
        unsafe {
            let data = self.ptr.as_ptr().cast::<u8>().add(HEADER_SIZE);
            if index > old_len {
                ptr::write_bytes(data.add(old_len), pad, index - old_len);
            }
            *data.add(index) = byte;
            (*self.ptr.as_ptr()).len = len;
        }
    }

    #[inline]
    pub(crate) fn unique_bytes_mut(&mut self) -> &mut [u8] {
        let len = self.header().len as usize;
        self.prepare_write(len);
        let ptr = self.ptr;
        if let Some(owner) = self.exclusive_buffer() {
            return &mut owner.bytes;
        }
        // SAFETY: prepare_write made the initialized inline bytes exclusive.
        unsafe { slice::from_raw_parts_mut(ptr.as_ptr().cast::<u8>().add(HEADER_SIZE), len) }
    }

    #[inline]
    pub(crate) fn make_ascii_lowercase_mut(&mut self) {
        self.unique_bytes_mut().make_ascii_lowercase();
    }

    #[inline]
    pub(crate) fn make_ascii_uppercase_mut(&mut self) {
        self.unique_bytes_mut().make_ascii_uppercase();
    }

    #[inline]
    pub(crate) fn into_buffer(mut self) -> ByteBuffer {
        if let Some(owner) = self.exclusive_buffer() {
            return std::mem::take(&mut owner.bytes);
        }
        ByteBuffer::from_slice(self.as_bytes())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn span_copies_touch_only_the_requested_bytes() {
        let src: Vec<u8> = (0..112).map(|i| (i * 71) as u8).collect();
        for start in 1..=16 {
            for len in 0..=80 {
                let mut dst = [0xa5; 112];
                let input = &src[17 - start..][..len];
                // SAFETY: input and dst are separate, and start + len <= 96.
                unsafe { copy_span(input, dst.as_mut_ptr().add(start)) };
                assert_eq!(&dst[start..start + len], input);
                assert!(dst[..start].iter().all(|&b| b == 0xa5));
                assert!(dst[start + len..].iter().all(|&b| b == 0xa5));
            }
        }
    }

    #[test]
    fn metadata_changes_preserve_counted_and_static_owners() {
        let mut counted = StringHandle::from_slice(b"owned");
        let mut permanent = StringHandle::static_byte(b'x');
        let permanent_count = permanent.rc_count();
        for bits in 0..=3 {
            counted.set_metadata(bits);
            permanent.set_metadata(bits);
            let copies = (counted.clone(), permanent.clone());
            assert_eq!(counted.rc_count(), 2);
            assert_eq!(permanent.rc_count(), permanent_count);
            drop(copies);
            assert_eq!(counted.rc_count(), 1);
            assert_eq!(permanent.rc_count(), permanent_count);
        }
    }

    #[test]
    fn static_bytes_detach_even_when_the_write_fits_the_header_capacity() {
        for byte in [0, b'a', 0xff] {
            let original = StringHandle::static_byte(byte);
            let mut changed = original.clone();
            let hash = original.cached_hash();
            changed.set_metadata(0);
            changed.unique_bytes_mut()[0] = !byte;
            assert_ne!(original.identity(), changed.identity());
            assert_eq!(changed.as_bytes(), &[!byte]);
            assert_eq!(changed.cached_hash(), 0);
            assert_eq!(original.as_bytes(), &[byte]);
            assert_eq!(original.cached_hash(), hash);
        }
    }

    #[test]
    fn append_reuses_capacity_and_invalidates_only_the_written_owner() {
        let _request = crate::RequestGuard::begin();
        let suffix = StringHandle::static_byte(b'!');
        for mut value in [
            StringHandle::with_capacity(64),
            StringHandle::with_capacity(MAX_SMALL_SIZE),
            StringHandle::from_buffer(ByteBuffer::with_capacity(64)),
        ] {
            value.extend_from_slice(b"prefix");
            value.set_metadata(3);
            value.set_cached_hash(123);
            value.mark_checked_utf8();
            let start = value.as_bytes().as_ptr();
            let usage = crate::mem::usage_now();
            value.append_handle(&suffix);
            assert_eq!(value.as_bytes().as_ptr(), start);
            assert_eq!(crate::mem::usage_now(), usage);
            assert_eq!(value.as_bytes(), b"prefix!");
            assert_eq!(value.metadata(), 1);
            assert_eq!(value.cached_hash(), 0);
            assert!(!value.checked_utf8());

            value.set_cached_hash(456);
            let alias = value.clone();
            value.append_handle(&alias);
            assert_eq!(value.as_bytes(), b"prefix!prefix!");
            assert_eq!(value.metadata(), 1);
            assert_eq!(value.cached_hash(), 0);
            assert_eq!(alias.cached_hash(), 456);
            assert_eq!(alias.as_bytes(), b"prefix!");
            value.append_handle(&StringHandle::static_byte(0xff));
            assert_eq!(value.metadata(), 0);
        }
    }

    #[test]
    fn append_and_concat_agree_at_short_copy_boundaries() {
        let _request = crate::RequestGuard::begin();
        for n in [0, 1, 2, 3, 4, 7, 8, 9, 15, 16, 17, 64, 65] {
            let bytes = &b"0123456789abcdef".repeat(5)[..n];
            let mut suffix = StringHandle::from_slice(bytes);
            for valid in [0, 1] {
                suffix.set_metadata(valid);
                for shared in [false, true] {
                    let mut prefix = StringHandle::with_capacity(96);
                    prefix.extend_from_slice(b"a");
                    prefix.set_metadata(3);
                    prefix.set_cached_hash(123);
                    prefix.mark_checked_utf8();
                    let start = prefix.identity();
                    let alias = shared.then(|| prefix.clone());
                    let joined = StringHandle::concat_handles(&prefix, &suffix);
                    prefix.append_handle(&suffix);
                    assert_eq!(prefix.as_bytes(), [b"a".as_slice(), bytes].concat());
                    assert_eq!(prefix.as_bytes(), joined.as_bytes());
                    assert_eq!(prefix.metadata(), if n == 0 { 3 } else { valid });
                    assert_eq!(prefix.metadata(), joined.metadata());
                    assert_eq!(prefix.identity() == start, !shared || n == 0);
                    assert_eq!(prefix.cached_hash(), if n == 0 { 123 } else { 0 });
                    assert_eq!(prefix.checked_utf8(), n == 0);
                    if let Some(alias) = alias {
                        assert_eq!(alias.as_bytes(), b"a");
                        assert_eq!(alias.cached_hash(), 123);
                        assert!(alias.checked_utf8());
                    }
                    let mut empty = StringHandle::static_empty(false);
                    empty.append_handle(&suffix);
                    assert!(StringHandle::ptr_eq(&empty, &suffix));
                }
            }
        }
    }

    #[test]
    fn exclusive_writes_reuse_transferred_capacity() {
        let mut bytes = ByteBuffer::with_capacity(64);
        bytes.extend_from_slice(b"abc");
        let ptr = bytes.as_ptr();
        let mut value = StringHandle::from_buffer(bytes);
        value.set_byte_padded(1, b'B', b' ');
        value.set_byte_padded(4, b'!', b' ');
        value.extend_exact(b"d");
        value.extend_from_slice(b"e");
        value.unique_bytes_mut()[0] = b'A';
        assert_eq!(value.as_bytes(), b"ABc !de");
        let bytes = value.into_buffer();
        assert_eq!(bytes.as_ptr(), ptr);
        assert_eq!(bytes.capacity(), 64);
    }

    #[test]
    fn shared_transferred_buffers_detach_before_writes() {
        let mut value = StringHandle::new(b"abc".to_vec());
        let mut alias = value.clone();
        value.set_byte_padded(4, b'!', b' ');
        assert_eq!(value.as_bytes(), b"abc !");
        assert_eq!(alias.as_bytes(), b"abc");
        alias.unique_bytes_mut()[0] = b'A';
        assert_eq!(alias.as_bytes(), b"Abc");
        let mut empty = StringHandle::new(Vec::new());
        assert!(empty.unique_bytes_mut().is_empty());
        let mut exact = StringHandle::new(b"abc".to_vec());
        exact.extend_exact(b"d");
        assert_eq!(exact.as_bytes(), b"abcd");
    }

    #[test]
    fn php_string_cow_and_inline_growth() {
        let mut s = StringHandle::from_slice(b"hello");
        assert_eq!(s.as_bytes(), b"hello");
        assert_eq!(s.rc_count(), 1);

        let s2 = s.clone();
        assert_eq!(s.rc_count(), 2);
        assert!(StringHandle::ptr_eq(&s, &s2));

        s.extend_from_slice(b" world");
        assert_eq!(s.as_bytes(), b"hello world");
        assert_eq!(s2.as_bytes(), b"hello");
        assert_eq!(s.rc_count(), 1);
        assert_eq!(s2.rc_count(), 1);
        assert!(!StringHandle::ptr_eq(&s, &s2));
    }

    #[test]
    fn concat_copies_overlapping_inputs_into_independent_storage() {
        let input = StringHandle::from_slice(b"ab\0cd");
        let bytes = input.as_bytes();
        let joined = StringHandle::concat(&bytes[..3], &bytes[2..]);
        assert_eq!(joined.as_bytes(), b"ab\0\0cd");
        assert_eq!(StringHandle::concat(&[], bytes).as_bytes(), bytes);
        assert_eq!(StringHandle::concat(bytes, &[]).as_bytes(), bytes);
        assert!(StringHandle::concat(&[], &[]).as_bytes().is_empty());
        assert_eq!(input.rc_count(), 1);
        assert_eq!(joined.rc_count(), 1);
        assert!(!StringHandle::ptr_eq(&input, &joined));
    }

    #[test]
    fn concat_preserves_empty_identity_and_intersects_utf8_views() {
        let empty = StringHandle::new(Vec::new());
        let mut left = StringHandle::from_slice("é".as_bytes());
        let mut right = StringHandle::new(b"suffix".to_vec());
        for a in 0..4 {
            left.set_metadata(a);
            for b in 0..4 {
                right.set_metadata(b);
                let joined = StringHandle::concat_handles(&left, &right);
                assert_eq!(joined.metadata(), a & b & 1);
                assert_eq!(joined.as_bytes(), "ésuffix".as_bytes());
            }
            for joined in [
                StringHandle::concat_handles(&empty, &left),
                StringHandle::concat_handles(&left, &empty),
            ] {
                assert!(StringHandle::ptr_eq(&left, &joined));
                assert_eq!(joined.metadata(), a);
            }
        }
    }

    #[test]
    fn concat_handles_copies_binary_spans_across_slab_boundaries() {
        let max = MAX_SMALL_SIZE - HEADER_SIZE;
        for total in [2, 7, 8, 9, 16, 17, 32, 33, 64, 65, max - 1, max, max + 1] {
            for split in [1, total / 2, total - 1] {
                let bytes: Vec<_> = (0..total).map(|i| i.wrapping_mul(193) as u8).collect();
                let left = StringHandle::from_slice(&bytes[..split]);
                let right = StringHandle::new(bytes[split..].to_vec());
                left.set_cached_hash(11);
                right.set_cached_hash(22);
                let joined = StringHandle::concat_handles(&left, &right);
                assert_eq!(joined.as_bytes(), bytes);
                assert_eq!(joined.byte_len(), total);
                assert_eq!(joined.header().bin == LARGE_BIN, total > max);
                assert_eq!(joined.cached_hash(), 0);
                assert!(!joined.checked_utf8());
                assert_eq!((left.cached_hash(), right.cached_hash()), (11, 22));
                assert_eq!(
                    (left.rc_count(), right.rc_count(), joined.rc_count()),
                    (1, 1, 1)
                );
            }
        }
    }

    #[test]
    fn concat_handles_two_empty_views_keep_the_right_owner() {
        let left = StringHandle::static_empty(true);
        let right = StringHandle::with_capacity(32);
        let joined = StringHandle::concat_handles(&left, &right);
        assert!(StringHandle::ptr_eq(&joined, &right));
        assert_eq!(joined.metadata(), right.metadata());
        assert_eq!(right.rc_count(), 2);
    }

    #[test]
    fn concat_handles_accepts_all_storage_kinds_and_aliased_inputs() {
        for input in [
            StringHandle::static_byte(0xff),
            StringHandle::new(b"buffer\0".to_vec()),
            StringHandle::from_slice(b"inline\0"),
            StringHandle::from_slice(&vec![b'x'; MAX_SMALL_SIZE]),
        ] {
            let mut joined = StringHandle::concat_handles(&input, &input);
            assert_eq!(joined.as_bytes(), input.as_bytes().repeat(2));
            let saved = joined.clone();
            joined.set_byte_padded(0, b'!', 0);
            assert_eq!(saved.as_bytes(), input.as_bytes().repeat(2));
            assert_eq!(joined.as_bytes()[0], b'!');
        }
    }

    #[test]
    fn detached_append_uses_a_slab_suffix_with_a_non_slab_prefix() {
        let suffix = StringHandle::from_slice(b"\0end");
        for prefix in [
            StringHandle::static_byte(b'x'),
            StringHandle::new(b"prefix".to_vec()),
        ] {
            let count = prefix.rc_count();
            let mut result = prefix.clone();
            let source = result.concat_source(Some(&suffix)).unwrap();
            assert!(prefix.slab_heap().is_none());
            assert!(std::ptr::eq(source, suffix.slab_heap().unwrap()));
            let expected = [prefix.as_bytes(), suffix.as_bytes()].concat();
            result.append_handle(&suffix);
            assert_eq!(result.as_bytes(), expected);
            assert_eq!(suffix.rc_count(), 1);
            assert_eq!(prefix.rc_count(), count);
        }
    }

    #[test]
    fn detached_append_keeps_aliased_bytes_and_invalidates_content_metadata() {
        let _request = crate::RequestGuard::begin();
        for original in [
            StringHandle::static_byte(0xff),
            StringHandle::new(b"buffer\0".to_vec()),
            StringHandle::from_slice(b"slab\0"),
            StringHandle::from_slice(&vec![b'x'; MAX_SMALL_SIZE]),
        ] {
            for exact in [false, true] {
                let mut result = original.clone();
                let suffix = original.as_bytes();
                let expected = suffix.repeat(2);
                let hash = original.cached_hash();
                if exact {
                    result.extend_exact(suffix);
                } else {
                    result.append_handle(&original);
                }
                assert_eq!(result.as_bytes(), expected);
                assert_eq!(original.as_bytes(), &expected[..suffix.len()]);
                assert_eq!(original.cached_hash(), hash);
                assert_eq!(result.cached_hash(), 0);
                assert_eq!(result.metadata(), 0);
                assert_eq!(result.rc_count(), 1);
            }
        }
    }

    #[test]
    fn slab_rounding_uses_the_smallest_bin_covering_both_spans_and_reserve() {
        let _request = crate::RequestGuard::begin();
        let limit = MAX_SMALL_SIZE - HEADER_SIZE;
        for size in super::super::heap::BIN_SIZES {
            let Some(bound) = size.checked_sub(HEADER_SIZE) else {
                continue;
            };
            for capacity in [bound.saturating_sub(1), bound, bound + 1] {
                let bytes = vec![b'x'; capacity];
                let (left, right) = bytes.split_at(capacity / 2);
                for (a, b) in [(left, right), (&[][..], &[][..])] {
                    let text = StringHandle::alloc_with_spans(a, b, capacity, || {
                        assert!(capacity <= limit);
                        None
                    });
                    assert_eq!(text.byte_len(), a.len() + b.len());
                    let expected = super::super::heap::size_to_bin(HEADER_SIZE + capacity);
                    assert_eq!(text.header().bin, expected.unwrap_or(LARGE_BIN));
                    assert!(text.inline_capacity() >= capacity);
                }
            }
        }
    }

    #[test]
    fn concat_spans_across_slab_boundary() {
        let limit = MAX_SMALL_SIZE - HEADER_SIZE;
        let bytes: Vec<_> = (0..=limit).map(|i| i as u8).collect();
        for total in [limit - 1, limit, limit + 1] {
            for split in [0, 1, 32, total / 2, total - 1, total] {
                let joined = StringHandle::concat(&bytes[..split], &bytes[split..total]);
                assert_eq!(joined.as_bytes(), &bytes[..total]);
                assert_eq!(joined.header().bin == LARGE_BIN, total > limit);
            }
        }
    }

    #[test]
    fn inline_capacity_survives_growth_detachment_and_overwrite() {
        let _request = crate::RequestGuard::begin();
        let limit = MAX_SMALL_SIZE - HEADER_SIZE;
        for n in [limit - 1, limit, limit + 1, 65535, 65536, 131073] {
            let mut s = StringHandle::with_capacity(n);
            let capacity = s.inline_capacity();
            assert_eq!(s.header().bin == LARGE_BIN, n > limit);
            assert!(capacity >= n);
            let start = s.identity();
            s.extend_exact(&vec![b'x'; capacity]);
            assert_eq!(s.identity(), start);
            assert!(s.try_overwrite_concat(b"a", b"b", true));
            assert_eq!(s.inline_capacity(), capacity);
            s.set_byte_padded(capacity - 1, b'z', 0);
            assert_eq!(s.identity(), start);
            let mut alias = s.clone();
            alias.unique_bytes_mut()[0] = b'X';
            assert_eq!(&alias.as_bytes()[..3], b"Xb\0");
            assert_eq!(&s.as_bytes()[..3], b"ab\0");
            s.extend_exact(b"!");
            assert_eq!(&s.as_bytes()[capacity - 1..], b"z!");
            assert_eq!(alias.byte_len(), capacity);
        }
        let mut byte = StringHandle::static_byte(b'k');
        byte.extend_from_slice(b"ey");
        assert_eq!(byte.as_bytes(), b"key");
    }

    #[test]
    #[should_panic(expected = "string capacity exceeds u32::MAX")]
    fn rounded_capacity_must_fit_the_length_field() {
        let _ = StringHandle::with_capacity(u32::MAX as usize);
    }

    #[test]
    fn php_string_large_allocation() {
        let n = super::super::heap::MAX_SMALL_SIZE + 1024;
        let big = vec![b'x'; n];
        let mut s = StringHandle::from_slice(&big);
        assert_eq!(s.header().bin, super::super::heap::LARGE_BIN);
        assert_eq!(s.as_bytes().len(), n);
        s.set_byte_padded(n + 3, b'!', b' ');
        assert_eq!(s.as_bytes().len(), n + 4);
        assert_eq!(s.as_bytes()[n], b' ');
        assert_eq!(s.as_bytes()[n + 3], b'!');
    }
}
