//! Allocation-free PHP heap-model arithmetic over an explicit state value.
//!
//! A bank belongs to one worker/request. Reads and mutations use this value
//! directly; neither an allocator callback nor a shadow comparison selects a
//! different ambient bank. Page size and infallible-allocation mode are the
//! only execution-context inputs, supplied by the parent adapter.
#![forbid(unsafe_code)]

use super::{INFALLIBLE, real_page};
use std::num::{NonZeroU64, NonZeroUsize};

/// Identity is equality-only: opaque dependency buffers never impersonate a
/// physical address or require a pointer to their private allocation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum AllocationIdentity {
    None,
    Physical(NonZeroUsize),
    Logical(NonZeroU64),
}

impl From<usize> for AllocationIdentity {
    fn from(address: usize) -> Self {
        NonZeroUsize::new(address).map_or(Self::None, Self::Physical)
    }
}

pub(super) const SMALL_BYTES_I: usize = 0;
pub(super) const LARGE_PAGES_I: usize = 1;
pub(super) const HUGE_BYTES_I: usize = 2;
pub(super) const CHUNKS_I: usize = 3;
pub(super) const FREE_PAGES_I: usize = 4;
pub(super) const TAIL_FREE_I: usize = 5;
pub(super) const PEAK_I: usize = 6;
pub(super) const REAL_PEAK_I: usize = 7;
pub(super) const LIMIT_I: usize = 8;
pub(super) const OVERFLOW_I: usize = 9;
pub(super) const HARD_TRIED_I: usize = 10;
pub(super) const BASE_I: usize = 11;
pub(super) const BASE_REAL_I: usize = 12;
pub(super) const N: usize = 13;
pub(super) const PAGE: usize = 4096;
/// PHP maps small/large runs in 2 MiB chunks, reserving the first page.
pub(super) const CHUNK: usize = 2 * 1024 * 1024;
pub(super) const CHUNK_PAGES: usize = CHUNK / PAGE - 1;
pub(super) const MAX_SMALL: usize = 3072;
pub(crate) const MAX_LARGE: usize = CHUNK - PAGE;
/// A string header and its trailing NUL, absent from a Rust byte buffer.
pub(super) const STRING_OVERHEAD: usize = 25;
/// Retain the existing compatibility scale: Rust zvals/hash slots occupy
/// roughly twice PHP's space. Large/huge payloads are charged in full.
pub(super) const SMALL_SCALE: usize = 2;
/// Reference startup usage and occupied pages used by legacy calibration.
pub(super) const REF_BASE: usize = 489_000;
pub(super) const REF_BASE_PAGES: usize = 164;

#[derive(Clone, Copy)]
pub(super) struct Model {
    pub(super) values: [usize; N],
    tail: AllocationIdentity,
}

#[inline(always)]
pub(super) fn use_request_heap() -> bool {
    use std::sync::atomic::{AtomicU8, Ordering};
    static USE_REQUEST_HEAP: AtomicU8 = AtomicU8::new(0);
    match USE_REQUEST_HEAP.load(Ordering::Relaxed) {
        2 => true,
        1 => false,
        _ => init_use_request_heap(&USE_REQUEST_HEAP),
    }
}

#[cold]
#[inline(never)]
fn init_use_request_heap(slot: &std::sync::atomic::AtomicU8) -> bool {
    let enabled = std::env::var_os("USE_ZEND_ALLOC").as_deref() != Some(std::ffi::OsStr::new("0"));
    slot.store(
        if enabled { 2 } else { 1 },
        std::sync::atomic::Ordering::Relaxed,
    );
    enabled
}

impl Model {
    pub(super) const fn new() -> Self {
        let mut values = [0; N];
        values[BASE_I] = REF_BASE;
        values[BASE_REAL_I] = CHUNK;
        let mut model = Self {
            values,
            tail: AllocationIdentity::None,
        };
        // real_usage already includes one chunk. Its pages must be available
        // even if the CLI sets memory_limit before the first tracked allocation.
        model.reset_request_model();
        model
    }

    pub(super) const fn from_parts(values: [usize; N], tail: AllocationIdentity) -> Self {
        Self { values, tail }
    }

    pub(super) const fn tail(&self) -> AllocationIdentity {
        self.tail
    }

    fn add(&mut self, index: usize, bytes: usize) {
        self.values[index] = self.values[index].wrapping_add(bytes);
    }
    fn sub(&mut self, index: usize, bytes: usize) {
        self.values[index] = self.values[index].saturating_sub(bytes);
    }
    pub(super) fn peak_usage(&self) -> usize {
        self.values[PEAK_I].max(self.usage())
    }
    pub(super) fn peak_real_usage(&self) -> usize {
        self.values[REAL_PEAK_I].max(self.real_usage())
    }
    pub(super) fn take_overflow(&mut self) -> Option<usize> {
        match std::mem::replace(&mut self.values[OVERFLOW_I], 0) {
            0 => None,
            n => Some(n),
        }
    }
    pub(super) fn take_hard(&mut self) -> usize {
        std::mem::replace(&mut self.values[HARD_TRIED_I], 0)
    }
    pub(super) fn usage_raw(&self) -> usize {
        self.values[SMALL_BYTES_I] + self.values[LARGE_PAGES_I] * PAGE + self.values[HUGE_BYTES_I]
    }

    pub(super) fn real_raw(&self) -> usize {
        self.values[CHUNKS_I].max(1) * CHUNK + self.values[HUGE_BYTES_I]
    }

    pub(super) fn usage(&self) -> usize {
        self.usage_raw().saturating_sub(self.values[BASE_I]) + REF_BASE
    }

    pub(super) fn real_usage(&self) -> usize {
        if !use_request_heap() {
            return self.usage();
        }
        self.real_raw().saturating_sub(self.values[BASE_REAL_I]) + CHUNK
    }

    pub(super) fn usage_values(&self) -> [usize; 4] {
        [
            self.usage(),
            self.real_usage(),
            self.peak_usage(),
            self.peak_real_usage(),
        ]
    }

    pub(super) fn hard_limit(&self) -> usize {
        let lim = self.values[LIMIT_I];
        let g = 1024 * 1024 * 1024;
        if lim > g {
            lim.saturating_add(g)
        } else {
            lim.saturating_mul(2)
        }
        .min(isize::MAX as usize)
    }

    pub(super) fn calibrate_model(&mut self) {
        self.values[BASE_I] = self.usage_raw();
        self.values[BASE_REAL_I] = self.real_raw();
        self.values[FREE_PAGES_I] = CHUNK_PAGES.saturating_sub(REF_BASE_PAGES);
        self.values[TAIL_FREE_I] = CHUNK_PAGES.saturating_sub(REF_BASE_PAGES);
        self.values[PEAK_I] = self.usage();
        self.values[REAL_PEAK_I] = self.real_usage();
    }

    pub(super) fn calibrate_preserving_model(&mut self, [live, real, peak, real_peak]: [usize; 4]) {
        self.calibrate_model();
        self.values[BASE_I] = self.values[BASE_I].saturating_sub(live.saturating_sub(REF_BASE));
        self.values[BASE_REAL_I] =
            self.values[BASE_REAL_I].saturating_sub(real.saturating_sub(CHUNK));
        self.values[PEAK_I] = peak.max(self.usage());
        self.values[REAL_PEAK_I] = real_peak.max(self.real_usage());
    }

    pub(super) fn raise_peaks(&mut self) {
        let u = self.usage();
        if u > self.values[PEAK_I] {
            self.values[PEAK_I] = u;
        }
        let r = self.real_usage();
        if r > self.values[REAL_PEAK_I] {
            self.values[REAL_PEAK_I] = r;
        }
    }

    pub(super) fn record_overflow(&mut self, tried: usize) {
        if INFALLIBLE.with(|depth| depth.get() != 0) {
            self.record_hard(tried);
        }
        // the first failing request is the one PHP reports
        if self.values[OVERFLOW_I] == 0 {
            self.values[OVERFLOW_I] = tried;
        }
    }

    pub(super) fn record_hard(&mut self, request: usize) {
        if request > self.hard_limit().saturating_sub(self.real_usage()) {
            self.values[HARD_TRIED_I] = request;
        }
    }

    pub(super) fn take_pages(&mut self, pages: usize) {
        let free = self.values[FREE_PAGES_I];
        if pages <= free {
            self.values[FREE_PAGES_I] = free - pages;
        } else {
            // PHP needs a whole new chunk: the limit check, which is against the
            // chunk size (mm_chunk_alloc_int), whatever the request was
            if CHUNK > self.values[LIMIT_I].saturating_sub(self.real_usage()) {
                self.record_overflow(CHUNK);
            }
            self.add(CHUNKS_I, 1);
            self.values[FREE_PAGES_I] = CHUNK_PAGES.saturating_sub(pages);
        }
    }

    pub(super) fn note_alloc_kind(&mut self, n: usize, raw: bool, ptr: AllocationIdentity) {
        let req = allocation_size(n, raw);
        if req > MAX_LARGE {
            // huge: a page-aligned mapping, checked against the whole limit
            let mapped = align(req, real_page());
            if mapped > self.values[LIMIT_I].saturating_sub(self.real_usage()) {
                self.record_overflow(mapped);
            }
            self.add(HUGE_BYTES_I, mapped);
            self.tail = AllocationIdentity::None;
        } else if req > MAX_SMALL {
            // large run: whole pages from the chunk, PHP's check on a new chunk
            let pages = pages_for(req);
            if !use_request_heap()
                && pages * PAGE > self.values[LIMIT_I].saturating_sub(self.usage())
            {
                self.record_overflow(pages * PAGE);
            }
            self.add(LARGE_PAGES_I, pages);
            let free = self.values[FREE_PAGES_I];
            let rest = if pages <= free {
                self.values[FREE_PAGES_I] = free - pages;
                free - pages
            } else {
                if CHUNK > self.values[LIMIT_I].saturating_sub(self.real_usage()) {
                    self.record_overflow(CHUNK);
                }
                self.add(CHUNKS_I, 1);
                let rest = CHUNK_PAGES.saturating_sub(pages);
                self.values[FREE_PAGES_I] = rest;
                rest
            };
            // The first large run sits at the end of the used pages, with all the
            // free pages after it: `mm_realloc_heap` extends into exactly
            // those. Later runs first reuse freed gaps below it.
            if self.tail == AllocationIdentity::None {
                self.values[TAIL_FREE_I] = rest;
                self.tail = ptr;
            }
        } else {
            // bin-sized blocks share pages: PHP grabs a new page run whenever the
            // bins run out, and that is where the limit is checked
            let ch = charged(n, raw);
            if !use_request_heap() && ch > self.values[LIMIT_I].saturating_sub(self.usage()) {
                self.record_overflow(ch);
            }
            let before = self.values[SMALL_BYTES_I];
            let pages_before = pages_for(before);
            self.add(SMALL_BYTES_I, ch);
            let pages = pages_for(before + ch) - pages_before;
            if pages > 0 {
                self.take_pages(pages);
            }
        }
        self.raise_peaks();
    }

    pub(super) fn demand_model(&mut self, request: usize, infallible: bool) -> bool {
        // PHP checks the page-aligned mapping for a huge request and the whole
        // chunk for a large one (mm_alloc_huge / mm_chunk_alloc)
        if request > MAX_LARGE {
            let Some(tried) = align_checked(request, real_page()) else {
                // mm_alloc_huge: size_t overflow is a delayed fatal with
                // the unrounded request, not a mapping attempt
                if infallible {
                    self.values[HARD_TRIED_I] = request;
                }
                self.record_overflow(request);
                return true;
            };
            if tried > self.values[LIMIT_I].saturating_sub(self.real_usage()) {
                if infallible {
                    self.record_hard(tried);
                }
                self.record_overflow(tried);
                return true;
            }
            return false;
        }
        if request > MAX_SMALL && CHUNK > self.values[LIMIT_I].saturating_sub(self.real_usage()) {
            if infallible {
                self.record_hard(CHUNK);
            }
            self.record_overflow(CHUNK);
            return true;
        }
        false
    }

    pub(super) fn demand_raw_model(&mut self, request: usize) -> bool {
        if request > MAX_LARGE {
            return match align_checked(align(request, 8), real_page()) {
                Some(mapped)
                    if mapped <= self.values[LIMIT_I].saturating_sub(self.real_usage()) =>
                {
                    false
                }
                Some(mapped) => {
                    self.record_overflow(mapped);
                    true
                }
                None => {
                    self.record_overflow(request);
                    true
                }
            };
        }
        if request > MAX_SMALL
            && pages_for(request) > self.values[FREE_PAGES_I]
            && CHUNK > self.values[LIMIT_I].saturating_sub(self.real_usage())
        {
            self.record_overflow(CHUNK);
            return true;
        }
        false
    }

    /// `mm_check_limit(heap, add_size)`: the soft trip reports `add_size`
    /// itself (huge grow deltas, page-aligned mapping growth).
    pub(super) fn demand_add_model(&mut self, add_size: usize) -> bool {
        if add_size == 0 {
            return false;
        }
        if add_size > self.values[LIMIT_I].saturating_sub(self.real_usage()) {
            self.record_overflow(add_size);
            return true;
        }
        false
    }

    /// Charge page-aligned huge bytes without a physical mapping (convert-time
    /// real_size that tracks PHP's private_data / mraw geometry).
    #[cfg(not(target_os = "wasi"))]
    pub(super) fn note_huge_bytes_model(&mut self, bytes: usize) -> bool {
        let mapped = align(bytes.max(1), real_page());
        if mapped > self.values[LIMIT_I].saturating_sub(self.real_usage()) {
            self.record_overflow(mapped);
            return true;
        }
        self.add(HUGE_BYTES_I, mapped);
        self.raise_peaks();
        false
    }

    #[cfg(not(target_os = "wasi"))]
    pub(super) fn release_huge_bytes_model(&mut self, bytes: usize) {
        let mapped = align(bytes.max(1), real_page());
        self.sub(HUGE_BYTES_I, mapped);
    }

    pub(super) fn note_free_kind(&mut self, n: usize, raw: bool, ptr: AllocationIdentity) {
        let req = allocation_size(n, raw);
        if req > MAX_LARGE {
            self.sub(HUGE_BYTES_I, align(req, real_page()));
        } else if req > MAX_SMALL {
            let pages = pages_for(req);
            self.sub(LARGE_PAGES_I, pages);
            self.add(FREE_PAGES_I, pages);
        } else {
            let ch = charged(n, raw);
            let before = self.values[SMALL_BYTES_I];
            if ch > before {
                self.values[SMALL_BYTES_I] = 0;
            } else {
                self.sub(SMALL_BYTES_I, ch);
                self.add(FREE_PAGES_I, pages_for(before) - pages_for(before - ch));
            }
        }
        if ptr != AllocationIdentity::None && self.tail == ptr {
            self.tail = AllocationIdentity::None;
        }
    }

    pub(super) fn note_grow(
        &mut self,
        old_ptr: AllocationIdentity,
        old_n: usize,
        new_n: usize,
        raw: bool,
        new_ptr: AllocationIdentity,
    ) -> bool {
        let old_req = allocation_size(old_n, raw);
        let new_req = allocation_size(new_n, raw);

        if old_req > MAX_LARGE {
            // huge -> huge: the delta is what the limit is checked against
            let old_mapped = align(old_req, real_page());
            let new_mapped = align(new_req, real_page());
            if new_mapped <= old_mapped {
                // The payload grew within the existing mapping. Falling through
                // would charge a second complete mapping before freeing this one.
                return true;
            }
            if new_mapped - old_mapped > self.values[LIMIT_I].saturating_sub(self.real_usage()) {
                self.record_overflow(new_mapped - old_mapped);
            } else {
                self.add(HUGE_BYTES_I, new_mapped - old_mapped);
            }
            self.raise_peaks();
            return true;
        }
        if new_req > MAX_LARGE {
            // large -> huge: mm_realloc_slow allocates the new huge block
            // before freeing the old run, so the whole mapping is checked
            let old_pages = pages_for(old_req);
            let new_mapped = align(new_req, real_page());
            if new_mapped > self.values[LIMIT_I].saturating_sub(self.real_usage()) {
                self.record_overflow(new_mapped);
            } else {
                self.add(HUGE_BYTES_I, new_mapped);
                self.sub(LARGE_PAGES_I, old_pages);
                self.add(FREE_PAGES_I, old_pages);
            }
            self.tail = AllocationIdentity::None;
            self.raise_peaks();
            return true;
        }
        if old_req > MAX_SMALL
            && new_req > MAX_SMALL
            && old_ptr != AllocationIdentity::None
            && old_ptr == self.tail
        {
            let old_pages = pages_for(old_req);
            let new_pages = pages_for(new_req);
            let delta = new_pages.saturating_sub(old_pages);
            if new_pages > old_pages
                && delta <= self.values[TAIL_FREE_I]
                && delta <= self.values[FREE_PAGES_I]
            {
                self.add(LARGE_PAGES_I, delta);
                self.sub(FREE_PAGES_I, delta);
                self.sub(TAIL_FREE_I, delta);
                self.tail = new_ptr;
                self.raise_peaks();
                return true;
            }
        }
        false
    }

    pub(super) fn note_reallocation(
        &mut self,
        old: AllocationIdentity,
        old_size: usize,
        new: AllocationIdentity,
        new_size: usize,
        raw: bool,
    ) {
        if new_size == old_size {
            self.note_free_kind(old_size, raw, old);
            self.note_alloc_kind(new_size, raw, new);
        } else if new_size > old_size {
            if !self.note_grow(old, old_size, new_size, raw, new) {
                self.note_alloc_kind(new_size, raw, new);
                self.note_free_kind(old_size, raw, old);
                self.tail = new;
                self.values[TAIL_FREE_I] = self.values[FREE_PAGES_I];
            }
        } else {
            self.note_free_kind(old_size, raw, old);
            self.note_alloc_kind(new_size, raw, new);
        }
    }

    pub(super) fn reset_peak_model(&mut self) {
        self.values[PEAK_I] = self.usage();
        self.values[REAL_PEAK_I] = self.real_usage();
    }

    pub(super) fn set_limit_model(&mut self, v: usize) -> bool {
        if v < self.real_usage() {
            while self.values[FREE_PAGES_I] >= CHUNK_PAGES && self.values[CHUNKS_I] > 1 {
                self.sub(FREE_PAGES_I, CHUNK_PAGES);
                self.sub(CHUNKS_I, 1);
            }
        }
        if v >= self.real_usage() {
            self.values[LIMIT_I] = v;
            true
        } else {
            false
        }
    }

    pub(super) const fn reset_request_model(&mut self) {
        self.values[SMALL_BYTES_I] = 0;
        self.values[LARGE_PAGES_I] = 0;
        self.values[HUGE_BYTES_I] = 0;
        self.values[CHUNKS_I] = 1;
        self.values[FREE_PAGES_I] = CHUNK_PAGES;
        self.values[TAIL_FREE_I] = CHUNK_PAGES;
        self.tail = AllocationIdentity::None;
        self.values[OVERFLOW_I] = 0;
        self.values[HARD_TRIED_I] = 0;
        self.values[LIMIT_I] = usize::MAX;
    }
}

pub(super) fn align(x: usize, a: usize) -> usize {
    (x + a - 1) & !(a - 1)
}

pub(super) fn align_checked(x: usize, a: usize) -> Option<usize> {
    x.checked_add(a - 1).map(|n| n & !(a - 1))
}

pub(super) fn allocation_size(n: usize, raw: bool) -> usize {
    if raw {
        align(n, 8)
    } else {
        string_allocation_size(n)
    }
}

pub(super) fn string_allocation_size(n: usize) -> usize {
    align(n + STRING_OVERHEAD, 8)
}

pub(super) fn charged(n: usize, raw: bool) -> usize {
    let req = allocation_size(n, raw);
    if req > MAX_SMALL {
        req
    } else {
        req.div_ceil(SMALL_SCALE)
    }
}

pub(super) fn pages_for(bytes: usize) -> usize {
    bytes.div_ceil(PAGE)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn logical(id: u64) -> AllocationIdentity {
        AllocationIdentity::Logical(NonZeroU64::new(id).unwrap())
    }

    #[test]
    fn first_request_and_reused_worker_can_spend_the_initial_chunk() {
        let mut model = Model::new();
        for _ in 0..2 {
            assert!(model.set_limit_model(CHUNK));
            model.note_alloc_kind(32, true, 1.into());
            assert_eq!(model.take_overflow(), None);
            assert_eq!(model.real_usage(), CHUNK);
            model.take_pages(CHUNK_PAGES - 1);
            assert_eq!(model.take_overflow(), None);
            model.take_pages(1);
            assert_eq!(model.take_overflow(), Some(CHUNK));
            model.reset_request_model();
        }
    }

    #[test]
    fn matching_numeric_ids_in_different_domains_cannot_clear_or_grow_a_tail() {
        for (tail, other) in [(42.into(), logical(42)), (logical(42), 42.into())] {
            let mut model = Model::new();
            model.reset_request_model();
            model.note_alloc_kind(8192, true, tail);
            model.note_alloc_kind(8192, true, other);
            assert_eq!(model.tail, tail);
            assert!(!model.note_grow(other, 8192, 12288, true, other));
            model.note_free_kind(8192, true, other);
            assert_eq!(model.tail, tail);
            assert!(model.note_grow(tail, 8192, 12288, true, tail));
            model.note_free_kind(12288, true, tail);
            assert_eq!(model.tail, AllocationIdentity::None);
            assert_eq!(model.usage_raw(), 0);
        }
    }

    #[test]
    fn logical_and_physical_traces_have_identical_accounting_and_reset_semantics() {
        for raw in [false, true] {
            let mut physical = Model::new();
            let mut opaque = Model::new();
            physical.reset_request_model();
            opaque.reset_request_model();
            for n in [32, 8192, 12288, CHUNK + PAGE, CHUNK * 2] {
                physical.note_alloc_kind(n, raw, 1.into());
                opaque.note_alloc_kind(n, raw, logical(1));
                assert_eq!(physical.values, opaque.values);
                physical.note_reallocation(1.into(), n, 2.into(), n * 2, raw);
                opaque.note_reallocation(logical(1), n, logical(2), n * 2, raw);
                assert_eq!(physical.values, opaque.values);
                physical.note_free_kind(n * 2, raw, 2.into());
                opaque.note_free_kind(n * 2, raw, logical(2));
                assert_eq!(physical.values, opaque.values);
            }
            physical.reset_request_model();
            opaque.reset_request_model();
            assert_eq!(physical.values, opaque.values);
            assert_eq!(physical.tail, AllocationIdentity::None);
            assert_eq!(opaque.tail, AllocationIdentity::None);
        }
    }
    #[test]
    fn pure_scratch_reuse_preserves_repeated_allocation_pages_peaks_and_limits() {
        let sizes = [
            0,
            1,
            31,
            3047,
            3048,
            3072,
            3073,
            4096,
            8193,
            MAX_LARGE - 25,
            MAX_LARGE - 24,
            MAX_LARGE,
            MAX_LARGE + 1,
        ];
        for infallible in [false, true] {
            let _infallible = infallible.then(super::super::infallible);
            for raw in [false, true] {
                for calibrated in [false, true] {
                    for bytes in sizes {
                        let pages = pages_for(allocation_size(bytes, raw)).min(CHUNK_PAGES);
                        for free in [
                            0,
                            1,
                            128,
                            CHUNK_PAGES - 1,
                            CHUNK_PAGES,
                            pages.saturating_sub(1),
                            pages,
                        ] {
                            for limit in [0, CHUNK, CHUNK * 2, usize::MAX] {
                                let mut initial = Model::new();
                                initial.reset_request_model();
                                initial.note_alloc_kind(8192, false, 9.into());
                                if calibrated {
                                    initial.calibrate_model();
                                }
                                // Production reserves all output before scratch. Existing
                                // page pressure/limits may come from the rest of the VM.
                                initial.note_alloc_kind((bytes + 1) * 4, false, 20.into());
                                initial.values[FREE_PAGES_I] = free;
                                initial.values[TAIL_FREE_I] = free;
                                initial.values[LIMIT_I] = limit;
                                initial.values[OVERFLOW_I] = 0;
                                initial.values[HARD_TRIED_I] = 0;
                                initial.reset_peak_model();
                                let mut held = initial;
                                if bytes != 0 {
                                    held.note_alloc_kind(bytes, raw, 1000.into());
                                    held.note_free_kind(bytes, raw, 1000.into());
                                }
                                let mut repeated = initial;
                                for id in 1000..1008 {
                                    if bytes != 0 {
                                        repeated.note_alloc_kind(bytes, raw, id.into());
                                        repeated.note_free_kind(bytes, raw, id.into());
                                    }
                                    // A fixed point after the first cycle proves that
                                    // any number of further identical cycles is inert.
                                    assert_eq!(
                                        repeated.values, held.values,
                                        "bytes={bytes} raw={raw} free={free} limit={limit} infallible={infallible}"
                                    );
                                    assert_eq!(repeated.tail, held.tail);
                                    assert_eq!(repeated.usage_values(), held.usage_values());
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}
