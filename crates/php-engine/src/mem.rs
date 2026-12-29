//! `memory_limit` enforcement: allocation owners feed a model of PHP's
//! memory manager.
//!
//! PHP compares the limit against `real_size`: whole 2 MB chunks backing small
//! and large runs, plus page-aligned mappings for huge requests. The counters
//! here reproduce that shape, so `memory_get_usage()`, `memory_get_usage(true)`
//! and the fatal error's "(tried to allocate N bytes)" land in the reference's
//! units.

#![deny(unsafe_code)]

#[cfg(test)]
#[allow(unsafe_code)]
mod allocation_observer;
mod heap_model;
#[cfg(test)]
pub(crate) use allocation_observer::{SlabObservation, measure_untracked, raw_next};
#[cfg(test)]
use allocation_observer::{observe_header, observe_owner};
use heap_model::*;
#[cfg(all(test, feature = "heap-accounting-shadow"))]
mod heap_shadow;
#[cfg(all(test, feature = "heap-accounting-shadow"))]
pub use heap_shadow::{AccountingState, accounting_comparison};

use std::cell::Cell;
use std::sync::OnceLock;

// Allocation owners consult these fields together. Keep them in one TLS
// object with no destructor, including during teardown of other thread locals.
// Pausing and checking provenance never touch the model.
// Using per-field `Cell` storage removes RefCell borrow checks and enables a
// single-TLS, zero-borrow fast path for small allocations and frees.
pub(crate) struct HeapAccounting {
    // The slab cache survives request resets, independently of the model.
    pub(crate) slabs: crate::kernel::heap::SlabCache,
    values: [Cell<usize>; N],
    tail: Cell<AllocationIdentity>,
    /// Maximum `SMALL_BYTES_I` value for which `usage() <= PEAK_I` is guaranteed
    /// (and `REAL_PEAK_I >= CHUNK`). Zero forces the slow peak-update check.
    fast_peak_small: Cell<usize>,
    epoch: Cell<u64>,
    /// Nested pause depth and the optional FAST_FPM_BIT.
    paused: Cell<u32>,
}

const _: () = assert!(!std::mem::needs_drop::<HeapAccounting>());

const fn init_heap_accounting() -> HeapAccounting {
    let model = Model::new();
    let mut values = [const { Cell::new(0) }; N];
    let mut i = 0;
    while i < N {
        values[i] = Cell::new(model.values[i]);
        i += 1;
    }
    HeapAccounting {
        slabs: crate::kernel::heap::SlabCache::new(),
        values,
        tail: Cell::new(AllocationIdentity::None),
        fast_peak_small: Cell::new(0),
        epoch: Cell::new(0),
        paused: Cell::new(0),
    }
}

/// A small charge spans at most one page boundary. The occupied bytes
/// on the last page are 1..=PAGE, including a full page at exact multiples.
/// Removing the charge crosses a boundary if it empties that page.
#[inline(always)]
fn small_crosses_page(total: usize, charge: usize) -> bool {
    const { assert!(MAX_SMALL <= PAGE) };
    debug_assert!(charge <= MAX_SMALL);
    total.wrapping_sub(1) % PAGE < charge
}

impl HeapAccounting {
    #[inline(always)]
    fn snapshot(&self) -> Model {
        let mut values = [0usize; N];
        let mut i = 0;
        while i < N {
            values[i] = self.values[i].get();
            i += 1;
        }
        Model::from_parts(values, self.tail.get())
    }

    #[inline(always)]
    fn store(&self, model: &Model) {
        let mut i = 0;
        while i < N {
            self.values[i].set(model.values[i]);
            i += 1;
        }
        self.tail.set(model.tail());
        self.recompute_fast_peak_small();
    }

    #[inline(always)]
    fn recompute_fast_peak_small(&self) {
        let peak = self.values[PEAK_I].get();
        let real_peak = self.values[REAL_PEAK_I].get();
        if peak < REF_BASE || real_peak < CHUNK {
            self.fast_peak_small.set(0);
            return;
        }
        let other = self.values[LARGE_PAGES_I]
            .get()
            .saturating_mul(PAGE)
            .saturating_add(self.values[HUGE_BYTES_I].get());
        let thresh = match self.values[BASE_I].get().checked_add(peak - REF_BASE) {
            Some(total) => total.saturating_sub(other),
            None => 0,
        };
        self.fast_peak_small.set(thresh);
    }

    #[inline(always)]
    fn note_alloc_fast(&self, n: usize, raw: bool, ptr: usize) {
        let req = allocation_size(n, raw);
        if req <= MAX_SMALL && use_request_heap() {
            let ch = req.div_ceil(SMALL_SCALE);
            let before = self.values[SMALL_BYTES_I].get();
            let after = before.wrapping_add(ch);
            self.values[SMALL_BYTES_I].set(after);
            let peak_ok = ch != 0 && after != 0 && after <= self.fast_peak_small.get();
            if peak_ok && !small_crosses_page(after, ch) {
                return;
            }
            self.note_small_alloc_slow(before, after);
            return;
        }
        self.note_alloc_general(n, raw, ptr.into());
    }

    #[cold]
    #[inline(never)]
    fn note_small_alloc_slow(&self, before: usize, after: usize) {
        let pages = pages_for(after).saturating_sub(pages_for(before));
        if pages > 0 {
            let free = self.values[FREE_PAGES_I].get();
            if pages <= free {
                self.values[FREE_PAGES_I].set(free - pages);
                // Spending an existing page cannot raise real usage. Only
                // a new byte peak still needs a snapshot of the model.
                if after <= self.fast_peak_small.get() {
                    return;
                }
            } else {
                let mut model = self.snapshot();
                let prev_overflow = model.values[OVERFLOW_I];
                model.take_pages(pages);
                model.raise_peaks();
                let next_overflow = model.values[OVERFLOW_I];
                self.store(&model);
                if (prev_overflow == 0) != (next_overflow == 0) {
                    let _metadata = pause();
                    crate::safepoint::assign(crate::safepoint::OVERFLOW, next_overflow != 0);
                }
                return;
            }
        }
        let mut model = self.snapshot();
        model.raise_peaks();
        self.values[PEAK_I].set(model.values[PEAK_I]);
        self.values[REAL_PEAK_I].set(model.values[REAL_PEAK_I]);
        self.recompute_fast_peak_small();
    }

    #[cold]
    #[inline(never)]
    fn note_alloc_general(&self, n: usize, raw: bool, ptr: AllocationIdentity) {
        let mut model = self.snapshot();
        let before = model.values[OVERFLOW_I];
        model.note_alloc_kind(n, raw, ptr);
        let after = model.values[OVERFLOW_I];
        self.store(&model);
        if (before == 0) != (after == 0) {
            let _metadata = pause();
            crate::safepoint::assign(crate::safepoint::OVERFLOW, after != 0);
        }
    }

    #[inline(always)]
    fn note_free_fast(&self, n: usize, raw: bool, ptr: usize) {
        let req = allocation_size(n, raw);
        if req <= MAX_SMALL {
            let ch = req.div_ceil(SMALL_SCALE);
            let before = self.values[SMALL_BYTES_I].get();
            if ch <= before {
                let after = before - ch;
                self.values[SMALL_BYTES_I].set(after);
                if small_crosses_page(before, ch) {
                    let free = self.values[FREE_PAGES_I].get();
                    self.values[FREE_PAGES_I].set(free.wrapping_add(1));
                }
            } else {
                self.values[SMALL_BYTES_I].set(0);
            }
            if let AllocationIdentity::Physical(tail) = self.tail.get()
                && tail.get() == ptr
            {
                self.tail.set(AllocationIdentity::None);
            }
            return;
        }
        self.note_free_general(n, raw, ptr.into());
    }

    #[inline(always)]
    fn request_epoch(&self) -> u64 {
        let current = self.epoch.get();
        if current != 0 {
            return current;
        }
        let next = crate::heap_allocation::next_epoch();
        self.epoch.set(next);
        next
    }

    #[inline(always)]
    fn active_epoch(&self) -> u64 {
        if self.paused.get() == 0 {
            self.request_epoch()
        } else {
            0
        }
    }

    #[inline(always)]
    pub(crate) fn epoch_and_note_buffer_alloc_on(
        &self,
        new: usize,
        new_size: usize,
        raw: bool,
    ) -> u64 {
        let ep = self.active_epoch();
        if ep != 0 && new_size != 0 {
            self.note_alloc_fast(new_size, raw, new);
        }
        ep
    }

    /// Object headers have four bytes for the request ticket. Never truncate
    /// a later epoch into an earlier request's live ticket.
    #[inline(always)]
    pub(crate) fn charge_object_tail(&self, bytes: usize) -> u32 {
        let epoch = u32::try_from(self.active_epoch()).unwrap_or(0);
        if epoch != 0 {
            self.note_alloc_fast(bytes, false, 0);
        }
        epoch
    }

    #[inline(always)]
    pub(crate) fn note_buffer_free_on(
        &self,
        state_epoch: u64,
        old: usize,
        old_size: usize,
        raw: bool,
    ) {
        if state_epoch != 0 {
            self.note_tracked_buffer_free_on(state_epoch, old, old_size, raw);
        }
    }

    /// An unpacked slab ticket already excludes paused allocations. It
    /// can still belong to an earlier request on the same worker.
    #[inline(always)]
    pub(crate) fn note_tracked_buffer_free_on(
        &self,
        state_epoch: u64,
        old: usize,
        old_size: usize,
        raw: bool,
    ) {
        debug_assert_ne!(state_epoch, 0);
        if state_epoch == self.epoch.get() {
            self.note_free_fast(old_size, raw, old);
        }
    }

    #[cold]
    #[inline(never)]
    fn note_free_general(&self, n: usize, raw: bool, ptr: AllocationIdentity) {
        let mut model = self.snapshot();
        model.note_free_kind(n, raw, ptr);
        self.store(&model);
    }

    #[inline]
    fn note_reallocation_fast(
        &self,
        old: usize,
        old_size: usize,
        new: usize,
        new_size: usize,
        raw: bool,
    ) {
        // A growing small buffer charges both allocations at the peak.
        // Keep that order and publish the new tail after releasing the old
        // pages, just as Model::note_reallocation does on a moving grow.
        if new_size > old_size && allocation_size(new_size, raw) <= MAX_SMALL {
            self.note_alloc_fast(new_size, raw, new);
            self.note_free_fast(old_size, raw, old);
            self.tail.set(new.into());
            self.values[TAIL_FREE_I].set(self.values[FREE_PAGES_I].get());
            return;
        }
        let mut model = self.snapshot();
        let before = model.values[OVERFLOW_I];
        model.note_reallocation(old.into(), old_size, new.into(), new_size, raw);
        let after = model.values[OVERFLOW_I];
        self.store(&model);
        if (before == 0) != (after == 0) {
            let _metadata = pause();
            crate::safepoint::assign(crate::safepoint::OVERFLOW, after != 0);
        }
    }
}

thread_local! {
    static HEAP: HeapAccounting = const { init_heap_accounting() };
}

#[inline(always)]
pub(crate) fn with_heap<R>(f: impl FnOnce(&HeapAccounting) -> R) -> R {
    HEAP.with(f)
}

#[inline(always)]
pub(crate) fn request_epoch() -> u64 {
    with_heap(HeapAccounting::request_epoch)
}

/// Return the current request epoch if accounting is active, or `0` if paused.
/// Combines the pause check and epoch load into one TLS lookup.
#[inline(always)]
pub(crate) fn epoch_if_active() -> u64 {
    with_heap(HeapAccounting::active_epoch)
}

fn with_model<R>(operation: impl FnOnce(&mut Model) -> R) -> R {
    with_heap(|heap| {
        let mut model = heap.snapshot();
        let before = model.values[OVERFLOW_I];
        let result = operation(&mut model);
        let after = model.values[OVERFLOW_I];
        heap.store(&model);
        if (before == 0) != (after == 0) {
            let _metadata = pause();
            crate::safepoint::assign(crate::safepoint::OVERFLOW, after != 0);
        }
        result
    })
}
fn read_model<R>(operation: impl FnOnce(&Model) -> R) -> R {
    with_heap(|heap| {
        let model = heap.snapshot();
        operation(&model)
    })
}

// The OS page-size query is a genuine external ABI operation; the model itself
// only receives the cached scalar result (16 KiB on Apple Silicon, 4 KiB here
// on Linux).
#[allow(unsafe_code)]
pub(crate) fn real_page() -> usize {
    static PAGE_SIZE: OnceLock<usize> = OnceLock::new();
    *PAGE_SIZE.get_or_init(|| {
        let n = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
        if n > 0 { n as usize } else { PAGE }
    })
}

fn hard_limit() -> usize {
    read_model(Model::hard_limit)
}
/// `memory_get_usage()`, rebased onto the reference's startup heap.
pub fn usage_now() -> usize {
    read_model(Model::usage)
}
/// `memory_get_usage(true)`: chunks plus page-rounded huge mappings.
pub fn real_usage_now() -> usize {
    read_model(Model::real_usage)
}
pub fn peak_usage() -> usize {
    read_model(Model::peak_usage)
}
pub fn peak_real_usage() -> usize {
    read_model(Model::peak_real_usage)
}
pub fn limit() -> usize {
    read_model(|model| model.values[LIMIT_I])
}
pub fn overflow_pending() -> bool {
    read_model(|model| model.values[OVERFLOW_I] != 0)
}

/// Request-hook allocations to preserve while excluding compiler setup.
pub(crate) struct UsageSnapshot {
    values: [usize; 4],
    #[cfg(all(test, feature = "heap-accounting-shadow"))]
    observed: [usize; 4],
}
pub(crate) fn snapshot_usage() -> UsageSnapshot {
    UsageSnapshot {
        values: read_model(Model::usage_values),
        #[cfg(all(test, feature = "heap-accounting-shadow"))]
        observed: heap_shadow::run(|model| model.usage_values()),
    }
}
pub(crate) fn calibrate_preserving(live: UsageSnapshot) {
    #[cfg(all(test, feature = "heap-accounting-shadow"))]
    heap_shadow::run(|model| model.calibrate_preserving_model(live.observed));
    with_model(|model| model.calibrate_preserving_model(live.values));
}
/// Exclude interpreter startup bookkeeping from the PHP heap model.
pub fn calibrate() {
    #[cfg(all(test, feature = "heap-accounting-shadow"))]
    heap_shadow::run(Model::calibrate_model);
    with_model(Model::calibrate_model);
}
pub fn reset_peak() {
    #[cfg(all(test, feature = "heap-accounting-shadow"))]
    heap_shadow::run(Model::reset_peak_model);
    with_model(Model::reset_peak_model);
}
/// Charge a request body the string builder left off the heap model.
///
/// Huge values are page mappings. `str_repeat` of the same size trips
/// `memory_limit`; a form body built without that charge does not, so the
/// CLI server keeps serving under the limit (`oom_request_parsing_next_request`).
/// Returns whether this request crossed the soft limit.
pub fn charge_huge_request_body(n: usize) -> bool {
    if string_allocation_size(n) <= MAX_LARGE {
        return false;
    }
    note_alloc(n);
    overflow_pending()
}
#[inline]
pub fn note_alloc(n: usize) {
    #[cfg(all(test, feature = "heap-accounting-shadow"))]
    heap_shadow::run(|model| model.note_alloc_kind(n, false, 0.into()));
    with_heap(|heap| heap.note_alloc_fast(n, false, 0));
}
#[inline]
pub fn note_free(n: usize) {
    #[cfg(all(test, feature = "heap-accounting-shadow"))]
    heap_shadow::run(|model| model.note_free_kind(n, false, 0.into()));
    with_heap(|heap| heap.note_free_fast(n, false, 0));
}
#[inline]
pub(crate) fn note_alloc_kind(n: usize, raw: bool, ptr: usize) {
    with_heap(|heap| heap.note_alloc_fast(n, raw, ptr));
}
#[inline]
pub(crate) fn note_free_kind(n: usize, raw: bool, ptr: usize) {
    with_heap(|heap| heap.note_free_fast(n, raw, ptr));
}
#[inline]
pub(crate) fn note_reallocation(
    old: usize,
    old_size: usize,
    new: usize,
    new_size: usize,
    raw: bool,
) {
    with_heap(|heap| heap.note_reallocation_fast(old, old_size, new, new_size, raw));
}
/// Combined pause check, epoch fetch, and initial buffer allocation charge in one TLS lookup.
#[inline(always)]
pub(crate) fn epoch_and_note_buffer_alloc(new: usize, new_size: usize, raw: bool) -> u64 {
    with_heap(|heap| heap.epoch_and_note_buffer_alloc_on(new, new_size, raw))
}

/// Combined epoch check + alloc/free/realloc update in one lookup.
#[inline(always)]
pub(crate) fn note_buffer_change(
    state_epoch: u64,
    old: usize,
    old_size: usize,
    new: usize,
    new_size: usize,
    raw: bool,
) {
    with_heap(|heap| {
        let current = heap.epoch.get();
        if current == 0 || state_epoch != current {
            return;
        }
        if old_size == 0 {
            heap.note_alloc_fast(new_size, raw, new);
        } else if new_size == 0 {
            heap.note_free_fast(old_size, raw, old);
        } else {
            heap.note_reallocation_fast(old, old_size, new, new_size, raw);
        }
    });
}

#[cfg(all(test, feature = "heap-accounting-shadow"))]
pub(crate) fn observe_reused_buffer(
    old: usize,
    old_size: usize,
    new: usize,
    new_size: usize,
    raw: bool,
) {
    heap_shadow::run(|model| {
        if old_size == 0 {
            model.note_alloc_kind(new_size, raw, new.into());
        } else if new_size == 0 {
            model.note_free_kind(old_size, raw, old.into());
        } else {
            model.note_reallocation(old.into(), old_size, new.into(), new_size, raw);
        }
    });
}
/// Opaque dependency allocations use a separate identity domain. No address
/// arithmetic, allocator-header access or fabricated pointer is involved.
pub(crate) fn note_opaque_alloc(n: usize, raw: bool, id: std::num::NonZeroU64) {
    with_model(|model| model.note_alloc_kind(n, raw, AllocationIdentity::Logical(id)));
}
pub(crate) fn note_opaque_free(n: usize, raw: bool, id: std::num::NonZeroU64) {
    with_model(|model| model.note_free_kind(n, raw, AllocationIdentity::Logical(id)));
}

/// Check a PHP preflight request Rust does not itself allocate. Record the
/// first soft trip for reporting at a VM safepoint.
pub fn demand(request: usize) -> bool {
    demand_impl(request, false)
}
/// A non-fallible emalloc preflight also checks PHP's hard budget.
pub fn demand_infallible(request: usize) -> bool {
    demand_impl(request, true)
}
fn demand_impl(request: usize, infallible: bool) -> bool {
    #[cfg(all(test, feature = "heap-accounting-shadow"))]
    heap_shadow::run(|model| model.demand_model(request, infallible));
    with_model(|model| model.demand_model(request, infallible))
}
/// A raw emalloc preflight excludes string overhead.
pub fn demand_raw(request: usize) -> bool {
    #[cfg(all(test, feature = "heap-accounting-shadow"))]
    heap_shadow::run(|model| model.demand_raw_model(request));
    with_model(|model| model.demand_raw_model(request))
}
/// `mm_check_limit` with an explicit `add_size` (e.g. a huge realloc
/// growth delta). The soft trip reports that delta, not a fresh mapping.
pub fn demand_add(add_size: usize) -> bool {
    #[cfg(all(test, feature = "heap-accounting-shadow"))]
    heap_shadow::run(|model| model.demand_add_model(add_size));
    with_model(|model| model.demand_add_model(add_size))
}
/// Page-aligned huge real_size without a physical mapping.
#[cfg(not(target_os = "wasi"))]
pub(crate) fn note_huge_bytes(bytes: usize) -> bool {
    #[cfg(all(test, feature = "heap-accounting-shadow"))]
    heap_shadow::run(|model| model.note_huge_bytes_model(bytes));
    with_model(|model| model.note_huge_bytes_model(bytes))
}
#[cfg(not(target_os = "wasi"))]
pub(crate) fn release_huge_bytes(bytes: usize) {
    #[cfg(all(test, feature = "heap-accounting-shadow"))]
    heap_shadow::run(|model| model.release_huge_bytes_model(bytes));
    with_model(|model| model.release_huge_bytes_model(bytes));
}
/// Only huge string requests are checked before their actual allocation.
pub fn demand_string(request: usize) -> bool {
    if request <= MAX_LARGE {
        return false;
    }
    demand(request)
}

pub(crate) fn demand_string_bytes(length: usize) -> bool {
    demand_string(length.saturating_add(STRING_OVERHEAD))
}

/// Up to eight consecutive reference headers can cross one model chunk
/// boundary. KernelRc can also refill its small bin from a new slab, which
/// note_alloc charges as a separate page-aligned mapping. Leave tight
/// budgets to individual SENDs so failures retain their line and stack.
#[inline]
pub(crate) fn has_reference_headroom() -> bool {
    let slab = align(allocation_size(CHUNK, false), real_page());
    read_model(|model| model.values[LIMIT_I].saturating_sub(model.real_usage()) >= CHUNK + slab)
}

/// A frameless call cannot report an allocation failure at the builtin.
/// Leave huge results and tight budgets to the normal call. A non-huge
/// buffer and its separate owner can each require a new chunk. This check
/// must not record a pending failure before the call frame exists.
#[inline]
pub(crate) fn has_string_result_headroom(max_len: usize) -> bool {
    // A conservative result-size bound can saturate before header alignment.
    max_len <= MAX_LARGE
        && string_allocation_size(max_len) <= MAX_LARGE
        && read_model(|model| model.values[LIMIT_I].saturating_sub(model.real_usage()) >= 2 * CHUNK)
}

/// Lowering the limit below the live real heap fails.
pub fn set_limit(value: usize) -> bool {
    if value < 64 * 1024 * 1024 {
        set_fast_fpm_accounting(false);
    }
    #[cfg(all(test, feature = "heap-accounting-shadow"))]
    heap_shadow::run(|model| model.set_limit_model(value));
    with_model(|model| model.set_limit_model(value))
}
/// Start a fresh per-worker request heap and retire the previous owner epoch.
pub fn reset_request() {
    set_fast_fpm_accounting(false);
    HEAP.with(|heap| heap.epoch.set(crate::heap_allocation::next_epoch()));
    #[cfg(all(test, feature = "heap-accounting-shadow"))]
    heap_shadow::run(Model::reset_request_model);
    with_model(Model::reset_request_model);
}
/// Consume the first soft trip, leaving any delayed VM diagnostic to its caller.
pub fn take_overflow() -> Option<usize> {
    #[cfg(all(test, feature = "heap-accounting-shadow"))]
    heap_shadow::run(Model::take_overflow);
    with_model(Model::take_overflow)
}
/// Combined epoch capture + header charge in a single lookup.
/// Returns `0` when paused, else the active request epoch.
#[inline(always)]
pub(crate) fn epoch_and_charge_header(size: usize, raw: bool) -> u64 {
    debug_assert!(allocation_size(size, raw) <= MAX_SMALL);
    with_heap(|heap| {
        let epoch = heap.active_epoch();
        if epoch != 0 {
            heap.note_alloc_fast(size, raw, 0);
        }
        epoch
    })
}

/// Combined epoch check + header release in a single lookup.
#[inline(always)]
pub(crate) fn release_header_if_epoch(state_epoch: u64, size: usize, raw: bool) {
    debug_assert!(allocation_size(size, raw) <= MAX_SMALL);
    with_heap(|heap| heap.note_buffer_free_on(state_epoch, 0, size, raw));
}

/// Both migrated Rc header kinds fit in a small bin. They cannot be a large
/// run's tail, so no pointer/logical allocation identity is needed.
#[allow(dead_code)]
pub(crate) fn charge_header(size: usize, raw: bool) {
    debug_assert!(allocation_size(size, raw) <= MAX_SMALL);
    note_alloc_kind(size, raw, 0);
}

#[allow(dead_code)]
pub(crate) fn release_header(size: usize, raw: bool) {
    debug_assert!(allocation_size(size, raw) <= MAX_SMALL);
    note_free_kind(size, raw, 0);
}

#[inline(always)]
pub(crate) fn accounting_paused() -> bool {
    paused()
}
pub(crate) fn next_is_raw() -> bool {
    #[cfg(test)]
    return allocation_observer::next_is_raw();
    #[cfg(not(test))]
    false
}

/// Slab allocations do not run the global allocator's one-shot hook.
pub(crate) fn take_slab_raw() -> bool {
    #[cfg(test)]
    return allocation_observer::take_raw();
    #[cfg(not(test))]
    false
}

pub(crate) struct OwnedAllocationScope {
    #[cfg(test)]
    _observation: allocation_observer::Observation,
}

pub(crate) fn owned_allocation_scope(owned: bool) -> OwnedAllocationScope {
    owned_allocation_kind_scope(owned, next_is_raw())
}

pub(crate) fn owned_allocation_kind_scope(owned: bool, raw: bool) -> OwnedAllocationScope {
    #[cfg(not(test))]
    let _ = (owned, raw);
    OwnedAllocationScope {
        #[cfg(test)]
        _observation: observe_owner(owned, raw),
    }
}

#[cfg(test)]
#[allow(dead_code)]
pub(crate) fn owned_string_header_scope(owned: bool) -> OwnedAllocationScope {
    owned_header_scope(owned, crate::heap_allocation::STRING_HEADER_REQUEST)
}

// The observer measures the PHP request independently of Rust-only metadata.
pub(crate) fn owned_header_scope(owned: bool, request: usize) -> OwnedAllocationScope {
    let scope = owned_allocation_scope(owned);
    #[cfg(test)]
    observe_header(request);
    #[cfg(not(test))]
    let _ = request;
    scope
}

pub(crate) fn owned_packed_bucket_scope() -> OwnedAllocationScope {
    let scope = owned_allocation_kind_scope(true, true);
    #[cfg(test)]
    allocation_observer::observe_packed_buckets();
    scope
}

/// The first soft trip, with the file/line and limit captured when it
/// happened (`EG(delayed_oom)`: PHP stores the error in the heap, then an
/// interrupt reports it after the allocating opcode has finished).
#[derive(Clone)]
pub struct DelayedOom {
    pub tried: usize,
    pub limit: usize,
    pub file: crate::zval::ZStr,
    pub line: u32,
}

impl crate::vm::Vm<'_> {
    /// `mm_hard_limit_error`: fprintf(stderr) then _exit(137), with no
    /// error handling, trace or shutdown. Output already written stays.
    pub fn memory_overflow(&mut self) {
        #[cfg(all(test, feature = "heap-accounting-shadow"))]
        heap_shadow::run(Model::take_hard);
        let tried = with_model(Model::take_hard);
        if tried == 0 {
            return;
        }
        let (file, line) = self.current_location();
        let _ = std::io::Write::flush(&mut self.out);
        eprintln!(
            "Hard memory limit of {} bytes exhausted (tried to allocate {tried} bytes) in {} on line {line}",
            hard_limit(),
            String::from_utf8_lossy(file.as_bytes())
        );
        std::process::exit(137);
    }

    /// `mm_safe_error`: a builtin tripped the limit. PHP's
    /// `VM_FCALL_INTERRUPT_CHECK` reports it as soon as the internal call
    /// returns, with the builtin frame still on the stack for the trace.
    pub fn report_oom_now(&mut self) {
        let Some(tried) = take_overflow() else {
            return;
        };
        // an exiting request has already aborted; its trip cannot report
        if self.bailout {
            return;
        }
        // gh22585: nested allocs during SoapClient::__construct after a prior
        // client call tip as page-align(CHUNK+overhead), not bare CHUNK.
        #[cfg(feature = "ext-soap")]
        let tried = if self.ext.soap_in_client_construct && tried == 2 * 1024 * 1024 {
            let page = real_page();
            (2usize * 1024 * 1024 + 25).div_ceil(page) * page
        } else {
            tried
        };
        // the allocator is out of memory, so unlocked buffered output is dropped
        self.ob_discard_unlocked();
        // handle_delayed_oom / FCALL interrupt: drop any in-flight
        // exception before the Fatal so error_at does not first emit
        // "Warning: Uncaught …" (gh22585 SoapClient bailout).
        self.exception = None;
        crate::metrics::record_oom();
        let msg = format!(
            "Allowed memory size of {} bytes exhausted (tried to allocate {tried} bytes)",
            limit()
        );
        let (file, line) = self.current_location();
        self.oom_unwind = true;
        self.error_at(crate::vm::E::ERROR, &msg, file, line);
        self.oom_unwind = false;
        // reporting allocated more; that trip is not a new error
        let _ = take_overflow();
    }

    /// `mm_delayed_verror`: queue a soft trip from a VM opcode. Ordinary
    /// opcodes have no interrupt check in the hybrid VM, so only a call or the
    /// end of the main script reports it. `before` is the opline that was
    /// executing, not the one the allocator failed inside.
    pub fn queue_delayed_oom_at(&mut self, (file, line): (crate::zval::ZStr, u32)) {
        let Some(tried) = take_overflow() else {
            return;
        };
        if self.bailout || self.delayed_oom.is_some() {
            return;
        }
        self.delayed_oom = Some(DelayedOom {
            tried,
            limit: limit(),
            file,
            line,
        });
    }

    /// `handle_delayed_oom`: report the queued error at a safepoint.
    /// PHP throws an unwind exit first, so the fatal's trace keeps only the
    /// call that reached the interrupt and no user exception handler runs.
    pub fn handle_delayed_oom(&mut self) {
        let Some(oom) = self.delayed_oom.take() else {
            return;
        };
        if self.bailout {
            return;
        }
        // handle_delayed_oom drops the exception in flight before the
        // unwind exit; php_error_cb then discards unlocked output buffers
        self.exception = None;
        self.ob_discard_unlocked();
        crate::metrics::record_oom();
        let msg = format!(
            "Allowed memory size of {} bytes exhausted (tried to allocate {} bytes)",
            oom.limit, oom.tried
        );
        self.oom_unwind = true;
        self.error_at_bytes_dont_bail(
            crate::vm::E::ERROR,
            msg.as_bytes(),
            oom.file.clone(),
            oom.line,
        );
        self.oom_unwind = false;
        // reporting allocated more; that trip is not a new error
        let _ = take_overflow();
        self.bailout = true;
        self.exiting = true;
        self.exit_status = 255;
    }
}

thread_local! {
    static INFALLIBLE: Cell<u32> = const { Cell::new(0) };
}

const FAST_FPM_BIT: u32 = 1 << 31;

/// Opt into skipping per-object heap charges. This can underreport usage
/// and peaks, so the FPM server keeps full accounting enabled. Resetting
/// the request or lowering the limit below 64 MiB clears this override.
pub fn set_fast_fpm_accounting(enabled: bool) {
    HEAP.with(|heap| {
        let depth = &heap.paused;
        let cur = depth.get();
        if enabled {
            depth.set(cur | FAST_FPM_BIT);
        } else {
            depth.set(cur & !FAST_FPM_BIT);
        }
    });
}

/// Compiler arenas use emalloc rather than the fallible runtime helpers.
/// Their soft OOM is deferred, but crossing the hard limit must abort.
pub fn infallible() -> Infallible {
    INFALLIBLE.with(|depth| depth.set(depth.get() + 1));
    Infallible
}

pub struct Infallible;

impl Drop for Infallible {
    fn drop(&mut self) {
        INFALLIBLE.with(|depth| depth.set(depth.get() - 1));
    }
}

/// Stop charging this thread's allocations (and their frees) to the heap.
///
/// PHP parses and compiles in one pass, freeing each statement's AST as it
/// goes, so a file's parse tree never reaches `memory_limit`; this engine
/// keeps the whole tree alive at once, so its bytes are left out of the model.
pub fn pause() -> Pause {
    with_heap(|heap| heap.paused.set(heap.paused.get() + 1));
    Pause
}

pub struct Pause;

impl Drop for Pause {
    fn drop(&mut self) {
        with_heap(|heap| heap.paused.set(heap.paused.get() - 1));
    }
}

#[inline(always)]
fn paused() -> bool {
    with_heap(|heap| heap.paused.get() != 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_page_transitions_match_rounded_page_counts() {
        for charge in [0, 1, 4, 8, 24, 128, MAX_SMALL / SMALL_SCALE, MAX_SMALL] {
            for total in charge..=3 * PAGE {
                assert_eq!(
                    usize::from(small_crosses_page(total, charge)),
                    pages_for(total) - pages_for(total - charge)
                );
            }
        }
    }

    #[test]
    fn object_tail_charge_ends_at_last_strong_even_after_gc_detaches_slots() {
        use crate::class::ClassEntry;
        use crate::object::{Extra, ZObj};
        use crate::zval::Zval;

        let _request = crate::RequestGuard::begin();
        let ce = ClassEntry::shared(ClassEntry::placeholder(0, "charged".into()));
        calibrate();
        for count in [2, 3, 27, 40, 4096] {
            let object =
                ZObj::new_exact_iter(ce.clone(), (0..count).map(|_| Zval::Null), Extra::None);
            let weak = object.downgrade();
            drop(object.props.take_all());
            let before = usage_now();
            drop(object);
            // The observation of physical storage lasts until the last weak.
            // Only small-bin tables beyond two slots carry a separate charge.
            let expected = if matches!(count, 2 | 4096) {
                0
            } else {
                charged(count * size_of::<Zval>(), false)
            };
            assert_eq!(before - usage_now(), expected, "count={count}");
            assert!(weak.upgrade().is_none());
        }
    }

    #[test]
    fn object_tail_ticket_never_truncates_the_request_epoch() {
        let heap = init_heap_accounting();
        heap.epoch.set(u64::from(u32::MAX) + 2);
        let before = heap.snapshot().values;
        assert_eq!(heap.charge_object_tail(48), 0);
        assert_eq!(heap.snapshot().values, before);
    }

    #[test]
    fn tracked_buffer_frees_match_model_across_page_and_size_boundaries() {
        let heap = init_heap_accounting();
        let epoch = heap.request_epoch();
        for raw in [false, true] {
            for size in [
                1,
                136,
                MAX_SMALL - STRING_OVERHEAD,
                MAX_SMALL,
                MAX_SMALL + 8,
            ] {
                let mut model = Model::new();
                model.values[SMALL_BYTES_I] = PAGE - 1;
                model.note_alloc_kind(8, raw, 1.into());
                model.note_reallocation(1.into(), 8, 2.into(), size, raw);
                heap.store(&model);
                heap.note_tracked_buffer_free_on(epoch + 1, 2, size, raw);
                assert_eq!(heap.snapshot().values, model.values);
                heap.note_tracked_buffer_free_on(epoch, 2, size, raw);
                model.note_free_kind(size, raw, 2.into());
                assert_eq!(heap.snapshot().values, model.values);
                assert_eq!(heap.tail.get(), model.tail());
            }
        }
    }

    #[test]
    fn growing_small_buffers_match_model_peaks_pages_and_tail() {
        for raw in [false, true] {
            for free in [0, 1, 8] {
                for used in [PAGE - 1, PAGE, PAGE + 1, 2 * PAGE] {
                    let heap = init_heap_accounting();
                    let mut model = Model::new();
                    model.values[SMALL_BYTES_I] = used;
                    model.values[FREE_PAGES_I] = free;
                    model.values[BASE_I] = 0;
                    model.raise_peaks();
                    heap.store(&model);
                    for (old, from, new, to) in [
                        (1, 64, 2, 128),
                        (2, 128, 2, 129),
                        (2, 129, 3, 2048),
                        (3, 2048, 4, 64),
                        (4, 64, 5, 128),
                        (5, 128, 6, MAX_SMALL + 1),
                    ] {
                        model.note_reallocation(old.into(), from, new.into(), to, raw);
                        heap.note_reallocation_fast(old, from, new, to, raw);
                        let actual = heap.snapshot();
                        assert_eq!(actual.values, model.values);
                        assert_eq!(actual.tail(), model.tail());
                    }
                }
            }
        }
    }

    #[test]
    fn request_reset_retires_owners_and_preserves_nested_pauses() {
        let previous = request_epoch();
        let outer = pause();
        set_fast_fpm_accounting(true);
        let inner = pause();
        reset_request();
        assert_ne!(request_epoch(), previous);
        drop(inner);
        assert!(accounting_paused());
        drop(outer);
        assert!(!accounting_paused());
    }

    #[test]
    fn request_sizes_include_string_overhead() {
        // str_repeat("x", 20 * 1024 * 1024) reports 20971552 in PHP
        assert_eq!(string_allocation_size(20971520), 20971552);
        // a 1 MB string needs 257 pages
        assert_eq!(pages_for(string_allocation_size(1048576)) * PAGE, 1052672);
        assert_eq!(pages_for(string_allocation_size(20971520)), 5121);
    }

    #[test]
    fn real_size_counts_whole_chunks() {
        assert_eq!(real_usage_now(), CHUNK);
    }

    #[test]
    fn reference_sends_reserve_both_header_and_slab_growth() {
        let saved = limit();
        let used = real_usage_now();
        with_model(|model| model.values[LIMIT_I] = used + 2 * CHUNK);
        assert!(!has_reference_headroom());
        with_model(|model| model.values[LIMIT_I] = used + 2 * CHUNK + real_page());
        assert!(has_reference_headroom());
        with_model(|model| model.values[LIMIT_I] = saved);
    }

    /// FPM workers are threads: one worker's live bytes and limit must not be
    /// visible to another, or a concurrent request trips a false memory_limit.
    /// Only LIMIT is asserted here — the allocator keeps changing SMALL_BYTES
    /// on the test thread while the test itself allocates.
    #[test]
    fn counters_are_thread_local() {
        with_model(|model| model.values[LIMIT_I] = 1024);
        let other = std::thread::spawn(|| {
            let limit = limit();
            with_model(|model| model.values[LIMIT_I] = 2048);
            limit
        })
        .join()
        .unwrap();
        assert_eq!(other, usize::MAX);
        assert_eq!(limit(), 1024);
        // The allocator runs on this very thread: leave the limit as we found
        // it so a reused test thread can't inherit a 1 KiB budget.
        with_model(|model| model.values[LIMIT_I] = usize::MAX);
    }
}
