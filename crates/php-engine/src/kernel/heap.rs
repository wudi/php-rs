//! Single-threaded request-scoped slab/arena allocator modelled on ZendMM.
//!
//! Small allocations (`<= 3072` bytes) are served from 29 size-classed
//! intrusive free lists carved out of 2 MiB chunks in O(1) time (~1.5 ns,
//! zero locks, zero atomics). Larger allocations fall back to the global
//! allocator and notify the request heap model directly.

use std::alloc::{Layout, alloc, dealloc, handle_alloc_error};
use std::cell::UnsafeCell;
use std::ptr::{self, NonNull};

pub(crate) const NUM_BINS: usize = 29;
pub(crate) const MAX_SMALL_SIZE: usize = 3072;
pub(crate) const LARGE_BIN: u8 = 0xFF;

const CHUNK_SIZE: usize = 2 * 1024 * 1024;
const CHUNK_ALIGN: usize = 4096;
const SLAB_REFILL_BYTES: usize = 16 * 1024;

/// Small bin sizes (all multiples of 8, minimum 16 bytes for 8-byte alignment
/// and intrusive free-list pointer storage).
pub(crate) const BIN_SIZES: [usize; NUM_BINS] = [
    16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 384, 448, 512, 640, 768,
    896, 1024, 1280, 1536, 1792, 2048, 2560, 3072,
];

/// Compile-time lookup table mapping `size.div_ceil(8)` -> bin index (`0..NUM_BINS`).
const SIZE_TO_BIN: [u8; (MAX_SMALL_SIZE / 8) + 1] = {
    let mut table = [0u8; (MAX_SMALL_SIZE / 8) + 1];
    let mut q = 0usize;
    while q <= MAX_SMALL_SIZE / 8 {
        let bytes = q * 8;
        let mut b = 0usize;
        while b < NUM_BINS {
            if BIN_SIZES[b] >= bytes {
                table[q] = b as u8;
                break;
            }
            b += 1;
        }
        q += 1;
    }
    table
};

#[inline(always)]
pub(crate) fn size_to_bin(size: usize) -> Option<u8> {
    if size <= MAX_SMALL_SIZE {
        let q = size.div_ceil(8);
        Some(SIZE_TO_BIN[q])
    } else {
        None
    }
}

#[repr(C)]
struct FreeSlot {
    next: *mut FreeSlot,
}

struct Chunk {
    ptr: NonNull<u8>,
    cursor: usize,
}

struct RequestHeap {
    free_slots: [*mut FreeSlot; NUM_BINS],
    chunks: Vec<Chunk>,
    /// Live bytes currently checked out of small bins (for diagnostics/tests).
    small_live_bytes: usize,
}

impl RequestHeap {
    const fn new() -> Self {
        Self {
            free_slots: [ptr::null_mut(); NUM_BINS],
            chunks: Vec::new(),
            small_live_bytes: 0,
        }
    }

    #[inline(always)]
    unsafe fn alloc_bin(&mut self, bin: usize) -> (*mut u8, usize) {
        let slot = self.free_slots[bin];
        if !slot.is_null() {
            unsafe {
                self.free_slots[bin] = (*slot).next;
            }
            self.small_live_bytes += BIN_SIZES[bin];
            return (slot as *mut u8, 0);
        }
        unsafe { self.refill_bin(bin) }
    }

    #[cold]
    #[inline(never)]
    unsafe fn refill_bin(&mut self, bin: usize) -> (*mut u8, usize) {
        let slot_size = BIN_SIZES[bin];
        let slab_bytes = SLAB_REFILL_BYTES.max(slot_size * 4);
        let count = slab_bytes / slot_size;
        let need = count * slot_size;

        let (base, new_chunk_bytes) = unsafe { self.carve_chunk_bytes(need) };

        // Link slots `1..count` onto the free list; return slot 0 directly.
        let mut head = self.free_slots[bin];
        for i in (1..count).rev() {
            let slot = unsafe { base.add(i * slot_size) as *mut FreeSlot };
            unsafe {
                (*slot).next = head;
            }
            head = slot;
        }
        self.free_slots[bin] = head;
        self.small_live_bytes += slot_size;
        (base, new_chunk_bytes)
    }

    unsafe fn carve_chunk_bytes(&mut self, need: usize) -> (*mut u8, usize) {
        debug_assert!(need <= CHUNK_SIZE);
        if let Some(chunk) = self.chunks.last_mut()
            && chunk.cursor + need <= CHUNK_SIZE
        {
            let ptr = unsafe { chunk.ptr.as_ptr().add(chunk.cursor) };
            chunk.cursor += need;
            return (ptr, 0);
        }
        let layout = Layout::from_size_align(CHUNK_SIZE, CHUNK_ALIGN).expect("valid chunk layout");
        let raw = unsafe { alloc(layout) };
        let Some(ptr) = NonNull::new(raw) else {
            handle_alloc_error(layout);
        };
        let _pause = crate::mem::pause();
        // The first 2 MiB chunk corresponds to ZendMM's baseline 2 MiB chunk;
        // subsequent chunks charge the request heap model.
        let charge = if self.chunks.is_empty() {
            0
        } else {
            CHUNK_SIZE
        };
        self.chunks.push(Chunk { ptr, cursor: need });
        (ptr.as_ptr(), charge)
    }

    #[inline(always)]
    unsafe fn free_bin(&mut self, ptr: *mut u8, bin: usize) {
        let slot = ptr as *mut FreeSlot;
        unsafe {
            (*slot).next = self.free_slots[bin];
        }
        self.free_slots[bin] = slot;
        self.small_live_bytes = self.small_live_bytes.saturating_sub(BIN_SIZES[bin]);
    }
}

impl Drop for RequestHeap {
    fn drop(&mut self) {
        let layout = Layout::from_size_align(CHUNK_SIZE, CHUNK_ALIGN).expect("valid chunk layout");
        for chunk in self.chunks.drain(..) {
            unsafe {
                dealloc(chunk.ptr.as_ptr(), layout);
            }
        }
    }
}

thread_local! {
    static HEAP: UnsafeCell<RequestHeap> = const { UnsafeCell::new(RequestHeap::new()) };
}

/// Allocate `size` bytes (8-byte aligned). Returns `(ptr, bin, actual_cap, charge)`
/// where `charge` is non-zero only when a new chunk or large allocation should
/// be reported to `crate::mem::note_alloc` (allowing callers to drop a source
/// buffer before charging so peak usage is never double-counted).
#[inline(always)]
pub(crate) unsafe fn alloc_bytes_deferred(size: usize) -> (NonNull<u8>, u8, usize, usize) {
    if let Some(bin) = size_to_bin(size) {
        let b = bin as usize;
        let (raw, new_chunk) = HEAP.with(|cell| unsafe { (&mut *cell.get()).alloc_bin(b) });
        // SAFETY: `alloc_bin` always returns a non-null pointer from a live chunk.
        let ptr = unsafe { NonNull::new_unchecked(raw) };
        return (ptr, bin, BIN_SIZES[b], new_chunk);
    }
    unsafe { alloc_large_deferred(size) }
}

/// Allocate `size` bytes and charge immediately.
#[cfg(test)]
#[inline(always)]
pub(crate) unsafe fn alloc_bytes(size: usize) -> (NonNull<u8>, u8, usize) {
    let (ptr, bin, cap, charge) = unsafe { alloc_bytes_deferred(size) };
    if charge != 0 && !crate::mem::accounting_paused() {
        crate::mem::note_alloc(charge);
    }
    (ptr, bin, cap)
}

#[cold]
#[inline(never)]
unsafe fn alloc_large_deferred(size: usize) -> (NonNull<u8>, u8, usize, usize) {
    let aligned_size = size.next_multiple_of(8);
    let layout = Layout::from_size_align(aligned_size, 8).expect("valid large layout");
    let raw = unsafe { alloc(layout) };
    let Some(ptr) = NonNull::new(raw) else {
        handle_alloc_error(layout);
    };
    (ptr, LARGE_BIN, aligned_size, aligned_size)
}

/// Free a block previously returned by `alloc_bytes`.
#[inline(always)]
pub(crate) unsafe fn free_bytes(ptr: NonNull<u8>, bin: u8, cap: usize) {
    if bin != LARGE_BIN {
        let b = bin as usize;
        // `try_with` handles thread-local strings dropped after `HEAP` during
        // thread teardown (their chunks have already been released by `Drop`).
        let _ = HEAP.try_with(|cell| unsafe {
            (&mut *cell.get()).free_bin(ptr.as_ptr(), b);
        });
        return;
    }
    unsafe { free_large(ptr, cap) }
}

#[cold]
#[inline(never)]
unsafe fn free_large(ptr: NonNull<u8>, cap: usize) {
    let layout = Layout::from_size_align(cap, 8).expect("valid large layout");
    unsafe {
        dealloc(ptr.as_ptr(), layout);
    }
    if !crate::mem::accounting_paused() {
        crate::mem::note_free(cap);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn size_to_bin_covers_all_small_sizes() {
        assert_eq!(size_to_bin(0), Some(0));
        assert_eq!(size_to_bin(1), Some(0));
        assert_eq!(size_to_bin(16), Some(0));
        assert_eq!(size_to_bin(17), Some(1));
        assert_eq!(size_to_bin(24), Some(1));
        assert_eq!(size_to_bin(MAX_SMALL_SIZE), Some((NUM_BINS - 1) as u8));
        assert_eq!(size_to_bin(MAX_SMALL_SIZE + 1), None);
        for s in 1..=MAX_SMALL_SIZE {
            let b = size_to_bin(s).unwrap() as usize;
            assert!(BIN_SIZES[b] >= s);
            if b > 0 {
                assert!(BIN_SIZES[b - 1] < s);
            }
        }
    }

    #[test]
    fn small_alloc_and_reuse_lifo() {
        unsafe {
            let (p1, b1, c1) = alloc_bytes(48);
            assert_eq!(c1, 48);
            assert_ne!(b1, LARGE_BIN);
            ptr::write_bytes(p1.as_ptr(), 0xAB, 48);
            free_bytes(p1, b1, c1);

            let (p2, b2, c2) = alloc_bytes(48);
            assert_eq!(p1, p2, "LIFO slab free list should reuse the hot slot");
            assert_eq!(b1, b2);
            assert_eq!(c1, c2);
            free_bytes(p2, b2, c2);
        }
    }

    #[test]
    fn large_alloc_and_free() {
        unsafe {
            let (p, b, c) = alloc_bytes(8192);
            assert_eq!(b, LARGE_BIN);
            assert_eq!(c, 8192);
            ptr::write_bytes(p.as_ptr(), 0xCD, 8192);
            free_bytes(p, b, c);
        }
    }
}
