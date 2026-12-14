//! Single-allocation, reference-counted copy-on-write PHP byte strings backed
//! by [`crate::kernel::heap`].
//!
//! Layout:
//! - `PhpStringHeader` (32 bytes, `#[repr(C)]`) followed immediately by `[u8; cap]`.
//! - `rc: Cell<usize>` sits at offset 0 of the allocation, matching the inline
//!   refcount ABI expected by `fast_jit`.
//! - `StringHandle` is 16 bytes (`#[repr(C)]`): a 4-variant `StringViewFlags`
//!   niche byte at offset 0 and `NonNull<PhpStringHeader>` at offset 8, keeping
//!   `size_of::<Zval>() == 16`.

use std::cell::Cell;
use std::marker::PhantomData;
use std::ptr::{self, NonNull};
use std::rc::Rc;
use std::slice;

use super::heap::{alloc_bytes_deferred, free_bytes};

pub(crate) const HEADER_SIZE: usize = size_of::<PhpStringHeader>();

#[repr(C)]
pub(crate) struct PhpStringHeader {
    /// Reference count at offset 0 (`usize`).
    pub(crate) rc: Cell<usize>,
    /// Cached array hash (`0` means uncached).
    pub(crate) hash: Cell<u64>,
    /// Current byte length.
    pub(crate) len: u32,
    /// Usable inline byte capacity following this header.
    pub(crate) cap: u32,
    /// RequestHeap bin (`0..NUM_BINS`) or `LARGE_BIN`.
    pub(crate) bin: u8,
    /// Shared result of successful UTF-8 validation of these exact bytes.
    checked_utf8: Cell<bool>,
    _pad: [u8; 6],
}

impl PhpStringHeader {
    #[inline]
    fn invalidate_content(&self) {
        self.hash.set(0);
        self.checked_utf8.set(false);
    }
}

const _: () = {
    assert!(size_of::<PhpStringHeader>() == 32);
    assert!(align_of::<PhpStringHeader>() == 8);
};

/// 16-variant niche byte (`0x00..=0x0F`) keeping `Zval::Str` tags in `0..=0x0F`
/// and all other `Zval` variants at `>= 0x10`, preserving `size_of::<Zval>() == 16`
/// and `fast_jit` inline refcount tag checks.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
#[allow(dead_code)]
pub(crate) enum StringViewFlags {
    Plain = 0,
    ValidUtf8 = 1,
    Interned = 2,
    InternedUtf8 = 3,
    R4 = 4,
    R5 = 5,
    R6 = 6,
    R7 = 7,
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
    pub(crate) fn from_bits(bits: u8) -> Self {
        match bits & 3 {
            0 => Self::Plain,
            1 => Self::ValidUtf8,
            2 => Self::Interned,
            _ => Self::InternedUtf8,
        }
    }

    #[inline(always)]
    pub(crate) fn bits(self) -> u8 {
        self as u8
    }
}

/// An opaque strong owner of shared, single-allocation PHP string bytes.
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

impl Clone for StringHandle {
    #[inline(always)]
    fn clone(&self) -> Self {
        #[cfg(feature = "vm-profile")]
        crate::vm_profile::count(|c| &c.string_clones);
        let header = self.header();
        header.rc.set(header.rc.get().wrapping_add(1));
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
        // Keep the shared-owner decrement small enough to inline at drop sites.
        #[inline(never)]
        fn free_last(string: &StringHandle) {
            let header = string.header();
            let total_cap = HEADER_SIZE + header.cap as usize;
            let bin = header.bin;
            // SAFETY: the last owner releases the original header and payload
            // together, using the allocation's recorded bin and capacity.
            unsafe { free_bytes(string.ptr.cast::<u8>(), bin, total_cap) };
        }

        #[cfg(feature = "vm-profile")]
        crate::vm_profile::count(|c| &c.string_drops);
        let header = self.header();
        let rc = header.rc.get();
        if rc == 1 {
            free_last(self);
        } else {
            header.rc.set(rc - 1);
        }
    }
}

impl StringHandle {
    /// Allocate a new `PhpString` holding `len` bytes with at least `min_cap`
    /// byte capacity, copying `src` into the inline payload. Returns `(handle, charge)`
    /// so owning callers can drop a temporary source buffer before reporting `charge`.
    #[inline]
    fn alloc_with_bytes_deferred(
        src: &[u8],
        min_cap: usize,
        flags: StringViewFlags,
    ) -> (Self, usize) {
        let len = src.len();
        let need_cap = min_cap.max(len);
        let total = HEADER_SIZE
            .checked_add(need_cap)
            .expect("string allocation overflow");
        let (raw, bin, actual_total, charge) = unsafe { alloc_bytes_deferred(total) };
        let actual_cap = actual_total - HEADER_SIZE;
        debug_assert!(actual_cap >= need_cap);
        let cap_u32 = u32::try_from(actual_cap).expect("string capacity exceeds u32::MAX");
        let len_u32 = u32::try_from(len).expect("string length exceeds u32::MAX");
        let header_ptr = raw.cast::<PhpStringHeader>();
        unsafe {
            ptr::write(
                header_ptr.as_ptr(),
                PhpStringHeader {
                    rc: Cell::new(1),
                    hash: Cell::new(0),
                    len: len_u32,
                    cap: cap_u32,
                    bin,
                    checked_utf8: Cell::new(false),
                    _pad: [0; 6],
                },
            );
            if len != 0 {
                ptr::copy_nonoverlapping(src.as_ptr(), raw.as_ptr().add(HEADER_SIZE), len);
            }
        }
        (
            Self {
                flags,
                ptr: header_ptr,
                _not_send: PhantomData,
            },
            charge,
        )
    }

    #[inline]
    fn alloc_with_bytes(src: &[u8], min_cap: usize, flags: StringViewFlags) -> Self {
        let (handle, charge) = Self::alloc_with_bytes_deferred(src, min_cap, flags);
        if charge != 0 && !crate::mem::accounting_paused() {
            crate::mem::note_alloc(charge);
        }
        handle
    }

    #[inline]
    pub(crate) fn new(bytes: Vec<u8>) -> Self {
        let (handle, charge) =
            Self::alloc_with_bytes_deferred(&bytes, bytes.len(), StringViewFlags::Plain);
        drop(bytes);
        if charge != 0 && !crate::mem::accounting_paused() {
            crate::mem::note_alloc(charge);
        }
        handle
    }

    #[inline]
    pub(crate) fn from_slice(bytes: &[u8]) -> Self {
        Self::alloc_with_bytes(bytes, bytes.len(), StringViewFlags::Plain)
    }

    /// Allocate the complete result and initialize the prefix in one step.
    #[inline]
    pub(crate) fn concat(left: &[u8], right: &[u8]) -> Self {
        let len = left
            .len()
            .checked_add(right.len())
            .expect("string length overflow");
        let len_u32 = u32::try_from(len).expect("string length exceeds u32::MAX");
        let out = Self::alloc_with_bytes(left, len, StringViewFlags::Plain);
        // SAFETY: out is fresh, uniquely owned and has room for both spans.
        // The inputs may alias each other but neither can overlap out.
        // Publish the full length only after initializing the suffix.
        unsafe {
            let data = out.ptr.as_ptr().cast::<u8>().add(HEADER_SIZE);
            ptr::copy_nonoverlapping(right.as_ptr(), data.add(left.len()), right.len());
            (*out.ptr.as_ptr()).len = len_u32;
        }
        out
    }

    #[inline]
    pub(crate) fn with_capacity(capacity: usize) -> Self {
        Self::alloc_with_bytes(&[], capacity, StringViewFlags::Plain)
    }

    #[inline]
    pub(crate) fn from_buffer(bytes: crate::byte_buffer::ByteBuffer) -> Self {
        let (handle, charge) =
            Self::alloc_with_bytes_deferred(&bytes, bytes.len(), StringViewFlags::Plain);
        drop(bytes);
        if charge != 0 && !crate::mem::accounting_paused() {
            crate::mem::note_alloc(charge);
        }
        handle
    }

    #[inline(always)]
    fn header(&self) -> &PhpStringHeader {
        // SAFETY: `self.ptr` points to a live `PhpStringHeader` while `rc >= 1`.
        unsafe { self.ptr.as_ref() }
    }

    #[inline(always)]
    pub(crate) fn metadata(&self) -> u8 {
        self.flags.bits()
    }

    #[inline(always)]
    pub(crate) fn set_metadata(&mut self, bits: u8) {
        self.flags = StringViewFlags::from_bits(bits);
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

    #[inline(always)]
    pub fn as_bytes(&self) -> &[u8] {
        let h = self.header();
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
        self.header().checked_utf8.set(true);
    }

    #[inline(always)]
    pub(crate) fn cached_hash(&self) -> u64 {
        self.header().hash.get()
    }

    #[cfg(all(target_arch = "aarch64", target_os = "macos"))]
    #[inline(always)]
    pub(crate) fn raw_header_ptr(&self) -> usize {
        self.ptr.as_ptr() as usize
    }

    #[inline(always)]
    pub(crate) fn set_cached_hash(&self, hash: u64) {
        self.header().hash.set(hash);
    }

    /// Ensure exclusive ownership (`rc == 1`) and at least `min_cap` bytes of
    /// inline capacity, resetting cached hash and view flags.
    #[inline]
    fn ensure_unique_cap(&mut self, min_cap: usize) {
        self.flags = StringViewFlags::Plain;
        let h = self.header();
        if h.rc.get() == 1 && (h.cap as usize) >= min_cap {
            h.invalidate_content();
            return;
        }
        // Grow geometrically when extending to avoid quadratic reallocations.
        let grown = if min_cap > h.cap as usize {
            min_cap.max((h.cap as usize).saturating_mul(2))
        } else {
            min_cap
        };
        let replacement = Self::alloc_with_bytes(self.as_bytes(), grown, StringViewFlags::Plain);
        *self = replacement;
    }

    /// Append `suffix` bytes in place when unique and within slab capacity.
    #[inline]
    pub(crate) fn extend_from_slice(&mut self, suffix: &[u8]) {
        if suffix.is_empty() {
            return;
        }
        let old_len = self.header().len as usize;
        let new_len = old_len
            .checked_add(suffix.len())
            .expect("string length overflow");
        self.ensure_unique_cap(new_len);
        unsafe {
            let data = self.ptr.as_ptr().cast::<u8>().add(HEADER_SIZE);
            ptr::copy_nonoverlapping(suffix.as_ptr(), data.add(old_len), suffix.len());
            (*self.ptr.as_ptr()).len = new_len as u32;
        }
    }

    /// Append `suffix` requesting exact capacity (matching `zend_string_extend`
    /// behavior for `Concat` OOM accounting).
    #[inline]
    pub(crate) fn extend_exact(&mut self, suffix: &[u8]) {
        if suffix.is_empty() {
            return;
        }
        let old_len = self.header().len as usize;
        let new_len = old_len
            .checked_add(suffix.len())
            .expect("string length overflow");
        self.flags = StringViewFlags::Plain;
        let h = self.header();
        if h.rc.get() == 1 && (h.cap as usize) >= new_len {
            h.invalidate_content();
        } else {
            let replacement =
                Self::alloc_with_bytes(self.as_bytes(), new_len, StringViewFlags::Plain);
            *self = replacement;
        }
        unsafe {
            let data = self.ptr.as_ptr().cast::<u8>().add(HEADER_SIZE);
            ptr::copy_nonoverlapping(suffix.as_ptr(), data.add(old_len), suffix.len());
            (*self.ptr.as_ptr()).len = new_len as u32;
        }
    }

    /// Duplicate the string onto itself (`$s .= $s`).
    #[cfg(any(feature = "jit", test))]
    #[inline]
    pub(crate) fn append_self(&mut self) {
        let old_len = self.header().len as usize;
        if old_len == 0 {
            return;
        }
        let new_len = old_len.checked_mul(2).expect("string length overflow");
        self.ensure_unique_cap(new_len);
        unsafe {
            let data = self.ptr.as_ptr().cast::<u8>().add(HEADER_SIZE);
            ptr::copy_nonoverlapping(data, data.add(old_len), old_len);
            (*self.ptr.as_ptr()).len = new_len as u32;
        }
    }

    /// Reset length to 0 while keeping unique buffer capacity.
    #[cfg(feature = "jit")]
    #[inline]
    pub(crate) fn clear(&mut self) {
        self.flags = StringViewFlags::Plain;
        let h = self.header();
        if h.rc.get() == 1 {
            h.invalidate_content();
            unsafe {
                (*self.ptr.as_ptr()).len = 0;
            }
        } else {
            *self = Self::alloc_with_bytes(&[], 0, StringViewFlags::Plain);
        }
    }

    /// Set byte at `index`, padding with `pad` spaces if `index >= len`.
    #[inline]
    pub(crate) fn set_byte_padded(&mut self, index: usize, byte: u8, pad: u8) {
        let old_len = self.header().len as usize;
        let new_len = old_len.max(index + 1);
        self.ensure_unique_cap(new_len);
        unsafe {
            let data = self.ptr.as_ptr().cast::<u8>().add(HEADER_SIZE);
            if index > old_len {
                ptr::write_bytes(data.add(old_len), pad, index - old_len);
            }
            *data.add(index) = byte;
            (*self.ptr.as_ptr()).len = new_len as u32;
        }
    }

    #[inline]
    pub(crate) fn unique_bytes_mut(&mut self) -> &mut [u8] {
        let len = self.header().len as usize;
        self.ensure_unique_cap(len);
        // SAFETY: the initialized payload is now exclusively owned, with
        // hash and view flags reset before its bytes can change.
        unsafe { slice::from_raw_parts_mut(self.ptr.as_ptr().cast::<u8>().add(HEADER_SIZE), len) }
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
    pub(crate) fn into_buffer(self) -> crate::byte_buffer::ByteBuffer {
        crate::byte_buffer::ByteBuffer::from_slice(self.as_bytes())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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

        s.append_self();
        assert_eq!(s.as_bytes(), b"hello worldhello world");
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
    fn php_string_large_allocation() {
        let big = vec![b'x'; 8192];
        let mut s = StringHandle::from_slice(&big);
        assert_eq!(s.header().bin, super::super::heap::LARGE_BIN);
        assert_eq!(s.as_bytes().len(), 8192);
        s.set_byte_padded(8195, b'!', b' ');
        assert_eq!(s.as_bytes().len(), 8196);
        assert_eq!(s.as_bytes()[8192], b' ');
        assert_eq!(s.as_bytes()[8195], b'!');
    }
}
