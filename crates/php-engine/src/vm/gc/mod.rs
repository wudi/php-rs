//! Cycle collector (`gc.c`): synchronous Bacon-Rajan trial deletion
//! over objects, arrays and references, driven by a buffer of possible
//! roots. Objects become possible roots when a handle to them is dropped
//! without freeing them (refcount decremented to non-zero); references are
//! tracked from creation. Counting, destructor handling (run destructors,
//! keep their objects for a second pass) and free order follow PHP, which
//! makes `gc_collect_cycles()` results and handle reuse match.

#![forbid(unsafe_code)]

mod collect;
mod plain;
mod roots;
mod trace;

#[cfg(test)]
mod request_reset_tests;

use self::collect::{Node, StrongEdges};
use self::plain::FastGcNode;
use self::roots::{Overflow, drain_overflow};
pub(crate) use self::roots::{
    RootBuffer, clear_roots, defer_object_root, possible_array_roots, possible_ref_root,
    possible_root, release_request_references,
};
pub use self::roots::{remove_root, suppress_roots};
use crate::array::{ArrayHandle, FastHashMap, ZArray};
use crate::kernel::rc::{FlexRc, KernelRc};
use crate::object::{ZObj, ZObject, oflags, try_with_roots, with_roots};
use crate::vm::Vm;
use crate::zval::{Reference, Zval};
use std::cell::{Cell, RefCell};

pub const THRESHOLD_DEFAULT: usize = 10001;
const THRESHOLD_STEP: usize = 10000;
const THRESHOLD_MAX: usize = 1_000_000_000;
const THRESHOLD_TRIGGER: usize = 100;
/// `GC_DEFAULT_BUF_SIZE` / `GC_BUF_GROW_STEP` / `GC_MAX_BUF_SIZE`
const BUF_DEFAULT: usize = 16 * 1024;
const BUF_GROW_STEP: usize = 128 * 1024;
const BUF_MAX: usize = 0x4000_0000;

#[derive(Default)]
pub struct GcStats {
    pub runs: i64,
    pub collected: i64,
    /// `GC_G(collector_time)` / `dtor_time` / `free_time`: nanoseconds
    pub collector_ns: u64,
    pub dtor_ns: u64,
    pub free_ns: u64,
}

/// Dense indices remain valid across all passes of one collection. Only
/// edge discovery needs an address lookup. No address supplies ownership.
type Key = usize;

#[derive(Default)]
pub(crate) struct GcScratch {
    // Indexed by dense root key. References leave a hole and use refs.
    // A dead object's trial hold moves directly into the destruction batch.
    roots: Vec<Option<FlexRc<ZObject, Zval>>>,
    refs: Vec<KernelRc<Reference>>,
    slots: Vec<Option<Key>>,
    fast_objs: Vec<Option<FlexRc<ZObject, Zval>>>,
    fast_nodes: Vec<FastGcNode>,
    fast_arrays: Vec<ArrayHandle>,
    fast_array_keys: FastHashMap<*const ZArray, u32>,
    fast_edges: Vec<u32>,
    fast_stack: Vec<u32>,
    mixed_nodes: Vec<Option<Node>>,
    mixed_edges: StrongEdges,
    fast_starts: Vec<u32>,
    fast_garbage: Vec<u32>,
    fast_release: Vec<u32>,
    fast_rel_stack: Vec<(u32, std::ops::Range<u32>)>,
}

/// `hrtime()`: a monotonic nanosecond clock.
fn hrtime() -> u64 {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    let start = START.get_or_init(std::time::Instant::now);
    start.elapsed().as_nanos() as u64
}

const GC_FLAG_ENABLED: u8 = 1 << 0;
const GC_FLAG_ACTIVE: u8 = 1 << 1;
const GC_FLAG_COLLECTING: u8 = 1 << 2;
const GC_FLAG_PENDING: u8 = 1 << 3;
const GC_FLAG_SUPPRESS: u8 = 1 << 4;

thread_local! {
    static GC_FLAGS: Cell<u8> = const { Cell::new(GC_FLAG_ENABLED) };
    static THRESHOLD: Cell<usize> = const { Cell::new(THRESHOLD_DEFAULT) };
    /// `GC_G(buf_size)`: the root buffer's capacity (it only reports, except
    /// that gc_adjust_threshold cannot raise the threshold past it)
    static BUF_SIZE: Cell<usize> = const { Cell::new(BUF_DEFAULT) };
    /// Roots that hit `gc_possible_root_when_full`: held (ADDREF) until the
    /// collection they triggered has finished, then inserted if still live.
    static OVERFLOW: RefCell<Vec<Overflow>> = const { RefCell::new(Vec::new()) };
    static STATS: RefCell<GcStats> = RefCell::new(GcStats::default());
    /// `GC_G(activated_at)`: `gc_reset()`'s timestamp
    static ACTIVATED_AT: Cell<u64> = const { Cell::new(0) };
}

#[inline(always)]
fn set_flag(bit: u8, on: bool) {
    GC_FLAGS.with(|f| {
        let cur = f.get();
        let next = if on { cur | bit } else { cur & !bit };
        f.set(next);
        let _ = try_with_roots(|r| {
            if let Ok(mut r) = r.try_borrow_mut() {
                r.flags = next;
            }
        });
    });
    if bit == GC_FLAG_PENDING {
        crate::object::set_store_gc_pending(on);
    }
}

#[inline(always)]
fn get_flag(bit: u8) -> bool {
    GC_FLAGS.with(|f| f.get() & bit != 0)
}

pub fn register_immutable(a: &ArrayHandle) {
    a.set_immutable();
    a.for_each_entry(|_, value| {
        if let Zval::Arr(child) = value {
            register_immutable(child);
        }
    });
}

/// `GC_FLAGS(ht) & IS_ARRAY_IMMUTABLE`: the table is a literal, so nothing can
/// destroy it mid-lookup.
#[inline(always)]
pub fn is_immutable(a: &ArrayHandle) -> bool {
    a.is_immutable()
}

pub fn take_pending() -> bool {
    let was = GC_FLAGS.with(|f| {
        let cur = f.get();
        // Ordinary destructor safepoints have no pending collection.
        // Leave both mirrors untouched without looking up the store.
        if cur & GC_FLAG_PENDING == 0 {
            return false;
        }
        let next = cur & !GC_FLAG_PENDING;
        f.set(next);
        let _ = try_with_roots(|r| {
            if let Ok(mut r) = r.try_borrow_mut() {
                r.flags = next;
            }
        });
        true
    });
    if was {
        crate::object::set_store_gc_pending(false);
    }
    was
}

/// A root-buffer overflow is waiting for the next safepoint. PHP collects
/// synchronously inside the `gc_possible_root` call instead, so whatever the
/// interrupted destruction does afterwards happens after the collection.
pub fn is_pending() -> bool {
    get_flag(GC_FLAG_PENDING)
}

/// `gc_reset`: request startup restores the collector's globals. A worker
/// thread runs many requests, so the previous request's roots and stats must
/// not carry over. Root entries are non-owning; deferred overflow entries own
/// references and must be drained without registering new roots.
pub fn reset() {
    // Deferred roots own values. Their Drop must neither reenter OVERFLOW's
    // borrow nor add roots to buffers that are being reset.
    suppress_roots(|| {
        let overflow = OVERFLOW.with(|q| std::mem::take(&mut *q.borrow_mut()));
        drop(overflow);
        clear_roots();
    });
    THRESHOLD.with(|t| t.set(THRESHOLD_DEFAULT));
    with_roots(|r| r.borrow_mut().threshold = THRESHOLD_DEFAULT);
    BUF_SIZE.with(|b| b.set(BUF_DEFAULT));
    set_flag(GC_FLAG_ENABLED, true);
    set_flag(GC_FLAG_ACTIVE, false);
    set_flag(GC_FLAG_COLLECTING, false);
    set_flag(GC_FLAG_PENDING, false);
    STATS.with(|s| *s.borrow_mut() = GcStats::default());
    ACTIVATED_AT.with(|a| a.set(hrtime()));
}

pub fn set_enabled(on: bool) {
    set_flag(GC_FLAG_ENABLED, on);
}
pub fn enabled() -> bool {
    get_flag(GC_FLAG_ENABLED)
}
pub fn active() -> bool {
    get_flag(GC_FLAG_ACTIVE)
}
pub fn status() -> (i64, i64, usize, usize) {
    let (runs, collected) = STATS.with(|s| {
        let s = s.borrow();
        (s.runs, s.collected)
    });
    let roots = with_roots(|r| r.borrow().len());
    (runs, collected, THRESHOLD.with(|t| t.get()), roots)
}

/// `gc_get_status`'s four `hrtime_t` fields, in seconds.
pub fn times() -> (f64, f64, f64, f64) {
    let (collector, dtor, free) = STATS.with(|s| {
        let s = s.borrow();
        (s.collector_ns, s.dtor_ns, s.free_ns)
    });
    let app = hrtime().saturating_sub(ACTIVATED_AT.with(|a| a.get()));
    let sec = |ns: u64| ns as f64 / 1_000_000_000.0;
    (sec(app), sec(collector), sec(dtor), sec(free))
}

pub fn buf_size() -> usize {
    BUF_SIZE.with(|b| b.get())
}

#[derive(Clone, Copy, PartialEq)]
enum Color {
    Black,
    Grey,
    White,
    /// collected as garbage (not yet freed)
    Dead,
    /// already in the destruction order
    Done,
}

impl Color {
    #[inline]
    fn take_white(&mut self) -> bool {
        if *self != Self::White {
            return false;
        }
        *self = Self::Dead;
        true
    }
}

/// gc_collect_white marks siblings before descending. The first white
/// child is a tail call, the rest go onto the LIFO stack in slot order.
/// Marking at discovery also keeps repeated edges off the stack.
#[inline]
fn next_white<K: Copy>(
    children: &[K],
    stack: &mut Vec<K>,
    mut take: impl FnMut(K) -> bool,
) -> Option<K> {
    let mut white = children.iter().copied().filter(|&child| take(child));
    let first = white.next()?;
    stack.extend(white);
    Some(first)
}

fn needs_dtor(o: &ZObject) -> bool {
    o.flags.get() & oflags::DESTRUCTOR_CALLED == 0
        && (o.ce.magic.dtor.is_some() || o.flags.get() & oflags::NATIVE_DTOR != 0)
}

/// `gc_adjust_threshold`: the buffer grows with it, so a larger threshold
/// needs a larger buffer.
fn adjust_threshold(count: i64) {
    let roots_now = with_roots(|r| r.borrow().len());
    THRESHOLD.with(|t| {
        let cur = t.get();
        if count < THRESHOLD_TRIGGER as i64 || roots_now >= cur {
            let next = (cur + THRESHOLD_STEP).min(THRESHOLD_MAX);
            if next > BUF_SIZE.with(|b| b.get()) {
                let bs = BUF_SIZE.with(|b| b.get());
                let grown = if bs < BUF_GROW_STEP {
                    bs * 2
                } else {
                    bs + BUF_GROW_STEP
                }
                .min(BUF_MAX);
                BUF_SIZE.with(|b| b.set(grown));
            }
            if next <= BUF_SIZE.with(|b| b.get()) {
                t.set(next);
                with_roots(|r| r.borrow_mut().threshold = next);
            }
        } else if cur > THRESHOLD_DEFAULT {
            let next = (cur - THRESHOLD_STEP).max(THRESHOLD_DEFAULT);
            t.set(next);
            with_roots(|r| r.borrow_mut().threshold = next);
        }
    });
}

impl Vm<'_> {
    /// Collect at a safepoint when the root buffer reached the threshold.
    pub fn gc_safepoint(&mut self) {
        if take_pending() && !active() && enabled() {
            let count = self.gc_collect_cycles_inner(true);
            // `gc_possible_root_when_full` -> `gc_adjust_threshold`: only an
            // automatic collection resizes the buffer and threshold
            adjust_threshold(count);
            drain_overflow();
        }
    }

    /// `gc_collect_cycles`.
    pub fn gc_collect_cycles(&mut self) -> i64 {
        self.gc_collect_cycles_inner(false)
    }

    fn gc_collect_cycles_inner(&mut self, automatic: bool) -> i64 {
        if active() {
            return 0;
        }
        // A native tracer or destructor can unwind through the pass. Let
        // graph and scratch owners retire before enabling new collections.
        struct Collection;
        impl Drop for Collection {
            fn drop(&mut self) {
                set_flag(GC_FLAG_ACTIVE | GC_FLAG_COLLECTING, false);
            }
        }
        set_flag(GC_FLAG_ACTIVE, true);
        let collection = Collection;
        let start = hrtime();
        let mut total = 0;
        let mut roots_scanned = 0u64;
        let mut scratch = std::mem::take(&mut self.gc_scratch);
        // objects whose destructors ran stay (as zombies) in the buffer
        let mut carry: Vec<ZObj> = Vec::new();
        let mut rerun = false;
        loop {
            let (count, scanned, next) = self.gc_run(std::mem::take(&mut carry), &mut scratch);
            total += count;
            roots_scanned = roots_scanned.saturating_add(scanned as u64);
            if let Some(next) = next {
                if !rerun {
                    rerun = true;
                    carry = next;
                    continue;
                }
                drop(next);
            }
            break;
        }
        drop(collection);
        let elapsed = hrtime().saturating_sub(start);
        STATS.with(|s| s.borrow_mut().collector_ns += elapsed);
        crate::metrics::record_gc_run(automatic, total as u64, roots_scanned, elapsed);
        self.gc_scratch = scratch;
        total as i64
    }
}
