//! Cycle collector (`zend_gc.c`): synchronous Bacon-Rajan trial deletion
//! over objects, arrays and references, driven by a buffer of possible
//! roots. Objects become possible roots when a handle to them is dropped
//! without freeing them (refcount decremented to non-zero); references are
//! tracked from creation. Counting, destructor handling (run destructors,
//! keep their objects for a second pass) and free order follow Zend, which
//! makes `gc_collect_cycles()` results and handle reuse match.

#![forbid(unsafe_code)]

use crate::array::ZArray;
use crate::array::{ArrayHandle, BoxArray, FastHashMap, FastHashSet, WeakArray};
use crate::kernel::rc::{KernelRc, KernelWeak};
use crate::object::{Extra, WeakZObj, ZObj, ZObject, oflags};
use crate::vm::Vm;
use crate::zval::{Reference, ZRef, Zval};
use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;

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

/// `zend_hrtime()`: a monotonic nanosecond clock.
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
    static ROOTS: RefCell<RootBuffer> = const {
        RefCell::new(RootBuffer {
            slots: Vec::new(),
            holes: BTreeSet::new(),
        })
    };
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
    /// arrays that are compile-time literals (Zend's immutable arrays)
    static IMMUTABLE: RefCell<FastHashSet<usize>> = RefCell::new(Default::default());
}

#[inline(always)]
fn set_flag(bit: u8, on: bool) {
    GC_FLAGS.with(|f| {
        let cur = f.get();
        f.set(if on { cur | bit } else { cur & !bit });
    });
}

#[inline(always)]
fn get_flag(bit: u8) -> bool {
    GC_FLAGS.with(|f| f.get() & bit != 0)
}

/// A buffer entry. Zend keeps the bare `zend_refcounted*`, and the owner
/// removes its slot when it is freed (`GC_REMOVE_FROM_BUFFER`). Weak handles
/// express that non-owning lifetime without recovering an Rc from an address.
/// `None` is an unused slot (`GC_UNUSED`): removal leaves a hole, it does not
/// swap the last entry in, because `gc_compact` walks holes from both ends.
enum Root {
    Obj(WeakZObj),
    Ref(KernelWeak<Reference>),
}

struct RootBuffer {
    slots: Vec<Option<Root>>,
    /// Zero-based interior empty slots, ordered for lowest-slot reuse.
    holes: BTreeSet<usize>,
}

/// A root deferred by `gc_possible_root_when_full`. The handle is the ADDREF
/// that keeps it alive across the collection.
enum Overflow {
    Obj(ZObj),
    Ref(ZRef),
}

/// The next root would be the one past the threshold (`first_unused >= gc_threshold`).
/// Holes count: `first_unused` is the buffer's high-water mark, not the number
/// of live roots.
fn buffer_full() -> bool {
    let n = ROOTS.with(|r| r.borrow().slots.len());
    let t = THRESHOLD.with(|t| t.get());
    t > 0 && n >= t - 1
}

/// Take an unused slot, or append one, and return its 1-based index (`0`
/// means "not buffered"). A hole left by `GC_REMOVE_FROM_BUFFER` is reused
/// before the buffer grows, matching `gc_fetch_unused`.
fn push_root(r: Root) -> u32 {
    // Zend allocates the persistent root buffer with pemalloc(..., 1),
    // outside the request heap reported by memory_get_usage().
    let _untracked = crate::mem::pause();
    ROOTS.with(|roots| {
        let mut roots = roots.borrow_mut();
        if let Some(i) = roots.holes.pop_first() {
            debug_assert!(roots.slots[i].is_none());
            roots.slots[i] = Some(r);
            return (i + 1) as u32;
        }
        roots.slots.push(Some(r));
        roots.slots.len() as u32
    })
}

fn defer_overflow(item: Overflow) {
    OVERFLOW.with(|q| q.borrow_mut().push(item));
    set_flag(GC_FLAG_PENDING, true);
    crate::object::request_safepoint();
}

/// `zend_vm_stack_free_args` frees argument zvals with `zval_ptr_dtor_nogc`,
/// which does not call `gc_check_possible_root`; releasing them in Rust must
/// not register a possible root the reference never had.
#[inline]
pub fn suppress_roots<R>(f: impl FnOnce() -> R) -> R {
    struct Restore(Option<u8>);
    impl Drop for Restore {
        fn drop(&mut self) {
            if let Some(old_bit) = self.0 {
                let _ = GC_FLAGS.try_with(|s| {
                    let cur = s.get();
                    s.set((cur & !GC_FLAG_SUPPRESS) | old_bit);
                });
            }
        }
    }
    let old = GC_FLAGS
        .try_with(|s| {
            let cur = s.get();
            s.set(cur | GC_FLAG_SUPPRESS);
            cur & GC_FLAG_SUPPRESS
        })
        .ok();
    let _restore = Restore(old);
    f()
}

/// `gc_check_possible_root` for an object whose refcount was decremented.
#[inline]
pub(crate) fn possible_root(o: &KernelRc<ZObject>) {
    if o.gc_idx.get() != 0 {
        return;
    }
    let Ok(flags) = GC_FLAGS.try_with(Cell::get) else {
        return;
    };
    if flags & (GC_FLAG_COLLECTING | GC_FLAG_SUPPRESS) != 0 {
        return;
    }
    // `gc_possible_root_when_full`: collect before this root is inserted, and
    // keep an extra reference so the collection cannot free it.
    if flags & (GC_FLAG_ACTIVE | GC_FLAG_ENABLED) == GC_FLAG_ENABLED && buffer_full() {
        if OVERFLOW.try_with(|_| ()).is_err() {
            return;
        }
        defer_overflow(Overflow::Obj(ZObj::from_rc(o.clone())));
        return;
    }
    if ROOTS.try_with(|_| ()).is_err() {
        return;
    }
    let idx = push_root(Root::Obj(WeakZObj::from_rc(o)));
    o.gc_idx.set(idx);
}

/// ... for a reference.
#[inline]
pub(crate) fn possible_ref_root(r: &KernelRc<Reference>) {
    if r.gc_idx.get() != 0 {
        return;
    }
    let Ok(flags) = GC_FLAGS.try_with(Cell::get) else {
        return;
    };
    if flags & (GC_FLAG_COLLECTING | GC_FLAG_SUPPRESS) != 0 {
        return;
    }
    // only references holding collectable values can be in a cycle. A failed
    // borrow means the value is being replaced right now (`*a = out` in a
    // sort); the reference outlives that write, so skip the root check here
    // instead of panicking on the active borrow.
    let Ok(v) = r.val.try_borrow() else { return };
    if !matches!(&*v, Zval::Arr(_) | Zval::Obj(_) | Zval::Ref(_)) {
        return;
    }
    drop(v);
    if flags & (GC_FLAG_ACTIVE | GC_FLAG_ENABLED) == GC_FLAG_ENABLED && buffer_full() {
        if OVERFLOW.try_with(|_| ()).is_err() {
            return;
        }
        defer_overflow(Overflow::Ref(ZRef::from_rc(r.clone())));
        return;
    }
    if ROOTS.try_with(|_| ()).is_err() {
        return;
    }
    let idx = push_root(Root::Ref(KernelRc::downgrade(r)));
    r.gc_idx.set(idx);
}

/// After the collection a full buffer triggered, insert roots that survived
/// and were not already buffered by a destructor (`GC_INFO` still clear).
fn drain_overflow() {
    let items = OVERFLOW.with(|q| std::mem::take(&mut *q.borrow_mut()));
    for item in items {
        match item {
            Overflow::Obj(o) => {
                if o.rc().gc_idx.get() == 0 && KernelRc::strong_count(o.rc()) > 1 {
                    let idx = push_root(Root::Obj(o.downgrade()));
                    o.rc().gc_idx.set(idx);
                }
                // release the ADDREF. Already buffered, so this does not
                // re-enter the full-buffer path.
                drop(o);
            }
            Overflow::Ref(r) => {
                if r.0.gc_idx.get() == 0 && KernelRc::strong_count(&r.0) > 1 {
                    let idx = push_root(Root::Ref(KernelRc::downgrade(&r.0)));
                    r.0.gc_idx.set(idx);
                }
                drop(r);
            }
        }
    }
}

/// `GC_REMOVE_FROM_BUFFER`: the owner is being freed, so its slot becomes
/// unused. The hole stays where it is (`gc_link_unused`); compaction, not
/// removal, is what slides a later root into it.
pub fn remove_root(idx: &Cell<u32>) {
    let i = idx.replace(0) as usize;
    if i == 0 {
        return;
    }
    // A free during thread-local teardown may find the buffer already gone.
    let _ = ROOTS.try_with(|roots| {
        let Ok(mut roots) = roots.try_borrow_mut() else {
            return;
        };
        let i = i - 1;
        if i >= roots.slots.len() {
            return;
        }
        roots.slots[i] = None;
        if i + 1 < roots.slots.len() {
            // The root buffer and its index live outside the request heap.
            let _untracked = crate::mem::pause();
            roots.holes.insert(i);
            return;
        }
        roots.slots.pop();
        while roots.slots.last().is_some_and(Option::is_none) {
            roots.slots.pop();
            let end = roots.slots.len();
            roots.holes.remove(&end);
        }
    });
}

pub fn register_immutable(a: &ArrayHandle) {
    IMMUTABLE.with(|s| s.borrow_mut().insert(ArrayHandle::as_ptr(a) as usize));
    a.for_each_entry(|_, value| {
        if let Zval::Arr(child) = value {
            register_immutable(child);
        }
    });
}

/// `GC_FLAGS(ht) & IS_ARRAY_IMMUTABLE`: the table is a literal, so nothing can
/// destroy it mid-lookup.
pub fn is_immutable(a: &ArrayHandle) -> bool {
    IMMUTABLE.with(|s| s.borrow().contains(&(ArrayHandle::as_ptr(a) as usize)))
}

pub fn take_pending() -> bool {
    GC_FLAGS.with(|f| {
        let cur = f.get();
        f.set(cur & !GC_FLAG_PENDING);
        cur & GC_FLAG_PENDING != 0
    })
}

/// A root-buffer overflow is waiting for the next safepoint. Zend collects
/// synchronously inside the `gc_possible_root` call instead, so whatever the
/// interrupted destruction does afterwards happens after the collection.
pub fn is_pending() -> bool {
    get_flag(GC_FLAG_PENDING)
}

/// `gc_reset`: request startup restores the collector's globals. A worker
/// thread runs many requests, so the previous request's roots and stats must
/// not carry over. Root entries are weak; deferred overflow entries own
/// references and must be drained without registering new roots.
pub fn reset() {
    // Deferred roots own values. Their Drop must neither reenter OVERFLOW's
    // borrow nor add roots to buffers that are being reset.
    suppress_roots(|| {
        let overflow = OVERFLOW.with(|q| std::mem::take(&mut *q.borrow_mut()));
        drop(overflow);
        ROOTS.with(|roots| {
            let mut roots = roots.borrow_mut();
            roots.slots.clear();
            roots.holes.clear();
        });
    });
    IMMUTABLE.with(|s| s.borrow_mut().clear());
    THRESHOLD.with(|t| t.set(THRESHOLD_DEFAULT));
    BUF_SIZE.with(|b| b.set(BUF_DEFAULT));
    set_flag(GC_FLAG_ENABLED, true);
    set_flag(GC_FLAG_ACTIVE, false);
    set_flag(GC_FLAG_COLLECTING, false);
    set_flag(GC_FLAG_PENDING, false);
    STATS.with(|s| *s.borrow_mut() = GcStats::default());
    ACTIVATED_AT.with(|a| a.set(hrtime()));
}

/// Break reference/array-only cycles at request teardown, including when GC
/// was disabled. Objects are dismantled separately by the object store. Take
/// strong holds before releasing any values: their drops mutate ROOTS.
pub(crate) fn release_request_references() {
    let mut refs: Vec<KernelRc<Reference>> = ROOTS.with(|roots| {
        roots
            .borrow()
            .slots
            .iter()
            .flatten()
            .filter_map(|root| match root {
                Root::Ref(reference) => reference.upgrade(),
                Root::Obj(_) => None,
            })
            .collect()
    });
    // An overflow reference has not entered ROOTS yet, but can already own
    // an array/reference cycle that must be dismantled at request teardown.
    OVERFLOW.with(|overflow| {
        refs.extend(overflow.borrow().iter().filter_map(|root| match root {
            Overflow::Ref(reference) => Some(reference.0.clone()),
            Overflow::Obj(_) => None,
        }));
    });
    suppress_roots(|| {
        for r in &refs {
            drop(r.val.replace(Zval::Null));
        }
        drop(refs);
    });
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
    let roots = ROOTS.with(|r| r.borrow().slots.iter().flatten().count());
    (runs, collected, THRESHOLD.with(|t| t.get()), roots)
}

/// `zend_gc_get_status`'s four `zend_hrtime_t` fields, in seconds.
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

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Key {
    Obj(*const ZObject),
    Arr(*const ZArray),
    Ref(*const Reference),
}

#[derive(Clone, Copy, PartialEq)]
enum Color {
    Black,
    Grey,
    White,
    /// collected as garbage (not yet freed)
    Dead,
    /// on the destruction-order stack
    Visiting,
    /// already in the destruction order
    Done,
}

struct Node {
    rc: isize,
    color: Color,
    /// position in `zend_gc_collect_cycles`'s free order
    rank: u32,
}

#[derive(Clone)]
enum WeakNode {
    Obj(WeakZObj),
    Arr(WeakArray),
    Ref(KernelWeak<Reference>),
}

enum StrongNode {
    Obj(KernelRc<ZObject>),
    Arr(ArrayHandle),
    Ref(KernelRc<Reference>),
}

impl WeakNode {
    fn key(&self) -> Key {
        match self {
            Self::Obj(value) => Key::Obj(value.as_ptr()),
            Self::Arr(value) => Key::Arr(value.as_ptr()),
            Self::Ref(value) => Key::Ref(value.as_ptr()),
        }
    }

    fn strong_count(&self) -> isize {
        match self {
            Self::Obj(value) => value.strong_count() as isize,
            Self::Arr(value) => value.strong_count() as isize,
            Self::Ref(value) => value.strong_count() as isize,
        }
    }

    fn upgrade(&self) -> Option<StrongNode> {
        match self {
            Self::Obj(value) => value.upgrade().map(StrongNode::Obj),
            Self::Arr(value) => value.upgrade().map(StrongNode::Arr),
            Self::Ref(value) => value.upgrade().map(StrongNode::Ref),
        }
    }
}

/// Addresses are equality keys only. Ownership is always obtained by upgrading
/// a typed weak handle, never by recovering an Rc from an address.
/// Keeping the weak handle also reserves its allocation identity until clear;
/// an expired entry's address cannot be reused by another Rc in that interval.
#[derive(Default)]
struct Graph {
    handles: RefCell<FastHashMap<Key, WeakNode>>,
}

impl Graph {
    fn remember(&self, value: WeakNode) -> Key {
        let key = value.key();
        let _metadata = crate::mem::pause();
        self.handles.borrow_mut().entry(key).or_insert(value);
        key
    }

    fn object(&self, value: &KernelRc<ZObject>) -> Key {
        self.remember(WeakNode::Obj(WeakZObj::from_rc(value)))
    }

    fn array(&self, value: &ArrayHandle) -> Key {
        self.remember(WeakNode::Arr(ArrayHandle::downgrade(value)))
    }

    fn reference(&self, value: &KernelRc<Reference>) -> Key {
        self.remember(WeakNode::Ref(KernelRc::downgrade(value)))
    }

    fn strong_count(&self, key: Key) -> isize {
        self.handles
            .borrow()
            .get(&key)
            .map_or(0, WeakNode::strong_count)
    }

    fn upgrade(&self, key: Key) -> Option<StrongNode> {
        let weak = self.handles.borrow().get(&key).cloned()?;
        weak.upgrade()
    }

    fn clear(&self) {
        // Weak array handles change Rc::make_mut's unique-owner behavior, and
        // all weak handles can retain allocation headers after payload death.
        // Release them before callbacks and before freeing garbage.
        self.handles.borrow_mut().clear();
    }
}

fn arr_key(graph: &Graph, a: &ArrayHandle, out: &mut Vec<Key>) {
    let p = ArrayHandle::as_ptr(a);
    if !IMMUTABLE.with(|s| s.borrow().contains(&(p as usize))) {
        out.push(graph.array(a));
    }
}

fn zval_key(graph: &Graph, v: &Zval, out: &mut Vec<Key>) {
    match v {
        Zval::Obj(o) => out.push(graph.object(o.rc())),
        Zval::Arr(a) => arr_key(graph, a, out),
        Zval::Ref(r) => out.push(graph.reference(&r.0)),
        _ => {}
    }
}

fn frame_children(graph: &Graph, f: &crate::vm::Frame, out: &mut Vec<Key>) {
    for v in &f.slots {
        zval_key(graph, v, out);
    }
    for v in &f.args {
        zval_key(graph, &v, out);
    }
    if let Some(t) = &f.this {
        out.push(graph.object(t.rc()));
    }
    if let Some(c) = &f.closure {
        out.push(graph.object(c.rc()));
    }
    // a suspended frame can hold a half-built call (yield in an argument list)
    for c in &f.calls {
        if let Some(t) = &c.this {
            out.push(graph.object(t.rc()));
        }
        if let Some(cl) = &c.closure {
            out.push(graph.object(cl.rc()));
        }
        for v in &c.args {
            zval_key(graph, v, out);
        }
        if let Some(n) = &c.named {
            n.for_each_entry(|_, value| zval_key(graph, value, out));
        }
    }
    // an in-progress foreach in a suspended frame
    for (_, it) in f.iters() {
        match it {
            crate::vm::iter::FeIter::Fetching => {}
            crate::vm::iter::FeIter::Arr { arr, .. } => arr_key(graph, arr, out),
            crate::vm::iter::FeIter::ArrRef { r, .. } => out.push(graph.reference(&r.0)),
            crate::vm::iter::FeIter::Pdo { obj, ahead, .. } => {
                out.push(graph.object(obj.rc()));
                if let Some(v) = ahead {
                    zval_key(graph, v, out);
                }
            }
            #[cfg(not(target_os = "wasi"))]
            crate::vm::iter::FeIter::CData { obj, current, .. } => {
                out.push(graph.object(obj.rc()));
                if let Some(value) = current {
                    zval_key(graph, value, out);
                }
            }
            #[cfg(feature = "ext-parallel")]
            crate::vm::iter::FeIter::ParallelEvents { obj, current, .. } => {
                out.push(graph.object(obj.rc()));
                if let Some(value) = current {
                    zval_key(graph, value, out);
                }
            }
            #[cfg(feature = "ext-libxml")]
            crate::vm::iter::FeIter::DomList { list, current, .. } => {
                out.push(graph.object(list.rc()));
                if let Some(v) = current {
                    zval_key(graph, v, out);
                }
            }
            crate::vm::iter::FeIter::Props { obj, .. }
            | crate::vm::iter::FeIter::Dll { obj, .. }
            | crate::vm::iter::FeIter::SplArr { obj, .. }
            | crate::vm::iter::FeIter::Fixed { obj, .. }
            | crate::vm::iter::FeIter::Iter { obj, .. }
            | crate::vm::iter::FeIter::Gen { obj, .. }
            | crate::vm::iter::FeIter::WeakMap { obj, .. } => out.push(graph.object(obj.rc())),
        }
    }
    if let Some(s) = f.sym() {
        s.for_each_entry(|_, value| zval_key(graph, value, out));
    }
}

/// `get_gc`: the collectable values an object holds strong references to.
fn children(graph: &Graph, k: Key) -> Vec<Key> {
    let mut out = Vec::new();
    let Some(owner) = graph.upgrade(k) else {
        return out;
    };
    {
        match owner {
            StrongNode::Obj(o) => {
                if o.flags.get() & oflags::FREE_CALLED != 0 {
                    return out;
                }
                // zend_lazy_object_get_gc: a lazy object's collectable values
                // are its initializer (or an initialized proxy's instance),
                // plus a properties table when it was materialized
                if o.flags.get() & (oflags::LAZY_UNINIT | oflags::LAZY_PROXY) != 0 {
                    if let Some(v) = crate::builtins::lazy::gc_extra(o.handle) {
                        zval_key(graph, &v, &mut out);
                    }
                    if let Some(d) = o.dyn_props.borrow().as_ref() {
                        d.for_each_entry(|_, value| zval_key(graph, value, &mut out));
                    }
                    return out;
                }
                #[cfg(all(unix, feature = "ext-ev"))]
                let hidden_data_slot = crate::builtins::ev::gc_hidden_data_slot(&o);
                #[cfg(not(all(unix, feature = "ext-ev")))]
                let hidden_data_slot: Option<usize> = None;
                for (index, v) in o.props.borrow().iter().enumerate() {
                    if hidden_data_slot != Some(index) {
                        zval_key(graph, v, &mut out);
                    }
                }
                if let Some(d) = o.dyn_props.borrow().as_ref() {
                    d.for_each_entry(|_, value| zval_key(graph, value, &mut out));
                }
                extra_children(graph, &o, &mut out, true);
            }
            StrongNode::Arr(array) => {
                array.for_each_entry(|_, value| zval_key(graph, value, &mut out));
            }
            StrongNode::Ref(reference) => zval_key(graph, &reference.val.borrow(), &mut out),
        }
    }
    out
}

/// The values a native or closure `Extra` holds.
fn extra_children(graph: &Graph, o: &ZObject, out: &mut Vec<Key>, visible: bool) {
    match &*o.extra.borrow() {
        Extra::Closure(c) => {
            if let Some(t) = &c.this {
                out.push(graph.object(t.rc()));
            }
            for v in c.statics.borrow().iter() {
                zval_key(graph, v, out);
            }
        }
        Extra::Generator(g) => {
            if let Some(f) = &g.frame {
                frame_children(graph, f, out);
            }
            if let Some(c) = &g.closure {
                out.push(graph.object(c.rc()));
            }
            for v in [&g.value, &g.key, &g.retval] {
                zval_key(graph, v, out);
            }
            match &g.delegate {
                Some(crate::vm::generator::Delegate::Array { arr, .. }) => {
                    zval_key(graph, &Zval::Arr(arr.clone()), out);
                    // the clone above is temporary; count the real holder only
                }
                Some(crate::vm::generator::Delegate::Gen(o))
                | Some(crate::vm::generator::Delegate::Iter { obj: o, .. }) => {
                    out.push(graph.object(o.rc()))
                }
                None => {}
            }
        }
        Extra::Native(b) => {
            if visible {
                b.gc_trace(&mut |v| zval_key(graph, v, out));
            } else {
                b.trace(&mut |v| zval_key(graph, v, out));
            }
        }
        _ => {}
    }
}

/// The order `free_obj` releases an object's values: the dynamic properties
/// table first, then the declared slots (`zend_object_std_dtor`).
fn destroy_children(graph: &Graph, k: Key) -> Vec<Key> {
    let mut out = Vec::new();
    {
        if let Some(StrongNode::Obj(o)) = graph.upgrade(k) {
            if o.flags.get() & oflags::FREE_CALLED != 0 {
                return out;
            }
            if o.flags.get() & (oflags::LAZY_UNINIT | oflags::LAZY_PROXY) == 0 {
                if let Some(d) = o.dyn_props.borrow().as_ref() {
                    d.for_each_entry(|_, value| zval_key(graph, value, &mut out));
                }
                for v in o.props.borrow().iter() {
                    zval_key(graph, v, &mut out);
                }
                extra_children(graph, &o, &mut out, false);
                return out;
            }
        }
    }
    children(graph, k)
}

/// One WeakMap entry's trial-deletion flags (`GC_FROM_WEAKMAP_KEY` /
/// `GC_FROM_WEAKMAP`). The map owns the value's refcount; mark decrements
/// it once, and scan-black restores it only when both the map and the key
/// are live.
#[derive(Default)]
struct WmMark {
    from_key: bool,
    from_map: bool,
    decremented: bool,
}

struct Collector {
    graph: Graph,
    nodes: FastHashMap<Key, Node>,
    /// `(map ptr, key ptr)` → how this entry was marked
    wm: FastHashMap<(usize, usize), WmMark>,
    /// Grey maps/keys discovered while painting the other side black.
    /// `gc_scan_roots` scans these after the original roots.
    extra: Vec<Key>,
}

fn is_weakmap_ptr(graph: &Graph, p: *const ZObject) -> bool {
    matches!(graph.upgrade(Key::Obj(p)), Some(StrongNode::Obj(o)) if o.ce.lcname.as_bytes() == b"weakmap")
}

/// `(map, value)` for every WeakMap that uses `p` as a key.
fn key_edges(graph: &Graph, p: *const ZObject) -> Vec<(*const ZObject, Key)> {
    let mut out = Vec::new();
    crate::builtins::classobj::for_each_key_entry(p, |map, v| {
        let mut ks = Vec::new();
        zval_key(graph, v, &mut ks);
        if let Some(val) = ks.into_iter().next() {
            graph.object(map);
            out.push((KernelRc::as_ptr(map), val));
        }
    });
    out
}

/// `(key, value)` for every entry of this WeakMap.
fn map_edges(graph: &Graph, p: *const ZObject) -> Vec<(*const ZObject, Key)> {
    let mut out = Vec::new();
    crate::builtins::classobj::for_each_map_entry(p, |key, v| {
        let mut ks = Vec::new();
        zval_key(graph, v, &mut ks);
        if let Some(val) = ks.into_iter().next() {
            graph.object(key);
            out.push((KernelRc::as_ptr(key), val));
        }
    });
    out
}

/// Values a white WeakMap key or WeakMap must still visit (`get_object_entry_gc`
/// and `zend_weakmap_get_gc`).
fn weak_values(graph: &Graph, p: *const ZObject) -> Vec<Key> {
    let mut out: Vec<Key> = key_edges(graph, p).into_iter().map(|(_, v)| v).collect();
    if is_weakmap_ptr(graph, p) {
        out.extend(map_edges(graph, p).into_iter().map(|(_, v)| v));
    }
    out
}

fn reachable(graph: &Graph, k: Key) -> Vec<Key> {
    let mut out = children(graph, k);
    if let Key::Obj(p) = k {
        out.extend(weak_values(graph, p));
    }
    out
}

impl Collector {
    fn node(&mut self, k: Key) -> &mut Node {
        self.nodes.entry(k).or_insert_with(|| Node {
            rc: self.graph.strong_count(k),
            color: Color::Black,
            rank: u32::MAX,
        })
    }

    /// Decrement the entry's refcount once (`GC_DELREF` only when the other
    /// side has not already cancelled the map's contribution).
    fn note_edge(
        &mut self,
        map: *const ZObject,
        key: *const ZObject,
        val: Key,
        from_key: bool,
        stack: &mut Vec<Key>,
    ) {
        let id = (map as usize, key as usize);
        let first = {
            let mark = self.wm.entry(id).or_default();
            if from_key {
                mark.from_key = true;
            } else {
                mark.from_map = true;
            }
            if mark.decremented {
                false
            } else {
                mark.decremented = true;
                true
            }
        };
        let grey = self.node(val).color == Color::Grey;
        if first {
            self.node(val).rc -= 1;
        }
        if !grey {
            stack.push(val);
        }
    }

    fn mark_grey(&mut self, root: Key) {
        let mut stack = vec![root];
        while let Some(k) = stack.pop() {
            let n = self.node(k);
            if n.color == Color::Grey {
                continue;
            }
            n.color = Color::Grey;
            if let Key::Obj(p) = k {
                for (map, val) in key_edges(&self.graph, p) {
                    self.note_edge(map, p, val, true, &mut stack);
                }
                if is_weakmap_ptr(&self.graph, p) {
                    for (key, val) in map_edges(&self.graph, p) {
                        self.note_edge(p, key, val, false, &mut stack);
                    }
                }
            }
            for c in children(&self.graph, k) {
                let cn = self.node(c);
                cn.rc -= 1;
                if cn.color != Color::Grey {
                    stack.push(c);
                }
            }
        }
    }

    fn note_extra(&mut self, k: Key) {
        if self.node(k).color == Color::Grey && !self.extra.contains(&k) {
            self.extra.push(k);
        }
    }

    /// Undo the entry's trial deletion when both the map and the key are live.
    fn restore_entry(
        &mut self,
        map: *const ZObject,
        key: *const ZObject,
        val: Key,
        stack: &mut Vec<Key>,
    ) {
        let id = (map as usize, key as usize);
        let Some(mark) = self.wm.get_mut(&id) else {
            return;
        };
        if !mark.decremented {
            return;
        }
        mark.decremented = false;
        let cn = self.node(val);
        cn.rc += 1;
        if cn.color != Color::Black {
            cn.color = Color::Black;
            stack.push(val);
        }
    }

    /// `gc_scan_black` for `IS_OBJ_WEAKLY_REFERENCED` and for a WeakMap.
    fn scan_black_weak(&mut self, p: *const ZObject, stack: &mut Vec<Key>) {
        for (map, val) in key_edges(&self.graph, p) {
            let id = (map as usize, p as usize);
            let (from_map, map_grey) = {
                if let Some(mark) = self.wm.get_mut(&id) {
                    mark.from_key = false;
                }
                let from_map = self.wm.get(&id).is_some_and(|m| m.from_map);
                let map_grey = self
                    .nodes
                    .get(&Key::Obj(map))
                    .is_some_and(|n| n.color == Color::Grey);
                (from_map, map_grey)
            };
            if map_grey {
                self.note_extra(Key::Obj(map));
            } else if !from_map {
                self.restore_entry(map, p, val, stack);
            }
        }
        if !is_weakmap_ptr(&self.graph, p) {
            return;
        }
        for (key, val) in map_edges(&self.graph, p) {
            let id = (p as usize, key as usize);
            let (from_key, key_grey) = {
                if let Some(mark) = self.wm.get_mut(&id) {
                    mark.from_map = false;
                }
                let from_key = self.wm.get(&id).is_some_and(|m| m.from_key);
                let key_grey = self
                    .nodes
                    .get(&Key::Obj(key))
                    .is_some_and(|n| n.color == Color::Grey);
                (from_key, key_grey)
            };
            if key_grey {
                self.note_extra(Key::Obj(key));
            } else if !from_key {
                self.restore_entry(p, key, val, stack);
            }
        }
    }

    fn scan_black(&mut self, root: Key) {
        let mut stack = vec![root];
        self.node(root).color = Color::Black;
        while let Some(k) = stack.pop() {
            if let Key::Obj(p) = k {
                self.scan_black_weak(p, &mut stack);
            }
            for c in children(&self.graph, k) {
                let cn = self.node(c);
                cn.rc += 1;
                if cn.color != Color::Black {
                    cn.color = Color::Black;
                    stack.push(c);
                }
            }
        }
    }

    fn scan(&mut self, root: Key) {
        let mut stack = vec![root];
        while let Some(k) = stack.pop() {
            let n = self.node(k);
            if n.color != Color::Grey {
                continue;
            }
            if n.rc > 0 {
                self.scan_black(k);
            } else {
                n.color = Color::White;
                for c in reachable(&self.graph, k) {
                    stack.push(c);
                }
            }
        }
    }

    /// Returns the number of garbage objects and arrays (references are
    /// not counted, like Zend).
    fn collect_white(&mut self, root: Key, garbage: &mut Vec<Key>) -> usize {
        let mut count = 0;
        let mut stack = vec![root];
        while let Some(k) = stack.pop() {
            if self.graph.strong_count(k) == 0 {
                // A native trace can have visited a temporary that was not
                // retained. Expired handles are not collectable heap nodes.
                self.node(k).color = Color::Black;
                continue;
            }
            let n = self.node(k);
            if n.color != Color::White {
                continue;
            }
            n.color = Color::Dead;
            if !matches!(k, Key::Ref(_)) {
                count += 1;
            }
            garbage.push(k);
            let ch = reachable(&self.graph, k);
            for c in ch.into_iter().rev() {
                stack.push(c);
            }
        }
        count
    }
}

/// Two-finger compaction (`gc_compact`) of the roots that scanned white.
/// `keys` is the buffer in slot order, including the unused holes removal
/// left behind; black roots are holes too. The result is the buffer PHP walks
/// when it calls destructors.
fn compact_white_roots(keys: &[Option<Key>], c: &Collector) -> Vec<Key> {
    // index 0 is unused, matching `GC_FIRST_ROOT == 1`
    let mut buf = Vec::with_capacity(keys.len() + 1);
    buf.push(None);
    for k in keys {
        let white = k.is_some_and(|k| c.nodes.get(&k).is_some_and(|n| n.color == Color::White));
        buf.push(if white { *k } else { None });
    }
    let first_unused = buf.len();
    let whites = buf.iter().filter(|s| s.is_some()).count();
    if whites > 0 && whites + 1 != first_unused {
        // `end = GC_IDX2PTR(num_roots)`: stop once `scan` enters the
        // compacted prefix
        let end = whites as isize;
        let mut free = 1isize;
        let mut scan = first_unused as isize - 1;
        while free < scan {
            while (free as usize) < buf.len() && buf[free as usize].is_some() {
                free += 1;
            }
            while scan > 0 && buf[scan as usize].is_none() {
                scan -= 1;
            }
            if scan > free {
                buf[free as usize] = buf[scan as usize].take();
                free += 1;
                scan -= 1;
                if scan <= end {
                    break;
                }
            } else {
                break;
            }
        }
    }
    buf.into_iter().flatten().collect()
}

fn needs_dtor(o: &ZObject) -> bool {
    o.flags.get() & oflags::DESTRUCTOR_CALLED == 0
        && (o.ce.magic.dtor.is_some() || o.flags.get() & oflags::NATIVE_DTOR != 0)
}

/// `gc_adjust_threshold`: the buffer grows with it, so a larger threshold
/// needs a larger buffer.
fn adjust_threshold(count: i64) {
    let roots_now = ROOTS.with(|r| r.borrow().slots.iter().flatten().count());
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
            }
        } else if cur > THRESHOLD_DEFAULT {
            t.set((cur - THRESHOLD_STEP).max(THRESHOLD_DEFAULT));
        }
    });
}

impl Vm<'_> {
    /// Collect at a safepoint when the root buffer reached the threshold.
    pub fn gc_safepoint(&mut self) {
        if take_pending() && !active() && enabled() {
            let count = self.gc_collect_cycles();
            // `gc_possible_root_when_full` -> `gc_adjust_threshold`: only an
            // automatic collection resizes the buffer and threshold
            adjust_threshold(count);
            drain_overflow();
        }
    }

    /// `zend_gc_collect_cycles`.
    pub fn gc_collect_cycles(&mut self) -> i64 {
        if active() {
            return 0;
        }
        set_flag(GC_FLAG_ACTIVE, true);
        let start = hrtime();
        let mut total = 0;
        // objects whose destructors ran stay (as zombies) in the buffer
        let mut carry: Vec<ZObj> = Vec::new();
        let mut rerun = false;
        loop {
            let (count, next) = self.gc_run(std::mem::take(&mut carry));
            total += count;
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
        set_flag(GC_FLAG_ACTIVE, false);
        let elapsed = hrtime().saturating_sub(start);
        STATS.with(|s| s.borrow_mut().collector_ns += elapsed);
        total as i64
    }

    /// One collection pass. Returns the count and, if destructors ran, the
    /// objects to keep as roots for the rerun.
    fn gc_run(&mut self, carry: Vec<ZObj>) -> (usize, Option<Vec<ZObj>>) {
        let graph = Graph::default();
        // possible roots, in buffer order
        let mut roots: Vec<KernelRc<ZObject>> = Vec::new();
        let mut refs: Vec<KernelRc<Reference>> = Vec::new();
        // slot order, holes included: `gc_compact` needs them to decide
        // which end of the buffer a white root moves to
        let mut slots: Vec<Option<Key>> = Vec::new();
        let mut keys: Vec<Key> = Vec::new();
        let mut seen: std::collections::HashSet<Key> = Default::default();
        for o in &carry {
            o.gc_idx.set(0);
            let key = graph.object(o.rc());
            if seen.insert(key) {
                slots.push(Some(key));
                keys.push(key);
                roots.push(o.rc().clone());
            }
        }
        // Upgrade weak entries to the same temporary strong holds counted by
        // trial deletion below. Expired entries remain holes for compaction.
        let buffered = ROOTS.with(|roots| {
            let mut roots = roots.borrow_mut();
            roots.holes.clear();
            std::mem::take(&mut roots.slots)
        });
        for r in buffered {
            let Some(r) = r else {
                slots.push(None);
                continue;
            };
            match r {
                Root::Obj(weak) => {
                    let Some(rc) = weak.upgrade() else {
                        slots.push(None);
                        continue;
                    };
                    rc.gc_idx.set(0);
                    let k = graph.object(&rc);
                    slots.push(Some(k));
                    if seen.insert(k) {
                        keys.push(k);
                        roots.push(rc);
                    } else {
                        drop(rc);
                    }
                }
                Root::Ref(weak) => {
                    let Some(rc) = weak.upgrade() else {
                        slots.push(None);
                        continue;
                    };
                    rc.gc_idx.set(0);
                    let k = graph.reference(&rc);
                    slots.push(Some(k));
                    keys.push(k);
                    refs.push(rc);
                }
            }
        }
        drop(carry);
        if keys.is_empty() {
            return (0, None);
        }
        set_flag(GC_FLAG_COLLECTING, true);
        STATS.with(|s| s.borrow_mut().runs += 1);
        // Zend's GC uses its own allocator arena, not request memory: these
        // Rust maps must not count against memory_limit or trip a second OOM.
        let _gc_pause = crate::mem::pause();
        let mut c = Collector {
            graph,
            nodes: FastHashMap::default(),
            wm: FastHashMap::default(),
            extra: Vec::new(),
        };
        // our own handles are not references from the heap (a carried
        // object may also hold its ZObj from the previous pass: dropped above)
        for &k in &keys {
            c.node(k).rc -= 1;
        }
        for &k in &keys {
            c.mark_grey(k);
        }
        for &k in &keys {
            c.scan(k);
        }
        // maps or keys that were grey on the other side of a WeakMap entry
        let mut i = 0;
        while i < c.extra.len() {
            let k = c.extra[i];
            i += 1;
            c.scan(k);
        }
        let mut garbage = Vec::new();
        let mut count = 0;
        // `gc_collect_roots`: black roots come out of the buffer and
        // `gc_compact` slides the white ones into the holes from the end, so
        // destructor order is not insertion order.
        let mut starts = compact_white_roots(&slots, &c);
        for k in &c.extra {
            if c.nodes.get(k).is_some_and(|n| n.color == Color::White) && !starts.contains(k) {
                starts.push(*k);
            }
        }
        for &k in &starts {
            count += c.collect_white(k, &mut garbage);
        }
        drop(refs);
        // keep everything alive while we work
        let mut held_objs: Vec<ZObj> = Vec::new();
        // Arrays and references have no handles, but dismantling an object's
        // properties releases the array that is still later in `garbage`; hold
        // them too so the destroy loop never touches freed storage (gc_006).
        let mut held_arrays: Vec<ArrayHandle> = Vec::new();
        let mut held_refs: Vec<KernelRc<Reference>> = Vec::new();
        for k in &garbage {
            match c.graph.upgrade(*k).expect("live white GC node") {
                StrongNode::Obj(value) => held_objs.push(ZObj::from_rc(value)),
                StrongNode::Arr(value) => held_arrays.push(value),
                StrongNode::Ref(value) => held_refs.push(value),
            }
        }
        // A live WeakMap key is removed from the buffer once it scans black,
        // and the next refcount drop is often the value array, not the key.
        // Arrays are not roots, so keep the key buffered or the cycle is
        // invisible to the next collection (gh10043-005). Consuming `roots`
        // here also matches Zend: their handles are gone before the
        // destructors run, so a destructor sees itself at refcount 1.
        let garbage_ptr: std::collections::HashSet<usize> = garbage
            .iter()
            .filter_map(|k| match k {
                Key::Obj(p) => Some(*p as usize),
                _ => None,
            })
            .collect();
        let mut weak_alive: Vec<ZObj> = Vec::new();
        for rc in roots {
            let o = ZObj::from_rc(rc);
            if !garbage_ptr.contains(&(o.as_ptr() as usize))
                && crate::builtins::classobj::has_weak_entry(&o)
            {
                weak_alive.push(o);
            }
        }
        let mut zombies: Option<Vec<ZObj>> = None;

        if held_objs.iter().any(|o| needs_dtor(o.inner())) {
            // objects with destructors (and what they reference) survive this
            // run; they are possible roots of the rerun
            let dtor_objs: Vec<WeakZObj> = held_objs
                .iter()
                .filter(|o| needs_dtor(o.inner()))
                .map(|o| o.downgrade())
                .collect();
            for o in &held_objs {
                if !needs_dtor(o.inner()) {
                    o.set_flag(oflags::DESTRUCTOR_CALLED);
                }
            }
            let mut removed: std::collections::HashSet<Key> = Default::default();
            for w in &dtor_objs {
                let mut stack = vec![Key::Obj(w.as_ptr())];
                while let Some(k) = stack.pop() {
                    if !removed.insert(k) {
                        continue;
                    }
                    for ch in reachable(&c.graph, k) {
                        if c.nodes.contains_key(&ch) {
                            stack.push(ch);
                        }
                    }
                }
            }
            let removed_count = garbage
                .iter()
                .filter(|k| removed.contains(k) && !matches!(k, Key::Ref(_)))
                .count();
            garbage.retain(|k| !removed.contains(k));
            // what survives this pass is no longer garbage
            for k in &removed {
                if let Some(n) = c.nodes.get_mut(k) {
                    n.color = Color::Black;
                }
            }
            count -= removed_count;
            // Neither array COW nor callback-visible allocation lifetimes may
            // observe the collector's temporary weak graph registry.
            c.graph.clear();
            // release our holds on what survives this pass: destructors may
            // free those objects normally
            held_objs.retain(|o| !removed.contains(&Key::Obj(o.as_ptr())));
            set_flag(GC_FLAG_COLLECTING, false);
            let mut next = Vec::new();
            // `EG(active_fiber)`: only then do destructors run on the
            // collector's own fiber (`gc_call_destructors_in_fiber`); from the
            // main context they run inline (`gc_call_destructors`)
            let on_fiber = !self.ext.fiber_chain.is_empty();
            let mut dtor_list: Vec<ZObj> = Vec::new();
            let dtor_start = hrtime();
            for w in dtor_objs {
                let Some(o) = w.upgrade().map(ZObj::from_rc) else {
                    continue;
                };
                if o.flags() & oflags::DESTRUCTOR_CALLED == 0 {
                    if on_fiber {
                        dtor_list.push(o.clone());
                    } else {
                        o.set_flag(oflags::DESTRUCTOR_CALLED);
                        if o.flags() & oflags::NATIVE_DTOR != 0 {
                            self.native_dtor(&o);
                        } else if let Some(d) = o.ce().magic.dtor.clone() {
                            self.call_destructor(&o, &d);
                        }
                        if self.bailout {
                            set_flag(GC_FLAG_ACTIVE, false);
                            return (0, None);
                        }
                    }
                }
                // GC_DELREF: kept (possibly at refcount zero) for the rerun
                next.push(o);
            }
            #[cfg(not(target_os = "wasi"))]
            if !dtor_list.is_empty() {
                crate::builtins::fiber::gc_call_destructors_in_fiber(self, dtor_list);
            }
            let dtor_ns = hrtime().saturating_sub(dtor_start);
            STATS.with(|s| s.borrow_mut().dtor_ns += dtor_ns);
            if self.bailout {
                set_flag(GC_FLAG_ACTIVE, false);
                return (0, None);
            }
            // PHP's GC_DELREF does not free: a count of 0 stays buffered for
            // the rerun. Rc cannot represent that, so a last handle is kept.
            // Anything still held elsewhere is released now — `possible_root`
            // records a surviving cycle, and freeing the other garbage can
            // drop a generator whose only real ref was that garbage
            // (bug #76427).
            let mut keep = Vec::new();
            for o in next {
                if KernelRc::strong_count(o.rc()) == 1 {
                    keep.push(o);
                } else {
                    drop(o);
                }
            }
            zombies = Some(keep);
            set_flag(GC_FLAG_COLLECTING, true);
            // Only retained nodes are needed to rank the remaining garbage.
            for object in &held_objs {
                c.graph.object(object.rc());
            }
            for array in &held_arrays {
                c.graph.array(array);
            }
            for reference in &held_refs {
                c.graph.reference(reference);
            }
        }
        // `zend_gc_collect_cycles` frees a garbage root by running `free_obj`,
        // which releases the object's values and with them the nested
        // objects; a nested object's handle is therefore put back on the
        // store's free list before its parent's. Rank the objects in that
        // post-order (`free_obj`'s release order) and release the holds in it.
        let mut next_rank = 0u32;
        for &root in &starts {
            let mut stack = vec![root];
            while let Some(k) = stack.pop() {
                match c.nodes.get(&k).map(|n| n.color) {
                    Some(Color::Visiting) => {
                        let n = c.nodes.get_mut(&k).unwrap();
                        n.color = Color::Done;
                        n.rank = next_rank;
                        next_rank += 1;
                    }
                    Some(Color::Dead) => {
                        c.nodes.get_mut(&k).unwrap().color = Color::Visiting;
                        stack.push(k);
                        let ch = destroy_children(&c.graph, k);
                        // only Dead children are work: a Visiting or Done one is
                        // a back edge or already ranked, and `Visiting` in the
                        // match arm above is this node's own end marker
                        for ch in ch.into_iter().rev() {
                            if c.nodes.get(&ch).is_some_and(|n| n.color == Color::Dead) {
                                stack.push(ch);
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        let rank = |o: &ZObj| {
            c.nodes
                .get(&Key::Obj(o.as_ptr()))
                .map_or(u32::MAX, |n| n.rank)
        };
        held_objs.sort_by_key(rank);
        let object_index: FastHashMap<_, _> = held_objs
            .iter()
            .enumerate()
            .map(|(index, value)| (value.as_ptr(), index))
            .collect();
        let array_index: FastHashMap<_, _> = held_arrays
            .iter()
            .enumerate()
            .map(|(index, value)| (ArrayHandle::as_ptr(value), index))
            .collect();
        let reference_index: FastHashMap<_, _> = held_refs
            .iter()
            .enumerate()
            .map(|(index, value)| (KernelRc::as_ptr(value), index))
            .collect();
        c.graph.clear();
        // a WeakMap entry dies with its key
        let dead: FastHashSet<usize> = garbage
            .iter()
            .filter_map(|k| match k {
                Key::Obj(p) => Some(*p as usize),
                _ => None,
            })
            .collect();
        // hold the removed values until their storage has been dismantled
        let held_entries = crate::builtins::classobj::purge_collected_keys(&dead);
        // destroy: release everything the garbage holds, then the garbage
        // itself in buffer order (handles go back to the free list in order)
        let free_start = hrtime();
        // native `Extra` states are released after every object has been
        // dismantled; their zvals are not kept, since `held_objs` already
        // keeps the garbage itself alive
        let mut trash_extra: Vec<Extra> = Vec::new();
        crate::object::set_no_dtors(true);
        for k in &garbage {
            match *k {
                Key::Obj(p) => {
                    let o = &held_objs[object_index[&p]];
                    o.flags
                        .set(o.flags.get() | oflags::DESTRUCTOR_CALLED | oflags::FREE_CALLED);
                    let props = std::mem::take(&mut *o.props.borrow_mut());
                    drop(props);
                    let dynamic = o.dyn_props.borrow_mut().take();
                    if let Some(d) = dynamic {
                        drop(Zval::arr(BoxArray::into_inner(d)));
                    }
                    let ex = std::mem::replace(&mut *o.extra.borrow_mut(), Extra::None);
                    if !matches!(ex, Extra::None) {
                        trash_extra.push(ex);
                    }
                }
                Key::Arr(p) => {
                    let owner = &held_arrays[array_index[&p]];
                    // Release detached ownership at the original position in
                    // destruction order, after the storage borrow has ended.
                    drop(Zval::arr(owner.detach_for_gc()));
                }
                Key::Ref(p) => {
                    drop(held_refs[reference_index[&p]].val.replace(Zval::Null));
                }
            }
        }
        drop(trash_extra);
        drop(held_entries);
        drop(held_objs);
        drop(held_arrays);
        drop(held_refs);
        crate::object::set_no_dtors(false);
        set_flag(GC_FLAG_COLLECTING, false);
        // re-buffer surviving keys now that refcount drops are roots again
        drop(weak_alive);
        let free_ns = hrtime().saturating_sub(free_start);
        STATS.with(|s| {
            let mut s = s.borrow_mut();
            s.free_ns += free_ns;
            s.collected += count as i64;
        });
        (count, zombies)
    }
}

#[cfg(test)]
mod request_reset_tests {
    use super::*;

    #[test]
    fn graph_handles_count_without_owning_and_expire_safely() {
        let graph = Graph::default();
        let array = ArrayHandle::new(ZArray::new());
        let key = graph.array(&array);
        assert_eq!(graph.strong_count(key), 1);
        let Some(StrongNode::Arr(hold)) = graph.upgrade(key) else {
            panic!("live typed array handle");
        };
        assert!(ArrayHandle::ptr_eq(&array, &hold));
        assert_eq!(graph.strong_count(key), 2);
        drop(hold);
        drop(array);
        assert_eq!(graph.strong_count(key), 0);
        assert!(graph.upgrade(key).is_none());
    }

    #[test]
    fn dropping_graph_handles_before_callbacks_preserves_unique_array_identity() {
        let graph = Graph::default();
        let mut array = ArrayHandle::new(ZArray::new());
        let original = ArrayHandle::as_ptr(&array);
        graph.array(&array);
        assert_eq!(ArrayHandle::weak_count(&array), 1);
        graph.clear();
        ArrayHandle::make_mut(&mut array).push(Zval::Long(1));
        assert_eq!(ArrayHandle::as_ptr(&array), original);
    }

    #[test]
    fn graph_weak_headers_do_not_retain_reference_payload_charges() {
        crate::mem::calibrate();
        let baseline = crate::mem::usage_now();
        let graph = Graph::default();
        let reference = ZRef::new(Zval::Null);
        graph.reference(&reference.0);
        let retained = crate::mem::usage_now();
        assert!(retained > baseline);
        drop(reference);
        assert_eq!(crate::mem::usage_now(), baseline);
        graph.clear();
        assert_eq!(crate::mem::usage_now(), baseline);
    }

    #[test]
    fn root_buffer_is_nonowning_and_last_owner_removes_its_entry() {
        reset();
        let reference = ZRef::new(Zval::new_arr());
        let weak = KernelRc::downgrade(&reference.0);
        possible_ref_root(&reference.0);
        assert_eq!(reference.refcount(), 1);
        assert_eq!(status().3, 1);
        drop(reference);
        assert!(weak.upgrade().is_none());
        assert_eq!(status().3, 0);
        reset();
    }

    #[test]
    fn request_teardown_upgrades_buffered_reference_cycles() {
        reset();
        let reference = ZRef::new(Zval::Null);
        let weak = KernelRc::downgrade(&reference.0);
        reference.set(Zval::Ref(reference.clone()));
        possible_ref_root(&reference.0);
        drop(reference);
        assert!(weak.upgrade().is_some());
        assert_eq!(status().3, 1);
        release_request_references();
        assert!(weak.upgrade().is_none());
        assert_eq!(status().3, 0);
        reset();
    }

    #[test]
    fn expired_root_handles_are_skipped_safely() {
        let mut vm = Vm::new();
        reset();
        let reference = ZRef::new(Zval::Null);
        let weak = KernelRc::downgrade(&reference.0);
        drop(reference);
        // Model a stale entry without its normal owner-removal hook. Neither
        // request teardown nor collection may recover ownership from it.
        push_root(Root::Ref(weak));
        release_request_references();
        assert_eq!(vm.gc_collect_cycles(), 0);
        assert_eq!(status().3, 0);
        reset();
    }

    #[test]
    fn root_buffer_reuses_lowest_holes_and_evicts_stale_indices() {
        let mut vm = Vm::new();
        reset();
        let push = || push_root(Root::Ref(KernelWeak::new()));
        let remove = |slot| remove_root(&Cell::new(slot));

        assert_eq!([push(), push(), push(), push()], [1, 2, 3, 4]);
        remove(3);
        remove(1);
        assert_eq!([push(), push()], [1, 3]);

        remove(3);
        remove(4);
        assert_eq!(push(), 3);
        remove(2);
        assert_eq!(vm.gc_collect_cycles(), 0);
        assert_eq!([push(), push(), push()], [1, 2, 3]);

        remove(2);
        reset();
        assert_eq!([push(), push()], [1, 2]);
        reset();
    }

    #[test]
    fn reset_does_not_rebuffer_owned_overflow_values() {
        reset();
        let owner = ZRef::new(Zval::new_arr());
        defer_overflow(Overflow::Ref(owner.clone()));
        reset();
        assert!(ROOTS.with(|roots| roots.borrow().slots.is_empty()));
        assert!(OVERFLOW.with(|roots| roots.borrow().is_empty()));
        assert_eq!(owner.0.gc_idx.get(), 0);
        drop(owner);
        reset();
    }

    #[test]
    fn request_teardown_breaks_cycles_in_unbuffered_overflow_references() {
        reset();
        let reference = ZRef::new(Zval::Null);
        let weak = KernelRc::downgrade(&reference.0);
        let mut array = ZArray::new();
        array.push(Zval::Ref(reference.clone()));
        reference.set(Zval::arr(array));
        defer_overflow(Overflow::Ref(reference));
        release_request_references();
        reset();
        assert!(weak.upgrade().is_none());
    }
}
