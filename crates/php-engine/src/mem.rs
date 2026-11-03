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
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

const PAGE: usize = 4096;
const CHUNK: usize = 2 * 1024 * 1024;
/// Usable pages in a chunk (the first page holds the chunk header).
const CHUNK_PAGES: usize = CHUNK / PAGE - 1;
const MAX_SMALL: usize = 3072;
/// `ZEND_MM_MAX_LARGE_SIZE`: bigger requests are mapped outside the chunks.
const MAX_LARGE: usize = CHUNK - PAGE;
/// `REAL_PAGE_SIZE`, the granularity of a huge mapping.
const REAL_PAGE: usize = 16384;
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
static SMALL_BYTES: AtomicUsize = AtomicUsize::new(0);
/// Live pages handed out for large runs.
static LARGE_PAGES: AtomicUsize = AtomicUsize::new(0);
/// Live huge mappings, already page-aligned.
static HUGE_BYTES: AtomicUsize = AtomicUsize::new(0);
/// Chunks mapped so far (`real_size / ZEND_MM_CHUNK_SIZE`).
static CHUNKS: AtomicUsize = AtomicUsize::new(0);
/// Free pages in the newest chunk.
static FREE_PAGES: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);
static REAL_PEAK: AtomicUsize = AtomicUsize::new(0);
/// The configured limit; `usize::MAX` is `memory_limit = -1`.
static LIMIT: AtomicUsize = AtomicUsize::new(usize::MAX);
/// The size of the first request that exceeded the limit, 0 if none
/// (`zend_mm_safe_error` reports it, then bails out).
static OVERFLOW: AtomicUsize = AtomicUsize::new(0);

#[inline]
fn align(x: usize, a: usize) -> usize {
    (x + a - 1) & !(a - 1)
}

/// The request size Zend's allocator would have seen for this block.
#[inline]
fn zend_size(n: usize) -> usize {
    align(n + ZEND_OVERHEAD, 8)
}

/// The bytes this allocation contributes to the heap counters.
#[inline]
fn charged(n: usize) -> usize {
    let req = zend_size(n);
    if req > MAX_SMALL {
        req
    } else {
        req.div_ceil(SMALL_SCALE)
    }
}

#[inline]
fn pages_for(bytes: usize) -> usize {
    bytes.div_ceil(PAGE)
}

/// What `php -n` reports for an empty script (`memory_get_usage()`), i.e.
/// Zend's startup heap.
const REF_BASE: usize = 489_000;

/// The interpreter holds far more live memory than a started PHP process; the
/// counters are rebased on this at startup so the reported figures and the
/// limit share the reference's units. See `calibrate`.
static BASE: AtomicUsize = AtomicUsize::new(REF_BASE);
static BASE_REAL: AtomicUsize = AtomicUsize::new(CHUNK);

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
    FREE_PAGES.store(CHUNK_PAGES.saturating_sub(pages_for(REF_BASE)), Relaxed);
    PEAK.store(usage(), Relaxed);
    REAL_PEAK.store(real_usage(), Relaxed);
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
    // the first failing request is the one Zend reports
    if OVERFLOW.load(Relaxed) == 0 {
        OVERFLOW.store(tried, Relaxed);
    }
}

/// Take `pages` from the newest chunk, mapping a new one when it has no room —
/// which is exactly where Zend checks the limit (zend_alloc.c:1038).
fn take_pages(pages: usize) {
    let free = FREE_PAGES.load(Relaxed);
    if pages <= free {
        FREE_PAGES.store(free - pages, Relaxed);
    } else {
        // Zend needs a whole new chunk: the limit check. The figure is the
        // page count the failing request asked for.
        if CHUNK > LIMIT.load(Relaxed).saturating_sub(real_usage()) {
            record_overflow(pages * PAGE);
        }
        CHUNKS.fetch_add(1, Relaxed);
        FREE_PAGES.store(CHUNK_PAGES.saturating_sub(pages), Relaxed);
    }
}

/// Saturating `sub` on a counter: frees never wrap it negative. The VM is
/// single-threaded, so the load/store needs no CAS (a racing free would only
/// skew a usage figure by a few bytes).
fn sub(counter: &AtomicUsize, bytes: usize) {
    counter.store(counter.load(Relaxed).saturating_sub(bytes), Relaxed);
}

/// Account a live allocation of `n` bytes.
pub fn note_alloc(n: usize) {
    let req = zend_size(n);
    if req > MAX_LARGE {
        // huge: a page-aligned mapping, checked against the whole limit
        let mapped = align(req, REAL_PAGE);
        if mapped > LIMIT.load(Relaxed).saturating_sub(real_usage()) {
            // an exactly power-of-two request is a growing raw buffer (the
            // object/hash store); Zend hands that size to emalloc unchanged,
            // so only string payloads carry the zend_string overhead
            record_overflow(if n.is_power_of_two() { n } else { req });
        }
        HUGE_BYTES.fetch_add(mapped, Relaxed);
    } else if req > MAX_SMALL {
        // large run: whole pages from the chunk, Zend's check on a new chunk
        let pages = pages_for(req);
        LARGE_PAGES.fetch_add(pages, Relaxed);
        take_pages(pages);
    } else {
        // bin-sized blocks share pages: Zend grabs a new page run whenever the
        // bins run out, and that is where the limit is checked
        let ch = charged(n);
        let before = SMALL_BYTES.load(Relaxed);
        let pages_before = pages_for(before);
        SMALL_BYTES.fetch_add(ch, Relaxed);
        let pages = pages_for(before + ch) - pages_before;
        if pages > 0 {
            take_pages(pages);
        }
    }
    raise_peaks();
}

/// `safe_emalloc(nmemb, size, offset)`: a request the Rust side never makes, so
/// only the limit is checked. `request` is the figure Zend would print.
/// Returns true when the request trips the limit.
pub fn demand(request: usize) -> bool {
    let failed = if request > MAX_LARGE {
        align(request, REAL_PAGE) > LIMIT.load(Relaxed).saturating_sub(real_usage())
    } else if request > MAX_SMALL {
        CHUNK > LIMIT.load(Relaxed).saturating_sub(real_usage())
    } else {
        false
    };
    if failed {
        record_overflow(request);
    }
    failed
}

/// Account a freed allocation of `n` bytes. Pages return to the newest chunk,
/// so fragmentation across chunks is not modelled.
pub fn note_free(n: usize) {
    let req = zend_size(n);
    if req > MAX_LARGE {
        sub(&HUGE_BYTES, align(req, REAL_PAGE));
    } else if req > MAX_SMALL {
        let pages = pages_for(req);
        sub(&LARGE_PAGES, pages);
        FREE_PAGES.fetch_add(pages, Relaxed);
    } else {
        let ch = charged(n);
        let before = SMALL_BYTES.load(Relaxed);
        if ch > before {
            SMALL_BYTES.store(0, Relaxed);
        } else {
            sub(&SMALL_BYTES, ch);
            FREE_PAGES.fetch_add(pages_for(before) - pages_for(before - ch), Relaxed);
        }
    }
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
    OVERFLOW.store(0, Relaxed);
    LIMIT.store(usize::MAX, Relaxed);
}

/// The size of the request that tripped the limit, once.
pub fn take_overflow() -> Option<usize> {
    match OVERFLOW.swap(0, Relaxed) {
        0 => None,
        n => Some(n),
    }
}

#[inline]
pub fn overflow_pending() -> bool {
    OVERFLOW.load(Relaxed) != 0
}

impl crate::vm::Vm {
    /// `zend_mm_safe_error`: the allocator tripped the limit, so raise the
    /// fatal error at the opcode that asked for the memory. Checked from the
    /// dispatch loop rather than inside the allocator, which cannot run PHP
    /// code (the trace, the shutdown).
    pub fn memory_overflow(&mut self) {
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
        self.error_at(crate::vm::E::ERROR, &msg, file, line);
        // reporting allocated more; that trip is not a new error
        let _ = take_overflow();
    }
}

thread_local! {
    /// Depth of the `pause` guards on this thread.
    static PAUSED: Cell<u32> = const { Cell::new(0) };
}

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
        let tracked = !paused();
        unsafe { (p as *mut usize).write(tracked as usize) };
        if tracked {
            note_alloc(l.size());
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
        let tracked = !paused();
        unsafe { (p as *mut usize).write(tracked as usize) };
        if tracked {
            note_alloc(l.size());
        }
        unsafe { p.add(h) }
    }

    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        let h = header(l.align());
        let base = unsafe { p.sub(h) };
        let tracked = unsafe { (base as *const usize).read() } != 0;
        let layout = unsafe { Layout::from_size_align_unchecked(l.size().max(1) + h, h) };
        unsafe { System.dealloc(base, layout) };
        if tracked {
            note_free(l.size());
        }
    }

    unsafe fn realloc(&self, p: *mut u8, l: Layout, new_size: usize) -> *mut u8 {
        let h = header(l.align());
        let base = unsafe { p.sub(h) };
        let tracked = unsafe { (base as *const usize).read() } != 0;
        let old = unsafe { Layout::from_size_align_unchecked(l.size().max(1) + h, h) };
        let layout = unsafe { Layout::from_size_align_unchecked(new_size.max(1) + h, h) };
        let q = unsafe { System.alloc(layout) };
        if q.is_null() {
            return q;
        }
        unsafe { std::ptr::copy_nonoverlapping(p, q.add(h), l.size().min(new_size)) };
        unsafe { System.dealloc(base, old) };
        if tracked {
            note_free(l.size());
            note_alloc(new_size);
        }
        unsafe { (q as *mut usize).write(tracked as usize) };
        unsafe { q.add(h) }
    }
}

#[global_allocator]
static ALLOC: Counting = Counting;

#[cfg(test)]
mod tests {
    use super::*;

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
}
