//! Cycle collector (`zend_gc.c`): synchronous Bacon-Rajan trial deletion
//! over objects, arrays and references, driven by a buffer of possible
//! roots. Objects become possible roots when a handle to them is dropped
//! without freeing them (refcount decremented to non-zero); references are
//! tracked from creation. Counting, destructor handling (run destructors,
//! keep their objects for a second pass) and free order follow Zend, which
//! makes `gc_collect_cycles()` results and handle reuse match.

use hashbrown::HashMap as FastMap;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::mem::ManuallyDrop;
use std::rc::{Rc, Weak};

use crate::array::ZArray;
use crate::object::{Extra, ZObj, ZObject, oflags};
use crate::vm::Vm;
use crate::zval::{Reference, ZRef, Zval};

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

const FLAG_ENABLED: u32 = 1;
const FLAG_ACTIVE: u32 = 2;
/// traversing / freeing: refcount changes are not new roots
const FLAG_COLLECTING: u32 = 4;
const FLAG_SUPPRESS: u32 = 8;

struct Buffers {
    roots: Vec<Root>,
    /// Roots that hit `gc_possible_root_when_full`: held (ADDREF) until the
    /// collection they triggered has finished, then inserted if still live.
    overflow: Vec<Overflow>,
    threshold: usize,
    /// `GC_G(buf_size)`: the root buffer's capacity (it only reports, except
    /// that gc_adjust_threshold cannot raise the threshold past it)
    buf_size: usize,
}

/// The collector's hot per-thread state in one thread-local: a freed object
/// asks about the flags, the buffer and its threshold in the same call, and
/// each separate `thread_local!` would cost its own lookup.
struct GcTls {
    /// `ENABLED | ACTIVE | COLLECTING | SUPPRESS` in one cell: the hot
    /// `possible_root` path tests all of them on every freed object.
    flags: Cell<u32>,
    /// The root buffer, its overflow list and the threshold: `buffer_full`
    /// and `push_root` run once per buffered object.
    buffers: RefCell<Buffers>,
    /// a root-buffer overflow waits for the next safepoint
    pending: Cell<bool>,
}

thread_local! {
    static GC: GcTls = const {
        GcTls {
            flags: Cell::new(FLAG_ENABLED),
            buffers: RefCell::new(Buffers {
                roots: Vec::new(),
                overflow: Vec::new(),
                threshold: THRESHOLD_DEFAULT,
                buf_size: BUF_DEFAULT,
            }),
            pending: Cell::new(false),
        }
    };
    static STATS: RefCell<GcStats> = RefCell::new(GcStats::default());
    /// `GC_G(activated_at)`: `gc_reset()`'s timestamp
    static ACTIVATED_AT: Cell<u64> = const { Cell::new(0) };
    /// arrays that are compile-time literals (Zend's immutable arrays)
    static IMMUTABLE: RefCell<std::collections::HashSet<usize>> = RefCell::new(Default::default());
}

/// A buffer entry. Zend keeps the bare `zend_refcounted*`, and the owner
/// removes its slot when it is freed (`GC_REMOVE_FROM_BUFFER`), so the buffer
/// never outlives what it points at — and never keeps it alive either.
enum Root {
    Obj(*const ZObject),
    Ref(*const Reference),
}

impl Root {
    fn set_idx(&self, idx: u32) {
        // SAFETY: an entry still in the buffer points at a live owner, and
        // `remove_root` fixes the moved entry's index when it swaps.
        unsafe {
            match self {
                Root::Obj(p) => (**p).gc_idx.set(idx),
                Root::Ref(p) => (**p).gc_idx.set(idx),
            }
        }
    }
}

/// A root deferred by `gc_possible_root_when_full`. The handle is the ADDREF
/// that keeps it alive across the collection.
enum Overflow {
    Obj(ZObj),
    Ref(ZRef),
}

#[inline]
fn flag(bit: u32) -> bool {
    GC.with(|g| g.flags.get() & bit != 0)
}

fn set_flag(bit: u32, on: bool) {
    GC.with(|g| {
        g.flags.set(if on {
            g.flags.get() | bit
        } else {
            g.flags.get() & !bit
        })
    });
}

/// Append `r` and return its 1-based index (`0` means "not buffered").
fn push_root(r: Root) -> u32 {
    GC.with(|g| push_root_in(g, r))
}

#[inline]
fn push_root_in(g: &GcTls, r: Root) -> u32 {
    let mut b = g.buffers.borrow_mut();
    // Zend allocates the persistent root buffer with pemalloc(..., 1),
    // outside the request heap reported by memory_get_usage(). Only a
    // growth allocates, so only that push pays for the guard.
    let _untracked = (b.roots.len() == b.roots.capacity()).then(crate::mem::pause);
    b.roots.push(r);
    b.roots.len() as u32
}

/// `zend_vm_stack_free_args` frees argument zvals with `zval_ptr_dtor_nogc`,
/// which does not call `gc_check_possible_root`; releasing them in Rust must
/// not register a possible root the reference never had.
pub fn suppress_roots<R>(f: impl FnOnce() -> R) -> R {
    let old = flag(FLAG_SUPPRESS);
    set_flag(FLAG_SUPPRESS, true);
    let r = f();
    set_flag(FLAG_SUPPRESS, old);
    r
}

/// `gc_check_possible_root` for an object whose refcount was decremented.
/// The root buffers are thread-locals: at thread exit their destructors free
/// the deferred roots, and a drop there must not buffer again (the buffer it
/// would push into may be the one being destroyed, which recurses forever).
/// A failed `try_with` is that teardown; Zend's shutdown frees the store
/// without collecting, so nothing is lost.
#[inline]
pub fn possible_root(o: &Rc<ZObject>) {
    if o.gc_idx.get() != 0 {
        return;
    }
    let _ = GC.try_with(|g| {
        let flags = g.flags.get();
        if flags & (FLAG_COLLECTING | FLAG_SUPPRESS) != 0 {
            return;
        }
        // `gc_possible_root_when_full`: collect before this root is inserted,
        // and keep an extra reference so the collection cannot free it.
        let full = {
            let b = g.buffers.borrow();
            b.threshold > 0 && b.roots.len() >= b.threshold - 1
        };
        if full && flags & (FLAG_ACTIVE | FLAG_ENABLED) == FLAG_ENABLED {
            g.buffers
                .borrow_mut()
                .overflow
                .push(Overflow::Obj(ZObj::from_rc(o.clone())));
            g.pending.set(true);
            crate::object::request_safepoint();
            return;
        }
        let idx = push_root_in(g, Root::Obj(Rc::as_ptr(o)));
        o.gc_idx.set(idx);
    });
}

/// ... for a reference.
#[inline]
pub fn possible_ref_root(r: &Rc<Reference>) {
    if r.gc_idx.get() != 0 {
        return;
    }
    let _ = GC.try_with(|g| {
        let flags = g.flags.get();
        if flags & (FLAG_COLLECTING | FLAG_SUPPRESS) != 0 {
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
        let full = {
            let b = g.buffers.borrow();
            b.threshold > 0 && b.roots.len() >= b.threshold - 1
        };
        if full && flags & (FLAG_ACTIVE | FLAG_ENABLED) == FLAG_ENABLED {
            g.buffers
                .borrow_mut()
                .overflow
                .push(Overflow::Ref(ZRef(r.clone())));
            g.pending.set(true);
            crate::object::request_safepoint();
            return;
        }
        let idx = push_root_in(g, Root::Ref(Rc::as_ptr(r)));
        r.gc_idx.set(idx);
    });
}

/// After the collection a full buffer triggered, insert roots that survived
/// and were not already buffered by a destructor (`GC_INFO` still clear).
fn drain_overflow() {
    let items = GC.with(|g| std::mem::take(&mut g.buffers.borrow_mut().overflow));
    for item in items {
        match item {
            Overflow::Obj(o) => {
                if o.rc().gc_idx.get() == 0 && Rc::strong_count(o.rc()) > 1 {
                    let idx = push_root(Root::Obj(o.as_ptr()));
                    o.rc().gc_idx.set(idx);
                }
                // release the ADDREF. Already buffered, so this does not
                // re-enter the full-buffer path.
                drop(o);
            }
            Overflow::Ref(r) => {
                if r.0.gc_idx.get() == 0 && Rc::strong_count(&r.0) > 1 {
                    let idx = push_root(Root::Ref(Rc::as_ptr(&r.0)));
                    r.0.gc_idx.set(idx);
                }
                drop(r);
            }
        }
    }
}

/// `GC_REMOVE_FROM_BUFFER`: the owner is being freed, so its slot goes too.
/// The last entry moves into the hole and takes over its index.
pub fn remove_root(idx: &Cell<u32>) {
    let i = idx.replace(0) as usize;
    if i == 0 {
        return;
    }
    // a free during thread-local teardown finds the buffer already gone
    let _ = GC.try_with(|g| {
        let Ok(mut b) = g.buffers.try_borrow_mut() else {
            return;
        };
        let i = i - 1;
        if i >= b.roots.len() {
            return;
        }
        b.roots.swap_remove(i);
        if let Some(moved) = b.roots.get(i) {
            moved.set_idx(i as u32 + 1);
        }
    });
}

pub fn register_immutable(a: &Rc<ZArray>) {
    IMMUTABLE.with(|s| s.borrow_mut().insert(Rc::as_ptr(a) as usize));
    for (_, v) in a.iter() {
        if let Zval::Arr(c) = v {
            register_immutable(c);
        }
    }
}

/// `GC_FLAGS(ht) & IS_ARRAY_IMMUTABLE`: the table is a literal, so nothing can
/// destroy it mid-lookup.
pub fn is_immutable(a: &Rc<ZArray>) -> bool {
    IMMUTABLE.with(|s| s.borrow().contains(&(Rc::as_ptr(a) as usize)))
}

pub fn take_pending() -> bool {
    GC.with(|g| g.pending.replace(false))
}

/// A root-buffer overflow is waiting for the next safepoint. Zend collects
/// synchronously inside the `gc_possible_root` call instead, so whatever the
/// interrupted destruction does afterwards happens after the collection.
pub fn is_pending() -> bool {
    // ZObject::drop asks this while the thread's GcTls may already be
    // destroyed (it drops deferred roots); teardown has no safepoint left.
    GC.try_with(|g| g.pending.get()).unwrap_or(false)
}

/// `gc_reset`: request startup restores the collector's globals. A worker
/// thread runs many requests, so the previous request's roots and stats must
/// not carry over. Dropping the roots does not free anything the old Vm did
/// not already free (they are weak references).
pub fn reset() {
    GC.with(|g| {
        let mut b = g.buffers.borrow_mut();
        b.roots.clear();
        b.overflow.clear();
        b.threshold = THRESHOLD_DEFAULT;
        b.buf_size = BUF_DEFAULT;
        g.flags.set(FLAG_ENABLED);
        g.pending.set(false);
    });
    IMMUTABLE.with(|s| s.borrow_mut().clear());
    STATS.with(|s| *s.borrow_mut() = GcStats::default());
    ACTIVATED_AT.with(|a| a.set(hrtime()));
}

/// Break reference/array-only cycles at request teardown, including when GC
/// was disabled. Objects are dismantled separately by the object store. Take
/// strong holds before releasing any values: their drops mutate the buffer.
pub(crate) fn release_request_references() {
    let refs: Vec<Rc<Reference>> = GC.with(|g| {
        g.buffers
            .borrow()
            .roots
            .iter()
            .filter_map(|root| match root {
                Root::Ref(p) => {
                    // SAFETY: a registered root is live until its owner's Drop
                    // removes it. No values are released while it is borrowed.
                    unsafe {
                        Rc::increment_strong_count(*p);
                        Some(Rc::from_raw(*p))
                    }
                }
                Root::Obj(_) => None,
            })
            .collect()
    });
    suppress_roots(|| {
        for r in &refs {
            drop(r.val.replace(Zval::Null));
        }
        drop(refs);
    });
}

pub fn set_enabled(on: bool) {
    set_flag(FLAG_ENABLED, on);
}
pub fn enabled() -> bool {
    flag(FLAG_ENABLED)
}
pub fn active() -> bool {
    flag(FLAG_ACTIVE)
}
pub fn status() -> (i64, i64, usize, usize) {
    let (runs, collected) = STATS.with(|s| {
        let s = s.borrow();
        (s.runs, s.collected)
    });
    let (threshold, roots) = GC.with(|g| {
        let b = g.buffers.borrow();
        (b.threshold, b.roots.len())
    });
    (runs, collected, threshold, roots)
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
    GC.with(|g| g.buffers.borrow().buf_size)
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

fn strong_count(k: Key) -> isize {
    // SAFETY: every key was taken from a live Rc (Rc::as_ptr), and nothing
    // is freed while the collector traverses.
    unsafe {
        match k {
            Key::Obj(p) => Rc::strong_count(&ManuallyDrop::new(Rc::from_raw(p))) as isize,
            Key::Arr(p) => Rc::strong_count(&ManuallyDrop::new(Rc::from_raw(p))) as isize,
            Key::Ref(p) => Rc::strong_count(&ManuallyDrop::new(Rc::from_raw(p))) as isize,
        }
    }
}

fn arr_key(a: &Rc<ZArray>, out: &mut Vec<Key>) {
    let p = Rc::as_ptr(a);
    if !IMMUTABLE.with(|s| s.borrow().contains(&(p as usize))) {
        out.push(Key::Arr(p));
    }
}

fn zval_key(v: &Zval, out: &mut Vec<Key>) {
    match v {
        Zval::Obj(o) => out.push(Key::Obj(o.as_ptr())),
        Zval::Arr(a) => arr_key(a, out),
        Zval::Ref(r) => out.push(Key::Ref(Rc::as_ptr(&r.0))),
        _ => {}
    }
}

fn frame_children(f: &crate::vm::Frame, out: &mut Vec<Key>) {
    for v in f.slots.iter().chain(f.args.iter()) {
        zval_key(v, out);
    }
    if let Some(t) = &f.this {
        out.push(Key::Obj(t.as_ptr()));
    }
    if let Some(c) = f.cold().and_then(|c| c.closure.as_ref()) {
        out.push(Key::Obj(c.as_ptr()));
    }
    // a suspended frame can hold a half-built call (yield in an argument list)
    for c in &f.calls {
        if let Some(t) = &c.this {
            out.push(Key::Obj(t.as_ptr()));
        }
        if let Some(cl) = &c.closure {
            out.push(Key::Obj(cl.as_ptr()));
        }
        for v in &c.args {
            zval_key(v, out);
        }
        if let Some(n) = &c.named {
            for (_, v) in n.iter() {
                zval_key(v, out);
            }
        }
    }
    // an in-progress foreach in a suspended frame
    for (_, it) in f.cold().map_or(&[][..], |c| &c.iters) {
        match it {
            crate::vm::iter::FeIter::Arr { arr, .. } => arr_key(arr, out),
            crate::vm::iter::FeIter::ArrRef { r, .. } => out.push(Key::Ref(Rc::as_ptr(&r.0))),
            crate::vm::iter::FeIter::Pdo { obj, ahead, .. } => {
                out.push(Key::Obj(obj.as_ptr()));
                if let Some(v) = ahead {
                    zval_key(v, out);
                }
            }
            crate::vm::iter::FeIter::Props { obj, .. }
            | crate::vm::iter::FeIter::Dll { obj, .. }
            | crate::vm::iter::FeIter::SplArr { obj, .. }
            | crate::vm::iter::FeIter::Fixed { obj, .. }
            | crate::vm::iter::FeIter::Iter { obj, .. }
            | crate::vm::iter::FeIter::Gen { obj, .. }
            | crate::vm::iter::FeIter::WeakMap { obj, .. } => out.push(Key::Obj(obj.as_ptr())),
        }
    }
    if let Some(s) = f.cold().and_then(|c| c.sym.as_ref()) {
        for (_, v) in s.iter() {
            zval_key(v, out);
        }
    }
}

/// `get_gc`: the collectable values an object holds strong references to.
fn children(k: Key) -> Vec<Key> {
    let mut out = Vec::new();
    children_into(k, &mut out);
    out
}

/// `children`, appended to `out`. The traversal reuses one buffer, so this
/// must not allocate per node.
fn children_into(k: Key, out: &mut Vec<Key>) {
    // SAFETY: see strong_count
    unsafe {
        match k {
            Key::Obj(p) => {
                let o = &*p;
                if o.flags.get() & oflags::FREE_CALLED != 0 {
                    return;
                }
                // zend_lazy_object_get_gc: a lazy object's collectable values
                // are its initializer (or an initialized proxy's instance),
                // plus a properties table when it was materialized
                if o.flags.get() & (oflags::LAZY_UNINIT | oflags::LAZY_PROXY) != 0 {
                    if let Some(v) = crate::builtins::lazy::gc_extra(o.handle) {
                        zval_key(&v, out);
                    }
                    if let Some(d) = o.dyn_props.borrow().as_ref() {
                        for (_, v) in d.iter() {
                            zval_key(v, out);
                        }
                    }
                    return;
                }
                for v in o.props.borrow().iter() {
                    zval_key(v, out);
                }
                if let Some(d) = o.dyn_props.borrow().as_ref() {
                    for (_, v) in d.iter() {
                        zval_key(v, out);
                    }
                }
                extra_children(o, out);
            }
            Key::Arr(p) => {
                for (_, v) in (*p).iter() {
                    zval_key(v, out);
                }
            }
            Key::Ref(p) => zval_key(&(*p).val.borrow(), out),
        }
    }
}

/// The values a native or closure `Extra` holds.
fn extra_children(o: &ZObject, mut out: &mut Vec<Key>) {
    match &*o.extra.borrow() {
        Extra::Closure(c) => {
            if let Some(t) = &c.this {
                out.push(Key::Obj(t.as_ptr()));
            }
            for v in c.statics.borrow().iter() {
                zval_key(v, &mut out);
            }
        }
        Extra::Generator(g) => {
            if let Some(f) = &g.frame {
                frame_children(f, &mut out);
            }
            if let Some(c) = &g.closure {
                out.push(Key::Obj(c.as_ptr()));
            }
            for v in [&g.value, &g.key, &g.retval] {
                zval_key(v, &mut out);
            }
            match &g.delegate {
                Some(crate::vm::generator::Delegate::Array { arr, .. }) => {
                    zval_key(&Zval::Arr(arr.clone()), &mut out);
                    // the clone above is temporary; count the real holder only
                }
                Some(crate::vm::generator::Delegate::Gen(o))
                | Some(crate::vm::generator::Delegate::Iter { obj: o, .. }) => {
                    out.push(Key::Obj(o.as_ptr()))
                }
                None => {}
            }
        }
        Extra::Native(b) => b.trace(&mut |v| zval_key(v, &mut out)),
        _ => {}
    }
}

/// The order `free_obj` releases an object's values: the dynamic properties
/// table first, then the declared slots (`zend_object_std_dtor`).
fn destroy_children(k: Key) -> Vec<Key> {
    let mut out = Vec::new();
    // SAFETY: see strong_count
    unsafe {
        if let Key::Obj(p) = k {
            let o = &*p;
            if o.flags.get() & oflags::FREE_CALLED != 0 {
                return out;
            }
            if o.flags.get() & (oflags::LAZY_UNINIT | oflags::LAZY_PROXY) == 0 {
                if let Some(d) = o.dyn_props.borrow().as_ref() {
                    for (_, v) in d.iter() {
                        zval_key(v, &mut out);
                    }
                }
                for v in o.props.borrow().iter() {
                    zval_key(v, &mut out);
                }
                extra_children(o, &mut out);
                return out;
            }
        }
    }
    children(k)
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
    nodes: FastMap<Key, Node>,
    /// `(map ptr, key ptr)` → how this entry was marked
    wm: HashMap<(usize, usize), WmMark>,
    /// Grey maps/keys discovered while painting the other side black.
    /// `gc_scan_roots` scans these after the original roots.
    extra: Vec<Key>,
    /// Marking stack; also `scan`'s and `collect_white`'s work stack.
    stack: Vec<Key>,
    /// `scan_black` has its own stack because `scan` calls it mid-traversal.
    black: Vec<Key>,
    /// Children buffer, reused for every node so traversal never allocates.
    buf: Vec<Key>,
}

fn is_weakmap_ptr(p: *const ZObject) -> bool {
    // SAFETY: the collector only names objects it is keeping alive.
    unsafe { (&(*p).ce).lcname.as_bytes() == b"weakmap" }
}

/// `(map, value)` for every WeakMap that uses `p` as a key.
fn key_edges(p: *const ZObject) -> Vec<(*const ZObject, Key)> {
    let mut out = Vec::new();
    crate::builtins::classobj::for_each_key_entry(p, |map, v| {
        let mut ks = Vec::new();
        zval_key(v, &mut ks);
        if let Some(val) = ks.into_iter().next() {
            out.push((map, val));
        }
    });
    out
}

/// `(key, value)` for every entry of this WeakMap.
fn map_edges(p: *const ZObject) -> Vec<(*const ZObject, Key)> {
    let mut out = Vec::new();
    crate::builtins::classobj::for_each_map_entry(p, |key, v| {
        let mut ks = Vec::new();
        zval_key(v, &mut ks);
        if let Some(val) = ks.into_iter().next() {
            out.push((key, val));
        }
    });
    out
}

/// Values a white WeakMap key or WeakMap must still visit (`get_object_entry_gc`
/// and `zend_weakmap_get_gc`), appended to `out`.
fn weak_values_into(p: *const ZObject, out: &mut Vec<Key>) {
    crate::builtins::classobj::for_each_key_entry(p, |_, v| zval_key(v, out));
    if is_weakmap_ptr(p) {
        crate::builtins::classobj::for_each_map_entry(p, |_, v| zval_key(v, out));
    }
}

fn reachable_into(k: Key, out: &mut Vec<Key>) {
    children_into(k, out);
    if let Key::Obj(p) = k {
        weak_values_into(p, out);
    }
}

/// `reachable_into` into a fresh vector; used only by the rare destructor path.
fn reachable(k: Key) -> Vec<Key> {
    let mut out = Vec::new();
    reachable_into(k, &mut out);
    out
}

impl Collector {
    fn node(&mut self, k: Key) -> &mut Node {
        self.nodes.entry(k).or_insert_with(|| Node {
            rc: strong_count(k),
            color: Color::Black,
            rank: u32::MAX,
        })
    }

    /// Decrement the entry's refcount once (`GC_DELREF` only when the other
    /// side has not already cancelled the map's contribution).
    fn note_edge(&mut self, map: *const ZObject, key: *const ZObject, val: Key, from_key: bool) {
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
            self.stack.push(val);
        }
    }

    fn mark_grey(&mut self, root: Key) {
        self.stack.clear();
        self.stack.push(root);
        while let Some(k) = self.stack.pop() {
            let n = self.node(k);
            if n.color == Color::Grey {
                continue;
            }
            n.color = Color::Grey;
            if let Key::Obj(p) = k {
                for (map, val) in key_edges(p) {
                    self.note_edge(map, p, val, true);
                }
                if is_weakmap_ptr(p) {
                    for (key, val) in map_edges(p) {
                        self.note_edge(p, key, val, false);
                    }
                }
            }
            self.buf.clear();
            children_into(k, &mut self.buf);
            for i in 0..self.buf.len() {
                let c = self.buf[i];
                let cn = self.node(c);
                cn.rc -= 1;
                if cn.color != Color::Grey {
                    self.stack.push(c);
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
    fn restore_entry(&mut self, map: *const ZObject, key: *const ZObject, val: Key) {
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
            self.black.push(val);
        }
    }

    /// `gc_scan_black` for `IS_OBJ_WEAKLY_REFERENCED` and for a WeakMap.
    fn scan_black_weak(&mut self, p: *const ZObject) {
        for (map, val) in key_edges(p) {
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
                self.restore_entry(map, p, val);
            }
        }
        if !is_weakmap_ptr(p) {
            return;
        }
        for (key, val) in map_edges(p) {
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
                self.restore_entry(p, key, val);
            }
        }
    }

    fn scan_black(&mut self, root: Key) {
        self.black.clear();
        self.black.push(root);
        self.node(root).color = Color::Black;
        while let Some(k) = self.black.pop() {
            if let Key::Obj(p) = k {
                self.scan_black_weak(p);
            }
            self.buf.clear();
            children_into(k, &mut self.buf);
            for i in 0..self.buf.len() {
                let c = self.buf[i];
                let cn = self.node(c);
                cn.rc += 1;
                if cn.color != Color::Black {
                    cn.color = Color::Black;
                    self.black.push(c);
                }
            }
        }
    }

    fn scan(&mut self, root: Key) {
        self.stack.clear();
        self.stack.push(root);
        while let Some(k) = self.stack.pop() {
            let n = self.node(k);
            if n.color != Color::Grey {
                continue;
            }
            if n.rc > 0 {
                self.scan_black(k);
            } else {
                n.color = Color::White;
                self.buf.clear();
                reachable_into(k, &mut self.buf);
                for i in 0..self.buf.len() {
                    self.stack.push(self.buf[i]);
                }
            }
        }
    }

    /// Returns the number of garbage objects and arrays (references are
    /// not counted, like Zend).
    fn collect_white(&mut self, root: Key, garbage: &mut Vec<Key>) -> usize {
        let mut count = 0;
        self.stack.clear();
        self.stack.push(root);
        while let Some(k) = self.stack.pop() {
            let n = self.node(k);
            if n.color != Color::White {
                continue;
            }
            n.color = Color::Dead;
            if !matches!(k, Key::Ref(_)) {
                count += 1;
            }
            garbage.push(k);
            self.buf.clear();
            reachable_into(k, &mut self.buf);
            for i in (0..self.buf.len()).rev() {
                self.stack.push(self.buf[i]);
            }
        }
        count
    }
}

/// Two-finger compaction (`gc_compact`) of the roots that scanned white.
/// `keys` is the buffer in slot order; black roots are holes. The result is
/// the buffer PHP walks when it calls destructors.
fn compact_white_roots(keys: &[Key], c: &Collector) -> Vec<Key> {
    // index 0 is unused, matching `GC_FIRST_ROOT == 1`
    let mut buf = Vec::with_capacity(keys.len() + 1);
    buf.push(None);
    for &k in keys {
        let white = c.nodes.get(&k).is_some_and(|n| n.color == Color::White);
        buf.push(if white { Some(k) } else { None });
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
    GC.with(|g| {
        let mut b = g.buffers.borrow_mut();
        let cur = b.threshold;
        let roots_now = b.roots.len();
        if count < THRESHOLD_TRIGGER as i64 || roots_now >= cur {
            let next = (cur + THRESHOLD_STEP).min(THRESHOLD_MAX);
            if next > b.buf_size {
                let bs = b.buf_size;
                let grown = if bs < BUF_GROW_STEP {
                    bs * 2
                } else {
                    bs + BUF_GROW_STEP
                }
                .min(BUF_MAX);
                b.buf_size = grown;
            }
            if next <= b.buf_size {
                b.threshold = next;
            }
        } else if cur > THRESHOLD_DEFAULT {
            b.threshold = (cur - THRESHOLD_STEP).max(THRESHOLD_DEFAULT);
        }
    });
}

impl Vm {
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
        set_flag(FLAG_ACTIVE, true);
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
        set_flag(FLAG_ACTIVE, false);
        let elapsed = hrtime().saturating_sub(start);
        STATS.with(|s| s.borrow_mut().collector_ns += elapsed);
        total as i64
    }

    /// One collection pass. Returns the count and, if destructors ran, the
    /// objects to keep as roots for the rerun.
    fn gc_run(&mut self, carry: Vec<ZObj>) -> (usize, Option<Vec<ZObj>>) {
        // possible roots, in buffer order
        let mut roots: Vec<Rc<ZObject>> = Vec::new();
        let mut refs: Vec<Rc<Reference>> = Vec::new();
        let mut keys: Vec<Key> = Vec::new();
        // Buffer entries are unique (a buffered owner refuses a second root),
        // so only a destructor rerun can repeat an object; skip the hash set
        // when there is nothing to deduplicate, which is the normal case.
        let dedup = !carry.is_empty();
        let mut seen: std::collections::HashSet<Key> = Default::default();
        for o in &carry {
            o.gc_idx.set(0);
            if seen.insert(Key::Obj(o.as_ptr())) {
                keys.push(Key::Obj(o.as_ptr()));
                roots.push(o.rc().clone());
            }
        }
        // the buffer holds raw pointers; a strong handle keeps each one alive
        // for the duration of the pass
        for r in GC.with(|g| std::mem::take(&mut g.buffers.borrow_mut().roots)) {
            match r {
                Root::Obj(p) => {
                    // SAFETY: the owner removes its entry before it is freed
                    let rc = unsafe {
                        Rc::increment_strong_count(p);
                        Rc::from_raw(p)
                    };
                    rc.gc_idx.set(0);
                    if dedup && !seen.insert(Key::Obj(p)) {
                        drop(rc);
                    } else {
                        keys.push(Key::Obj(p));
                        roots.push(rc);
                    }
                }
                Root::Ref(p) => {
                    // SAFETY: as above
                    let rc = unsafe {
                        Rc::increment_strong_count(p);
                        Rc::from_raw(p)
                    };
                    rc.gc_idx.set(0);
                    keys.push(Key::Ref(p));
                    refs.push(rc);
                }
            }
        }
        drop(carry);
        if keys.is_empty() {
            return (0, None);
        }
        set_flag(FLAG_COLLECTING, true);
        STATS.with(|s| s.borrow_mut().runs += 1);
        // Zend's GC uses its own allocator arena, not request memory: these
        // Rust maps must not count against memory_limit or trip a second OOM.
        let _gc_pause = crate::mem::pause();
        let mut c = Collector {
            nodes: FastMap::new(),
            wm: HashMap::new(),
            extra: Vec::new(),
            stack: Vec::new(),
            black: Vec::new(),
            buf: Vec::new(),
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
        let mut starts = compact_white_roots(&keys, &c);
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
        let mut held_arrays: Vec<Rc<ZArray>> = Vec::new();
        let mut held_refs: Vec<Rc<Reference>> = Vec::new();
        for k in &garbage {
            // SAFETY: p is alive (white nodes are only freed below)
            unsafe {
                match k {
                    Key::Obj(p) => {
                        Rc::increment_strong_count(*p);
                        held_objs.push(ZObj::from_rc(Rc::from_raw(*p)));
                    }
                    Key::Arr(p) => {
                        Rc::increment_strong_count(*p);
                        held_arrays.push(Rc::from_raw(*p));
                    }
                    Key::Ref(p) => {
                        Rc::increment_strong_count(*p);
                        held_refs.push(Rc::from_raw(*p));
                    }
                }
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
            let dtor_objs: Vec<Weak<ZObject>> = held_objs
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
                    for ch in reachable(k) {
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
            // release our holds on what survives this pass: destructors may
            // free those objects normally
            held_objs.retain(|o| !removed.contains(&Key::Obj(o.as_ptr())));
            set_flag(FLAG_COLLECTING, false);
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
                            set_flag(FLAG_ACTIVE, false);
                            return (0, None);
                        }
                    }
                }
                // GC_DELREF: kept (possibly at refcount zero) for the rerun
                next.push(o);
            }
            if !dtor_list.is_empty() {
                crate::builtins::fiber::gc_call_destructors_in_fiber(self, dtor_list);
            }
            let dtor_ns = hrtime().saturating_sub(dtor_start);
            STATS.with(|s| s.borrow_mut().dtor_ns += dtor_ns);
            if self.bailout {
                set_flag(FLAG_ACTIVE, false);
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
                if Rc::strong_count(o.rc()) == 1 {
                    keep.push(o);
                } else {
                    drop(o);
                }
            }
            zombies = Some(keep);
            set_flag(FLAG_COLLECTING, true);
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
                        let ch = destroy_children(k);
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
        // a WeakMap entry dies with its key
        let dead: std::collections::HashSet<usize> = garbage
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
            // SAFETY: see strong_count; arrays may be shared (rc > 1) but all
            // their holders are garbage too (HT_ALLOW_COW_VIOLATION)
            unsafe {
                match *k {
                    Key::Obj(p) => {
                        let o = &*p;
                        o.flags
                            .set(o.flags.get() | oflags::DESTRUCTOR_CALLED | oflags::FREE_CALLED);
                        let props = std::mem::take(&mut *o.props.borrow_mut());
                        drop(props);
                        if let Some(d) = o.dyn_props.borrow_mut().take() {
                            drop(Zval::arr(*d));
                        }
                        let ex = std::mem::replace(&mut *o.extra.borrow_mut(), Extra::None);
                        if !matches!(ex, Extra::None) {
                            trash_extra.push(ex);
                        }
                    }
                    Key::Arr(p) => {
                        let a = &mut *(p as *mut ZArray);
                        drop(Zval::arr(std::mem::take(a)));
                    }
                    Key::Ref(p) => {
                        drop(std::mem::replace(&mut *(*p).val.borrow_mut(), Zval::Null));
                    }
                }
            }
        }
        drop(trash_extra);
        drop(held_entries);
        drop(held_objs);
        drop(held_arrays);
        drop(held_refs);
        crate::object::set_no_dtors(false);
        set_flag(FLAG_COLLECTING, false);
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
