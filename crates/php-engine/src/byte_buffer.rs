//! Owned bytes with explicit request accounting for allocations made here.
//!
//! Owned buffers account for capacity and pointer identity without inspecting
//! allocator headers. The test allocator already tracks incoming Vec storage.
//! No mutable Vec can escape this type.

#![forbid(unsafe_code)]

use crate::heap_allocation::BufferAllocation;
use std::fs::File;
use std::io::{self, Read};
use std::ops::{Deref, DerefMut};
use std::path::Path;

pub struct ByteBuffer {
    bytes: Vec<u8>,
    allocation: BufferAllocation,
}

#[cfg(target_pointer_width = "64")]
const _: () = assert!(std::mem::size_of::<ByteBuffer>() == 32);

impl ByteBuffer {
    pub const fn new() -> Self {
        Self {
            bytes: Vec::new(),
            allocation: BufferAllocation::legacy(),
        }
    }

    pub fn with_capacity(capacity: usize) -> Self {
        let mut buffer = Self::new();
        buffer.reserve_exact(capacity);
        buffer
    }

    pub(crate) fn zeroed(len: usize) -> Self {
        if len == 0 {
            return Self::new();
        }
        if len > isize::MAX as usize {
            // Keep Vec's overflow error outside the next-allocation scope.
            return vec![0; len].into();
        }
        let allocation = BufferAllocation::new();
        let bytes = {
            let _physical = allocation.physical_scope();
            vec![0; len]
        };
        allocation.changed(0, 0, bytes.as_ptr() as usize, bytes.capacity());
        Self { bytes, allocation }
    }

    /// A raw emalloc payload, without a string header. Allocation kind
    /// belongs to this buffer rather than the next unrelated Rust allocation.
    pub(crate) fn with_raw_capacity(capacity: usize) -> Self {
        let mut buffer = Self::new();
        buffer.mutate(capacity, true, |bytes| bytes.reserve_exact(capacity));
        buffer
    }

    /// Keep std's single exact allocation and bulk-copy repetition algorithm.
    pub fn repeat(source: &[u8], count: usize) -> Self {
        if source.is_empty() || count == 0 {
            return Self::new();
        }
        if source
            .len()
            .checked_mul(count)
            .is_none_or(|size| size > isize::MAX as usize)
        {
            // Let std raise its own overflow panic before a marker can be
            // consumed by panic machinery. No byte allocation can succeed.
            return source.repeat(count).into();
        }
        let allocation = BufferAllocation::new();
        let bytes = {
            let _physical = allocation.physical_scope();
            source.repeat(count)
        };
        allocation.changed(0, 0, bytes.as_ptr() as usize, bytes.capacity());
        Self { bytes, allocation }
    }

    /// Like Vec::clone/to_vec, copy exact length rather than spare capacity.
    pub fn from_slice(source: &[u8]) -> Self {
        let allocation = BufferAllocation::new();
        let bytes = {
            let _physical = allocation.physical_scope();
            source.to_vec()
        };
        allocation.changed(0, 0, bytes.as_ptr() as usize, bytes.capacity());
        Self { bytes, allocation }
    }

    /// Read a source file while its buffer reports each allocation and growth.
    pub(crate) fn read_file(path: &Path) -> io::Result<Self> {
        let file = File::open(path)?;
        let size = file.metadata().ok().map(|meta| meta.len());
        Self::read_open_file(file, size)
    }

    /// Use the size from the caller's descriptor check as a capacity hint.
    pub(crate) fn read_open_file(mut file: File, size: Option<u64>) -> io::Result<Self> {
        let size = size.map(|len| usize::try_from(len).unwrap_or(usize::MAX));
        Self::read_source(&mut file, size)
    }

    fn read_source(file: &mut impl Read, size: Option<usize>) -> io::Result<Self> {
        const PROBE_SIZE: usize = 32;
        const READ_BLOCK: usize = 8192;

        fn read_retry(file: &mut impl Read, bytes: &mut [u8]) -> io::Result<usize> {
            loop {
                match file.read(bytes) {
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                    result => return result,
                }
            }
        }

        let capacity = size.unwrap_or(0);
        let mut result = Self::new();
        result.mutate(capacity, false, |bytes| bytes.try_reserve_exact(capacity))?;
        let initial_capacity = result.capacity();
        let read_size = size
            .and_then(|size| size.checked_add(1024)?.checked_next_multiple_of(READ_BLOCK))
            .unwrap_or(READ_BLOCK);

        loop {
            // Match std's small EOF probe on the initial allocation. For an
            // unchanged regular file, reading the last byte needs no growth.
            if result.len() == initial_capacity && result.capacity() == initial_capacity {
                let mut probe = [0; PROBE_SIZE];
                let read = read_retry(file, &mut probe)?;
                if read == 0 {
                    return Ok(result);
                }
                result.extend_from_slice(&probe[..read]);
            }
            if result.len() == result.capacity() {
                result.mutate(PROBE_SIZE, false, |bytes| bytes.try_reserve(PROBE_SIZE))?;
            }

            let start = result.len();
            let available = (result.capacity() - start).min(read_size);
            result.resize(start + available, 0);
            let read = read_retry(file, &mut result[start..])?;
            result.truncate(start + read);
            if read == 0 {
                return Ok(result);
            }
        }
    }

    pub fn capacity(&self) -> usize {
        self.bytes.capacity()
    }

    #[inline]
    fn mutate<R>(
        &mut self,
        additional: usize,
        raw: bool,
        operation: impl FnOnce(&mut Vec<u8>) -> R,
    ) -> R {
        if additional <= self.bytes.capacity() - self.bytes.len() {
            return operation(&mut self.bytes);
        }
        self.grow(additional, raw, operation)
    }

    #[cold]
    #[inline(never)]
    fn grow<R>(
        &mut self,
        additional: usize,
        raw: bool,
        operation: impl FnOnce(&mut Vec<u8>) -> R,
    ) -> R {
        // An impossible request must reach Vec's own panic before arming the
        // next-allocation marker, so panic machinery cannot consume it.
        if self
            .bytes
            .len()
            .checked_add(additional)
            .is_none_or(|required| required > isize::MAX as usize)
        {
            return operation(&mut self.bytes);
        }
        struct Update<'a> {
            buffer: &'a mut ByteBuffer,
            pointer: usize,
            capacity: usize,
        }
        impl Drop for Update<'_> {
            fn drop(&mut self) {
                self.buffer.allocation.changed(
                    self.pointer,
                    self.capacity,
                    self.buffer.bytes.as_ptr() as usize,
                    self.buffer.bytes.capacity(),
                );
            }
        }
        let capacity = self.bytes.capacity();
        // An empty Vec has no allocation provenance until its first growth.
        if capacity == 0 {
            self.allocation = if raw {
                BufferAllocation::new_raw()
            } else {
                BufferAllocation::new()
            };
        }
        let _physical = if capacity == 0 {
            self.allocation.physical_scope()
        } else {
            // Reallocation carries its existing tag; no new-allocation marker
            // is needed, even if the operation unwinds.
            crate::mem::owned_allocation_scope(false)
        };
        let update = Update {
            pointer: self.bytes.as_ptr() as usize,
            capacity,
            buffer: self,
        };
        operation(&mut update.buffer.bytes)
    }

    pub fn reserve_exact(&mut self, additional: usize) {
        self.mutate(additional, false, |bytes| bytes.reserve_exact(additional));
    }
    pub fn reserve(&mut self, additional: usize) {
        self.mutate(additional, false, |bytes| bytes.reserve(additional));
    }
    #[inline]
    pub fn extend_from_slice(&mut self, suffix: &[u8]) {
        self.mutate(suffix.len(), false, |bytes| bytes.extend_from_slice(suffix));
    }
    pub fn resize(&mut self, len: usize, value: u8) {
        self.mutate(len.saturating_sub(self.len()), false, |bytes| {
            bytes.resize(len, value)
        });
    }
    pub(crate) fn shrink_to_fit(&mut self) {
        let pointer = self.bytes.as_ptr() as usize;
        let capacity = self.bytes.capacity();
        self.bytes.shrink_to_fit();
        self.allocation.changed(
            pointer,
            capacity,
            self.bytes.as_ptr() as usize,
            self.bytes.capacity(),
        );
    }

    pub fn clear(&mut self) {
        self.bytes.clear();
    }
    pub fn truncate(&mut self, len: usize) {
        self.bytes.truncate(len);
    }
    /// Duplicate the current bytes with std's overlap-safe bulk operation.
    pub fn append_self(&mut self) {
        let len = self.len();
        self.mutate(len, false, |bytes| bytes.extend_from_within(..len));
    }
    #[inline]
    pub fn push(&mut self, value: u8) {
        self.mutate(1, false, |bytes| bytes.push(value));
    }
}

/// Shared encoder operations for an owned PHP buffer and raw Rust Vec APIs.
pub(crate) trait ByteOutput: Deref<Target = [u8]> {
    fn push(&mut self, byte: u8);
    fn extend_from_slice(&mut self, bytes: &[u8]);
    fn reserve(&mut self, additional: usize);
    fn truncate(&mut self, len: usize);
}

impl ByteOutput for Vec<u8> {
    fn push(&mut self, byte: u8) {
        Vec::push(self, byte);
    }
    fn extend_from_slice(&mut self, bytes: &[u8]) {
        Vec::extend_from_slice(self, bytes);
    }
    fn reserve(&mut self, additional: usize) {
        Vec::reserve(self, additional);
    }
    fn truncate(&mut self, len: usize) {
        Vec::truncate(self, len);
    }
}

impl ByteOutput for ByteBuffer {
    fn push(&mut self, byte: u8) {
        ByteBuffer::push(self, byte);
    }
    fn extend_from_slice(&mut self, bytes: &[u8]) {
        ByteBuffer::extend_from_slice(self, bytes);
    }
    fn reserve(&mut self, additional: usize) {
        ByteBuffer::reserve(self, additional);
    }
    fn truncate(&mut self, len: usize) {
        ByteBuffer::truncate(self, len);
    }
}

impl Drop for ByteBuffer {
    fn drop(&mut self) {
        let bytes = std::mem::take(&mut self.bytes);
        let pointer = bytes.as_ptr() as usize;
        let capacity = bytes.capacity();
        drop(bytes);
        self.allocation.changed(pointer, capacity, 0, 0);
    }
}

impl Clone for ByteBuffer {
    fn clone(&self) -> Self {
        Self::from_slice(self)
    }
}
impl Default for ByteBuffer {
    fn default() -> Self {
        Self::new()
    }
}
impl From<Vec<u8>> for ByteBuffer {
    fn from(bytes: Vec<u8>) -> Self {
        // Counting owns an existing Vec for its entire lifetime in unit
        // tests. Without it, adopt the payload on transfer to the engine.
        let allocation = if cfg!(test) || bytes.capacity() == 0 {
            BufferAllocation::legacy()
        } else {
            let allocation = BufferAllocation::new_reused();
            allocation.changed(0, 0, bytes.as_ptr() as usize, bytes.capacity());
            allocation
        };
        Self { bytes, allocation }
    }
}
impl Deref for ByteBuffer {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        &self.bytes
    }
}
impl DerefMut for ByteBuffer {
    fn deref_mut(&mut self) -> &mut [u8] {
        &mut self.bytes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_reads_keep_exact_capacity_and_grow_for_stale_size_hints() {
        for len in [0, 1, 31, 32, 33, 8192, 16_385] {
            let source = (0..len).map(|n| n as u8).collect::<Vec<_>>();
            let bytes = ByteBuffer::read_source(&mut io::Cursor::new(&source), Some(len)).unwrap();
            assert_eq!(&*bytes, &source);
            assert_eq!(bytes.capacity(), len);
        }
        for (hint, source, capacity) in [
            (Some(32), &[b'x'; 64][..], 128),
            (Some(64), &[b'y'; 32][..], 64),
            (None, &[b'z'; 32][..], 64),
        ] {
            let bytes = ByteBuffer::read_source(&mut io::Cursor::new(source), hint).unwrap();
            assert_eq!(&*bytes, source);
            assert_eq!(bytes.capacity(), capacity);
        }
        #[cfg(feature = "heap-accounting-shadow")]
        {
            let (owned, observed) = crate::mem::accounting_comparison();
            assert_eq!(owned, observed);
        }
    }

    #[test]
    fn exact_capacity_and_bulk_repetition_keep_binary_patterns_and_ownership() {
        let mut reserved = ByteBuffer::with_capacity(17);
        assert_eq!(reserved.capacity(), 17);
        reserved.extend_from_slice(b"left\0");
        reserved.extend_from_slice(b"\xffright");
        assert_eq!(&*reserved, b"left\0\xffright");
        assert_eq!(reserved.capacity(), 17);
        reserved.reserve(1);
        assert_eq!(reserved.capacity(), 17);
        reserved.reserve(8192);
        assert!(reserved.capacity() >= reserved.len() + 8192);
        assert_eq!(&*reserved, b"left\0\xffright");
        for count in [0, 1, 2, 3, 7, 16, 8193] {
            let repeated = ByteBuffer::repeat(b"a\0\xff", count);
            assert_eq!(repeated.len(), count * 3);
            assert_eq!(repeated.capacity(), count * 3);
            assert!(
                repeated
                    .as_chunks::<3>()
                    .0
                    .iter()
                    .all(|chunk| chunk == b"a\0\xff")
            );
        }
        assert_eq!(ByteBuffer::repeat(b"", usize::MAX).capacity(), 0);
        let old = ByteBuffer::repeat(b"ab", 4096);
        crate::mem::reset_request();
        crate::mem::calibrate();
        let current = ByteBuffer::repeat(b"cd", 4096);
        let live = crate::mem::usage_now();
        drop(old);
        assert_eq!(crate::mem::usage_now(), live);
        drop(current);
    }

    #[test]
    fn copies_drop_spare_capacity_while_moves_preserve_it() {
        let mut original = ByteBuffer::new();
        original.reserve_exact(64);
        original.extend_from_slice(b"abc");
        let pointer = original.as_ptr();
        let copied = original.clone();
        assert_eq!(copied.capacity(), 3);
        assert_ne!(copied.as_ptr(), pointer);
        let moved = crate::zval::ZStr::from_buffer(original).into_buffer();
        assert_eq!(moved.capacity(), 64);
        assert_eq!(moved.as_ptr(), pointer);
        assert_eq!(&*copied, b"abc");
    }

    #[test]
    fn retired_buffer_survives_transfer_growth_and_drop_without_debiting_new_heap() {
        crate::mem::reset_request();
        let old = ByteBuffer::from_slice(&[b'x'; 8192]);
        crate::mem::reset_request();
        crate::mem::calibrate();
        let current = ByteBuffer::from_slice(b"current");
        let live = crate::mem::usage_now();
        let mut old = crate::zval::ZStr::from_buffer(old).into_buffer();
        assert_eq!(crate::mem::usage_now(), live);
        old.reserve(65536);
        assert_eq!(crate::mem::usage_now(), live);
        old.resize(32768, b'y');
        assert_eq!(&old[..8192], &[b'x'; 8192]);
        assert_eq!(crate::mem::usage_now(), live);
        drop(old);
        assert_eq!(crate::mem::usage_now(), live);
        drop(current);
    }

    #[test]
    fn failed_capacity_request_preserves_the_owner_and_all_bytes() {
        let mut bytes = ByteBuffer::from_slice(b"kept");
        let capacity = bytes.capacity();
        let live = crate::mem::usage_now();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            bytes.reserve_exact(usize::MAX);
        }));
        assert!(result.is_err());
        assert_eq!(&*bytes, b"kept");
        assert_eq!(bytes.capacity(), capacity);
        // Panic formatting may allocate; calibrate only after it has unwound.
        drop(result);
        assert_eq!(crate::mem::usage_now(), live);
    }

    #[cfg(feature = "heap-accounting-shadow")]
    #[test]
    fn explicit_raw_intent_does_not_escape_empty_paused_or_failed_construction() {
        use crate::mem;
        fn check() {
            let (owned, observed) = mem::accounting_comparison();
            assert_eq!(owned, observed);
            assert!(!mem::next_is_raw());
        }
        mem::reset_request();
        mem::calibrate();
        let empty = ByteBuffer::with_raw_capacity(0);
        check();
        let mut excluded = {
            let _pause = mem::pause();
            ByteBuffer::with_raw_capacity(25)
        };
        check();
        excluded.resize(8192, b'x');
        check();
        let failure = std::panic::catch_unwind(|| ByteBuffer::with_raw_capacity(usize::MAX));
        assert!(failure.is_err());
        drop(failure);
        check();
        // Neither excluded/empty storage nor overflow may mark a subsequent
        // unrelated allocation raw; its physical tag must match its owner.
        let ordinary = ByteBuffer::with_capacity(25);
        check();
        drop((empty, excluded, ordinary));
        check();

        let mut retired = ByteBuffer::with_raw_capacity(25);
        mem::reset_request();
        mem::calibrate();
        let live = mem::usage_now();
        retired.resize(8192, b'x');
        // The legacy physical observer has no request epoch. Its old tags
        // deliberately cannot serve as an oracle across reset_request().
        assert_eq!(mem::usage_now(), live);
        assert!(!mem::next_is_raw());
        drop(retired);
        assert_eq!(mem::usage_now(), live);
        assert!(!mem::next_is_raw());
    }

    #[cfg(feature = "heap-accounting-shadow")]
    #[test]
    fn stream_style_raw_growth_and_string_transfers_match_independent_std_vec() {
        use crate::mem;
        use crate::zval::ZStr;

        trait Buffer: Deref<Target = [u8]> {
            fn new(capacity: usize, raw: bool, explicit: bool) -> Self;
            fn capacity(&self) -> usize;
            fn extend(&mut self, bytes: &[u8]);
            fn reserve(&mut self, additional: usize);
            fn finish(self) -> ZStr;
        }
        impl Buffer for Vec<u8> {
            fn new(capacity: usize, raw: bool, explicit: bool) -> Self {
                if explicit && raw {
                    mem::raw_next();
                }
                Self::with_capacity(capacity)
            }
            fn capacity(&self) -> usize {
                self.capacity()
            }
            fn extend(&mut self, bytes: &[u8]) {
                self.extend_from_slice(bytes);
            }
            fn reserve(&mut self, additional: usize) {
                self.reserve(additional);
            }
            fn finish(self) -> ZStr {
                ZStr::new(self)
            }
        }
        impl Buffer for ByteBuffer {
            fn new(capacity: usize, raw: bool, explicit: bool) -> Self {
                if explicit && raw {
                    Self::with_raw_capacity(capacity)
                } else {
                    Self::with_capacity(capacity)
                }
            }
            fn capacity(&self) -> usize {
                self.capacity()
            }
            fn extend(&mut self, bytes: &[u8]) {
                self.extend_from_slice(bytes);
            }
            fn reserve(&mut self, additional: usize) {
                self.reserve(additional);
            }
            fn finish(self) -> ZStr {
                ZStr::from_buffer(self)
            }
        }
        fn snap(out: &mut Vec<(mem::AccountingState, usize, bool)>, capacity: usize) {
            let (owned, observed) = mem::accounting_comparison();
            assert_eq!(owned, observed);
            let item = (owned, capacity, mem::next_is_raw());
            let _metadata = mem::pause();
            out.push(item);
        }
        fn trace<B: Buffer>(
            capacity: usize,
            raw: bool,
            empty: bool,
            excluded: bool,
            explicit: bool,
        ) -> Vec<(mem::AccountingState, usize, bool)> {
            mem::reset_request();
            mem::calibrate();
            let mut out = Vec::new();
            if raw && !explicit {
                mem::raw_next();
            }
            let mut bytes = {
                let _metadata = excluded.then(mem::pause);
                B::new(capacity, raw, explicit)
            };
            snap(&mut out, bytes.capacity());
            bytes.reserve(0);
            snap(&mut out, bytes.capacity());
            if !empty {
                for count in [1, 17, 8191, 8192, 8193, 0] {
                    // Like a real read callback, the input allocates while the
                    // original output capacity is still charged.
                    snap(&mut out, bytes.capacity());
                    let chunk = vec![b'x'; count];
                    snap(&mut out, bytes.capacity());
                    if chunk.is_empty() {
                        drop(chunk);
                        snap(&mut out, bytes.capacity());
                        break;
                    }
                    bytes.extend(&chunk);
                    snap(&mut out, bytes.capacity());
                    drop(chunk);
                    snap(&mut out, bytes.capacity());
                    bytes.reserve(8192);
                    snap(&mut out, bytes.capacity());
                }
            }
            let capacity = bytes.capacity();
            let pointer = bytes.as_ptr();
            let value = bytes.finish();
            snap(&mut out, capacity);
            let bytes = value.into_buffer();
            assert_eq!(bytes.capacity(), capacity);
            assert_eq!(bytes.as_ptr(), pointer);
            snap(&mut out, bytes.capacity());
            let value = ZStr::from_buffer(bytes);
            let shared = value.clone();
            snap(&mut out, capacity);
            let mut copy = value.into_buffer();
            assert_eq!(copy.capacity(), copy.len());
            snap(&mut out, copy.capacity());
            copy.reserve(8192);
            snap(&mut out, copy.capacity());
            drop(copy);
            snap(&mut out, capacity);
            drop(shared);
            snap(&mut out, 0);
            out
        }
        // Production raw intent is explicit. The oracle still arms the legacy
        // allocator immediately before an ordinary Vec allocation, independently
        // of BufferAllocation's events and physical scope.
        for capacity in [1, 25, 8192, 16385, 32768] {
            for empty in [false, true] {
                assert_eq!(
                    trace::<ByteBuffer>(capacity, true, empty, false, true),
                    trace::<Vec<u8>>(capacity, true, empty, false, true)
                );
            }
        }
        for capacity in [0, 25, 8192, 16385, 32768] {
            for raw in [false, true] {
                for empty in [false, true] {
                    for excluded in [false, true] {
                        assert_eq!(
                            trace::<ByteBuffer>(capacity, raw, empty, excluded, false),
                            trace::<Vec<u8>>(capacity, raw, empty, excluded, false)
                        );
                    }
                }
            }
        }
    }
}
