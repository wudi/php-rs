//! `memory_limit` enforcement: allocation owners and a transitional counting
//! allocator feed a model of Zend's memory manager (`Zend/zend_alloc.c`).
//!
//! Zend compares the limit against `real_size`: whole 2 MB chunks backing small
//! and large runs, plus page-aligned mappings for huge requests. The counters
//! here reproduce that shape, so `memory_get_usage()`, `memory_get_usage(true)`
//! and the fatal error's "(tried to allocate N bytes)" land in the reference's
//! units.

mod heap_model;
use heap_model::*;
#[cfg(feature = "heap-accounting-shadow")]
mod heap_shadow;
#[cfg(feature = "heap-accounting-shadow")]
pub use heap_shadow::{AccountingState, accounting_comparison};

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::OnceLock;

thread_local! {
    static OWNER_MODEL: Cell<Model> = const { Cell::new(Model::new()) };
}

// Model arithmetic neither allocates nor calls PHP. Work on one explicit bank;
// no operation changes which bank another function or allocator hook observes.
fn with_model<R>(operation: impl FnOnce(&mut Model) -> R) -> R {
    struct Commit(Model);
    impl Drop for Commit {
        fn drop(&mut self) {
            OWNER_MODEL.with(|bank| bank.set(self.0));
        }
    }
    let mut model = Commit(OWNER_MODEL.with(Cell::get));
    operation(&mut model.0)
}
fn read_model<R>(operation: impl FnOnce(&Model) -> R) -> R {
    OWNER_MODEL.with(|bank| operation(&bank.get()))
}

// The OS page-size query is a genuine external ABI operation; the model itself
// only receives the cached scalar result (16 KiB on Apple Silicon, 4 KiB here
// on Linux).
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
    #[cfg(feature = "heap-accounting-shadow")]
    observed: [usize; 4],
}
pub(crate) fn snapshot_usage() -> UsageSnapshot {
    UsageSnapshot {
        values: read_model(Model::usage_values),
        #[cfg(feature = "heap-accounting-shadow")]
        observed: heap_shadow::run(|model| model.usage_values()),
    }
}
pub(crate) fn calibrate_preserving(live: UsageSnapshot) {
    #[cfg(feature = "heap-accounting-shadow")]
    heap_shadow::run(|model| model.calibrate_preserving_model(live.observed));
    with_model(|model| model.calibrate_preserving_model(live.values));
}
/// Exclude interpreter startup bookkeeping from the PHP heap model.
pub fn calibrate() {
    #[cfg(feature = "heap-accounting-shadow")]
    heap_shadow::run(Model::calibrate_model);
    with_model(Model::calibrate_model);
}
pub fn reset_peak() {
    #[cfg(feature = "heap-accounting-shadow")]
    heap_shadow::run(Model::reset_peak_model);
    with_model(Model::reset_peak_model);
}
pub fn note_alloc(n: usize) {
    #[cfg(feature = "heap-accounting-shadow")]
    heap_shadow::run(|model| model.note_alloc_kind(n, false, 0.into()));
    with_model(|model| model.note_alloc_kind(n, false, 0.into()));
}
pub fn note_free(n: usize) {
    #[cfg(feature = "heap-accounting-shadow")]
    heap_shadow::run(|model| model.note_free_kind(n, false, 0.into()));
    with_model(|model| model.note_free_kind(n, false, 0.into()));
}
pub(crate) fn note_alloc_kind(n: usize, raw: bool, ptr: usize) {
    with_model(|model| model.note_alloc_kind(n, raw, ptr.into()));
}
pub(crate) fn note_free_kind(n: usize, raw: bool, ptr: usize) {
    with_model(|model| model.note_free_kind(n, raw, ptr.into()));
}
pub(crate) fn note_reallocation(
    old: usize,
    old_size: usize,
    new: usize,
    new_size: usize,
    raw: bool,
) {
    with_model(|model| model.note_reallocation(old.into(), old_size, new.into(), new_size, raw));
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
/// A non-fallible emalloc preflight also checks Zend's hard budget.
pub fn demand_infallible(request: usize) -> bool {
    demand_impl(request, true)
}
fn demand_impl(request: usize, infallible: bool) -> bool {
    #[cfg(feature = "heap-accounting-shadow")]
    heap_shadow::run(|model| model.demand_model(request, infallible));
    with_model(|model| model.demand_model(request, infallible))
}
/// A raw emalloc preflight excludes zend_string overhead.
pub fn demand_raw(request: usize) -> bool {
    #[cfg(feature = "heap-accounting-shadow")]
    heap_shadow::run(|model| model.demand_raw_model(request));
    with_model(|model| model.demand_raw_model(request))
}
/// Only huge string requests are checked before their actual allocation.
pub fn demand_string(request: usize) -> bool {
    if request <= MAX_LARGE {
        return false;
    }
    demand(request)
}
/// Lowering the limit below the live real heap fails.
pub fn set_limit(value: usize) -> bool {
    #[cfg(feature = "heap-accounting-shadow")]
    heap_shadow::run(|model| model.set_limit_model(value));
    with_model(|model| model.set_limit_model(value))
}
/// Start a fresh per-worker request heap and retire the previous owner epoch.
pub fn reset_request() {
    crate::heap_allocation::reset_request();
    #[cfg(feature = "heap-accounting-shadow")]
    heap_shadow::run(Model::reset_request_model);
    with_model(Model::reset_request_model);
}
/// Consume the first soft trip, leaving any delayed VM diagnostic to its caller.
pub fn take_overflow() -> Option<usize> {
    #[cfg(feature = "heap-accounting-shadow")]
    heap_shadow::run(Model::take_overflow);
    with_model(Model::take_overflow)
}
/// Both migrated Rc header kinds fit in a small bin. They cannot be a large
/// run's tail, so no pointer/logical allocation identity is needed.
pub(crate) fn charge_header(size: usize, raw: bool) {
    debug_assert!(zend_size_kind(size, raw) <= MAX_SMALL);
    note_alloc_kind(size, raw, 0);
}

pub(crate) fn release_header(size: usize, raw: bool) {
    debug_assert!(zend_size_kind(size, raw) <= MAX_SMALL);
    note_free_kind(size, raw, 0);
}

pub(crate) fn accounting_paused() -> bool {
    paused()
}
pub(crate) fn next_is_raw() -> bool {
    #[cfg(test)]
    return RAW_NEXT.with(Cell::get);
    #[cfg(not(test))]
    false
}

pub(crate) struct OwnedAllocationScope {
    previous: Option<bool>,
    #[cfg(feature = "heap-accounting-shadow")]
    observed_request: usize,
}

pub(crate) fn owned_allocation_scope(owned: bool) -> OwnedAllocationScope {
    owned_allocation_kind_scope(owned, next_is_raw())
}

pub(crate) fn owned_allocation_kind_scope(owned: bool, raw: bool) -> OwnedAllocationScope {
    OwnedAllocationScope {
        previous: OWNED_NEXT.with(|next| next.replace(owned.then_some(raw))),
        #[cfg(feature = "heap-accounting-shadow")]
        observed_request: OBSERVED_REQUEST.with(|next| next.replace(0)),
    }
}

// Layout-only Rust metadata must not change the legacy shadow's PHP request.
// The physical allocation still supplies its kind and lifetime independently.
pub(crate) fn owned_string_header_scope(owned: bool) -> OwnedAllocationScope {
    owned_header_scope(owned, crate::heap_allocation::STRING_HEADER_REQUEST)
}

pub(crate) fn owned_header_scope(owned: bool, request: usize) -> OwnedAllocationScope {
    let scope = owned_allocation_scope(owned);
    #[cfg(feature = "heap-accounting-shadow")]
    OBSERVED_REQUEST.with(|next| next.set(request));
    #[cfg(not(feature = "heap-accounting-shadow"))]
    let _ = request;
    scope
}

impl Drop for OwnedAllocationScope {
    fn drop(&mut self) {
        OWNED_NEXT.with(|next| next.set(self.previous));
        #[cfg(feature = "heap-accounting-shadow")]
        OBSERVED_REQUEST.with(|next| next.set(self.observed_request));
    }
}

fn allocation_tag() -> usize {
    if paused() {
        return TAG_NONE;
    }
    // The owner supplies production allocation kind. The ambient marker is
    // retained only for tests that compare owners against ordinary std types.
    #[cfg(test)]
    let raw = take_raw();
    #[cfg(not(test))]
    let raw = false;
    let owned = OWNED_NEXT.with(|next| next.replace(None));
    let kind = if owned.unwrap_or(raw) {
        TAG_RAW
    } else {
        TAG_STRING
    };
    let tag = if owned.is_some() {
        kind | TAG_OWNED
    } else {
        kind
    };
    #[cfg(feature = "heap-accounting-shadow")]
    let tag = tag | (OBSERVED_REQUEST.with(|next| next.replace(0)) << 3);
    tag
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

impl crate::vm::Vm<'_> {
    /// `zend_mm_hard_limit_error`: fprintf(stderr) then _exit(137), with no
    /// error handling, trace or shutdown. Output already written stays.
    pub fn memory_overflow(&mut self) {
        #[cfg(feature = "heap-accounting-shadow")]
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
    /// Test oracle for retained host allocations.
    #[cfg(test)]
    static UNTRACKED_MEASURE: Cell<Option<isize>> = const { Cell::new(None) };
    /// The next allocation is a raw `emalloc` block.
    #[cfg(test)]
    static RAW_NEXT: Cell<bool> = const { Cell::new(false) };
    static OWNED_NEXT: Cell<Option<bool>> = const { Cell::new(None) };
    #[cfg(feature = "heap-accounting-shadow")]
    static OBSERVED_REQUEST: Cell<usize> = const { Cell::new(0) };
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
#[cfg(test)]
pub(crate) fn raw_next() {
    RAW_NEXT.with(|f| f.set(true));
}

#[inline]
#[cfg(test)]
fn take_raw() -> bool {
    RAW_NEXT.with(|f| f.replace(false))
}

/// What the word before the payload records: how to charge the block.
const TAG_NONE: usize = 0;
const TAG_STRING: usize = 1;
const TAG_RAW: usize = 2;
/// Its PHP lifetime belongs to an explicit owner, not this Rust allocation.
const TAG_OWNED: usize = 4;

#[cfg(feature = "heap-accounting-shadow")]
fn observed_request(tag: usize, physical: usize) -> usize {
    match tag >> 3 {
        0 => physical,
        request => request,
    }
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

/// Measure a newly built, self-contained allocation tree outside the PHP
/// heap. The closure must not free allocations owned before it was called.
/// Temporary allocations cancel out, leaving the retained storage charge.
#[cfg(test)]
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

#[cfg(test)]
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

/// Observe unmigrated allocations; explicit owners account migrated families.
pub struct Counting;

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        let h = header(l.align());
        let layout = unsafe { Layout::from_size_align_unchecked(l.size().max(1) + h, h) };
        let p = unsafe { System.alloc(layout) };
        if p.is_null() {
            return p;
        }
        let tag = allocation_tag();
        unsafe { (p as *mut usize).write(tag) };
        #[cfg(test)]
        if tag == TAG_NONE {
            measure_untracked_delta(layout.size() as isize);
        }
        if tag != TAG_NONE && tag & TAG_OWNED == 0 {
            note_alloc_kind(l.size(), tag == TAG_RAW, p as usize + h);
        }
        #[cfg(feature = "heap-accounting-shadow")]
        if tag != TAG_NONE {
            heap_shadow::run(|model| {
                model.note_alloc_kind(
                    observed_request(tag, l.size()),
                    tag & 3 == TAG_RAW,
                    (p as usize + h).into(),
                )
            });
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
        let tag = allocation_tag();
        unsafe { (p as *mut usize).write(tag) };
        #[cfg(test)]
        if tag == TAG_NONE {
            measure_untracked_delta(layout.size() as isize);
        }
        if tag != TAG_NONE && tag & TAG_OWNED == 0 {
            note_alloc_kind(l.size(), tag == TAG_RAW, p as usize + h);
        }
        #[cfg(feature = "heap-accounting-shadow")]
        if tag != TAG_NONE {
            heap_shadow::run(|model| {
                model.note_alloc_kind(
                    observed_request(tag, l.size()),
                    tag & 3 == TAG_RAW,
                    (p as usize + h).into(),
                )
            });
        }
        unsafe { p.add(h) }
    }

    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        let h = header(l.align());
        let base = unsafe { p.sub(h) };
        let tag = unsafe { (base as *const usize).read() };
        let layout = unsafe { Layout::from_size_align_unchecked(l.size().max(1) + h, h) };
        unsafe { System.dealloc(base, layout) };
        #[cfg(test)]
        if tag == TAG_NONE {
            measure_untracked_delta(-(layout.size() as isize));
        }
        if tag != TAG_NONE && tag & TAG_OWNED == 0 {
            note_free_kind(l.size(), tag == TAG_RAW, p as usize);
        }
        #[cfg(feature = "heap-accounting-shadow")]
        if tag != TAG_NONE {
            heap_shadow::run(|model| {
                model.note_free_kind(
                    observed_request(tag, l.size()),
                    tag & 3 == TAG_RAW,
                    (p as usize).into(),
                )
            });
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
        if tag != TAG_NONE && tag & TAG_OWNED == 0 {
            note_reallocation(
                p as usize,
                l.size(),
                q as usize + h,
                new_size,
                tag == TAG_RAW,
            );
        }
        #[cfg(feature = "heap-accounting-shadow")]
        if tag != TAG_NONE {
            heap_shadow::run(|model| {
                model.note_reallocation(
                    (p as usize).into(),
                    observed_request(tag, l.size()),
                    (q as usize + h).into(),
                    observed_request(tag, new_size),
                    tag & 3 == TAG_RAW,
                )
            });
        }
        #[cfg(test)]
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
        assert_eq!(real_usage_now(), CHUNK);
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
