//! Single-threaded request-scoped slab/arena allocator modelled on the PHP heap.
//!
//! Small allocations (`<= 3072` bytes) are served from 29 size-classed
//! intrusive free lists carved out of 2 MiB chunks in O(1) time (~1.5 ns,
//! zero locks, zero atomics). Larger allocations fall back to the global
//! allocator and notify the request heap model directly.

use std::alloc::{Layout, alloc, dealloc, handle_alloc_error};
use std::cell::{Cell, UnsafeCell};
use std::mem::ManuallyDrop;
use std::ptr::{self, NonNull};

pub(crate) const NUM_BINS: usize = 34;
pub(crate) const MAX_SMALL_SIZE: usize = 16384;
pub(crate) const LARGE_BIN: u8 = 0xFF;

const CHUNK_SIZE: usize = 2 * 1024 * 1024;
/// Align every 2 MiB chunk to 2 MiB so `free_bytes` locates the owning
/// `RequestHeap` via a single bitmask (`ptr & !(CHUNK_SIZE - 1)`) with zero TLS.
const CHUNK_ALIGN: usize = CHUNK_SIZE;
const CHUNK_HEADER_BYTES: usize = 16;
const SLAB_REFILL_BYTES: usize = 16 * 1024;

#[derive(Clone, Copy)]
#[repr(C)]
struct ChunkHeader {
    heap: *mut RequestHeap,
    // This TLS key has no destructor. It remains valid for late releases
    // even after the owning heap has retired and cleared its pointer.
    accounting: *const crate::mem::HeapAccounting,
}

const _: () = {
    assert!(CHUNK_SIZE.is_power_of_two());
    assert!(size_of::<ChunkHeader>() <= CHUNK_HEADER_BYTES);
    assert!(CHUNK_HEADER_BYTES.is_multiple_of(8));
};

/// Small bin sizes (all multiples of 8, minimum 16 bytes for 8-byte alignment
/// and intrusive free-list pointer storage).
pub(crate) const BIN_SIZES: [usize; NUM_BINS] = [
    16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 384, 448, 512, 640, 768,
    896, 1024, 1280, 1536, 1792, 2048, 2560, 3072, 4096, 6144, 8192, 12288, 16384,
];

const TABLE_MAX_SIZE: usize = 3072;

/// Compile-time lookup table mapping `size.div_ceil(8)` -> bin index (`0..29`).
const SIZE_TO_BIN: [u8; (TABLE_MAX_SIZE / 8) + 1] = {
    let mut table = [0u8; (TABLE_MAX_SIZE / 8) + 1];
    let mut q = 0usize;
    while q <= TABLE_MAX_SIZE / 8 {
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
    if size <= TABLE_MAX_SIZE {
        let q = size.div_ceil(8);
        Some(SIZE_TO_BIN[q])
    } else if size <= 4096 {
        Some(29)
    } else if size <= 6144 {
        Some(30)
    } else if size <= 8192 {
        Some(31)
    } else if size <= 12288 {
        Some(32)
    } else if size <= MAX_SMALL_SIZE {
        Some(33)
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

impl Drop for Chunk {
    fn drop(&mut self) {
        let layout = Layout::from_size_align(CHUNK_SIZE, CHUNK_ALIGN).expect("valid chunk layout");
        unsafe { dealloc(self.ptr.as_ptr(), layout) };
    }
}

struct RequestHeap {
    free_slots: [*mut FreeSlot; NUM_BINS],
    bump_cur: [*mut u8; NUM_BINS],
    bump_end: [*mut u8; NUM_BINS],
    chunks: Vec<Chunk>,
    /// Bytes still checked out of small bins, including values held by TLS owners.
    small_live_bytes: usize,
}

impl RequestHeap {
    const fn new() -> Self {
        Self {
            free_slots: [ptr::null_mut(); NUM_BINS],
            bump_cur: [ptr::null_mut(); NUM_BINS],
            bump_end: [ptr::null_mut(); NUM_BINS],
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
        let cur = self.bump_cur[bin];
        if cur < self.bump_end[bin] {
            let slot_size = BIN_SIZES[bin];
            self.bump_cur[bin] = unsafe { cur.add(slot_size) };
            self.small_live_bytes += slot_size;
            return (cur, 0);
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

        // Bump-allocate slots `1..count` sequentially on demand instead of
        // eagerly touching and linking every page in the slab up front.
        self.bump_cur[bin] = unsafe { base.add(slot_size) };
        self.bump_end[bin] = unsafe { base.add(need) };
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
        // The slab is backing storage. Only its logical owners contribute
        // to the PHP model, including when the physical observer is active.
        let _pause = crate::mem::pause();
        let layout = Layout::from_size_align(CHUNK_SIZE, CHUNK_ALIGN).expect("valid chunk layout");
        let raw = unsafe { alloc(layout) };
        let Some(ptr) = NonNull::new(raw) else {
            handle_alloc_error(layout);
        };
        unsafe {
            (raw as *mut ChunkHeader).write(ChunkHeader {
                heap: self as *mut RequestHeap,
                accounting: crate::mem::with_heap(|local| local as *const _),
            });
        }
        // The first 2 MiB chunk corresponds to the initial PHP heap allocation;
        // subsequent chunks charge the request heap model.
        let charge = if self.chunks.is_empty() {
            0
        } else {
            CHUNK_SIZE
        };
        let start = CHUNK_HEADER_BYTES;
        self.chunks.push(Chunk {
            ptr,
            cursor: start + need,
        });
        (unsafe { ptr.as_ptr().add(start) }, charge)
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
        crate::mem::with_heap(|local| local.slabs.0.set(ptr::null_mut()));
        // A TLS cache can be initialized before the heap and then acquire
        // slab-backed values. Its destructor still needs their headers and
        // payloads after the heap's destructor runs.
        if self.small_live_bytes != 0 {
            for chunk in &self.chunks {
                unsafe {
                    (*(chunk.ptr.as_ptr() as *mut ChunkHeader)).heap = ptr::null_mut();
                }
            }
            RETIRED_CHUNKS.set(Some(RetiredChunks {
                chunks: ManuallyDrop::new(std::mem::take(&mut self.chunks)),
                live_bytes: self.small_live_bytes,
            }));
        }
    }
}

struct RetiredChunks {
    chunks: ManuallyDrop<Vec<Chunk>>,
    live_bytes: usize,
}

/// Keep the slab pointer beside the counters in destructor-free TLS. The
/// owning heap remains a separate key so its destructor can retire chunks.
pub(crate) struct SlabCache(Cell<*mut RequestHeap>);

impl SlabCache {
    pub(crate) const fn new() -> Self {
        Self(Cell::new(ptr::null_mut()))
    }

    #[inline(always)]
    fn get(&self) -> *mut RequestHeap {
        let heap = self.0.get();
        if heap.is_null() {
            self.init_heap_ptr()
        } else {
            heap
        }
    }

    #[cold]
    #[inline(never)]
    fn init_heap_ptr(&self) -> *mut RequestHeap {
        HEAP.with(|cell| {
            let ptr = cell.get();
            self.0.set(ptr);
            ptr
        })
    }
}

thread_local! {
    static HEAP: UnsafeCell<RequestHeap> = const { UnsafeCell::new(RequestHeap::new()) };
    // This key has no TLS destructor. The last late free releases the chunks.
    static RETIRED_CHUNKS: Cell<Option<RetiredChunks>> = const { Cell::new(None) };
}

/// Allocate and charge a slab in one TLS lookup.
/// Returns `(ptr, bin, actual_cap, epoch)`.
#[inline(always)]
pub(crate) unsafe fn alloc_bytes_and_charge_slab(
    size: usize,
    packed: bool,
    raw: bool,
) -> (NonNull<u8>, u8, usize, u64) {
    let charged_size = if packed && size != 0 { size + 8 } else { size };
    let is_raw = packed || raw;
    if let Some(bin) = size_to_bin(size) {
        let b = bin as usize;
        return crate::mem::with_heap(|local| {
            let heap = local.slabs.get();
            // SAFETY: the heap is local to this thread. End the mutable
            // borrow before accounting can update a safepoint.
            let (raw_ptr, _) = unsafe { (*heap).alloc_bin(b) };
            let ptr = unsafe { NonNull::new_unchecked(raw_ptr) };
            let ep = local.epoch_and_note_buffer_alloc_on(raw_ptr as usize, charged_size, is_raw);
            (ptr, bin, BIN_SIZES[b], ep)
        });
    }
    let (ptr, bin, cap, _charge) = unsafe { alloc_large_deferred(size) };
    let ep = crate::mem::epoch_and_note_buffer_alloc(ptr.as_ptr() as usize, charged_size, is_raw);
    (ptr, bin, cap, ep)
}

/// A slab's chunk header locates the free list and accounting independently.
#[inline(always)]
pub(crate) unsafe fn free_storage_and_unaccount_slab(
    ptr: NonNull<u8>,
    bin: u8,
    cap: usize,
    free_info: Option<(u64, usize, bool)>,
) {
    if bin != LARGE_BIN {
        let b = bin as usize;
        let chunk_base = ptr.as_ptr().map_addr(|a| a & !(CHUNK_SIZE - 1));
        // SAFETY: copy both pointers while the slab is live. The final
        // retired free may deallocate the chunk containing the header.
        let header = unsafe { *chunk_base.cast::<ChunkHeader>() };
        if header.heap.is_null() {
            free_retired_bin(b);
        } else {
            unsafe { (*header.heap).free_bin(ptr.as_ptr(), b) };
        }
        if let Some((state_epoch, old_size, raw)) = free_info {
            // SAFETY: slab owners are thread-local. The accounting key
            // outlives the chunks and checks the ticket's request epoch.
            unsafe {
                (*header.accounting).note_buffer_free_on(
                    state_epoch,
                    ptr.as_ptr() as usize,
                    old_size,
                    raw,
                );
            }
        }
        return;
    }
    unsafe { free_large(ptr, cap) };
    if let Some((state_epoch, old_size, raw)) = free_info {
        crate::mem::note_buffer_change(state_epoch, ptr.as_ptr() as usize, old_size, 0, 0, raw);
    }
}

/// Allocate `size` bytes (8-byte aligned). Returns `(ptr, bin, actual_cap, charge)`
/// where `charge` is non-zero only when a new chunk or large allocation should
/// be reported to `crate::mem::note_alloc` (allowing callers to drop a source
/// buffer before charging so peak usage is never double-counted).
#[inline(always)]
pub(crate) unsafe fn alloc_bytes_deferred(size: usize) -> (NonNull<u8>, u8, usize, usize) {
    if let Some(bin) = size_to_bin(size) {
        let b = bin as usize;
        let heap = crate::mem::with_heap(|local| local.slabs.get());
        let (raw, new_chunk) = unsafe { (*heap).alloc_bin(b) };
        // SAFETY: `alloc_bin` always returns a non-null pointer from a live chunk.
        let ptr = unsafe { NonNull::new_unchecked(raw) };
        return (ptr, bin, BIN_SIZES[b], new_chunk);
    }
    unsafe { alloc_large_deferred(size) }
}

/// Allocate `size` bytes and charge immediately.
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
    let _physical = crate::mem::pause();
    let raw = unsafe { alloc(layout) };
    let Some(ptr) = NonNull::new(raw) else {
        handle_alloc_error(layout);
    };
    (ptr, LARGE_BIN, aligned_size, aligned_size)
}

/// Free a block previously returned by `alloc_bytes`.
#[inline(always)]
pub(crate) unsafe fn free_bytes(ptr: NonNull<u8>, bin: u8, cap: usize) {
    unsafe { free_storage(ptr, bin, cap) };
    if bin == LARGE_BIN && !crate::mem::accounting_paused() {
        crate::mem::note_free(cap);
    }
}

/// Release the backing storage when a separate owner accounts for the bytes.
#[inline(always)]
pub(crate) unsafe fn free_storage(ptr: NonNull<u8>, bin: u8, cap: usize) {
    if bin != LARGE_BIN {
        let b = bin as usize;
        let chunk_base = ptr.as_ptr().map_addr(|a| a & !(CHUNK_SIZE - 1));
        let heap = unsafe { (*(chunk_base as *const ChunkHeader)).heap };
        if !heap.is_null() {
            unsafe { (*heap).free_bin(ptr.as_ptr(), b) };
        } else {
            free_retired_bin(b);
        }
        return;
    }
    unsafe { free_large(ptr, cap) }
}

#[cold]
#[inline(never)]
fn free_retired_bin(bin: usize) {
    let mut retired = RETIRED_CHUNKS.take().expect("live slab allocation");
    retired.live_bytes -= BIN_SIZES[bin];
    if retired.live_bytes == 0 {
        drop(ManuallyDrop::into_inner(retired.chunks));
    } else {
        RETIRED_CHUNKS.set(Some(retired));
    }
}

#[cold]
#[inline(never)]
unsafe fn free_large(ptr: NonNull<u8>, cap: usize) {
    let layout = Layout::from_size_align(cap, 8).expect("valid large layout");
    unsafe {
        dealloc(ptr.as_ptr(), layout);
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
        let size = MAX_SMALL_SIZE + 4096;
        unsafe {
            let (p, b, c) = alloc_bytes(size);
            assert_eq!(b, LARGE_BIN);
            assert_eq!(c, size);
            ptr::write_bytes(p.as_ptr(), 0xCD, size);
            free_bytes(p, b, c);
        }
    }

    #[test]
    fn tls_values_can_outlive_the_heap_destructor() {
        use crate::array::ZArray;
        use crate::zval::{ZStr, Zval};
        use std::cell::RefCell;

        struct Cache(Vec<ZStr>, Option<Zval>);

        impl Drop for Cache {
            fn drop(&mut self) {
                assert_eq!(self.0[0].as_bytes(), b"first");
                assert_eq!(self.0[1].as_bytes(), b"second");
                self.0.clear();
                self.1 = None;
                assert!(RETIRED_CHUNKS.take().is_none());
            }
        }

        thread_local! {
            static CACHE: RefCell<Cache> = const { RefCell::new(Cache(Vec::new(), None)) };
        }

        std::thread::spawn(|| {
            CACHE.with(|cache| {
                let mut cache = cache.borrow_mut();
                cache
                    .0
                    .extend([ZStr::from_slice(b"first"), ZStr::from_slice(b"second")]);
                let child = Zval::arr(ZArray::from_list(vec![Zval::Long(1)]));
                cache.1 = Some(Zval::arr(ZArray::from_list(vec![child])));
            });
        })
        .join()
        .unwrap();
    }
}
