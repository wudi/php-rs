//! `memory_limit` enforcement: a counting global allocator feeding a model of
//! Zend's memory manager (`Zend/zend_alloc.c`).
//!
//! Zend compares the limit against `real_size`: whole 2 MB chunks backing small
//! and large runs, plus page-aligned mappings for huge requests. The counters
//! here reproduce that shape, so `memory_get_usage()`, `memory_get_usage(true)`
//! and the fatal error's "(tried to allocate N bytes)" land in the reference's
//! units.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::OnceLock;
use std::sync::atomic::{Ordering, Ordering::Relaxed};

/// Zend's heap is per process; php-rs's FPM uses threads, so each worker needs
/// its own set of counters. A `static Counter` keeps the existing call syntax
/// while reading a thread-local slot, so a request never sees another worker's
/// live bytes. The global allocator still runs on every thread; its `pause()`
/// flag is already thread-local.
#[derive(Clone, Copy)]
struct Counter(usize);

thread_local! {
    static COUNTERS: [Cell<usize>; N] = const {
        [
            Cell::new(0),         // SMALL_BYTES_I
            Cell::new(0),         // LARGE_PAGES_I
            Cell::new(0),         // HUGE_BYTES_I
            Cell::new(0),         // CHUNKS_I
            Cell::new(0),         // FREE_PAGES_I
            Cell::new(0),         // TAIL_FREE_I
            Cell::new(0),         // TAIL_PTR_I
            Cell::new(0),         // PEAK_I
            Cell::new(0),         // REAL_PEAK_I
            Cell::new(usize::MAX),// LIMIT_I
            Cell::new(0),         // OVERFLOW_I
            Cell::new(0),         // HARD_TRIED_I
            Cell::new(REF_BASE),  // BASE_I
            Cell::new(CHUNK),     // BASE_REAL_I
            Cell::new(0),         // VM_PENDING_I
        ]
    };
}

impl Counter {
    #[inline(always)]
    fn load(&self, _: Ordering) -> usize {
        COUNTERS.with(|c| c[self.0].get())
    }
    #[inline(always)]
    fn store(&self, n: usize, _: Ordering) {
        COUNTERS.with(|c| c[self.0].set(n));
    }
    #[inline(always)]
    fn fetch_add(&self, n: usize, _: Ordering) -> usize {
        COUNTERS.with(|c| {
            let cell = &c[self.0];
            let old = cell.get();
            cell.set(old.wrapping_add(n));
            old
        })
    }
    #[inline(always)]
    fn swap(&self, n: usize, _: Ordering) -> usize {
        COUNTERS.with(|c| c[self.0].replace(n))
    }
}

const SMALL_BYTES_I: usize = 0;
const LARGE_PAGES_I: usize = 1;
const HUGE_BYTES_I: usize = 2;
const CHUNKS_I: usize = 3;
const FREE_PAGES_I: usize = 4;
const TAIL_FREE_I: usize = 5;
const TAIL_PTR_I: usize = 6;
const PEAK_I: usize = 7;
const REAL_PEAK_I: usize = 8;
const LIMIT_I: usize = 9;
const OVERFLOW_I: usize = 10;
const HARD_TRIED_I: usize = 11;
const BASE_I: usize = 12;
const BASE_REAL_I: usize = 13;
const VM_PENDING_I: usize = 14;
const N: usize = 15;

/// Bitmask flags stored in `COUNTERS[VM_PENDING_I]` so `Vm::run_ops` checks
/// both queued destructors and memory overflow with a single TLS load per op.
pub const PENDING_DTORS: usize = 1 << 0;
pub const PENDING_OVERFLOW: usize = 1 << 1;

const PAGE: usize = 4096;
const CHUNK: usize = 2 * 1024 * 1024;
/// Usable pages in a chunk (the first page holds the chunk header).
const CHUNK_PAGES: usize = CHUNK / PAGE - 1;
const MAX_SMALL: usize = 3072;
/// `ZEND_MM_MAX_LARGE_SIZE`: bigger requests are mapped outside the chunks.
const MAX_LARGE: usize = CHUNK - PAGE;
/// `REAL_PAGE_SIZE`, the granularity of a huge mapping. `start_memory_manager`
/// sets it from the system page size, which is 16 KiB on Apple Silicon.
fn real_page() -> usize {
    static PAGE_SIZE: OnceLock<usize> = OnceLock::new();
    *PAGE_SIZE.get_or_init(|| {
        let n = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
        if n > 0 { n as usize } else { PAGE }
    })
}
/// The `zend_string` header plus its NUL: overhead PHP pays per allocation and
/// a Rust `Vec` does not. Keeps the reported allocation sizes aligned with the
/// reference.
const ZEND_OVERHEAD: usize = 25;
/// A zval and a hash slot cost this engine about twice what Zend's do (a
/// 100k-element int-keyed array measures 4.2 MB here against 2.1 MB in the
/// reference), so bin-sized allocations are charged at half their request to
/// keep the counter — and the point where the limit trips — in PHP's units.
/// Large and huge requests are real payload and are charged in full.
const SMALL_SCALE: usize = 2;

/// Live bytes in bin-sized allocations (`heap->size` terms).
static SMALL_BYTES: Counter = Counter(SMALL_BYTES_I);
/// Live pages handed out for large runs.
static LARGE_PAGES: Counter = Counter(LARGE_PAGES_I);
/// Live huge mappings, already page-aligned.
static HUGE_BYTES: Counter = Counter(HUGE_BYTES_I);
/// Chunks mapped so far (`real_size / ZEND_MM_CHUNK_SIZE`).
static CHUNKS: Counter = Counter(CHUNKS_I);
/// Free pages in the newest chunk.
static FREE_PAGES: Counter = Counter(FREE_PAGES_I);
/// Pages free right after the tail block (Zend extends a large run into them
/// instead of moving it: `zend_mm_realloc_heap`).
static TAIL_FREE: Counter = Counter(TAIL_FREE_I);
/// The allocation currently at the tail of the newest chunk, if any.
static TAIL_PTR: Counter = Counter(TAIL_PTR_I);
static PEAK: Counter = Counter(PEAK_I);
static REAL_PEAK: Counter = Counter(REAL_PEAK_I);
/// The configured limit; `usize::MAX` is `memory_limit = -1`.
static LIMIT: Counter = Counter(LIMIT_I);
/// The size of the first request that exceeded the limit, 0 if none
/// (`zend_mm_safe_error` reports it, then bails out).
static OVERFLOW: Counter = Counter(OVERFLOW_I);
/// The first non-fallible request past the hard limit: Zend aborts at once.
static HARD_TRIED: Counter = Counter(HARD_TRIED_I);

#[inline]
fn align(x: usize, a: usize) -> usize {
    (x + a - 1) & !(a - 1)
}

/// `ZEND_MM_ALIGNED_SIZE_EX`: a huge request whose rounding wraps size_t is
/// an integer-overflow fatal, not an allocation.
#[inline]
fn align_checked(x: usize, a: usize) -> Option<usize> {
    x.checked_add(a - 1).map(|n| n & !(a - 1))
}

/// The request size Zend's allocator would have seen for this block. `raw`
/// marks `emalloc` calls (output buffers, smart_str payloads) that carry no
/// `zend_string` header.
#[inline]
fn zend_size_kind(n: usize, raw: bool) -> usize {
    if raw { align(n, 8) } else { zend_size(n) }
}

/// The request size Zend's allocator would have seen for this block.
#[inline]
fn zend_size(n: usize) -> usize {
    align(n + ZEND_OVERHEAD, 8)
}

#[inline]
fn pages_for(bytes: usize) -> usize {
    bytes.div_ceil(PAGE)
}

/// What `php -n` reports for an empty script (`memory_get_usage()`), i.e.
/// Zend's startup heap.
const REF_BASE: usize = 489_000;
/// Pages of the first chunk Zend's startup heap occupies: the chunk header,
/// the bins and the small runs. The byte counter above cannot express this
/// (bins round every request up to a class size), yet it decides where a large
/// run can still grow, so it is modelled separately.
const REF_BASE_PAGES: usize = 164;

/// The interpreter holds far more live memory than a started PHP process; the
/// counters are rebased on this at startup so the reported figures and the
/// limit share the reference's units. See `calibrate`.
static BASE: Counter = Counter(BASE_I);
static BASE_REAL: Counter = Counter(BASE_REAL_I);

#[inline]
fn usage_raw() -> usize {
    SMALL_BYTES.load(Relaxed) + LARGE_PAGES.load(Relaxed) * PAGE + HUGE_BYTES.load(Relaxed)
}

#[inline]
fn real_raw() -> usize {
    CHUNKS.load(Relaxed).max(1) * CHUNK + HUGE_BYTES.load(Relaxed)
}

/// `memory_get_usage()`: bytes held, rebased onto the reference's heap.
#[inline]
fn usage() -> usize {
    usage_raw().saturating_sub(BASE.load(Relaxed)) + REF_BASE
}

/// `memory_get_usage(true)`.
#[inline]
fn real_usage() -> usize {
    real_raw().saturating_sub(BASE_REAL.load(Relaxed)) + CHUNK
}

/// Rebase the counters on the interpreter's own startup footprint so the limit
/// and `memory_get_usage()` are comparable with the reference. Called once the
/// engine is initialized.
pub fn calibrate() {
    BASE.store(usage_raw(), Relaxed);
    BASE_REAL.store(real_raw(), Relaxed);
    FREE_PAGES.store(CHUNK_PAGES.saturating_sub(REF_BASE_PAGES), Relaxed);
    TAIL_FREE.store(CHUNK_PAGES.saturating_sub(REF_BASE_PAGES), Relaxed);
    PEAK.store(usage(), Relaxed);
    REAL_PEAK.store(real_usage(), Relaxed);
}

/// Request-owned usage to preserve while excluding compiler bookkeeping.
pub(crate) struct UsageSnapshot {
    usage: usize,
    real: usize,
    peak: usize,
    real_peak: usize,
}

pub(crate) fn snapshot_usage() -> UsageSnapshot {
    UsageSnapshot {
        usage: usage(),
        real: real_usage(),
        peak: peak_usage(),
        real_peak: peak_real_usage(),
    }
}

/// Exclude compiler setup while retaining allocations made by request hooks.
pub(crate) fn calibrate_preserving(live: UsageSnapshot) {
    calibrate();
    BASE.store(
        BASE.load(Relaxed)
            .saturating_sub(live.usage.saturating_sub(REF_BASE)),
        Relaxed,
    );
    BASE_REAL.store(
        BASE_REAL
            .load(Relaxed)
            .saturating_sub(live.real.saturating_sub(CHUNK)),
        Relaxed,
    );
    PEAK.store(live.peak.max(usage()), Relaxed);
    REAL_PEAK.store(live.real_peak.max(real_usage()), Relaxed);
}

fn raise_peaks() {
    let u = usage();
    if u > PEAK.load(Relaxed) {
        PEAK.store(u, Relaxed);
    }
    let r = real_usage();
    if r > REAL_PEAK.load(Relaxed) {
        REAL_PEAK.store(r, Relaxed);
    }
}

fn record_overflow(tried: usize) {
    if INFALLIBLE.with(|depth| depth.get() != 0) {
        record_hard(tried);
    }
    // the first failing request is the one Zend reports
    if OVERFLOW.load(Relaxed) == 0 {
        OVERFLOW.store(tried, Relaxed);
        COUNTERS.with(|c| {
            let cell = &c[VM_PENDING_I];
            cell.set(cell.get() | PENDING_OVERFLOW);
        });
    }
}

/// `zend_mm_update_hard_limit`: twice the limit, or limit + 1G above 1G.
fn hard_limit() -> usize {
    let lim = LIMIT.load(Relaxed);
    let g = 1024 * 1024 * 1024;
    if lim > g {
        lim.saturating_add(g)
    } else {
        lim.saturating_mul(2)
    }
    .min(isize::MAX as usize)
}

/// `zend_mm_check_limit`: only a non-fallible allocation past the remaining
/// hard budget aborts, and fallible allocations (strings, arrays, streams)
/// get the delayed soft error instead.
fn record_hard(request: usize) {
    if request > hard_limit().saturating_sub(real_usage()) {
        HARD_TRIED.store(request, Relaxed);
    }
}

/// Take `pages` from the newest chunk, mapping a new one when it has no room —
/// which is exactly where Zend checks the limit (zend_alloc.c:1038).
fn take_pages(pages: usize) {
    let free = FREE_PAGES.load(Relaxed);
    if pages <= free {
        FREE_PAGES.store(free - pages, Relaxed);
    } else {
        // Zend needs a whole new chunk: the limit check, which is against the
        // chunk size (zend_mm_chunk_alloc_int), whatever the request was
        if CHUNK > LIMIT.load(Relaxed).saturating_sub(real_usage()) {
            record_overflow(CHUNK);
        }
        CHUNKS.fetch_add(1, Relaxed);
        FREE_PAGES.store(CHUNK_PAGES.saturating_sub(pages), Relaxed);
    }
}

/// Saturating `sub` on a counter: frees never wrap it negative. Counters are
/// thread-local, so no CAS is needed.
fn sub(counter: &Counter, bytes: usize) {
    counter.store(counter.load(Relaxed).saturating_sub(bytes), Relaxed);
}

/// Account a live allocation of `n` bytes.
pub fn note_alloc(n: usize) {
    note_alloc_kind(n, false, 0);
}

fn note_alloc_kind(n: usize, raw: bool, ptr: usize) {
    let req = zend_size_kind(n, raw);
    if req > MAX_LARGE {
        // huge: a page-aligned mapping, checked against the whole limit
        let mapped = align(req, real_page());
        if mapped > LIMIT.load(Relaxed).saturating_sub(real_usage()) {
            record_overflow(mapped);
        }
        HUGE_BYTES.fetch_add(mapped, Relaxed);
        TAIL_PTR.store(0, Relaxed);
    } else if req > MAX_SMALL {
        // large run: whole pages from the chunk, Zend's check on a new chunk
        let pages = pages_for(req);
        LARGE_PAGES.fetch_add(pages, Relaxed);
        let free = FREE_PAGES.load(Relaxed);
        let rest = if pages <= free {
            FREE_PAGES.store(free - pages, Relaxed);
            free - pages
        } else {
            if CHUNK > LIMIT.load(Relaxed).saturating_sub(real_usage()) {
                record_overflow(CHUNK);
            }
            CHUNKS.fetch_add(1, Relaxed);
            let rest = CHUNK_PAGES.saturating_sub(pages);
            FREE_PAGES.store(rest, Relaxed);
            rest
        };
        // The first large run sits at the end of the used pages, with all the
        // free pages after it: `zend_mm_realloc_heap` extends into exactly
        // those. Later runs first reuse freed gaps below it.
        if TAIL_PTR.load(Relaxed) == 0 {
            TAIL_FREE.store(rest, Relaxed);
            TAIL_PTR.store(ptr, Relaxed);
        }
    } else {
        // bin-sized blocks share pages: Zend grabs a new page run whenever the
        // bins run out, and that is where the limit is checked
        let ch = req.div_ceil(SMALL_SCALE);
        let mut grew_chunk = false;
        COUNTERS.with(|c| {
            let before = c[SMALL_BYTES_I].get();
            let after = before + ch;
            c[SMALL_BYTES_I].set(after);
            let pages = pages_for(after) - pages_for(before);
            if pages > 0 {
                let free = c[FREE_PAGES_I].get();
                if pages <= free {
                    c[FREE_PAGES_I].set(free - pages);
                } else {
                    grew_chunk = true;
                }
            }
            let raw_u = after + c[LARGE_PAGES_I].get() * PAGE + c[HUGE_BYTES_I].get();
            let u = raw_u.saturating_sub(c[BASE_I].get()) + REF_BASE;
            if u > c[PEAK_I].get() {
                c[PEAK_I].set(u);
            }
        });
        if grew_chunk {
            take_pages(1);
            raise_peaks();
        }
        return;
    }
    raise_peaks();
}

/// `safe_emalloc(nmemb, size, offset)`: a request the Rust side never makes, so
/// only the limit is checked. `request` is the figure Zend would print.
/// Returns true when the request trips the limit.
pub fn demand(request: usize) -> bool {
    demand_impl(request, false)
}

/// A plain `emalloc` (fgetcsv's line buffer): unlike the fallible string and
/// array helpers, this is non-fallible and reaches the hard-limit abort.
pub fn demand_infallible(request: usize) -> bool {
    demand_impl(request, true)
}

fn demand_impl(request: usize, infallible: bool) -> bool {
    // Zend checks the page-aligned mapping for a huge request and the whole
    // chunk for a large one (zend_mm_alloc_huge / zend_mm_chunk_alloc)
    if request > MAX_LARGE {
        let Some(tried) = align_checked(request, real_page()) else {
            // zend_mm_alloc_huge: size_t overflow is a delayed fatal with
            // the unrounded request, not a mapping attempt
            if infallible {
                HARD_TRIED.store(request, Relaxed);
            }
            record_overflow(request);
            return true;
        };
        if tried > LIMIT.load(Relaxed).saturating_sub(real_usage()) {
            if infallible {
                record_hard(tried);
            }
            record_overflow(tried);
            return true;
        }
        return false;
    }
    if request > MAX_SMALL && CHUNK > LIMIT.load(Relaxed).saturating_sub(real_usage()) {
        if infallible {
            record_hard(CHUNK);
        }
        record_overflow(CHUNK);
        return true;
    }
    false
}

/// Check a fallible raw allocation Zend does before a Rust `Vec` grows. The
/// request is a plain `emalloc` size (`ZEND_MM_ALIGNED_SIZE` is applied by the
/// allocator), so the limit error quotes the rounded mapping for huge blocks.
pub fn demand_raw(request: usize) -> bool {
    if request > MAX_LARGE {
        return match align_checked(align(request, 8), real_page()) {
            Some(mapped) if mapped <= LIMIT.load(Relaxed).saturating_sub(real_usage()) => false,
            Some(mapped) => {
                record_overflow(mapped);
                true
            }
            None => {
                record_overflow(request);
                true
            }
        };
    }
    if request > MAX_SMALL && CHUNK > LIMIT.load(Relaxed).saturating_sub(real_usage()) {
        record_overflow(CHUNK);
        return true;
    }
    false
}

/// `safe_emalloc` for a string payload: only a *huge* request (mapped outside
/// the chunks) is checked up front with the request figure. A large run's own
/// allocation reports the page run it needed, which is what Zend prints.
pub fn demand_string(request: usize) -> bool {
    if request <= MAX_LARGE {
        return false;
    }
    demand(request)
}

/// Account a freed allocation of `n` bytes. Pages return to the newest chunk,
/// so fragmentation across chunks is not modelled.
pub fn note_free(n: usize) {
    note_free_kind(n, false, 0);
}

fn note_free_kind(n: usize, raw: bool, ptr: usize) {
    let req = zend_size_kind(n, raw);
    if req > MAX_LARGE {
        sub(&HUGE_BYTES, align(req, real_page()));
    } else if req > MAX_SMALL {
        let pages = pages_for(req);
        sub(&LARGE_PAGES, pages);
        FREE_PAGES.fetch_add(pages, Relaxed);
    } else {
        let ch = req.div_ceil(SMALL_SCALE);
        COUNTERS.with(|c| {
            let before = c[SMALL_BYTES_I].get();
            if ch > before {
                c[SMALL_BYTES_I].set(0);
            } else {
                let after = before - ch;
                c[SMALL_BYTES_I].set(after);
                let freed_pages = pages_for(before) - pages_for(after);
                if freed_pages > 0 {
                    c[FREE_PAGES_I].set(c[FREE_PAGES_I].get().wrapping_add(freed_pages));
                }
            }
        });
        return;
    }
    if ptr != 0 && TAIL_PTR.load(Relaxed) == ptr {
        TAIL_PTR.store(0, Relaxed);
    }
}

/// Account a realloc that grew: Zend first tries to extend a large run into
/// the free pages after it (`zend_mm_realloc_heap`), and a huge block grows by
/// its delta only (`zend_mm_realloc_huge`). Returns true when it stayed put.
fn note_grow(old_ptr: usize, old_n: usize, new_n: usize, raw: bool, new_ptr: usize) -> bool {
    let old_req = zend_size_kind(old_n, raw);
    let new_req = zend_size_kind(new_n, raw);
    let free_budget = || LIMIT.load(Relaxed).saturating_sub(real_usage());
    if old_req > MAX_LARGE {
        // huge -> huge: the delta is what the limit is checked against
        let old_mapped = align(old_req, real_page());
        let new_mapped = align(new_req, real_page());
        if new_mapped <= old_mapped {
            // The payload grew within the existing mapping. Falling through
            // would charge a second complete mapping before freeing this one.
            return true;
        }
        if new_mapped - old_mapped > free_budget() {
            record_overflow(new_mapped - old_mapped);
        } else {
            HUGE_BYTES.fetch_add(new_mapped - old_mapped, Relaxed);
        }
        raise_peaks();
        return true;
    }
    if new_req > MAX_LARGE {
        // large -> huge: zend_mm_realloc_slow allocates the new huge block
        // before freeing the old run, so the whole mapping is checked
        let old_pages = pages_for(old_req);
        let new_mapped = align(new_req, real_page());
        if new_mapped > free_budget() {
            record_overflow(new_mapped);
        } else {
            HUGE_BYTES.fetch_add(new_mapped, Relaxed);
            sub(&LARGE_PAGES, old_pages);
            FREE_PAGES.fetch_add(old_pages, Relaxed);
        }
        TAIL_PTR.store(0, Relaxed);
        raise_peaks();
        return true;
    }
    if old_req > MAX_SMALL
        && new_req > MAX_SMALL
        && old_ptr != 0
        && old_ptr == TAIL_PTR.load(Relaxed)
    {
        let old_pages = pages_for(old_req);
        let new_pages = pages_for(new_req);
        let delta = new_pages.saturating_sub(old_pages);
        if new_pages > old_pages
            && delta <= TAIL_FREE.load(Relaxed)
            && delta <= FREE_PAGES.load(Relaxed)
        {
            LARGE_PAGES.fetch_add(delta, Relaxed);
            sub(&FREE_PAGES, delta);
            sub(&TAIL_FREE, delta);
            TAIL_PTR.store(new_ptr, Relaxed);
            raise_peaks();
            return true;
        }
    }
    false
}

/// `memory_get_usage()`.
pub fn usage_now() -> usize {
    usage()
}

/// `memory_get_usage(true)`.
pub fn real_usage_now() -> usize {
    real_usage()
}

pub fn peak_usage() -> usize {
    PEAK.load(Relaxed).max(usage())
}

pub fn peak_real_usage() -> usize {
    REAL_PEAK.load(Relaxed).max(real_usage())
}

pub fn reset_peak() {
    PEAK.store(usage(), Relaxed);
    REAL_PEAK.store(real_usage(), Relaxed);
}

pub fn limit() -> usize {
    LIMIT.load(Relaxed)
}

/// `zend_set_memory_limit`: lowering below the live heap fails (Zend first
/// frees its cached chunks, which this model does not keep).
pub fn set_limit(v: usize) -> bool {
    if v >= real_usage() {
        LIMIT.store(v, Relaxed);
        true
    } else {
        false
    }
}

/// A new request in the same process (the cli-server pool): Zend swaps in a
/// fresh heap at request activation, so the live counters and any pending
/// overflow start from zero and `memory_limit` applies again.
pub fn reset_request() {
    SMALL_BYTES.store(0, Relaxed);
    LARGE_PAGES.store(0, Relaxed);
    HUGE_BYTES.store(0, Relaxed);
    CHUNKS.store(1, Relaxed);
    FREE_PAGES.store(CHUNK_PAGES, Relaxed);
    TAIL_FREE.store(CHUNK_PAGES, Relaxed);
    TAIL_PTR.store(0, Relaxed);
    OVERFLOW.store(0, Relaxed);
    HARD_TRIED.store(0, Relaxed);
    LIMIT.store(usize::MAX, Relaxed);
    COUNTERS.with(|c| {
        let cell = &c[VM_PENDING_I];
        cell.set(cell.get() & !PENDING_OVERFLOW);
    });
}

/// The size of the request that tripped the limit, once. The soft error is
/// delayed until the VM leaves the script or starts another PHP call, so the
/// later opcode that reports it uses the allocator's original location.
pub fn take_overflow() -> Option<usize> {
    COUNTERS.with(|c| {
        let cell = &c[VM_PENDING_I];
        cell.set(cell.get() & !PENDING_OVERFLOW);
    });
    match OVERFLOW.swap(0, Relaxed) {
        0 => None,
        n => Some(n),
    }
}

#[inline(always)]
pub fn overflow_pending() -> bool {
    OVERFLOW.load(Relaxed) != 0
}

#[inline(always)]
pub fn vm_pending() -> usize {
    COUNTERS.with(|c| c[VM_PENDING_I].get())
}

/// Raw pointer to the current thread's `VM_PENDING` cell so `Vm::run_ops` can
/// hoist the TLS lookup (`_tlv_get_addr`) once per frame instead of per opcode.
#[inline(always)]
pub fn vm_pending_cell_ptr() -> *const Cell<usize> {
    COUNTERS.with(|c| &c[VM_PENDING_I] as *const Cell<usize>)
}

#[inline]
pub fn set_dtor_pending(pending: bool) {
    let _ = COUNTERS.try_with(|c| {
        let cell = &c[VM_PENDING_I];
        if pending {
            cell.set(cell.get() | PENDING_DTORS);
        } else {
            cell.set(cell.get() & !PENDING_DTORS);
        }
    });
}

/// The first soft trip, with the file/line and limit captured when it
/// happened (`EG(delayed_oom)`: Zend stores the error in the heap, then an
/// interrupt reports it after the allocating opcode has finished).
#[derive(Clone)]
pub struct DelayedOom {
    pub tried: usize,
    pub limit: usize,
    pub file: crate::zval::ZStr,
    pub line: u32,
}

impl crate::vm::Vm {
    /// `zend_mm_hard_limit_error`: fprintf(stderr) then _exit(137), with no
    /// error handling, trace or shutdown. Output already written stays.
    pub fn memory_overflow(&mut self) {
        let tried = HARD_TRIED.swap(0, Relaxed);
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

    /// `zend_mm_safe_error`: a builtin tripped the limit. Zend's
    /// `ZEND_VM_FCALL_INTERRUPT_CHECK` reports it as soon as the internal call
    /// returns, with the builtin frame still on the stack for the trace.
    pub fn report_oom_now(&mut self) {
        let Some(tried) = take_overflow() else {
            return;
        };
        // an exiting request has already aborted; its trip cannot report
        if self.bailout {
            return;
        }
        // the allocator is out of memory, so buffered output is dropped
        self.ob_discard_all();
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

    /// `zend_mm_delayed_verror`: queue a soft trip from a VM opcode. Ordinary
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

    /// `zend_handle_delayed_oom`: report the queued error at a safepoint.
    /// Zend throws an unwind exit first, so the fatal's trace keeps only the
    /// call that reached the interrupt and no user exception handler runs.
    pub fn handle_delayed_oom(&mut self) {
        let Some(oom) = self.delayed_oom.take() else {
            return;
        };
        if self.bailout {
            return;
        }
        // zend_handle_delayed_oom drops the exception in flight before the
        // unwind exit; php_error_cb then discards unlocked output buffers
        self.exception = None;
        if !self.ob_running {
            self.ob_discard_all();
        }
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
    /// Depth of the `pause` guards on this thread.
    static PAUSED: Cell<u32> = const { Cell::new(0) };
    /// The next allocation is a raw `emalloc` block.
    static UNTRACKED_MEASURE: Cell<Option<isize>> = const { Cell::new(None) };
    static RAW_NEXT: Cell<bool> = const { Cell::new(false) };
    static INFALLIBLE: Cell<u32> = const { Cell::new(0) };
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

/// Charge the next allocation on this thread as a raw `emalloc` block (an
/// output buffer), which carries no `zend_string` header.
pub fn raw_next() {
    RAW_NEXT.with(|f| f.set(true));
}

#[inline]
fn take_raw() -> bool {
    RAW_NEXT.with(|f| f.replace(false))
}

/// What the word before the payload records: how to charge the block.
const TAG_NONE: usize = 0;
const TAG_STRING: usize = 1;
const TAG_RAW: usize = 2;

/// Stop charging this thread's allocations (and their frees) to the heap.
///
/// Zend parses and compiles in one pass, freeing each statement's AST as it
/// goes, so a file's parse tree never reaches `memory_limit`; this engine
/// keeps the whole tree alive at once, so its bytes are left out of the model.
pub fn pause() -> Pause {
    PAUSED.with(|p| p.set(p.get() + 1));
    Pause
}

pub struct Pause;

impl Drop for Pause {
    fn drop(&mut self) {
        PAUSED.with(|p| p.set(p.get() - 1));
    }
}

#[inline]
fn paused() -> bool {
    PAUSED.with(|p| p.get() != 0)
}

/// Measure a newly built, self-contained allocation tree outside the PHP
/// heap. The closure must not free allocations owned before it was called.
/// Temporary parser allocations cancel out, leaving the retained AST size.
/// This is used only on a source-cache miss, never during VM execution.
pub(crate) fn measure_untracked<T>(build: impl FnOnce() -> T) -> (T, usize) {
    struct Restore(Option<isize>);
    impl Drop for Restore {
        fn drop(&mut self) {
            UNTRACKED_MEASURE.with(|m| m.set(self.0));
        }
    }
    let _pause = pause();
    let _restore = Restore(UNTRACKED_MEASURE.with(|m| m.replace(Some(0))));
    let result = build();
    let bytes = UNTRACKED_MEASURE.with(|m| m.get().unwrap_or(0).max(0) as usize);
    (result, bytes)
}

#[inline]
fn measure_untracked_delta(delta: isize) {
    UNTRACKED_MEASURE.with(|m| {
        if let Some(bytes) = m.get() {
            m.set(Some(bytes.saturating_add(delta)));
        }
    });
}

/// Offset from an allocation's base to the pointer handed out: the tracked
/// flag lives in the first word. One alignment unit keeps `l.align()`.
#[inline]
fn header(align: usize) -> usize {
    align.max(16)
}

/// Count every allocation so the VM can enforce `memory_limit`.
pub struct Counting;

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        let h = header(l.align());
        let layout = unsafe { Layout::from_size_align_unchecked(l.size().max(1) + h, h) };
        let p = unsafe { System.alloc(layout) };
        if p.is_null() {
            return p;
        }
        let tag = if paused() {
            TAG_NONE
        } else if take_raw() {
            TAG_RAW
        } else {
            TAG_STRING
        };
        unsafe { (p as *mut usize).write(tag) };
        if tag != TAG_NONE {
            note_alloc_kind(l.size(), tag == TAG_RAW, p as usize + h);
        } else {
            measure_untracked_delta(layout.size() as isize);
        }
        unsafe { p.add(h) }
    }

    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        let h = header(l.align());
        let layout = unsafe { Layout::from_size_align_unchecked(l.size().max(1) + h, h) };
        let p = unsafe { System.alloc_zeroed(layout) };
        if p.is_null() {
            return p;
        }
        let tag = if paused() {
            TAG_NONE
        } else if take_raw() {
            TAG_RAW
        } else {
            TAG_STRING
        };
        unsafe { (p as *mut usize).write(tag) };
        if tag != TAG_NONE {
            note_alloc_kind(l.size(), tag == TAG_RAW, p as usize + h);
        } else {
            measure_untracked_delta(layout.size() as isize);
        }
        unsafe { p.add(h) }
    }

    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        let h = header(l.align());
        let base = unsafe { p.sub(h) };
        let tag = unsafe { (base as *const usize).read() };
        let layout = unsafe { Layout::from_size_align_unchecked(l.size().max(1) + h, h) };
        unsafe { System.dealloc(base, layout) };
        if tag != TAG_NONE {
            note_free_kind(l.size(), tag == TAG_RAW, p as usize);
        } else {
            measure_untracked_delta(-(layout.size() as isize));
        }
    }

    unsafe fn realloc(&self, p: *mut u8, l: Layout, new_size: usize) -> *mut u8 {
        let h = header(l.align());
        let base = unsafe { p.sub(h) };
        let tag = unsafe { (base as *const usize).read() };
        let old = unsafe { Layout::from_size_align_unchecked(l.size().max(1) + h, h) };
        let layout = unsafe { Layout::from_size_align_unchecked(new_size.max(1) + h, h) };
        let q = unsafe { System.alloc(layout) };
        if q.is_null() {
            return q;
        }
        unsafe { std::ptr::copy_nonoverlapping(p, q.add(h), l.size().min(new_size)) };
        unsafe { System.dealloc(base, old) };
        if tag != TAG_NONE {
            let raw = tag == TAG_RAW;
            let qu = q as usize + h;
            if new_size == l.size() {
                note_free_kind(l.size(), raw, p as usize);
                note_alloc_kind(new_size, raw, qu);
            } else if new_size > l.size() {
                if !note_grow(p as usize, l.size(), new_size, raw, qu) {
                    // the old block stays live while the new one is placed
                    note_alloc_kind(new_size, raw, qu);
                    note_free_kind(l.size(), raw, p as usize);
                    // the moved block becomes the top of the used pages
                    TAIL_PTR.store(qu, Relaxed);
                    TAIL_FREE.store(FREE_PAGES.load(Relaxed), Relaxed);
                }
            } else {
                note_free_kind(l.size(), raw, p as usize);
                note_alloc_kind(new_size, raw, q as usize + h);
            }
        }
        if tag == TAG_NONE {
            measure_untracked_delta(layout.size() as isize - old.size() as isize);
        }
        unsafe { (q as *mut usize).write(tag) };
        unsafe { q.add(h) }
    }
}

#[global_allocator]
static ALLOC: Counting = Counting;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn untracked_measure_counts_retained_allocations_not_temporaries() {
        let (retained, bytes) = measure_untracked(|| {
            let mut temporary = vec![0u8; 8192];
            temporary.resize(16384, 1);
            std::hint::black_box(&temporary);
            let retained = vec![1u8; 64];
            drop(temporary);
            retained
        });
        assert_eq!(bytes, retained.capacity() + header(1));
        assert!(UNTRACKED_MEASURE.with(|m| m.get().is_none()));
        drop(retained);
    }

    #[test]
    fn request_sizes_match_zend() {
        // str_repeat("x", 20 * 1024 * 1024) reports 20971552 in Zend
        assert_eq!(zend_size(20971520), 20971552);
        // a 1 MB zend_string needs 257 pages
        assert_eq!(pages_for(zend_size(1048576)) * PAGE, 1052672);
        assert_eq!(pages_for(zend_size(20971520)), 5121);
    }

    #[test]
    fn real_size_counts_whole_chunks() {
        assert_eq!(real_usage(), CHUNK);
    }

    /// FPM workers are threads: one worker's live bytes and limit must not be
    /// visible to another, or a concurrent request trips a false memory_limit.
    /// Only LIMIT is asserted here — the allocator keeps changing SMALL_BYTES
    /// on the test thread while the test itself allocates.
    #[test]
    fn counters_are_thread_local() {
        LIMIT.store(1024, Relaxed);
        let other = std::thread::spawn(|| {
            let limit = LIMIT.load(Relaxed);
            LIMIT.store(2048, Relaxed);
            limit
        })
        .join()
        .unwrap();
        assert_eq!(other, usize::MAX);
        assert_eq!(LIMIT.load(Relaxed), 1024);
        // The allocator runs on this very thread: leave the limit as we found
        // it so a reused test thread can't inherit a 1 KiB budget.
        LIMIT.store(usize::MAX, Relaxed);
    }
}
