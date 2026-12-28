//! Single-threaded request-scoped slab/arena allocator modelled on the PHP heap.
//!
//! Small allocations (`<= 16384` bytes) are served from 34 size-classed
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

/// All slab requests use one lookup, including the larger, sparse bins.
/// Walk both sorted ranges once when generating the table.
const SIZE_TO_BIN: [u8; MAX_SMALL_SIZE / 8 + 1] = {
    let mut table = [0; MAX_SMALL_SIZE / 8 + 1];
    let mut bin = 0;
    let mut q = 0;
    while q < table.len() {
        if q * 8 > BIN_SIZES[bin] {
            bin += 1;
        }
        table[q] = bin as u8;
        q += 1;
    }
    table
};

#[inline(always)]
pub(crate) fn size_to_bin(size: usize) -> Option<u8> {
    if size <= MAX_SMALL_SIZE {
        Some(SIZE_TO_BIN[size.div_ceil(8)])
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

// Keep each bin within 16 words. Short bursts reuse pointers without
// writing links into the returned payloads or updating the issued count.
const INLINE_SLOTS: usize = 13;

/// The most recent free is in RequestHeap::cached. Below it, pop linked
/// overflow first, then the inline stack. Only a full stack can overflow.
#[derive(Clone, Copy)]
struct Bin {
    free: *mut FreeSlot,
    // Includes all live owners and the unlinked cached and inline slots.
    issued: usize,
    len: usize,
    slots: [*mut u8; INLINE_SLOTS],
}

struct RequestHeap {
    // Keep the top pointers together. An immediate free/allocate pair
    // only touches one pointer, even when the bin has overflowed.
    cached: [*mut u8; NUM_BINS],
    bins: [Bin; NUM_BINS],
    bump_cur: [*mut u8; NUM_BINS],
    bump_end: [*mut u8; NUM_BINS],
    chunks: Vec<Chunk>,
}

impl RequestHeap {
    const fn new() -> Self {
        Self {
            cached: [ptr::null_mut(); NUM_BINS],
            bins: [Bin {
                free: ptr::null_mut(),
                issued: 0,
                len: 0,
                slots: [ptr::null_mut(); INLINE_SLOTS],
            }; NUM_BINS],
            bump_cur: [ptr::null_mut(); NUM_BINS],
            bump_end: [ptr::null_mut(); NUM_BINS],
            chunks: Vec::new(),
        }
    }

    #[inline(always)]
    unsafe fn try_alloc_bin(&mut self, bin: usize) -> *mut u8 {
        let cached = self.cached[bin];
        if !cached.is_null() {
            self.cached[bin] = ptr::null_mut();
            return cached;
        }
        let head = &mut self.bins[bin];
        let slot = head.free;
        if !slot.is_null() {
            unsafe {
                head.free = (*slot).next;
            }
            head.issued += 1;
            return slot.cast();
        }
        if head.len != 0 {
            head.len -= 1;
            return head.slots[head.len];
        }
        let cur = self.bump_cur[bin];
        if cur < self.bump_end[bin] {
            let slot_size = BIN_SIZES[bin];
            self.bump_cur[bin] = unsafe { cur.add(slot_size) };
            head.issued += 1;
            return cur;
        }
        ptr::null_mut()
    }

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
        self.bins[bin].issued += 1;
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
        // Packed vectors expose a slice of their slot, whose borrow does
        // not include the chunk header. Retain the allocation's provenance
        // for the independent header lookup in packed_slab_accounting.
        raw.expose_provenance();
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
        let displaced = std::mem::replace(&mut self.cached[bin], ptr);
        if displaced.is_null() {
            return;
        }
        let head = &mut self.bins[bin];
        if head.len < INLINE_SLOTS {
            head.slots[head.len] = displaced;
            head.len += 1;
            return;
        }
        let slot = displaced.cast::<FreeSlot>();
        unsafe {
            (*slot).next = head.free;
        }
        head.free = slot;
        head.issued -= 1;
    }
}

impl Drop for RequestHeap {
    fn drop(&mut self) {
        crate::mem::with_heap(|local| local.slabs.0.set(ptr::null_mut()));
        // A TLS cache can be initialized before the heap and then acquire
        // slab-backed values. Its destructor still needs their headers and
        // payloads after the heap's destructor runs.
        let live_slots = self
            .bins
            .iter()
            .zip(self.cached.iter())
            .map(|(bin, cached)| bin.issued - bin.len - usize::from(!cached.is_null()))
            .sum();
        if live_slots != 0 {
            for chunk in &self.chunks {
                unsafe {
                    (*(chunk.ptr.as_ptr() as *mut ChunkHeader)).heap = ptr::null_mut();
                }
            }
            RETIRED_CHUNKS.set(Some(RetiredChunks {
                chunks: ManuallyDrop::new(std::mem::take(&mut self.chunks)),
                live_slots,
            }));
        }
    }
}

struct RetiredChunks {
    chunks: ManuallyDrop<Vec<Chunk>>,
    live_slots: usize,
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

    /// Only a refill can acquire a new chunk. Keep its accounting off
    /// both the free-list and bump paths. Vectors account for their own
    /// logical capacity, so they never charge the underlying chunk here.
    #[inline(always)]
    fn alloc_bin<const CHARGE: bool>(&self, bin: usize) -> NonNull<u8> {
        let heap = self.get();
        // SAFETY: the cache is thread-local. Both mutable borrows end
        // before any accounting or safepoint update.
        let slot = unsafe { (*heap).try_alloc_bin(bin) };
        if let Some(ptr) = NonNull::new(slot) {
            return ptr;
        }
        self.refill(bin, CHARGE)
    }

    #[cold]
    #[inline(never)]
    fn refill(&self, bin: usize, charge: bool) -> NonNull<u8> {
        // SAFETY: the thread-local heap is live and exclusively accessed
        // for the duration of the refill.
        let (slot, bytes) = unsafe { (*self.get()).refill_bin(bin) };
        if charge && bytes != 0 && !crate::mem::accounting_paused() {
            crate::mem::note_alloc(bytes);
        }
        NonNull::new(slot).expect("slab refill returned a null slot")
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

/// Use the current accounting state even if the source was created in a
/// compiler pause or an earlier request.
#[inline(always)]
pub(super) unsafe fn alloc_charged_on(
    local: &crate::mem::HeapAccounting,
    size: usize,
    packed: bool,
    raw: bool,
) -> (NonNull<u8>, u8, usize, u64) {
    let (ptr, bin, cap) = unsafe { alloc_storage_from::<false>(size, Some(local)) };
    let charged_size = if packed && size != 0 { size + 8 } else { size };
    let ep =
        local.epoch_and_note_buffer_alloc_on(ptr.as_ptr() as usize, charged_size, packed || raw);
    (ptr, bin, cap, ep)
}

/// SAFETY: the pointer must lie within a live slab slot on this thread.
#[inline(always)]
unsafe fn chunk_header(ptr: NonNull<u8>) -> ChunkHeader {
    let base = ptr.as_ptr().map_addr(|a| a & !(CHUNK_SIZE - 1));
    // SAFETY: each aligned chunk starts with an initialized header.
    unsafe { *base.cast::<ChunkHeader>() }
}

/// SAFETY: address must belong to a live packed slab on this thread.
#[inline(always)]
pub(super) unsafe fn packed_slab_accounting(address: usize) -> NonNull<crate::mem::HeapAccounting> {
    let base = ptr::with_exposed_provenance::<ChunkHeader>(address & !(CHUNK_SIZE - 1));
    // SAFETY: carve_chunk_bytes exposed the aligned allocation and wrote
    // the worker's destructor-free accounting pointer before handing it out.
    unsafe { NonNull::new_unchecked((*base).accounting.cast_mut()) }
}

/// SAFETY: when the tag identifies a slab, the pointer must refer to
/// a live slot on this thread. Other storage has no chunk header.
#[inline(always)]
pub(super) unsafe fn slab_accounting<T>(
    ptr: &NonNull<T>,
    tag: u8,
) -> Option<&crate::mem::HeapAccounting> {
    if (tag as usize) < NUM_BINS {
        // SAFETY: the source retains the chunk. The accounting key has
        // no destructor and outlives even the retired heap's allocations.
        Some(unsafe { &*chunk_header(ptr.cast()).accounting })
    } else {
        None
    }
}

/// A slab's chunk header locates the free list and accounting independently.
#[inline(always)]
pub(crate) unsafe fn free_storage_and_unaccount_slab(
    ptr: NonNull<u8>,
    bin: u8,
    bytes: usize,
    free_info: Option<(u64, usize, bool)>,
) {
    // This test also bounds the free-list index. Large allocations and
    // retired chunks never access the active heap's bins.
    if (bin as usize) < NUM_BINS {
        let header = unsafe { chunk_header(ptr) };
        if !header.heap.is_null() {
            unsafe { (*header.heap).free_bin(ptr.as_ptr(), bin as usize) };
            if let Some((epoch, size, raw)) = free_info {
                // SAFETY: the accounting key outlives every slab on this thread.
                unsafe {
                    (*header.accounting).note_tracked_buffer_free_on(
                        epoch,
                        ptr.as_ptr() as usize,
                        size,
                        raw,
                    );
                }
            }
            return;
        }
    }
    // Pass the charge by value so an ordinary bin return need not spill a
    // ticket or preserve its fields across a call to the retired heap.
    let (epoch, size, raw) = free_info.unwrap_or_default();
    unsafe { release_unpooled_buffer(ptr, bin, bytes, epoch, size, raw) };
}

// SAFETY: ptr owns either a large allocation of the requested byte size
// or a slot in a retired chunk. The last retired free can destroy the chunk.
#[cold]
#[inline(never)]
unsafe fn release_unpooled_buffer(
    ptr: NonNull<u8>,
    bin: u8,
    bytes: usize,
    epoch: u64,
    size: usize,
    raw: bool,
) {
    let address = ptr.as_ptr() as usize;
    if bin == LARGE_BIN {
        unsafe { free_large(ptr, bytes.next_multiple_of(8)) };
    } else {
        debug_assert!((bin as usize) < NUM_BINS);
        free_retired_slot();
    }
    if epoch != 0 {
        // The destructor-free key still identifies this thread's accounting.
        crate::mem::with_heap(|heap| heap.note_buffer_free_on(epoch, address, size, raw));
    }
}

/// Allocate 8-byte aligned storage. A vector with a separate allocation
/// ticket passes false, including when moving to a larger size class.
#[inline(always)]
pub(super) unsafe fn alloc_storage<const CHARGE: bool>(size: usize) -> (NonNull<u8>, u8, usize) {
    unsafe { alloc_storage_from::<CHARGE>(size, None) }
}

/// A copy or growth can locate the current worker's slab cache through
/// its source chunk. Only the allocator is reused, never the source epoch.
#[inline(always)]
pub(super) unsafe fn alloc_storage_from<const CHARGE: bool>(
    size: usize,
    source: Option<&crate::mem::HeapAccounting>,
) -> (NonNull<u8>, u8, usize) {
    if let Some(bin) = size_to_bin(size) {
        let b = bin as usize;
        let ptr = match source {
            Some(local) => local.slabs.alloc_bin::<CHARGE>(b),
            None => crate::mem::with_heap(|local| local.slabs.alloc_bin::<CHARGE>(b)),
        };
        return (ptr, bin, BIN_SIZES[b]);
    }
    unsafe { alloc_large(size, CHARGE) }
}

#[inline(always)]
pub(crate) unsafe fn alloc_bytes(size: usize) -> (NonNull<u8>, u8, usize) {
    unsafe { alloc_storage::<true>(size) }
}

#[cold]
#[inline(never)]
unsafe fn alloc_large(size: usize, charge: bool) -> (NonNull<u8>, u8, usize) {
    let aligned_size = size.next_multiple_of(8);
    let layout = Layout::from_size_align(aligned_size, 8).expect("valid large layout");
    let ptr = {
        let _physical = crate::mem::pause();
        let raw = unsafe { alloc(layout) };
        let Some(ptr) = NonNull::new(raw) else {
            handle_alloc_error(layout);
        };
        ptr
    };
    if charge && !crate::mem::accounting_paused() {
        crate::mem::note_alloc(aligned_size);
    }
    (ptr, LARGE_BIN, aligned_size)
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
        unsafe { free_slab(ptr, bin) };
    } else {
        unsafe { free_large(ptr, cap) };
    }
}

/// SAFETY: ptr must own a live slot of this bin on the current thread.
#[inline(always)]
pub(super) unsafe fn free_slab(ptr: NonNull<u8>, bin: u8) {
    debug_assert!((bin as usize) < NUM_BINS);
    let heap = unsafe { chunk_header(ptr).heap };
    if !heap.is_null() {
        unsafe { (*heap).free_bin(ptr.as_ptr(), bin as usize) };
    } else {
        free_retired_slot();
    }
}

#[cold]
#[inline(never)]
fn free_retired_slot() {
    let mut retired = RETIRED_CHUNKS.take().expect("live slab allocation");
    retired.live_slots -= 1;
    if retired.live_slots == 0 {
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
    fn cached_slots_spill_and_reuse_in_bin_order() {
        std::thread::spawn(|| {
            let mut slots = [NonNull::dangling(); INLINE_SLOTS + 4];
            // SAFETY: all slots are distinct and acquired from the current
            // heap. Each round returns every allocation to its original bin.
            unsafe {
                let (other, other_bin, other_cap) = alloc_bytes(64);
                let bin = size_to_bin(48).unwrap();
                for slot in &mut slots {
                    *slot = alloc_bytes(48).0;
                }
                for &slot in &slots {
                    free_bytes(slot, bin, 48);
                }
                free_bytes(other, other_bin, other_cap);
                for &expected in slots.iter().rev() {
                    assert_eq!(alloc_bytes(48).0, expected);
                }
                assert_eq!(alloc_bytes(64).0, other);
                for slot in slots {
                    free_bytes(slot, bin, 48);
                }
                free_bytes(other, other_bin, other_cap);
            }
        })
        .join()
        .unwrap();
    }

    #[test]
    fn refill_charges_only_new_chunks_without_a_separate_ticket() {
        // Start with a fresh slab heap so the exact refill boundaries are known.
        for charge in [true, false] {
            std::thread::spawn(move || {
                crate::mem::reset_request();
                crate::mem::calibrate();
                let baseline = crate::mem::usage_now();
                let mut slots = [NonNull::dangling(); CHUNK_SIZE / MAX_SMALL_SIZE];
                for slot in &mut slots {
                    // SAFETY: the array retains every distinct slot until the
                    // end of the test. No slot is reused during the refills.
                    let (ptr, bin, cap) = unsafe {
                        if charge {
                            alloc_bytes(MAX_SMALL_SIZE)
                        } else {
                            alloc_storage::<false>(MAX_SMALL_SIZE)
                        }
                    };
                    assert_eq!(bin as usize, NUM_BINS - 1);
                    assert_eq!(cap, MAX_SMALL_SIZE);
                    *slot = ptr;
                }
                // Chunk metadata prevents all slots fitting into one chunk.
                let live = crate::mem::usage_now();
                if charge {
                    assert!(live >= baseline + CHUNK_SIZE);
                } else {
                    assert_eq!(live, baseline);
                }
                for ptr in slots {
                    // SAFETY: these are live slabs in the largest bin.
                    unsafe { free_storage(ptr, (NUM_BINS - 1) as u8, MAX_SMALL_SIZE) };
                }
                assert_eq!(crate::mem::usage_now(), live);
            })
            .join()
            .unwrap();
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
    fn late_buffer_releases_only_refund_the_current_request() {
        use crate::kernel::vec::KernelVec;
        use crate::mem;
        use std::cell::RefCell;

        struct Buffers {
            stale: KernelVec<u8>,
            current: KernelVec<u8>,
            baseline: usize,
        }

        impl Drop for Buffers {
            fn drop(&mut self) {
                let live = mem::usage_now();
                assert!(live > self.baseline);
                self.stale = KernelVec::new();
                assert_eq!(mem::usage_now(), live);
                self.current = KernelVec::new();
                assert_eq!(mem::usage_now(), self.baseline);
                assert!(RETIRED_CHUNKS.take().is_none());
            }
        }

        // Thread shutdown can free unrelated Rust allocations observed by
        // the test allocator. Start measuring in the last TLS key installed,
        // immediately before the heap retires and the cache releases its data.
        struct Prepare(Cell<KernelVec<u8>>);

        impl Drop for Prepare {
            fn drop(&mut self) {
                let stale = self.0.replace(KernelVec::new());
                mem::reset_request();
                mem::calibrate();
                let baseline = mem::usage_now();
                let current = KernelVec::with_capacity(stale.capacity());
                CACHE.with(|cache| {
                    *cache.borrow_mut() = Some(Buffers {
                        stale,
                        current,
                        baseline,
                    });
                });
            }
        }

        thread_local! {
            static CACHE: RefCell<Option<Buffers>> = const { RefCell::new(None) };
            static PREPARE: Prepare = const { Prepare(Cell::new(KernelVec::new())) };
        }

        for capacity in [128, MAX_SMALL_SIZE + 1] {
            std::thread::spawn(move || {
                CACHE.with(|_| {});
                let stale = KernelVec::with_capacity(capacity);
                PREPARE.with(|prepare| prepare.0.set(stale));
            })
            .join()
            .unwrap();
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
