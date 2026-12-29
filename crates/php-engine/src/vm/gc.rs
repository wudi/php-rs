//! Cycle collector (`gc.c`): synchronous Bacon-Rajan trial deletion
//! over objects, arrays and references, driven by a buffer of possible
//! roots. Objects become possible roots when a handle to them is dropped
//! without freeing them (refcount decremented to non-zero); references are
//! tracked from creation. Counting, destructor handling (run destructors,
//! keep their objects for a second pass) and free order follow PHP, which
//! makes `gc_collect_cycles()` results and handle reuse match.

#![forbid(unsafe_code)]

use crate::array::ZArray;
use crate::array::{ArrayHandle, BoxArray, FastHashMap, FastHashSet, WeakArray};
use crate::kernel::rc::{FlexRc, KernelRc, KernelWeak, RootObjectSlot, STORE};
use crate::object::{
    Extra, ObjectIdentity, ZObj, ZObject, oflags, try_with_roots, with_root_slots, with_roots,
};
use crate::vm::Vm;
use crate::zval::{Reference, ZRef, Zval};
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

#[derive(Clone, Copy, PartialEq)]
enum FastPayload {
    Plain,
    ScalarProperties,
    EmptyMap,
    LiveOnly,
    Array,
}

#[derive(Clone, Copy)]
struct FastGcNode {
    // Trial count after discounting the collector hold and visited edges.
    // White nodes reuse it for the remaining edges during ordered release.
    remaining: u32,
    // Objects count private scalar tables here. Array nodes instead index
    // their own hold in fast_arrays and have no folded children.
    arrays: u32,
    payload: FastPayload,
    color: Color,
    // The grey walk appends adjacency lists in dense index order.
    edge_end: u32,
}

impl FastGcNode {
    fn new(remaining: usize) -> Self {
        Self {
            // The plain walk admits fewer than u32::MAX edges, so a
            // saturated trial count always retains an external owner.
            remaining: u32::try_from(remaining).unwrap_or(u32::MAX),
            arrays: 0,
            payload: FastPayload::Plain,
            color: Color::White,
            edge_end: 0,
        }
    }

    #[inline]
    fn edge_range(nodes: &[Self], k: usize) -> std::ops::Range<u32> {
        let start = if k == 0 { 0 } else { nodes[k - 1].edge_end };
        start..nodes[k].edge_end
    }

    #[inline]
    fn children<'a>(nodes: &[Self], edges: &'a [u32], k: usize) -> &'a [u32] {
        let range = Self::edge_range(nodes, k);
        &edges[range.start as usize..range.end as usize]
    }
}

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

enum PlainPass {
    Skipped,
    Collected(usize, usize),
    /// Object roots own trial holds. With scalar references the original
    /// buffer also remains available for mixed root discovery.
    Mixed(usize),
}

fn scalar_reference(reference: &Reference) -> bool {
    reference.val.try_borrow().is_ok_and(|value| {
        matches!(
            &*value,
            Zval::Null | Zval::Bool(_) | Zval::Long(_) | Zval::Double(_) | Zval::Str(_)
        )
    })
}

impl GcScratch {
    /// A buffered reference can have been reassigned since its insertion.
    /// Scalar payloads have no outgoing edges. Only proven live captures
    /// can retain them. Leave the buffer and indices intact until
    /// that walk succeeds so a mixed retry can gather every original root.
    fn try_scalar_ref_roots(
        &mut self,
        roots: &RootBuffer,
        objects: &[crate::kernel::rc::ObjectSlot],
    ) -> Option<usize> {
        let mut references = 0;
        for (index, root) in roots.slots.iter().enumerate() {
            if let Root::Ref(weak) = root
                && let Some(owner) = weak.upgrade()
            {
                if owner.gc_idx.get() as usize != index + 1 || !scalar_reference(&owner) {
                    return None;
                }
                references += 1;
                if references == roots.references {
                    break;
                }
            }
        }
        // As in gather_roots, preserve holes until black roots are removed.
        let objects_len = roots.len() - roots.references;
        self.fast_objs.reserve(objects_len);
        self.fast_nodes.reserve(objects_len);
        self.slots.reserve(roots.slots.len());
        for (index, root) in roots.slots.iter().enumerate() {
            if let Root::Obj(handle, slot) = root
                && let Some(owner) = slot.upgrade(objects, *handle)
                && owner.gc_idx.get() as usize == index + 1
                && owner.gc_mark.get() == u32::MAX
            {
                let key = self.fast_objs.len();
                owner.gc_mark.set(key as u32);
                self.fast_nodes
                    .push(FastGcNode::new(FlexRc::strong_count(&owner) - 1));
                self.fast_objs.push(Some(owner));
                self.slots.push(Some(key));
            } else {
                self.slots.push(None);
            }
        }
        Some(references)
    }

    /// Every outgoing edge discounts one owner. A newly discovered node
    /// gets its trial count before the collector retains it.
    #[inline]
    fn object_edge(&mut self, child: &ZObj, temporary: usize) -> Option<()> {
        let mut key = child.gc_mark.get();
        if key == u32::MAX {
            key = self.fast_objs.len() as u32;
            let remaining = child.refcount().checked_sub(1 + temporary)?;
            child.gc_mark.set(key);
            self.fast_nodes.push(FastGcNode::new(remaining));
            self.fast_objs.push(Some(child.rc().clone()));
        } else {
            let node = &mut self.fast_nodes[key as usize];
            node.remaining = node.remaining.checked_sub(1)?;
        }
        self.fast_edges.push(key);
        Some(())
    }

    /// A shared scalar leaf costs nothing while any owner survives, but
    /// counts once if *all* incoming edges are white. Give it the same
    /// trial count as a table with object edges. Keep addresses only for
    /// lookup while the original tables are pinned.
    fn array_edge(&mut self, array: &ArrayHandle, temporary: usize) -> Option<()> {
        if array.is_immutable() {
            return Some(());
        }
        if ArrayHandle::weak_count(array) != 0 {
            return None;
        }
        let key = match self.fast_array_keys.entry(ArrayHandle::as_ptr(array)) {
            std::collections::hash_map::Entry::Occupied(entry) => {
                let key = *entry.get();
                let node = &mut self.fast_nodes[key as usize];
                node.remaining = node.remaining.checked_sub(1)?;
                key
            }
            std::collections::hash_map::Entry::Vacant(entry) => {
                let key = self.fast_objs.len() as u32;
                let remaining = ArrayHandle::strong_count(array).checked_sub(1 + temporary)?;
                let mut node = FastGcNode::new(remaining);
                node.payload = FastPayload::Array;
                node.arrays = self.fast_arrays.len() as u32;
                self.fast_arrays.push(array.clone());
                self.fast_nodes.push(node);
                self.fast_objs.push(None);
                entry.insert(key);
                key
            }
        };
        self.fast_edges.push(key);
        Some(())
    }

    fn trace_array(&mut self, k: usize, limit: usize) -> Option<()> {
        let array = &self.fast_arrays[self.fast_nodes[k].arrays as usize];
        if array.has_only_scalars() {
            return Some(());
        }
        if array.len() >= limit.checked_sub(self.fast_edges.len())? {
            return None;
        }
        // The queue can grow as we discover children. This table already
        // has a trial count, so a short pin cannot affect a back edge.
        array
            .clone()
            .try_for_each_entry(|_, value| {
                match value {
                    Zval::Obj(child) => self.object_edge(child, 0).ok_or(())?,
                    Zval::Arr(child) => self.array_edge(child, 0).ok_or(())?,
                    Zval::Ref(_) | Zval::Resource(_) | Zval::Indirect(_) => return Err(()),
                    _ => {}
                }
                Ok(())
            })
            .ok()
    }

    fn trace_extra(&mut self, extra: &Extra, limit: usize) -> Option<FastPayload> {
        match extra {
            Extra::Closure(closure) => {
                let statics = closure.statics.try_borrow().ok()?;
                if statics.len() + 1 >= limit.checked_sub(self.fast_edges.len())? {
                    return None;
                }
                if let Some(receiver) = &closure.this {
                    self.object_edge(receiver, 0)?;
                }
                for value in statics.iter() {
                    match value {
                        Zval::Obj(child) if !closure.fake => self.object_edge(child, 0)?,
                        Zval::Arr(array) if !closure.fake => self.array_edge(array, 0)?,
                        Zval::Ref(r) if scalar_reference(&r.0) => {}
                        Zval::Undef
                        | Zval::Null
                        | Zval::Bool(_)
                        | Zval::Long(_)
                        | Zval::Double(_)
                        | Zval::Str(_) => {}
                        _ => return None,
                    }
                }
            }
            Extra::SplArray(data) => {
                if self.fast_edges.len() + 1 >= limit {
                    return None;
                }
                // The tracer exposes one temporary clone of the backing
                // owner. Discount it and suppress its root notification.
                let mut result = Some(());
                suppress_roots(|| {
                    data.for_each_zval(|value| {
                        result = match value {
                            Zval::Obj(child) => self.object_edge(child, 1),
                            Zval::Arr(array) => self.array_edge(array, 1),
                            _ => None,
                        };
                    })
                });
                result?;
            }
            Extra::Native(_) if crate::builtins::classobj::empty_map(extra) => {
                return Some(FastPayload::EmptyMap);
            }
            _ => return None,
        }
        // Captures and backing stores require ordered extra teardown
        // when white. Only admit them if trial deletion proves them live.
        Some(FastPayload::LiveOnly)
    }

    fn trace_fast_object(&mut self, k: usize, obj: &ZObject, limit: usize) -> Option<()> {
        if obj.flags.get() & (oflags::FREE_CALLED | oflags::LAZY_UNINIT | oflags::LAZY_PROXY) != 0
            || obj.props.len() >= limit.checked_sub(self.fast_edges.len())?
        {
            return None;
        }
        let dynamic = obj.dyn_props.try_borrow().ok()?;
        let extra = obj.extra.try_borrow().ok()?;
        if let Some(table) = &*dynamic {
            if !matches!(*extra, Extra::None) || !table.has_only_scalars() {
                return None;
            }
            self.fast_nodes[k].payload = FastPayload::ScalarProperties;
        }
        for value in obj.props.borrow().iter() {
            match value {
                Zval::Obj(child) => self.object_edge(child, 0)?,
                Zval::Arr(array) => {
                    if let Some(count) = private_scalar_array_count(array, 8) {
                        let node = &mut self.fast_nodes[k];
                        node.arrays = node.arrays.checked_add(count)?;
                    } else {
                        self.array_edge(array, 0)?;
                    }
                }
                Zval::Ref(_) => return None,
                _ => {}
            }
        }
        if !matches!(*extra, Extra::None) {
            self.fast_nodes[k].payload = self.trace_extra(&extra, limit)?;
        }
        Some(())
    }

    fn find_white_roots(&mut self, root_count: usize) {
        let starts = &mut self.fast_starts;
        starts.clear();
        let edges = &self.fast_edges;
        // An upgraded root had a strong owner before the trial hold. With
        // no edges, no owner was discounted and every root is still live.
        if edges.is_empty() {
            return;
        }
        let nodes = &mut self.fast_nodes;
        let stack = &mut self.fast_stack;
        // The grey walk already discounted each property owner. Seed
        // liveness from the dense counts without revisiting object headers.
        let mut edge_start = 0;
        for (key, node) in nodes.iter_mut().enumerate() {
            if node.remaining != 0 {
                node.color = Color::Black;
                if node.edge_end != edge_start {
                    stack.push(key as u32);
                }
            }
            edge_start = node.edge_end;
        }
        while let Some(key) = stack.pop() {
            for &child in FastGcNode::children(nodes, edges, key as usize) {
                let child_node = &mut nodes[child as usize];
                if child_node.color == Color::White {
                    child_node.color = Color::Black;
                    stack.push(child);
                }
            }
        }

        // Use the same compaction order as the mixed pass.
        let white = |k: usize| nodes[k].color == Color::White;
        if self.slots.is_empty() {
            starts.extend(compact_roots(0..root_count, |&k| white(k)).map(|k| k as u32));
        } else {
            starts.extend(
                compact_roots(self.slots.iter().copied(), |slot| slot.is_some_and(white))
                    .flatten()
                    .map(|k| k as u32),
            );
        }
    }

    /// The plain walk discovered a mixed graph or a white destructor.
    /// Keep the compacted root order and root marks. Only
    /// children discovered speculatively must lose their marks and holds.
    /// Their indices are disjoint from the root prefix, so they cannot
    /// change a root's count. Seed each trial node while its owner is hot.
    fn transfer_object_roots(&mut self, graph: &mut Graph, count: usize) -> Vec<Option<Node>> {
        let entries = &mut graph.registry.get_mut().entries;
        debug_assert!(entries.is_empty());
        debug_assert!(self.roots.is_empty() && self.refs.is_empty());
        entries.reserve(count);
        for child in self.fast_objs.drain(count..).flatten() {
            // The unchanged parent edge still owns the child.
            debug_assert!(FlexRc::strong_count(&child) > 1);
            child.gc_mark.set(u32::MAX);
        }
        std::mem::swap(&mut self.fast_objs, &mut self.roots);
        let mut nodes = std::mem::take(&mut self.mixed_nodes);
        nodes.reserve(count);
        for (index, owner) in self.roots.iter().enumerate() {
            let owner = owner.as_ref().expect("plain walk retains every root");
            debug_assert_eq!(owner.gc_mark.get() as usize, index);
            owner.gc_idx.set(0);
            nodes.push(Some(Node::new(
                NodeKind::Obj,
                FlexRc::strong_count(owner) as isize - 1,
            )));
            entries.push(Some(WeakNode::object(owner)));
        }
        nodes
    }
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

/// An object unlinks its slot on final release. Retain only its handle
/// and address for validation against the store. References have no store
/// and still need a counted weak. Holes form a LIFO list until compaction.
enum Root {
    Obj(u32, RootObjectSlot),
    Ref(KernelWeak<Reference>),
    Unused(usize),
}

impl Root {
    #[inline]
    fn object(object: &ZObject) -> Self {
        Self::Obj(object.handle, RootObjectSlot::new(object))
    }
}

pub(crate) struct RootBuffer {
    slots: Vec<Root>,
    /// One-based index, like gc_idx. Zero terminates the unused list.
    first_unused: usize,
    unused: usize,
    /// The plain collector can take an object-only buffer without scanning
    /// every live slot and hole once just to rule out reference roots.
    references: usize,
    /// Mirror of `GC_FLAGS` so `possible_root` completes in a single TLS lookup.
    flags: u8,
    /// Mirror of `THRESHOLD` so `possible_root` completes in a single TLS lookup.
    threshold: usize,
}

impl RootBuffer {
    pub(crate) const fn new() -> Self {
        Self {
            slots: Vec::new(),
            first_unused: 0,
            unused: 0,
            references: 0,
            flags: GC_FLAG_ENABLED,
            threshold: THRESHOLD_DEFAULT,
        }
    }

    #[inline]
    pub(crate) fn remove_object(roots: &RefCell<Self>, object: &ZObject) {
        let index = object.gc_idx.replace(0) as usize;
        if index != 0
            && let Ok(mut roots) = roots.try_borrow_mut()
        {
            roots.remove(
                index,
                |root| matches!(root, Root::Obj(_, slot) if std::ptr::eq(slot.as_ptr(), object)),
            );
        }
    }

    fn len(&self) -> usize {
        self.slots.len() - self.unused
    }

    #[inline]
    fn append_would_overflow(&self, flags: u8) -> bool {
        self.slots.len() + 1 >= self.threshold
            && self.threshold != 0
            && flags & (GC_FLAG_ACTIVE | GC_FLAG_ENABLED) == GC_FLAG_ENABLED
    }

    /// A true result leaves the release to the overflow handler, which
    /// may acquire another strong owner after this borrow ends.
    #[inline(always)]
    pub(crate) fn buffer_object(&mut self, object: &FlexRc<ZObject, Zval>) -> bool {
        debug_assert_eq!(object.gc_idx.get(), 0);
        if self.flags & (GC_FLAG_COLLECTING | GC_FLAG_SUPPRESS) != 0 {
            return false;
        }
        // Reuse precedes threshold checks. On the append path only consult
        // the collector mode if the new one-based index reaches the limit.
        let index = if self.first_unused != 0 {
            self.reuse(Root::object(object))
        } else {
            if self.append_would_overflow(self.flags) {
                return true;
            }
            self.append(Root::object(object))
        };
        object.gc_idx.set(index);
        false
    }

    #[inline(always)]
    fn push(&mut self, root: Root) -> u32 {
        if matches!(root, Root::Ref(_)) {
            self.references += 1;
        }
        if self.first_unused != 0 {
            self.reuse(root)
        } else {
            self.append(root)
        }
    }

    #[inline]
    fn reuse(&mut self, root: Root) -> u32 {
        let head = self.first_unused;
        let slot = &mut self.slots[head - 1];
        // Inspect the link before writing. The vacant variant carries no
        // weak owner, so replacing it needs no displaced root or drop.
        let Root::Unused(next) = *slot else {
            unreachable!("free list must point to an unused root")
        };
        *slot = root;
        self.first_unused = next;
        self.unused -= 1;
        head as u32
    }

    #[inline]
    fn append(&mut self, root: Root) -> u32 {
        if self.slots.len() == self.slots.capacity() {
            self.grow();
        }
        self.slots.push(root);
        self.slots.len() as u32
    }

    #[cold]
    fn grow(&mut self) {
        // Persistent root storage is outside the request heap.
        let _untracked = crate::mem::pause();
        self.slots.reserve(1);
    }

    /// gc_link_unused keeps the high-water mark and reuses holes LIFO.
    #[inline]
    fn remove(&mut self, index: usize, matches_owner: impl FnOnce(&Root) -> bool) {
        if let Some(slot) = self.slots.get_mut(index - 1)
            && matches_owner(slot)
        {
            if matches!(slot, Root::Ref(_)) {
                self.references -= 1;
            }
            *slot = Root::Unused(self.first_unused);
            self.first_unused = index;
            self.unused += 1;
        }
    }

    fn clear(&mut self) {
        self.slots.clear();
        self.first_unused = 0;
        self.unused = 0;
        self.references = 0;
    }
}

/// A root deferred by `gc_possible_root_when_full`. The handle is the ADDREF
/// that keeps it alive across the collection.
enum Overflow {
    Obj(ZObj),
    Ref(ZRef),
}

fn push_root(root: Root) -> u32 {
    with_roots(|roots| roots.borrow_mut().push(root))
}

/// Check the threshold and insert under one borrow. Only take the extra
/// strong reference after releasing the buffer borrow on overflow.
#[inline]
fn buffer_possible_root(
    flags: u8,
    index: &Cell<u32>,
    weak: impl FnOnce() -> Root,
    strong: impl FnOnce() -> Overflow,
) {
    let full = try_with_roots(|roots| {
        let mut roots = roots.borrow_mut();
        if roots.first_unused == 0 && roots.append_would_overflow(flags) {
            return true;
        }
        index.set(roots.push(weak()));
        false
    });
    if matches!(full, Ok(true)) && OVERFLOW.try_with(|_| ()).is_ok() {
        defer_overflow(strong());
    }
}

fn defer_overflow(item: Overflow) {
    OVERFLOW.with(|q| q.borrow_mut().push(item));
    if !get_flag(GC_FLAG_PENDING) {
        set_flag(GC_FLAG_PENDING, true);
        crate::object::request_safepoint();
    }
}

/// `vm_stack_free_args` frees argument zvals with `zval_ptr_dtor_nogc`,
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
                    let next = (cur & !GC_FLAG_SUPPRESS) | old_bit;
                    s.set(next);
                    let _ = try_with_roots(|r| {
                        if let Ok(mut r) = r.try_borrow_mut() {
                            r.flags = next;
                        }
                    });
                });
            }
        }
    }
    let old = GC_FLAGS
        .try_with(|s| {
            let cur = s.get();
            let next = cur | GC_FLAG_SUPPRESS;
            s.set(next);
            let _ = try_with_roots(|r| {
                if let Ok(mut r) = r.try_borrow_mut() {
                    r.flags = next;
                }
            });
            cur & GC_FLAG_SUPPRESS
        })
        .ok();
    let _restore = Restore(old);
    f()
}

/// `gc_check_possible_root` for an object whose refcount was decremented.
#[inline(always)]
pub(crate) fn possible_root(o: &FlexRc<ZObject, Zval>) {
    if o.gc_idx.get() != 0 || o.flags.get() & oflags::FREE_CALLED != 0 {
        return;
    }
    buffer_object_root(o);
}

// Keep TLS access behind the eligibility check, even in slot cleanup loops.
#[inline(never)]
fn buffer_object_root(o: &FlexRc<ZObject, Zval>) {
    let full = try_with_roots(|roots| roots.borrow_mut().buffer_object(o));
    if matches!(full, Ok(true)) {
        defer_object_root(o);
    }
}

// Keep the overflow queue's TLS lookup out of ordinary object releases.
#[cold]
pub(crate) fn defer_object_root(o: &FlexRc<ZObject, Zval>) {
    if OVERFLOW.try_with(|_| ()).is_ok() {
        defer_overflow(Overflow::Obj(ZObj::from_rc(o.clone())));
    }
}

/// ... for a reference.
#[inline]
pub(crate) fn possible_ref_root(r: &KernelRc<Reference>) {
    if r.gc_idx.get() != 0 {
        return;
    }
    // Rule out scalar payloads before consulting collector TLS. A failed
    // borrow means the value is being replaced right now (`*a = out` in a
    // sort); the reference outlives that write, so skip the root check here
    // instead of panicking on the active borrow.
    let Ok(v) = r.val.try_borrow() else { return };
    if !matches!(&*v, Zval::Arr(_) | Zval::Obj(_) | Zval::Ref(_)) {
        return;
    }
    drop(v);
    let Ok(flags) = GC_FLAGS.try_with(Cell::get) else {
        return;
    };
    if flags & (GC_FLAG_COLLECTING | GC_FLAG_SUPPRESS) != 0 {
        return;
    }
    buffer_possible_root(
        flags,
        &r.gc_idx,
        || Root::Ref(KernelRc::downgrade(r)),
        || Overflow::Ref(ZRef::from_rc(r.clone())),
    );
}

/// Re-root collectable references/objects held inside an array whose refcount
/// drops while remaining > 0 (for example, when a foreach loop tmpvar is freed
/// after a mid-loop GC removed the cycle's reference from the root buffer).
pub(crate) fn possible_array_roots(arr: &ArrayHandle) {
    let Ok(flags) = GC_FLAGS.try_with(Cell::get) else {
        return;
    };
    if flags & (GC_FLAG_COLLECTING | GC_FLAG_SUPPRESS) != 0 {
        return;
    }
    arr.for_each_direct_ref(|r| possible_ref_root(&r.0));
}

/// After the collection a full buffer triggered, insert roots that survived
/// and were not already buffered by a destructor (`GC_INFO` still clear).
fn drain_overflow() {
    let items = OVERFLOW.with(|q| std::mem::take(&mut *q.borrow_mut()));
    for item in items {
        match item {
            Overflow::Obj(o) => {
                if o.rc().gc_idx.get() == 0 && FlexRc::strong_count(o.rc()) > 1 {
                    let idx = push_root(Root::object(&o));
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
    let _ = try_with_roots(|roots| {
        if let Ok(mut roots) = roots.try_borrow_mut() {
            roots.remove(i, |root| matches!(root, Root::Ref(_)));
        }
    });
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
        let next = cur & !GC_FLAG_PENDING;
        f.set(next);
        let _ = try_with_roots(|r| {
            if let Ok(mut r) = r.try_borrow_mut() {
                r.flags = next;
            }
        });
        cur & GC_FLAG_PENDING != 0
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

/// Surviving owners (for example class statics) must not carry an index
/// into a fresh buffer. Run before the object table itself is reset.
pub(crate) fn clear_roots() {
    with_root_slots(|roots, objects| {
        for entry in &roots.slots {
            match entry {
                Root::Obj(handle, slot) => {
                    if let Some(owner) = slot.upgrade(objects, *handle) {
                        owner.gc_idx.set(0);
                    }
                }
                Root::Ref(weak) => {
                    if let Some(owner) = weak.upgrade() {
                        owner.gc_idx.set(0);
                    }
                }
                Root::Unused(_) => {}
            }
        }
        roots.clear();
    });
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

/// Break reference/array-only cycles at request teardown, including when GC
/// was disabled. Objects are dismantled separately by the object store. Take
/// strong holds before releasing any values: their drops mutate the root buffer.
pub(crate) fn release_request_references() {
    let mut refs: Vec<KernelRc<Reference>> = with_roots(|roots| {
        roots
            .borrow()
            .slots
            .iter()
            .filter_map(|root| match root {
                Root::Ref(reference) => reference.upgrade(),
                Root::Obj(..) | Root::Unused(_) => None,
            })
            .collect()
    });
    // An overflow reference has not entered the buffer yet, but can already own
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

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Identity {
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

#[derive(Clone, Copy, PartialEq)]
enum NodeKind {
    Obj,
    Arr,
    Ref,
}

struct Node {
    rc: isize,
    // Typed holds outlive the weak registry. Keep the dispatch tag beside
    // the color so teardown needs neither an address nor a graph lookup.
    kind: NodeKind,
    color: Color,
    /// Position in the corresponding typed hold vector during destruction.
    hold: usize,
    extra_root: bool,
    /// Trial deletion reached this node through a heap edge, not just a root.
    has_incoming: bool,
}

impl Node {
    fn new(kind: NodeKind, rc: isize) -> Self {
        Self {
            rc,
            kind,
            color: Color::Black,
            hold: usize::MAX,
            extra_root: false,
            has_incoming: false,
        }
    }

    /// The collector owns one hold. Read the remaining incoming count on
    /// the first release, after root holds and callbacks have gone away.
    #[inline]
    fn release_edge(&mut self, graph: &Graph, key: Key) -> bool {
        if self.rc == 0 {
            self.rc = graph.strong_count(key) - 1;
        }
        self.rc -= 1;
        self.rc <= 0
    }
}

enum WeakNode {
    Obj(u32, RootObjectSlot),
    Arr(WeakArray),
    Ref(KernelWeak<Reference>),
}

enum StrongNode {
    Obj(FlexRc<ZObject, Zval>),
    Arr(ArrayHandle),
    Ref(KernelRc<Reference>),
}

impl WeakNode {
    fn object(object: &ZObject) -> Self {
        Self::Obj(object.handle, RootObjectSlot::new(object))
    }

    // A tracer can release a temporary and immediately reuse both the
    // handle and the slab address. Only the original node has this mark.
    // After callbacks we query only garbage protected by typed holds.
    fn marked_object(handle: u32, slot: &RootObjectSlot, mark: u32) -> Option<KernelRc<ZObject>> {
        STORE
            .with(|state| slot.upgrade(&state.objects().borrow(), handle))
            .filter(|object| object.gc_mark.get() == mark)
    }

    fn identity(&self) -> Identity {
        match self {
            Self::Obj(_, slot) => Identity::Obj(slot.as_ptr()),
            Self::Arr(value) => Identity::Arr(value.as_ptr()),
            Self::Ref(value) => Identity::Ref(value.as_ptr()),
        }
    }

    fn kind(&self) -> NodeKind {
        match self {
            Self::Obj(..) => NodeKind::Obj,
            Self::Arr(_) => NodeKind::Arr,
            Self::Ref(_) => NodeKind::Ref,
        }
    }

    fn strong_count(&self, mark: u32) -> isize {
        match self {
            Self::Obj(handle, slot) => Self::marked_object(*handle, slot, mark)
                .map_or(0, |owner| FlexRc::strong_count(&owner) as isize - 1),
            Self::Arr(value) => value.strong_count() as isize,
            Self::Ref(value) => value.strong_count() as isize,
        }
    }

    fn trial_node(&self, key: Key) -> Node {
        Node::new(
            self.kind(),
            self.strong_count(key.try_into().unwrap_or(u32::MAX)),
        )
    }

    fn upgrade(&self, mark: u32) -> Option<StrongNode> {
        match self {
            Self::Obj(handle, slot) => {
                Self::marked_object(*handle, slot, mark).map(StrongNode::Obj)
            }
            Self::Arr(value) => value.upgrade().map(StrongNode::Arr),
            Self::Ref(value) => value.upgrade().map(StrongNode::Ref),
        }
    }
}

/// Dense indices remain valid across all passes of one collection. Only
/// edge discovery needs an address lookup. No address supplies ownership.
type Key = usize;

#[derive(Default)]
struct Registry {
    // Until the first destructor, the active collection has exclusive use
    // of gc_mark. Afterwards only held garbage has a stable address.
    after_callbacks: bool,
    indices: FastHashMap<Identity, Key>,
    // The weak handle already identifies the allocation. Only callbacks
    // need a separate address index for the remaining held garbage.
    entries: Vec<Option<WeakNode>>,
}

#[derive(Default)]
struct Graph {
    registry: RefCell<Registry>,
}

impl Graph {
    fn reserve(&self, additional: usize) {
        let mut registry = self.registry.borrow_mut();
        registry.entries.reserve(additional);
    }

    fn len(&self) -> usize {
        self.registry.borrow().entries.len()
    }

    #[inline]
    fn remember(&self, id: Identity, handle: impl FnOnce() -> WeakNode) -> Key {
        // Both the index and the weak handles are collector bookkeeping.
        let Registry {
            indices, entries, ..
        } = &mut *self.registry.borrow_mut();
        let key = *indices.entry(id).or_insert_with(|| {
            entries.push(None);
            entries.len() - 1
        });
        let slot = &mut entries[key];
        if slot.is_none() {
            *slot = Some(handle());
        }
        key
    }

    #[inline(always)]
    fn object(&self, value: &FlexRc<ZObject, Zval>) -> Key {
        match value.gc_mark.get() {
            u32::MAX => self.register_object(value),
            mark => mark as Key,
        }
    }

    // Most edges revisit a root or a previously discovered child. Keep the
    // registry borrow and post-callback identity lookup off that path.
    #[inline(never)]
    fn register_object(&self, value: &FlexRc<ZObject, Zval>) -> Key {
        let mut registry = self.registry.borrow_mut();
        let key = registry.entries.len();
        if registry.after_callbacks || key >= u32::MAX as usize {
            drop(registry);
            return self.remember(Identity::Obj(FlexRc::as_ptr(value)), || {
                WeakNode::object(value)
            });
        }
        registry.insert_object(value)
    }

    fn array(&self, value: &ArrayHandle) -> Key {
        self.remember(Identity::Arr(ArrayHandle::as_ptr(value)), || {
            WeakNode::Arr(ArrayHandle::downgrade(value))
        })
    }

    fn reference(&self, value: &KernelRc<Reference>) -> Key {
        self.remember(Identity::Ref(KernelRc::as_ptr(value)), || {
            WeakNode::Ref(KernelRc::downgrade(value))
        })
    }

    #[inline]
    fn strong_count(&self, key: Key) -> isize {
        let registry = self.registry.borrow();
        registry.entries[key]
            .as_ref()
            .map_or(0, |node| node.strong_count(registry.mark(key)))
    }

    #[inline]
    fn upgrade(&self, key: Key) -> Option<StrongNode> {
        let registry = self.registry.borrow();
        registry.entries[key].as_ref()?.upgrade(registry.mark(key))
    }

    fn holds_object(&self, object: &ZObj) -> bool {
        self.registry
            .borrow()
            .indices
            .contains_key(&Identity::Obj(object.as_ptr()))
    }

    fn before_destructors(&self, nodes: &[Option<Node>]) {
        // Only the remaining garbage is guaranteed to stay alive under a
        // typed hold. A callback can reuse any other allocation's address.
        let mut registry = self.registry.borrow_mut();
        let Registry {
            indices, entries, ..
        } = &mut *registry;
        indices.clear();
        for (key, node) in nodes.iter().enumerate() {
            if matches!(node, Some(node) if node.color == Color::Dead) {
                indices.insert(entries[key].as_ref().unwrap().identity(), key);
            }
        }
        drop(registry);
        self.clear();
    }

    fn clear(&self) {
        // Weak arrays affect Rc::make_mut. Drop all weak handles before
        // callbacks and before freeing garbage. Keep indices stable on reentry.
        self.registry.borrow_mut().clear_handles();
    }
}

impl Registry {
    #[inline]
    fn mark(&self, key: Key) -> u32 {
        if self.after_callbacks {
            u32::MAX
        } else {
            key.try_into().unwrap_or(u32::MAX)
        }
    }

    #[inline]
    fn insert_object(&mut self, object: &ZObject) -> Key {
        let key = self.entries.len();
        debug_assert!(!self.after_callbacks && key < u32::MAX as usize);
        debug_assert_eq!(object.gc_mark.get(), u32::MAX);
        self.entries.push(Some(WeakNode::object(object)));
        object.gc_mark.set(key as u32);
        key
    }

    fn clear_handles(&mut self) {
        if self.after_callbacks {
            self.entries.fill_with(|| None);
        } else if !self.entries.is_empty() {
            STORE.with(|state| {
                let objects = state.objects().borrow();
                for (key, entry) in self.entries.iter_mut().enumerate() {
                    if let Some(WeakNode::Obj(handle, slot)) = entry.take()
                        && let Some(object) = slot.upgrade(&objects, handle)
                        && object.gc_mark.get() as usize == key
                    {
                        object.gc_mark.set(u32::MAX);
                    }
                }
            });
        }
        self.after_callbacks = true;
    }
}

impl Drop for Registry {
    fn drop(&mut self) {
        // Also retire intrusive indices if a native tracer unwinds.
        if !self.after_callbacks {
            self.clear_handles();
        }
    }
}

fn arr_key(graph: &Graph, a: &ArrayHandle, out: &mut Vec<Key>) {
    if !a.is_immutable() {
        out.push(graph.array(a));
    }
}

#[inline]
fn value_key(graph: &Graph, v: &Zval) -> Option<Key> {
    if let Zval::Obj(o) = v {
        Some(graph.object(o.rc()))
    } else if let Zval::Arr(a) = v {
        (!a.is_immutable()).then(|| graph.array(a))
    } else if let Zval::Ref(r) = v {
        Some(graph.reference(&r.0))
    } else {
        None
    }
}

#[inline]
fn zval_key(graph: &Graph, v: &Zval, out: &mut Vec<Key>) {
    if let Some(key) = value_key(graph, v) {
        out.push(key);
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum Trace {
    /// The same edges, in the same order, are used during release.
    Stable,
    /// Strong edges are stable, but a WeakMap role must be checked first.
    Weak,
    /// A different release order requires a local revisit.
    Revisit,
    /// A tracer may also invalidate edges already recorded for other nodes.
    Unstable,
}

/// `get_gc`: the collectable values an object holds strong references to.
fn children(graph: &Graph, k: Key, out: &mut Vec<Key>) -> Trace {
    trace_owner(graph, graph.upgrade(k), out)
}

/// Both tracing and destruction visit just the declared slots in order.
/// Native handlers (including hidden data slots) require an extra payload.
#[inline]
fn plain_properties(object: &ZObject) -> bool {
    object.flags.get() & (oflags::FREE_CALLED | oflags::LAZY_UNINIT | oflags::LAZY_PROXY) == 0
        && object.dyn_props.borrow().is_none()
        && matches!(*object.extra.borrow(), Extra::None)
}

/// A private tree has no incoming edges except its owning slot and no
/// outgoing edges to the object graph. Count its mutable tables without
/// taking any additional owners. As in value_key, collection runs after
/// bucket writes have ended. Depth limits the number of table scans.
#[inline]
fn private_scalar_array_count(array: &ArrayHandle, depth: usize) -> Option<u32> {
    if array.is_immutable() {
        return Some(0);
    }
    if ArrayHandle::strong_count(array) != 1 || ArrayHandle::weak_count(array) != 0 {
        return None;
    }
    if array.has_only_scalars() {
        return Some(1);
    }
    let next = depth.checked_sub(1)?;
    let mut count = 1u32;
    array
        .try_for_each_entry(|_, value| {
            match value {
                Zval::Arr(child) => {
                    let child_count = private_scalar_array_count(child, next).ok_or(())?;
                    count = count.checked_add(child_count).ok_or(())?;
                }
                // A resource is opaque to value_key, but a stream can own
                // a user wrapper. Preserve mixed-pass teardown for these.
                Zval::Obj(_) | Zval::Ref(_) | Zval::Resource(_) | Zval::Indirect(_) => {
                    return Err(());
                }
                Zval::Undef
                | Zval::Null
                | Zval::Bool(_)
                | Zval::Long(_)
                | Zval::Double(_)
                | Zval::Str(_) => {}
            }
            Ok(())
        })
        .ok()?;
    Some(count)
}

// The mixed walks inspect WeakMap roles before tracing strong edges. Use
// the same temporary owner for both and release it before counting children.
fn trace_owner(graph: &Graph, owner: Option<StrongNode>, out: &mut Vec<Key>) -> Trace {
    let Some(owner) = owner else {
        return Trace::Unstable;
    };
    {
        match owner {
            StrongNode::Obj(o) => {
                if o.flags.get() & oflags::FREE_CALLED != 0 {
                    return Trace::Unstable;
                }
                // lazy_object_get_gc: a lazy object's collectable values
                // are its initializer (or an initialized proxy's instance),
                // plus a properties table when it was materialized
                if o.flags.get() & (oflags::LAZY_UNINIT | oflags::LAZY_PROXY) != 0 {
                    if let Some(v) = crate::builtins::lazy::gc_extra(o.handle) {
                        zval_key(graph, &v, out);
                    }
                    if let Some(d) = o.dyn_props.borrow().as_ref() {
                        d.for_each_gc_value(|value| zval_key(graph, value, out));
                    }
                    return Trace::Unstable;
                }
                #[cfg(all(unix, feature = "ext-ev"))]
                let hidden_data_slot = crate::builtins::ev::gc_hidden_data_slot(&o);
                #[cfg(not(all(unix, feature = "ext-ev")))]
                let hidden_data_slot: Option<usize> = None;
                let start = out.len();
                for (index, v) in o.props.borrow().iter().enumerate() {
                    if hidden_data_slot != Some(index) {
                        zval_key(graph, v, out);
                    }
                }
                // Release visits dynamics first. The order is identical if
                // either table contributes no collectable edges.
                let declared_end = out.len();
                if let Some(d) = o.dyn_props.borrow().as_ref() {
                    d.for_each_gc_value(|value| zval_key(graph, value, out));
                }
                let stable = hidden_data_slot.is_none()
                    && (start == declared_end || declared_end == out.len());
                let extra = o.extra.borrow();
                if !matches!(*extra, Extra::None) {
                    extra_children(graph, &extra, out, true);
                    // Closure captures and the bound receiver have the same
                    // order in both walks and invoke no native tracer.
                    match &*extra {
                        Extra::Closure(_) => {}
                        // The backing store owns one array or object. Both
                        // trace modes visit it without running callbacks.
                        Extra::SplArray(_) => {}
                        // The built-in weak reference holds only a weak handle.
                        // Its tracer cannot invalidate other nodes' saved edges.
                        // It can still be a map key, checked below.
                        Extra::Native(_)
                            if o.ce.builtin.is_some_and(|builtin| {
                                std::ptr::eq(builtin, &crate::builtins::classobj::WEAK_REFERENCE)
                            }) => {}
                        // The map itself traces no strong values. Its entries
                        // are processed separately by the key and map walks.
                        Extra::Native(data)
                            if data.is::<crate::builtins::classobj::WeakMapData>() =>
                        {
                            return if stable { Trace::Weak } else { Trace::Revisit };
                        }
                        _ => return Trace::Unstable,
                    }
                }
                // A map has native state, and every key carries HAS_WEAK.
                // Rule out both roles while we still have the live owner.
                return if !stable {
                    Trace::Revisit
                } else if o.flags.get() & oflags::HAS_WEAK != 0
                    && crate::builtins::classobj::has_registered_maps()
                {
                    Trace::Weak
                } else {
                    Trace::Stable
                };
            }
            StrongNode::Arr(array) => {
                array.for_each_gc_value(|value| zval_key(graph, value, out));
            }
            StrongNode::Ref(reference) => zval_key(graph, &reference.val.borrow(), out),
        }
    }
    Trace::Stable
}

/// The values a native or closure `Extra` holds.
fn extra_children(graph: &Graph, extra: &Extra, out: &mut Vec<Key>, visible: bool) {
    match extra {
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
                    arr_key(graph, arr, out);
                }
                Some(crate::vm::generator::Delegate::Gen(o))
                | Some(crate::vm::generator::Delegate::Iter { obj: o, .. }) => {
                    out.push(graph.object(o.rc()))
                }
                None => {}
            }
        }
        Extra::SplArray(data) => data.for_each_zval(|v| zval_key(graph, v, out)),
        Extra::Native(b) => {
            if visible {
                b.gc_trace(&mut |v| zval_key(graph, v, out));
            } else {
                b.trace(&mut |v| zval_key(graph, v, out));
            }
        }
        Extra::None => {}
    }
}

/// The order `free_obj` releases an object's values: the dynamic properties
/// table first, then the declared slots (`object_std_dtor`).
fn destroy_children(graph: &Graph, k: Key, out: &mut Vec<Key>) {
    {
        if let Some(StrongNode::Obj(o)) = graph.upgrade(k) {
            if o.flags.get() & oflags::FREE_CALLED != 0 {
                return;
            }
            if o.flags.get() & (oflags::LAZY_UNINIT | oflags::LAZY_PROXY) == 0 {
                if let Some(d) = o.dyn_props.borrow().as_ref() {
                    d.for_each_gc_value(|value| zval_key(graph, value, out));
                }
                for v in o.props.borrow().iter() {
                    zval_key(graph, v, out);
                }
                extra_children(graph, &o.extra.borrow(), out, false);
                return;
            }
        }
    }
    children(graph, k, out);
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
    nodes: Vec<Option<Node>>,
    /// Dense (map, key) indices identify an entry throughout trial deletion.
    wm: FastHashMap<(Key, Key), WmMark>,
    /// Grey maps/keys discovered while painting the other side black.
    /// `gc_scan_roots` scans these after the original roots.
    extra: Vec<Key>,
}

/// A map can itself be a key. Inspect both roles independently, releasing
/// the temporary owner before trial deletion reads any strong count.
struct WeakLinks {
    ptr: *const ZObject,
    key: bool,
    map: bool,
}

impl WeakLinks {
    fn for_owner(owner: Option<&StrongNode>) -> Option<Self> {
        let Some(StrongNode::Obj(object)) = owner else {
            return None;
        };
        // Inserting a key sets HAS_WEAK permanently. A WeakReference also
        // sets it, so a positive test still needs the actual map lookup.
        let key = object.flags.get() & oflags::HAS_WEAK != 0;
        let map = match object.extra.try_borrow() {
            Ok(extra) => matches!(&*extra, Extra::Native(data)
                if data.is::<crate::builtins::classobj::WeakMapData>()),
            // An active native borrow cannot rule out a registered map.
            Err(_) => true,
        };
        ((key || map) && crate::builtins::classobj::has_registered_maps()).then_some(Self {
            ptr: FlexRc::as_ptr(object),
            key,
            map,
        })
    }

    fn key_edges(&self, graph: &Graph) -> Vec<(Key, Key)> {
        let mut out = Vec::new();
        if self.key {
            crate::builtins::classobj::for_each_key_entry(self.ptr, |map, v| {
                if let Some(val) = value_key(graph, v) {
                    out.push((graph.object(map), val));
                }
            });
        }
        out
    }

    fn map_edges(&self, graph: &Graph) -> Vec<(Key, Key)> {
        let mut out = Vec::new();
        if self.map {
            crate::builtins::classobj::for_each_map_entry(self.ptr, |key, v| {
                if let Some(val) = value_key(graph, v) {
                    out.push((graph.object(key), val));
                }
            });
        }
        out
    }
}

/// Append strong children followed by the values a white WeakMap key
/// or WeakMap must still visit.
fn reachable(graph: &Graph, k: Key, out: &mut Vec<Key>) -> Trace {
    let trace = children(graph, k, out);
    if trace == Trace::Stable {
        return trace;
    }
    if let Some(links) = WeakLinks::for_owner(graph.upgrade(k).as_ref()) {
        out.extend(links.key_edges(graph).into_iter().map(|(_, v)| v));
        out.extend(links.map_edges(graph).into_iter().map(|(_, v)| v));
    }
    trace
}

/// For ordinary graphs the grey pass sees all strong edges in release
/// order. Retain only indices, never PHP owners. A native tracer can
/// invalidate previous ranges, while conditional edges need a local
/// revisit during the ordered scan. Limit scratch space for graphs with
/// many duplicate edges to a linear multiple of the node count.
#[derive(Default)]
struct StrongEdges {
    ranges: Vec<std::ops::Range<usize>>,
    targets: Vec<Key>,
    // In a mixed scan a live tracer can change previously visited white
    // nodes. Keep later ranges usable without clearing a sparse table.
    valid_from: usize,
}

impl StrongEdges {
    /// Only index storage survives a collection. Even an empty range in
    /// the next pass must be published by that pass's own grey walk.
    fn reset(&mut self, capacity: usize) {
        self.ranges.clear();
        self.targets.clear();
        self.valid_from = 0;
        self.ranges.reserve(capacity);
        self.targets.reserve(capacity);
    }

    fn new(capacity: usize) -> Self {
        Self {
            ranges: Vec::with_capacity(capacity),
            targets: Vec::with_capacity(capacity),
            valid_from: 0,
        }
    }

    fn invalidate(&mut self) {
        self.valid_from = self.targets.len();
    }

    fn scanned(&self, key: Key) -> Option<&[Key]> {
        let range = self.ranges.get(key)?;
        // An empty range at the boundary could predate invalidation or
        // be an unvisited slot. In either case trace it again.
        (range.start >= self.valid_from && range.end > self.valid_from)
            .then(|| &self.targets[range.clone()])
    }

    /// Trace straight into the final adjacency list. Even when this node
    /// invalidates the snapshot, its edges must be consumed once in order
    /// before discarding the storage. Tracers can expose temporary owners.
    fn trace(
        &mut self,
        graph: &Graph,
        key: Key,
        visit: impl FnOnce(&Graph, Key, &mut Vec<Key>) -> Trace,
    ) -> (&[Key], bool) {
        // An opaque trace can invalidate an entire grey pass before the
        // ordered scan. Reuse its storage once the caller has consumed the
        // last trace. Amortize resetting the dense ranges over a full pass.
        if self.valid_from == self.targets.len() && self.valid_from >= self.ranges.len() {
            self.targets.clear();
            self.ranges.clear();
            self.valid_from = 0;
        }
        let start = self.targets.len();
        let trace = visit(graph, key, &mut self.targets);
        if trace == Trace::Unstable {
            self.invalidate();
        }
        let stable = trace == Trace::Stable && self.within_budget(graph);
        if stable {
            // Dense roots often arrive in index order. Publish their
            // ranges directly, filling holes only for forward DFS edges.
            if key < self.ranges.len() {
                self.ranges[key] = start..self.targets.len();
            } else {
                if key > self.ranges.len() {
                    self.ranges.resize(key, 0..0);
                }
                self.ranges.push(start..self.targets.len());
            }
        }
        (&self.targets[start..], stable)
    }

    fn within_budget(&self, graph: &Graph) -> bool {
        self.targets.len() <= graph.len().saturating_mul(4)
    }

    fn get(&self, key: Key) -> &[Key] {
        &self.targets[self.ranges[key].clone()]
    }
}

/// Reuse traversal storage across roots. The scan that restores reachable
/// nodes needs its own stack while the white scan is suspended.
#[derive(Default)]
struct Traversal {
    stack: Vec<Key>,
    black: Vec<Key>,
    edges: Vec<Key>,
    strong: Option<StrongEdges>,
    maps: bool,
    /// Partial snapshot for the ordered scan. Only publish it as a complete
    /// release snapshot after visiting every white node.
    white: Option<StrongEdges>,
}

impl Collector {
    /// Root discovery registered a dense prefix with one temporary hold per
    /// node. Seed it in order before tracers can discover any sparse children.
    fn seed_roots(&mut self) {
        let entries = &self.graph.registry.get_mut().entries;
        debug_assert!(self.nodes.is_empty());
        self.nodes
            .extend(entries.iter().enumerate().map(|(key, entry)| {
                let mut node = entry.as_ref().expect("registered GC root").trial_node(key);
                node.rc -= 1;
                Some(node)
            }));
    }

    #[inline]
    fn get(&self, k: Key) -> Option<&Node> {
        self.nodes.get(k)?.as_ref()
    }

    #[inline]
    fn node(&mut self, k: Key) -> &mut Node {
        if self.nodes.len() <= k {
            self.nodes.resize_with(k + 1, || None);
        }
        self.nodes[k].get_or_insert_with(|| {
            let registry = self.graph.registry.borrow();
            let handle = registry.entries[k].as_ref().expect("registered GC node");
            handle.trial_node(k)
        })
    }

    /// Decrement the entry's refcount once (`GC_DELREF` only when the other
    /// side has not already cancelled the map's contribution).
    fn note_edge(&mut self, map: Key, key: Key, val: Key, from_key: bool, stack: &mut Vec<Key>) {
        let id = (map, key);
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
        let node = self.node(val);
        if first {
            node.rc -= 1;
            node.has_incoming = true;
        }
        if node.color != Color::Grey {
            stack.push(val);
        }
    }

    fn mark_greys(&mut self, roots: &[Option<FlexRc<ZObject, Zval>>], work: &mut Traversal) {
        let stack = &mut work.stack;
        // Drain each DFS before advancing through the dense root prefix.
        // A root needs neither a stack entry nor a second color check.
        let mut pending = 0..roots.len();
        while let Some(k) = stack.pop().or_else(|| pending.next()) {
            // Roots are seeded before the walk. Both ordinary and map
            // edges initialize their target before pushing it.
            let n = self.nodes[k].as_mut().unwrap();
            if n.color == Color::Grey {
                continue;
            }
            n.color = Color::Grey;
            // Root discovery already holds these objects. Borrow ordinary
            // roots directly, without upgrading the registry's weak handle.
            // A WeakMap key always has HAS_WEAK and a map has native state.
            let plain = roots
                .get(k)
                .and_then(Option::as_deref)
                .filter(|o| o.flags.get() & oflags::HAS_WEAK == 0 && plain_properties(o));
            let owner = if plain.is_none() {
                self.graph.upgrade(k)
            } else {
                None
            };
            if plain.is_none()
                && (work.maps || work.strong.is_none())
                && let Some(links) = WeakLinks::for_owner(owner.as_ref())
            {
                for (map, val) in links.key_edges(&self.graph) {
                    self.note_edge(map, k, val, true, stack);
                }
                for (key, val) in links.map_edges(&self.graph) {
                    self.note_edge(k, key, val, false, stack);
                }
            }
            let complete = work.strong.is_some();
            let trace = |graph: &Graph, _, out: &mut Vec<Key>| {
                if let Some(object) = plain {
                    for value in object.props.borrow().iter() {
                        zval_key(graph, value, out);
                    }
                    Trace::Stable
                } else {
                    // Registered maps alone do not imply conditional edges.
                    // Both roles above record every collectable value in wm.
                    // An opaque tracer or the first conditional edge sends
                    // the whole pass back to the ordered scan.
                    match trace_owner(graph, owner, out) {
                        Trace::Weak if complete && self.wm.is_empty() => Trace::Stable,
                        trace => trace,
                    }
                }
            };
            let (edges, keep) = if let Some(snapshot) = work.strong.as_mut().or(work.white.as_mut())
            {
                snapshot.trace(&self.graph, k, trace)
            } else {
                work.edges.clear();
                trace(&self.graph, k, &mut work.edges);
                (work.edges.as_slice(), false)
            };
            for &c in edges {
                let cn = self.node(c);
                cn.rc -= 1;
                cn.has_incoming = true;
                if cn.color != Color::Grey {
                    stack.push(c);
                }
            }
            if !keep {
                // Losing the complete snapshot requires the ordered scan.
                // Keep recording ordinary edges after the last opaque trace
                // so that scan need not upgrade and enumerate them again.
                if let Some(snapshot) = work.strong.take() {
                    work.white = Some(snapshot);
                }
                if work
                    .white
                    .as_ref()
                    .is_some_and(|s| !s.within_budget(&self.graph))
                {
                    work.white = None;
                }
            }
        }
    }

    fn note_extra(&mut self, k: Key) {
        let node = self.node(k);
        if node.color == Color::Grey && !node.extra_root {
            node.extra_root = true;
            self.extra.push(k);
        }
    }

    /// Undo the entry's trial deletion when both the map and the key are live.
    fn restore_entry(&mut self, map: Key, key: Key, val: Key, stack: &mut Vec<Key>) {
        let id = (map, key);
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
    fn scan_black_weak(&mut self, k: Key, links: WeakLinks, stack: &mut Vec<Key>) {
        for (map, val) in links.key_edges(&self.graph) {
            let id = (map, k);
            let (from_map, map_grey) = {
                if let Some(mark) = self.wm.get_mut(&id) {
                    mark.from_key = false;
                }
                let from_map = self.wm.get(&id).is_some_and(|m| m.from_map);
                let map_grey = self.get(map).is_some_and(|n| n.color == Color::Grey);
                (from_map, map_grey)
            };
            if map_grey {
                self.note_extra(map);
            } else if !from_map {
                self.restore_entry(map, k, val, stack);
            }
        }
        for (key, val) in links.map_edges(&self.graph) {
            let id = (k, key);
            let (from_key, key_grey) = {
                if let Some(mark) = self.wm.get_mut(&id) {
                    mark.from_map = false;
                }
                let from_key = self.wm.get(&id).is_some_and(|m| m.from_key);
                let key_grey = self.get(key).is_some_and(|n| n.color == Color::Grey);
                (from_key, key_grey)
            };
            if key_grey {
                self.note_extra(key);
            } else if !from_key {
                self.restore_entry(k, key, val, stack);
            }
        }
    }

    /// A complete snapshot has no conditional edges. After trial deletion,
    /// positive counts identify all external owners, including non-roots.
    /// Follow only their live subgraphs. White traversal and release still
    /// start in compacted buffer order, with fresh counts for release.
    fn scan_snapshot(&mut self, snapshot: &StrongEdges, stack: &mut Vec<Key>) {
        // Visit external owners directly. A live edge can reach either a
        // previous white candidate or a grey node ahead of this cursor.
        for key in 0..self.nodes.len() {
            let node = self.nodes[key].as_mut().expect("complete strong graph");
            if node.color == Color::Black {
                continue;
            }
            if node.rc <= 0 {
                node.color = Color::White;
                continue;
            }
            node.color = Color::Black;
            let mut next = Some(key);
            while let Some(live) = next {
                for &child in snapshot.get(live) {
                    let node = self.nodes[child].as_mut().unwrap();
                    if node.color != Color::Black {
                        node.color = Color::Black;
                        stack.push(child);
                    }
                }
                next = stack.pop();
            }
        }
    }

    fn scan_black(&mut self, root: Key, work: &mut Traversal) {
        let stack = &mut work.black;
        stack.push(root);
        self.node(root).color = Color::Black;
        while let Some(k) = stack.pop() {
            let edges = if let Some(edges) = work.white.as_ref().and_then(|s| s.scanned(k)) {
                // A saved trace excludes both WeakMap roles. Any tracer that
                // could register another map invalidates earlier ranges.
                edges
            } else {
                let owner = self.graph.upgrade(k);
                if let Some(links) = WeakLinks::for_owner(owner.as_ref()) {
                    self.scan_black_weak(k, links, stack);
                }
                work.edges.clear();
                if trace_owner(&self.graph, owner, &mut work.edges) == Trace::Unstable
                    && let Some(white) = &mut work.white
                {
                    white.invalidate();
                }
                &work.edges
            };
            for &c in edges {
                let cn = self.node(c);
                cn.rc += 1;
                if cn.color != Color::Black {
                    cn.color = Color::Black;
                    stack.push(c);
                }
            }
        }
    }

    fn scan(&mut self, root: Key, work: &mut Traversal) {
        work.stack.push(root);
        while let Some(k) = work.stack.pop() {
            let n = self.node(k);
            if n.color != Color::Grey {
                continue;
            }
            if n.rc > 0 {
                self.scan_black(k, work);
            } else {
                n.color = Color::White;
                if let Some(snapshot) = &mut work.white {
                    if let Some(edges) = snapshot.scanned(k) {
                        work.stack.extend_from_slice(edges);
                        continue;
                    }
                    let (edges, keep) = snapshot.trace(&self.graph, k, reachable);
                    work.stack.extend_from_slice(edges);
                    if !keep && !snapshot.within_budget(&self.graph) {
                        work.white = None;
                    }
                } else {
                    reachable(&self.graph, k, &mut work.stack);
                }
            }
        }
    }

    /// A complete snapshot has a dense node table and keeps every child live
    /// through its parent. Skip repeated roots and back edges without a weak
    /// lookup or another call to the sparse node builder.
    fn collect_snapshot(
        &mut self,
        starts: &[Key],
        garbage: &mut Vec<Key>,
        snapshot: &StrongEdges,
        stack: &mut Vec<Key>,
    ) -> usize {
        let mut count = 0;
        for &root in starts {
            if !self.nodes[root].as_mut().unwrap().color.take_white() {
                continue;
            }
            let mut next = Some(root);
            while let Some(key) = next {
                let node = self.nodes[key].as_mut().unwrap();
                node.rc = 0;
                count += usize::from(node.kind != NodeKind::Ref);
                garbage.push(key);
                next = next_white(snapshot.get(key), stack, |child| {
                    self.nodes[child].as_mut().unwrap().color.take_white()
                })
                .or_else(|| stack.pop());
            }
        }
        count
    }

    /// Returns the number of garbage objects and arrays (references are
    /// not counted, like PHP).
    fn collect_white(&mut self, root: Key, garbage: &mut Vec<Key>, work: &mut Traversal) -> usize {
        let stack = &mut work.stack;
        let mut count = 0;
        stack.push(root);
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
            // The trial count is no longer needed. Count actual releases
            // separately once all temporary root holds have gone away.
            n.rc = 0;
            if n.kind != NodeKind::Ref {
                count += 1;
            }
            garbage.push(k);
            if let Some(snapshot) = &mut work.white {
                if let Some(edges) = snapshot.scanned(k) {
                    stack.extend(edges.iter().rev().copied());
                    continue;
                }
                let (edges, keep) = snapshot.trace(&self.graph, k, reachable);
                stack.extend(edges.iter().rev().copied());
                if !keep {
                    work.white = None;
                }
            } else {
                let start = stack.len();
                reachable(&self.graph, k, stack);
                stack[start..].reverse();
            }
        }
        count
    }

    fn object_release_order(
        &mut self,
        starts: &[Key],
        garbage: &[Key],
        object_count: usize,
        work: &mut Traversal,
    ) -> Vec<usize> {
        if let Some(snapshot) = &work.strong {
            return self.snapshot_release_order(starts, garbage, object_count, snapshot);
        }
        // A garbage root is destroyed when the collector reaches its slot.
        // A child is destroyed inline only on the last incoming release.
        // Record the post-order without dropping any typed hold yet.
        enum Release {
            Root(Key),
            Edge(Key),
            Finish(usize),
        }
        let mut release_order = Vec::with_capacity(object_count);
        let mut stack = Vec::new();
        for &root in starts.iter().chain(garbage) {
            stack.push(Release::Root(root));
            while let Some(action) = stack.pop() {
                let (key, edge) = match action {
                    Release::Root(key) => (key, false),
                    Release::Edge(key) => (key, true),
                    Release::Finish(index) => {
                        release_order.push(index);
                        continue;
                    }
                };
                let Some(Some(node)) = self.nodes.get_mut(key) else {
                    continue;
                };
                if node.color != Color::Dead {
                    continue;
                }
                if edge && !node.release_edge(&self.graph, key) {
                    continue;
                }
                node.color = Color::Done;
                if node.kind == NodeKind::Obj {
                    stack.push(Release::Finish(node.hold));
                }
                destroy_children(&self.graph, key, &mut work.edges);
                stack.extend(work.edges.drain(..).rev().map(Release::Edge));
            }
        }
        release_order
    }

    /// A frozen child list can be consumed in place. Suspend only the
    /// parents we descend from, without copying or tagging each edge.
    fn snapshot_release_order(
        &mut self,
        starts: &[Key],
        garbage: &[Key],
        object_count: usize,
        snapshot: &StrongEdges,
    ) -> Vec<usize> {
        if object_count <= 1 {
            return Vec::new();
        }
        let mut order = Vec::with_capacity(object_count);
        let mut stack = Vec::new();
        for &root in starts.iter().chain(garbage) {
            let node = self.nodes[root].as_mut().unwrap();
            if node.color != Color::Dead {
                continue;
            }
            node.color = Color::Done;
            stack.push((root, snapshot.get(root).iter()));
            while let Some((parent, children)) = stack.last_mut() {
                if let Some(&child) = children.next() {
                    let node = self.nodes[child].as_mut().unwrap();
                    if node.color == Color::Dead && node.release_edge(&self.graph, child) {
                        node.color = Color::Done;
                        stack.push((child, snapshot.get(child).iter()));
                    }
                } else {
                    let node = self.nodes[*parent].as_ref().unwrap();
                    if node.kind == NodeKind::Obj {
                        order.push(node.hold);
                    }
                    stack.pop();
                }
            }
            if order.len() == object_count {
                break;
            }
        }
        order
    }
}

/// `gc_compact` fills each hole with the last remaining occupied slot.
/// Consume from both ends so neither pass needs a rewritten slot table.
/// Object-only buffers close holes before marking, then remove black roots
/// from that dense order to determine destructor and handle order.
fn compact_roots<T>(
    mut slots: impl DoubleEndedIterator<Item = T>,
    keep: impl Fn(&T) -> bool,
) -> impl Iterator<Item = T> {
    std::iter::from_fn(move || {
        let slot = slots.next()?;
        if keep(&slot) {
            Some(slot)
        } else {
            slots.rfind(&keep)
        }
    })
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

impl GcScratch {
    fn gather_roots(&mut self, graph: &mut Graph, carry: &[ZObj]) -> usize {
        // possible roots, in buffer order
        let roots = &mut self.roots;
        roots.clear();
        let refs = &mut self.refs;
        refs.clear();
        // Keep the original positions until conditional edges have been resolved.
        // On a destructor rerun the carry holds still affect strong counts.
        // Otherwise seed the dense prefix while each header is already hot.
        let seed = carry.is_empty();
        let nodes = &mut self.mixed_nodes;
        debug_assert!(nodes.is_empty());
        let slots = &mut self.slots;
        slots.clear();
        let mut root_count = 0;
        for o in carry {
            let key = graph.object(o.rc());
            if key == root_count {
                root_count += 1;
                slots.push(Some(key));
                roots.push(Some(o.rc().clone()));
            }
        }
        // Take trial holds in place. This phase cannot run tracers or
        // destructors. The buffer is available again before graph traversal.
        with_root_slots(|buffer, objects| {
            let live = buffer.len();
            if live == 0 {
                buffer.clear();
                return;
            }
            graph.reserve(live);
            nodes.reserve(live);
            slots.reserve(buffer.slots.len());
            roots.reserve(live);
            refs.reserve(buffer.references);
            for (index, r) in buffer.slots.drain(..).enumerate() {
                match r {
                    Root::Unused(_) => slots.push(None),
                    Root::Obj(handle, slot) => {
                        let Some(rc) = slot
                            .upgrade(objects, handle)
                            .filter(|rc| rc.gc_idx.get() as usize == index + 1)
                        else {
                            slots.push(None);
                            continue;
                        };
                        rc.gc_idx.set(0);
                        // Repeated roots (including carry) share the first mark.
                        let k = if rc.gc_mark.get() == u32::MAX && root_count < u32::MAX as usize {
                            graph.registry.get_mut().insert_object(&rc)
                        } else {
                            graph.object(&rc)
                        };
                        slots.push(Some(k));
                        if k == root_count {
                            if seed {
                                nodes.push(Some(Node::new(
                                    NodeKind::Obj,
                                    FlexRc::strong_count(&rc) as isize - 1,
                                )));
                            }
                            root_count += 1;
                            roots.push(Some(rc));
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
                        if k == root_count {
                            if seed {
                                nodes.push(Some(Node::new(
                                    NodeKind::Ref,
                                    KernelRc::strong_count(&rc) as isize - 1,
                                )));
                            }
                            root_count += 1;
                            roots.push(None);
                            refs.push(rc);
                        }
                    }
                }
            }
            buffer.clear();
        });
        root_count
    }
}

impl Vm<'_> {
    /// One collection pass. Returns the count, roots scanned, and, if destructors ran, the
    /// objects to keep as roots for the rerun.
    fn gc_run(
        &mut self,
        carry: Vec<ZObj>,
        scratch: &mut GcScratch,
    ) -> (usize, usize, Option<Vec<ZObj>>) {
        // The complete collection pass owns only collector bookkeeping. Keep
        // its allocations outside the request heap accounting, including root
        // discovery before the graph is built.
        let _gc_pause = crate::mem::pause();
        let mut graph;
        let (root_count, nodes) = match self.try_gc_run_plain_objects(&carry, scratch) {
            PlainPass::Collected(count, scanned) => return (count, scanned, None),
            PlainPass::Mixed(count) if scratch.slots.is_empty() => {
                graph = Graph::default();
                (count, scratch.transfer_object_roots(&mut graph, count))
            }
            PlainPass::Skipped | PlainPass::Mixed(_) => {
                // Scalar references were only provisionally excluded. Undo
                // every speculative hold before seeding mixed trial counts.
                for owner in scratch.fast_objs.drain(..).flatten() {
                    owner.gc_mark.set(u32::MAX);
                }
                graph = Graph::default();
                let count = scratch.gather_roots(&mut graph, &carry);
                (count, std::mem::take(&mut scratch.mixed_nodes))
            }
        };
        let roots = &mut scratch.roots;
        let refs = &mut scratch.refs;
        drop(carry);
        // Root discovery precedes all edge discovery, so the roots
        // occupy a contiguous prefix even when slots contain holes.
        debug_assert_eq!(root_count, graph.len());
        if root_count == 0 {
            roots.clear();
            refs.clear();
            scratch.slots.clear();
            return (0, root_count, None);
        }
        set_flag(GC_FLAG_COLLECTING, true);
        STATS.with(|s| s.borrow_mut().runs += 1);
        let mut c = Collector {
            graph,
            nodes,
            wm: FastHashMap::default(),
            extra: Vec::new(),
        };
        crate::builtins::classobj::prune_maps();
        scratch.mixed_edges.reset(root_count);
        let mut work = Traversal {
            strong: Some(std::mem::take(&mut scratch.mixed_edges)),
            maps: crate::builtins::classobj::has_registered_maps(),
            ..Traversal::default()
        };
        if c.nodes.is_empty() {
            c.seed_roots();
        }
        c.mark_greys(roots, &mut work);
        if let Some(snapshot) = &work.strong {
            c.scan_snapshot(snapshot, &mut work.stack);
        } else {
            // If the grey pass exceeded its edge budget, try again for
            // just the white subgraph.
            work.white
                .get_or_insert_with(|| StrongEdges::new(root_count));
            for k in 0..root_count {
                if c.nodes[k].as_ref().unwrap().color == Color::Grey {
                    c.scan(k, &mut work);
                }
            }
            // Maps or keys that were grey on the other side of a WeakMap entry.
            let mut i = 0;
            while i < c.extra.len() {
                let k = c.extra[i];
                i += 1;
                c.scan(k, &mut work);
            }
        }
        work.edges.clear();
        let mut count = 0;
        // `gc_collect_roots`: black roots come out of the buffer and
        // `gc_compact` slides the white ones into the holes from the end, so
        // destructor order is not insertion order.
        let white = |k| c.get(k).is_some_and(|node| node.color == Color::White);
        let mut starts: Vec<Key> = if scratch.slots.is_empty() {
            // The plain walk already closed the holes before transferring
            // the dense root prefix. No additional slot table is needed.
            compact_roots(0..root_count, |&k| white(k)).collect()
        } else {
            compact_roots(scratch.slots.drain(..), |slot| slot.is_some_and(white))
                .flatten()
                .collect()
        };
        for k in &c.extra {
            if *k >= root_count && c.get(*k).is_some_and(|n| n.color == Color::White) {
                starts.push(*k);
            }
        }
        let mut garbage = Vec::with_capacity(starts.len());
        // A live native object or registered WeakMap can prevent reuse of
        // grey edges even when every white node has ordinary storage. Record
        // only those nodes, in discovery order before reversing the DFS stack.
        if work.strong.is_none() && work.white.is_none() && !starts.is_empty() {
            work.white = Some(StrongEdges::new(starts.len()));
        }
        if let Some(snapshot) = &work.strong {
            count = c.collect_snapshot(&starts, &mut garbage, snapshot, &mut work.stack);
        } else {
            for &k in &starts {
                count += c.collect_white(k, &mut garbage, &mut work);
            }
        }
        // Release ordering only follows Dead nodes. A temporary root left
        // as the sole owner by a tracer can run cleanup when its hold drops.
        if let Some(white) = work.white.take()
            && refs.iter().all(|r| KernelRc::strong_count(r) > 1)
        {
            work.strong = Some(white);
        }
        debug_assert_eq!(roots.len(), root_count);
        let object_roots = roots.len() - refs.len();
        refs.clear();
        // keep everything alive while we work
        let mut held_objs: Vec<ZObj> = Vec::with_capacity(object_roots.min(garbage.len()));
        // Arrays and references have no handles, but dismantling an object's
        // properties releases the array that is still later in `garbage`; hold
        // them too so the destroy loop never touches freed storage (gc_006).
        let mut held_arrays: Vec<ArrayHandle> = Vec::new();
        let mut held_refs: Vec<KernelRc<Reference>> = Vec::new();
        for k in &garbage {
            let node = c.nodes[*k].as_mut().unwrap();
            // Dead roots cannot survive as WeakMap keys. Transfer their
            // existing hold, avoiding a second upgrade and a matching drop.
            let owner = roots
                .get_mut(*k)
                .and_then(Option::take)
                .map(StrongNode::Obj)
                .or_else(|| c.graph.upgrade(*k));
            match owner.expect("live white GC node") {
                StrongNode::Obj(value) => {
                    node.hold = held_objs.len();
                    held_objs.push(ZObj::from_rc(value));
                }
                StrongNode::Arr(value) => {
                    node.hold = held_arrays.len();
                    held_arrays.push(value);
                }
                StrongNode::Ref(value) => {
                    node.hold = held_refs.len();
                    held_refs.push(value);
                }
            }
        }
        // A key with no incoming edge cannot be part of a map cycle. For a
        // possible cycle, keep the key buffered: the next release may be
        // of the value array, which cannot be a root (gh10043-005). Consuming `roots`
        // here also matches PHP: their handles are gone before the
        // destructors run, so a destructor sees itself at refcount 1.
        let mut weak_alive: Vec<ZObj> = Vec::new();
        for rc in roots.drain(..).flatten() {
            if FlexRc::strong_count(&rc) == 1 {
                work.strong = None;
            }
            let o = ZObj::from_rc(rc);
            if o.flags() & oflags::HAS_WEAK != 0
                && crate::builtins::classobj::has_registered_maps()
                && c.get(c.graph.object(o.rc()))
                    .is_some_and(|node| node.has_incoming && node.color != Color::Dead)
                && crate::builtins::classobj::has_weak_entry(&o)
            {
                weak_alive.push(o);
            } else {
                // This hold came from root discovery. A non-final release
                // cannot add a root during collection. A final one still
                // has to run normal object destruction.
                o.drop_borrow();
            }
        }
        let mut zombies: Option<Vec<ZObj>> = None;

        if held_objs.iter().any(|o| needs_dtor(o.inner())) {
            // A destructor may rewrite any part of the graph.
            work.strong = None;
            // objects with destructors (and what they reference) survive this
            // run; they are possible roots of the rerun
            let dtor_objs: Vec<_> = held_objs
                .iter()
                .filter(|o| needs_dtor(o.inner()))
                // Earlier destructors can release a later object and reuse
                // its address and handle. Use the store's generation here.
                .map(|o| (c.graph.object(o.rc()), ObjectIdentity::capture(o)))
                .collect();
            for o in &held_objs {
                if !needs_dtor(o.inner()) {
                    o.set_flag(oflags::DESTRUCTOR_CALLED);
                }
            }
            let mut removed = FastHashSet::default();
            for &(key, _) in &dtor_objs {
                let stack = &mut work.stack;
                stack.push(key);
                while let Some(k) = stack.pop() {
                    if !removed.insert(k) {
                        continue;
                    }
                    reachable(&c.graph, k, &mut work.edges);
                    for ch in work.edges.drain(..) {
                        if c.get(ch).is_some() {
                            stack.push(ch);
                        }
                    }
                }
            }
            let removed_count = garbage
                .iter()
                .filter(|k| removed.contains(k) && c.get(**k).unwrap().kind != NodeKind::Ref)
                .count();
            garbage.retain(|k| !removed.contains(k));
            // what survives this pass is no longer garbage
            for k in &removed {
                if let Some(n) = c.nodes[*k].as_mut() {
                    n.color = Color::Black;
                }
            }
            count -= removed_count;
            // Neither array COW nor callback-visible allocation lifetimes may
            // observe the collector's temporary weak graph registry.
            c.graph.before_destructors(&c.nodes);
            // Only garbage identities remain registered. Release survivors
            // before their destructors so their refcounts are observable.
            held_objs.retain(|o| c.graph.holds_object(o));
            set_flag(GC_FLAG_COLLECTING, false);
            let mut next = Vec::new();
            // `EG(active_fiber)`: only then do destructors run on the
            // collector's own fiber (`gc_call_destructors_in_fiber`); from the
            // main context they run inline (`gc_call_destructors`)
            let on_fiber = !self.ext.fiber_chain.is_empty();
            let mut dtor_list: Vec<ZObj> = Vec::new();
            let dtor_start = hrtime();
            for (_, identity) in dtor_objs {
                let Some(o) = identity.and_then(ObjectIdentity::resolve_object) else {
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
                            return (0, root_count, None);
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
                return (0, root_count, None);
            }
            // PHP's GC_DELREF does not free: a count of 0 stays buffered for
            // the rerun. Rc cannot represent that, so a last handle is kept.
            // Anything still held elsewhere is released now — `possible_root`
            // records a surviving cycle, and freeing the other garbage can
            // drop a generator whose only real ref was that garbage
            // (bug #76427).
            let mut keep = Vec::new();
            for o in next {
                if FlexRc::strong_count(o.rc()) == 1 {
                    keep.push(o);
                } else {
                    drop(o);
                }
            }
            zombies = Some(keep);
            set_flag(GC_FLAG_COLLECTING, true);
            // Only retained nodes are needed to rank the remaining garbage.
            for (index, object) in held_objs.iter().enumerate() {
                let key = c.graph.object(object.rc());
                c.nodes[key].as_mut().unwrap().hold = index;
            }
            for array in &held_arrays {
                c.graph.array(array);
            }
            for reference in &held_refs {
                c.graph.reference(reference);
            }
        }
        let release_order = c.object_release_order(&starts, &garbage, held_objs.len(), &mut work);
        c.graph.clear();
        // A map can be created or destroyed by a destructor during this pass.
        let held_entries = if crate::builtins::classobj::has_registered_maps() {
            // Only marked keys can belong to a map. Keep one real address
            // even without keys so the sweep still removes expired entries.
            let dead: FastHashSet<usize> = held_objs
                .iter()
                .enumerate()
                .filter(|(i, o)| *i == 0 || o.flags() & oflags::HAS_WEAK != 0)
                .map(|(_, o)| o.as_ptr() as usize)
                .collect();
            crate::builtins::classobj::purge_collected_keys(&dead)
        } else {
            Vec::new()
        };
        // Mark the entire batch before releasing any edge. A drop within
        // the batch then skips root notification, while a surviving child
        // can enter the next root buffer. ACTIVE still prevents recursion.
        let mut held_objs: Vec<_> = held_objs
            .into_iter()
            .map(|o| {
                o.set_flag(oflags::DESTRUCTOR_CALLED | oflags::FREE_CALLED);
                Some(o)
            })
            .collect();
        set_flag(GC_FLAG_COLLECTING, false);
        // destroy: release everything the garbage holds, then the garbage
        // itself in buffer order (handles go back to the free list in order)
        let free_start = hrtime();
        // native `Extra` states are released after every object has been
        // dismantled; their zvals are not kept, since `held_objs` already
        // keeps the garbage itself alive
        let mut trash_extra: Vec<Extra> = Vec::new();
        crate::object::set_no_dtors(true);
        for k in &garbage {
            let node = c.get(*k).unwrap();
            let index = node.hold;
            match node.kind {
                NodeKind::Obj => {
                    let o = held_objs[index].as_ref().unwrap();
                    o.release_declared_properties();
                    let dynamic = o.dyn_props.borrow_mut().take();
                    if let Some(d) = dynamic {
                        drop(Zval::arr(BoxArray::into_inner(d)));
                    }
                    let mut extra = o.extra.borrow_mut();
                    if !matches!(*extra, Extra::None) {
                        trash_extra.push(std::mem::replace(&mut *extra, Extra::None));
                    }
                }
                NodeKind::Arr => {
                    let owner = &held_arrays[index];
                    // Release detached ownership at the original position in
                    // destruction order, after the storage borrow has ended.
                    drop(Zval::arr(owner.detach_for_gc()));
                }
                NodeKind::Ref => {
                    drop(held_refs[index].val.replace(Zval::Null));
                }
            }
        }
        drop(trash_extra);
        drop(held_entries);
        // With stable edges the entire batch is already dismantled. Reuse
        // the plain collector's store borrow only for final, inert handles.
        if work.strong.is_some()
            && release_order.len() == held_objs.len()
            && held_objs.iter().flatten().all(|o| {
                o.refcount() == 1
                    && o.gc_idx.get() == 0
                    && o.flags() & (oflags::HAS_WEAK | oflags::HAD_LAZY) == 0
            })
        {
            crate::object::batch_release_gc_handles(
                release_order
                    .iter()
                    .map(|&i| held_objs[i].as_ref().unwrap().inner()),
            );
        }
        // Unvisited objects, if any, retain their original relative order.
        for index in release_order {
            drop(held_objs[index].take());
        }
        drop(held_objs);
        drop(held_arrays);
        drop(held_refs);
        crate::object::set_no_dtors(false);
        // re-buffer surviving keys now that refcount drops are roots again
        drop(weak_alive);
        let free_ns = hrtime().saturating_sub(free_start);
        STATS.with(|s| {
            let mut s = s.borrow_mut();
            s.free_ns += free_ns;
            s.collected += count as i64;
        });
        if let Some(snapshot) = work.strong {
            scratch.mixed_edges = snapshot;
        }
        c.nodes.clear();
        scratch.mixed_nodes = c.nodes;
        (count, root_count, zombies)
    }

    /// Fast cycle collector for objects and arrays with stable edges.
    /// Uses intrusive `ZObject::gc_mark`
    /// for O(1) dense node lookup and batch-releases handles in a single `STORE`
    /// borrow. Falls back cleanly to the general collector on any non-plain node.
    fn try_gc_run_plain_objects(&mut self, carry: &[ZObj], scratch: &mut GcScratch) -> PlainPass {
        let pass = self.gc_run_dense(carry, scratch);
        // End speculative array holds before mixed trial counts are read.
        scratch.fast_array_keys.clear();
        scratch.fast_arrays.clear();
        pass
    }

    fn gc_run_dense(&mut self, carry: &[ZObj], scratch: &mut GcScratch) -> PlainPass {
        if !carry.is_empty() || crate::builtins::classobj::has_active_maps() {
            return PlainPass::Skipped;
        }
        debug_assert!(
            scratch.fast_objs.is_empty()
                && scratch.fast_stack.is_empty()
                && scratch.slots.is_empty()
        );
        // Pin roots under one shared handle-table borrow. No payload
        // callbacks can run while moving these holds into scratch.
        let references = with_root_slots(|roots, objects| {
            let live = roots.len();
            if live == 0 {
                return None;
            }
            scratch.fast_nodes.clear();
            scratch.fast_edges.clear();
            if roots.references != 0 {
                return scratch.try_scalar_ref_roots(roots, objects);
            }
            let objs = &mut scratch.fast_objs;
            let nodes = &mut scratch.fast_nodes;
            objs.reserve(live);
            nodes.reserve(live);
            // Check the original index even when compacting from the back.
            // A stale entry must not select a new occupant of the same slab.
            for (index, entry) in compact_roots(roots.slots.drain(..).enumerate(), |(_, r)| {
                matches!(r, Root::Obj(..))
            }) {
                let Root::Obj(handle, slot) = entry else {
                    continue;
                };
                if let Some(rc) = slot.upgrade(objects, handle)
                    && rc.gc_idx.get() as usize == index + 1
                    && rc.gc_mark.get() == u32::MAX
                {
                    rc.gc_mark.set(objs.len() as u32);
                    rc.gc_idx.set(0);
                    nodes.push(FastGcNode::new(FlexRc::strong_count(&rc) - 1));
                    objs.push(Some(rc));
                }
            }
            roots.clear();
            Some(0)
        });
        let Some(references) = references else {
            return PlainPass::Skipped;
        };
        let root_count = scratch.fast_objs.len();
        let scanned = root_count + references;
        // The dense holds double as the grey queue. Restore each object
        // before a mixed exit so root transfer can reuse the entire prefix.
        let edge_limit = (u32::MAX as usize).saturating_sub(root_count);
        let mut k = 0;
        while k < scratch.fast_objs.len() {
            let result = if let Some(obj) = scratch.fast_objs[k].take() {
                let result = scratch.trace_fast_object(k, &obj, edge_limit);
                scratch.fast_objs[k] = Some(obj);
                result
            } else {
                scratch.trace_array(k, edge_limit)
            };
            if result.is_none() {
                return PlainPass::Mixed(root_count);
            }
            scratch.fast_nodes[k].edge_end = scratch.fast_edges.len() as u32;
            k += 1;
        }

        scratch.find_white_roots(root_count);
        let objs = &mut scratch.fast_objs;
        let nodes = &mut scratch.fast_nodes;
        let edges = &mut scratch.fast_edges;
        let stack = &mut scratch.fast_stack;
        let starts = &scratch.fast_starts;

        // collect_white.
        let garbage = &mut scratch.fast_garbage;
        garbage.clear();
        let mut scalar_arrays = 0;
        let mut object_count = 0;
        for &start in starts.iter() {
            if !nodes[start as usize].color.take_white() {
                continue;
            }
            let mut next = Some(start);
            while let Some(ku) = next {
                let node = &mut nodes[ku as usize];
                let incoming = if let Some(obj) = &objs[ku as usize] {
                    if node.payload == FastPayload::LiveOnly || needs_dtor(obj) {
                        stack.clear();
                        return PlainPass::Mixed(root_count);
                    }
                    object_count += 1;
                    scalar_arrays += node.arrays as usize;
                    FlexRc::strong_count(obj) - 1
                } else {
                    ArrayHandle::strong_count(&scratch.fast_arrays[node.arrays as usize]) - 1
                };
                // Each remaining real owner is a white incoming edge.
                debug_assert!(incoming <= edges.len());
                node.remaining = incoming as u32;
                garbage.push(ku);
                let children = FastGcNode::children(nodes, edges, ku as usize);
                next = next_white(children, stack, |child| {
                    nodes[child as usize].color.take_white()
                })
                .or_else(|| stack.pop());
            }
        }

        // No more mixed exits. Retire the original scalar reference slots
        // before releasing any properties that can buffer surviving owners.
        if !scratch.slots.is_empty() {
            clear_roots();
            scratch.slots.clear();
        }
        if scanned != 0 {
            STATS.with(|s| s.borrow_mut().runs += 1);
        }
        // With no white roots gc_status must not accrue free time.
        if starts.is_empty() {
            for obj in objs.drain(..).flatten() {
                obj.gc_mark.set(u32::MAX);
            }
            return PlainPass::Collected(0, scanned);
        }
        let collected = garbage.len() + scalar_arrays;
        let release_order = &mut scratch.fast_release;
        let rel_stack = &mut scratch.fast_rel_stack;
        release_order.clear();
        debug_assert!(rel_stack.is_empty());
        if garbage.len() == 1 {
            release_order.push(garbage[0]);
        } else {
            // As in snapshot_release_order, descend in slot order only
            // when the last incoming edge is released. Save one cursor
            // per active parent instead of pushing each edge in reverse.
            release_order.reserve(object_count);
            for &root in starts.iter().chain(garbage.iter()) {
                if nodes[root as usize].color != Color::Dead {
                    continue;
                }
                nodes[root as usize].color = Color::Done;
                rel_stack.push((root, FastGcNode::edge_range(nodes, root as usize)));
                while let Some((parent, children)) = rel_stack.last_mut() {
                    let Some(edge) = children.next() else {
                        if nodes[*parent as usize].payload != FastPayload::Array {
                            release_order.push(*parent);
                        }
                        rel_stack.pop();
                        continue;
                    };
                    let child = edges[edge as usize];
                    let node = &mut nodes[child as usize];
                    if node.color == Color::Dead {
                        node.remaining -= 1;
                        if node.remaining == 0 {
                            node.color = Color::Done;
                            rel_stack.push((child, FastGcNode::edge_range(nodes, child as usize)));
                        }
                    }
                }
                if release_order.len() == object_count {
                    break;
                }
            }
        }

        debug_assert_eq!(release_order.len(), object_count);

        // Clear every mark before any drop can reenter the VM. Only dead
        // members need finalization flags or can prevent batch release.
        let free_start = hrtime();
        crate::object::set_no_dtors(true);
        let mut any_weak_or_lazy = false;
        for (obj, node) in objs.iter().zip(nodes.iter()) {
            let Some(obj) = obj else { continue };
            obj.gc_mark.set(u32::MAX);
            if node.color != Color::Black {
                let flags = obj.flags.get();
                any_weak_or_lazy |= flags & (oflags::HAS_WEAK | oflags::HAD_LAZY) != 0;
                obj.flags
                    .set(flags | oflags::DESTRUCTOR_CALLED | oflags::FREE_CALLED);
            }
        }
        // The walk above cannot release owners. From this point on,
        // surviving children must be allowed to become roots again.
        for &ku in garbage.iter() {
            let node = &nodes[ku as usize];
            if let Some(o) = &objs[ku as usize] {
                o.props.release_for_gc(|_, _| {});
                match node.payload {
                    FastPayload::ScalarProperties => drop(o.dyn_props.borrow_mut().take()),
                    FastPayload::EmptyMap => drop(o.extra.replace(Extra::None)),
                    _ => {}
                }
            } else {
                let array = &scratch.fast_arrays[node.arrays as usize];
                drop(array.detach_for_gc());
            }
        }

        // Check whether all garbage objects can release their STORE handles
        // in one batched borrow in exact `release_order`.
        let can_batch = !any_weak_or_lazy
            && release_order.iter().all(|&ku| {
                let rc = objs[ku as usize].as_ref().unwrap();
                FlexRc::strong_count(rc) == 1 && rc.gc_idx.get() == 0
            });
        if can_batch {
            crate::object::batch_release_gc_handles(
                release_order
                    .iter()
                    .map(|&k| &**objs[k as usize].as_ref().unwrap()),
            );
        }

        for &ku in release_order.iter() {
            drop(objs[ku as usize].take());
        }
        objs.clear();
        crate::object::set_no_dtors(false);
        let free_ns = hrtime().saturating_sub(free_start);
        STATS.with(|s| {
            let mut s = s.borrow_mut();
            s.free_ns += free_ns;
            s.collected += collected as i64;
        });
        PlainPass::Collected(collected, scanned)
    }
}

#[cfg(test)]
mod request_reset_tests {
    use super::*;

    #[test]
    fn mixed_scan_invalidates_only_edges_before_a_tracer() {
        let graph = Graph::default();
        let array = ArrayHandle::new(ZArray::new());
        let key = graph.array(&array);
        let mut edges = StrongEdges::new(1);
        let duplicate = |_: &Graph, key, out: &mut Vec<Key>| {
            out.extend([key, key]);
            Trace::Stable
        };
        edges.trace(&graph, key, duplicate);
        edges.trace(&graph, 1, |_, _, _| Trace::Stable);
        edges.trace(&graph, 2, |_, _, _| Trace::Revisit);
        assert_eq!(edges.scanned(key), Some([key, key].as_slice()));
        assert_eq!(edges.scanned(1), Some([].as_slice()));
        assert_eq!(edges.scanned(2), None);
        edges.trace(&graph, 3, |_, _, _| Trace::Unstable);
        assert_eq!(edges.scanned(key), None);
        assert_eq!(edges.scanned(1), None);
        edges.trace(&graph, key, duplicate);
        assert_eq!(edges.scanned(key), Some([key, key].as_slice()));
        assert_eq!(edges.scanned(1), None);
    }

    #[test]
    fn retracing_reuses_invalidated_storage_without_reviving_old_ranges() {
        let graph = Graph::default();
        let first = ArrayHandle::new(ZArray::new());
        let second = ArrayHandle::new(ZArray::new());
        let a = graph.array(&first);
        let b = graph.array(&second);
        let mut edges = StrongEdges::new(2);
        edges.trace(&graph, a, |_, _, out| {
            out.extend([a, b]);
            Trace::Stable
        });
        let (last, _) = edges.trace(&graph, b, |_, _, out| {
            out.push(a);
            Trace::Unstable
        });
        assert_eq!(last, [a]);
        edges.trace(&graph, b, |_, _, out| {
            out.extend([b, a]);
            Trace::Stable
        });
        assert_eq!(edges.targets, [b, a]);
        assert_eq!(edges.scanned(a), None);
        assert_eq!(edges.scanned(b), Some([b, a].as_slice()));
    }

    #[test]
    fn object_marks_retire_before_callbacks_and_on_graph_drop() {
        let _request = crate::RequestGuard::begin();
        let ce = crate::class::class_by_id(crate::class::reserve_class_id(&"root".into()));
        let held = ZObj::new(ce.clone(), vec![], Extra::None);
        let live = ZObj::new(ce, vec![], Extra::None);
        {
            let graph = Graph::default();
            graph.object(live.rc());
            let key = graph.object(held.rc());
            assert_eq!(graph.object(held.rc()), key);
            assert_eq!(graph.strong_count(key), 1);
            assert!(graph.registry.borrow().indices.is_empty());
        }
        assert_eq!(held.gc_mark.get(), u32::MAX);
        assert_eq!(live.gc_mark.get(), u32::MAX);

        let graph = Graph::default();
        let key = graph.object(held.rc());
        let other = graph.object(live.rc());
        let dead = Node {
            kind: NodeKind::Obj,
            color: Color::Dead,
            rc: 0,
            hold: 0,
            extra_root: false,
            has_incoming: true,
        };
        graph.before_destructors(&[Some(dead), None]);
        assert_eq!(held.gc_mark.get(), u32::MAX);
        assert_eq!(live.gc_mark.get(), u32::MAX);
        assert_eq!(graph.object(held.rc()), key);
        assert_ne!(graph.object(live.rc()), other);
        assert!(graph.upgrade(other).is_none());
    }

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
    fn callbacks_keep_only_indices_for_held_garbage() {
        let graph = Graph::default();
        let kept = ArrayHandle::new(ZArray::new());
        let live = ArrayHandle::new(ZArray::new());
        let first = graph.array(&kept);
        let second = graph.array(&live);
        let dead = Node {
            kind: NodeKind::Arr,
            color: Color::Dead,
            rc: 0,
            hold: 0,
            extra_root: false,
            has_incoming: true,
        };
        graph.before_destructors(&[Some(dead), None]);
        assert_eq!(ArrayHandle::weak_count(&kept), 0);
        assert_eq!(ArrayHandle::weak_count(&live), 0);
        assert!(graph.upgrade(first).is_none());
        assert_eq!(graph.array(&kept), first);
        assert_ne!(graph.array(&live), second);
        assert!(graph.upgrade(second).is_none());
        assert!(graph.upgrade(first).is_some());
    }

    #[test]
    fn graph_weak_headers_do_not_retain_reference_payload_charges() {
        crate::mem::calibrate();
        let baseline = crate::mem::usage_now();
        let graph = Graph::default();
        let reference = ZRef::new(Zval::Null);
        {
            let _pause = crate::mem::pause();
            graph.reference(&reference.0);
        }
        let retained = crate::mem::usage_now();
        assert!(retained > baseline);
        drop(reference);
        assert_eq!(crate::mem::usage_now(), baseline);
        graph.clear();
        assert_eq!(crate::mem::usage_now(), baseline);
    }

    #[test]
    fn object_roots_and_mixed_graph_never_acquire_weak_counts() {
        let _request = crate::RequestGuard::begin();
        let ce = crate::class::class_by_id(crate::class::reserve_class_id(&"root".into()));
        let o = ZObj::new_with_root_from_iter(ce, [Zval::Null].into_iter());
        assert_eq!(size_of::<Root>(), 2 * size_of::<usize>());
        assert_eq!(FlexRc::weak_count(o.rc()), 0);
        assert_ne!(o.gc_idx.get(), 0);
        reset();
        assert_eq!(o.gc_idx.get(), 0);
        drop(o.clone());
        let r = ZRef::new(Zval::new_arr());
        possible_ref_root(&r.0);
        assert_eq!(status().3, 2);
        assert_eq!(FlexRc::weak_count(o.rc()), 0);
        let mut graph = Graph::default();
        let mut scratch = GcScratch::default();
        assert_eq!(scratch.gather_roots(&mut graph, &[]), 2);
        assert_eq!(o.gc_idx.get(), 0);
        assert_eq!(FlexRc::weak_count(o.rc()), 0);
        assert_eq!(graph.strong_count(0), 2);
        assert_eq!(status().3, 0);
        drop(graph);
        drop(scratch);
        assert_eq!(o.refcount(), 1);
        assert_eq!(o.gc_mark.get(), u32::MAX);
    }

    #[test]
    fn graph_never_resolves_a_reused_handle_as_a_tracer_temporary() {
        let _request = crate::RequestGuard::begin();
        let ce = crate::class::class_by_id(crate::class::reserve_class_id(&"root".into()));
        let graph = Graph::default();
        let first = ZObj::new_empty(ce.clone(), Extra::None);
        let handle = first.handle();
        let old_key = graph.object(first.rc());
        drop(first);
        let next = ZObj::new_empty(ce, Extra::None);
        assert_eq!(next.handle(), handle);
        assert!(graph.upgrade(old_key).is_none());
        let key = graph.object(next.rc());
        assert_ne!(key, old_key);
        assert_eq!(graph.strong_count(old_key), 0);
        assert_eq!(graph.strong_count(key), 1);
        assert_eq!(FlexRc::weak_count(next.rc()), 0);
        drop(graph);
        assert_eq!(next.gc_mark.get(), u32::MAX);
    }

    #[test]
    fn stale_root_cannot_select_a_replacement_without_the_matching_index() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        let ce = crate::class::class_by_id(crate::class::reserve_class_id(&"root".into()));
        for mixed in [false, true] {
            let object = ZObj::new_empty(ce.clone(), Extra::None);
            // Model handle and slab reuse after a removal missed its borrow.
            push_root(Root::object(&object));
            let reference = ZRef::new(Zval::new_arr());
            if mixed {
                possible_ref_root(&reference.0);
            }
            let runs = status().0;
            assert_eq!(vm.gc_collect_cycles(), 0);
            assert_eq!(status().0 - runs, i64::from(mixed));
            assert_eq!(status().3, 0);
            assert_eq!(object.gc_mark.get(), u32::MAX);
        }
    }

    #[test]
    fn native_tracer_unwind_retires_marks_and_allows_new_roots() {
        struct PanicOnce(Cell<bool>);
        impl crate::object::NativeData for PanicOnce {
            fn trace(&self, _: &mut dyn FnMut(&Zval)) {
                if self.0.replace(false) {
                    std::panic::resume_unwind(Box::new(()));
                }
            }
        }

        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        let ce = crate::class::class_by_id(crate::class::reserve_class_id(&"root".into()));
        let o = ZObj::new_empty(ce, Extra::None);
        o.attach_native(PanicOnce(Cell::new(true))).unwrap();
        o.note_possible_root();
        let result =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| vm.gc_collect_cycles()));
        assert!(result.is_err());
        assert!(!active());
        assert_eq!(o.gc_mark.get(), u32::MAX);
        assert_eq!(o.gc_idx.get(), 0);
        assert_eq!(FlexRc::weak_count(o.rc()), 0);
        o.note_possible_root();
        assert_eq!(status().3, 1);
        assert_eq!(vm.gc_collect_cycles(), 0);
        assert_eq!(status().3, 0);
    }

    #[test]
    fn collecting_destructor_can_drop_and_buffer_new_objects_for_the_rerun() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        vm.capture_output();
        let status = vm.run_direct(
            r#"
            class Cycle {
                public $self;
                public function __destruct() {
                    echo "dtor/", gc_collect_cycles(), "/";
                    $temp = new stdClass;
                    $copy = $temp;
                    unset($copy, $temp);
                    $other = new stdClass;
                    $other->self = $other;
                }
            }
            $o = new Cycle;
            $o->self = $o;
            $weak = WeakReference::create($o);
            unset($o);
            echo gc_collect_cycles(), "/", (int) is_null($weak->get()), "/", gc_collect_cycles();
        "#,
        );
        assert_eq!(vm.take_output(), b"dtor/0/2/1/0");
        assert_eq!(status, 0);
    }

    #[test]
    fn scalar_array_cycles_preserve_weak_references_and_destructor_order() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        vm.capture_output();
        let exit = vm.run_direct(
            r#"
            class Leaf {
                public $self, $empty, $items;
                public function __construct(public $id) {
                    $this->self = $this;
                    $this->empty = [$id];
                    unset($this->empty[0]);
                    $this->items = ['k' => [(string) $id], 'empty' => []];
                }
            }
            class FinalLeaf extends Leaf {
                public function __destruct() { echo $this->id; }
            }
            gc_collect_cycles();
            function collectLeaves($class) {
                $a = WeakReference::create(new $class(1));
                $b = WeakReference::create(new $class(2));
                $before = gc_status();
                $count = gc_collect_cycles();
                $after = gc_status();
                echo "/", $count, "/", $after['collected'] - $before['collected'],
                    "/", $after['runs'] - $before['runs'], "/", $after['roots'],
                    "/", (int) is_null($a->get()), (int) is_null($b->get()), "\n";
            }
            collectLeaves(Leaf::class);
            collectLeaves(FinalLeaf::class);
            "#,
        );
        assert_eq!(exit, 0);
        assert_eq!(vm.take_output(), b"/8/8/1/0/11\n21/8/8/2/0/11\n");
    }

    #[test]
    fn linked_nodes_with_nested_data_use_plain_collection() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        vm.capture_output();
        let exit = vm.run_direct(
            r#"
            class Data {
                public $data;
                function __construct($value) {
                    $this->data = ['attributes' => $value === null ? [] : ['class' => $value]];
                }
            }
            class Node {
                public $parent, $child, $prev, $next, $data;
                function __construct($value) {
                    $this->data = new Data($value);
                }
            }
            gc_collect_cycles();
            $root = new Node(null);
            $a = new Node("code");
            $b = new Node(null);
            $root->child = $a;
            $a->parent = $b->parent = $root;
            $a->next = $b;
            $b->prev = $a;
            unset($root, $a, $b);
            $before = gc_status();
            $count = gc_collect_cycles();
            $after = gc_status();
            echo $count, "/", $after["collected"] - $before["collected"],
                "/", $after["runs"] - $before["runs"], "/", $after["roots"], "\n";
            "#,
        );
        assert_eq!(exit, 0);
        // Three nodes, three data objects, three outer arrays and one
        // mutable inner array. Both empty array literals are immutable.
        assert_eq!(vm.take_output(), b"10/10/1/0\n");
        assert_eq!(vm.gc_scratch.fast_release.len(), 6);
    }

    #[test]
    fn private_scalar_arrays_follow_white_owners_in_both_collectors() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        let ce = crate::class::class_by_id(crate::class::reserve_class_id(&"node".into()));
        assert_eq!(size_of::<FastGcNode>(), 16);
        #[cfg(target_pointer_width = "64")]
        assert_eq!(size_of::<ZObject>(), 112);
        for force_mixed in [false, true] {
            reset();
            vm.gc_scratch = GcScratch::default();
            let mut emptied = ZArray::from_list(vec![Zval::Long(7)]);
            emptied.remove_at(0);
            assert!(emptied.is_empty() && !emptied.is_immutable());
            let literal = ArrayHandle::new(ZArray::from_list(vec![Zval::new_arr()]));
            register_immutable(&literal);
            let text = crate::zval::ZStr::from_slice(b"owned string");
            let root = ZObj::new(
                ce.clone(),
                vec![
                    Zval::Null,
                    nested(Zval::arr(emptied), 1),
                    nested(Zval::Arr(literal), 2),
                ],
                Extra::None,
            );
            let child = ZObj::new(
                ce.clone(),
                vec![
                    Zval::Obj(root.clone()),
                    Zval::new_arr(),
                    nested(
                        Zval::arr(ZArray::from_list(vec![
                            Zval::Long(1),
                            Zval::Str(text.clone()),
                        ])),
                        2,
                    ),
                ],
                Extra::None,
            );
            let handles = (root.handle(), child.handle());
            root.props.borrow_mut()[0] = Zval::Obj(child);
            drop(root);
            // An unrelated live reference forces the same graph through gc_run.
            let reference = ZRef::new(Zval::new_arr());
            if force_mixed {
                possible_ref_root(&reference.0);
            }
            // Two objects and 2 + 2 + 1 + 3 mutable array tables.
            assert_eq!(vm.gc_collect_cycles(), 10);
            assert_eq!(status(), (1, 10, THRESHOLD_DEFAULT, 0));
            assert_eq!(text.rc_count(), 1);
            assert_eq!(
                vm.gc_scratch.fast_release.len(),
                if force_mixed { 0 } else { 2 }
            );
            let first = ZObj::new_empty(ce.clone(), Extra::None);
            let second = ZObj::new_empty(ce.clone(), Extra::None);
            assert_eq!((first.handle(), second.handle()), handles);
        }
    }

    fn nested(value: Zval, levels: usize) -> Zval {
        (0..levels).fold(value, |v, _| Zval::arr(ZArray::from_list(vec![v])))
    }

    fn scalar_tree_cycle(extra: Zval) -> crate::object::WeakZObj {
        let ce = crate::class::class_by_id(crate::class::reserve_class_id(&"node".into()));
        let object = ZObj::new(
            ce,
            vec![Zval::Null, nested(Zval::Long(42), 2), extra],
            Extra::None,
        );
        object.props.borrow_mut()[0] = Zval::Obj(object.clone());
        object.downgrade()
    }

    #[test]
    fn expired_and_empty_maps_allow_plain_cycles_until_an_entry_is_added() {
        use crate::builtins::classobj;

        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        let ce = vm.find_class(b"WeakMap").unwrap();
        drop(vm.instantiate_raw(&ce));
        assert!(classobj::has_registered_maps());
        reset();
        let dead = scalar_tree_cycle(Zval::Null);
        assert_eq!(vm.gc_collect_cycles(), 3);
        assert!(!classobj::has_registered_maps());
        assert!(dead.upgrade().is_none());
        assert_eq!(vm.gc_scratch.fast_release.len(), 1);
        assert_eq!(status(), (1, 3, THRESHOLD_DEFAULT, 0));

        vm.gc_scratch = GcScratch::default();
        let map = vm.instantiate_raw(&ce);
        let dead = scalar_tree_cycle(Zval::Null);
        assert_eq!(vm.gc_collect_cycles(), 3);
        assert!(dead.upgrade().is_none());
        assert_eq!(vm.gc_scratch.fast_release.len(), 1);
        assert_eq!(status(), (2, 6, THRESHOLD_DEFAULT, 0));
        assert_eq!(map.refcount(), 1);
        assert!(classobj::has_registered_maps());
        assert!(!classobj::has_active_maps());
        // The only path back to the key is the map's conditional value.
        let key = ZObj::new_empty(vm.find_class(b"stdClass").unwrap(), Extra::None);
        let weak = key.downgrade();
        classobj::set_dim(&mut vm, &map, Some(Zval::Obj(key.clone())), Zval::Obj(key));
        let mut scratch = GcScratch::default();
        assert!(matches!(
            vm.try_gc_run_plain_objects(&[], &mut scratch),
            PlainPass::Skipped
        ));
        assert_eq!(classobj::iter_len(&map), 1);
        assert_eq!(vm.gc_collect_cycles(), 1);
        assert!(weak.upgrade().is_none());
        assert_eq!(classobj::iter_len(&map), 0);
        assert_eq!(status(), (3, 7, THRESHOLD_DEFAULT, 0));
    }

    #[test]
    fn empty_map_uses_plain_collection_unless_it_has_dynamic_edges() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        let ce = vm.find_class(b"WeakMap").unwrap();
        for back_edge in [false, true] {
            let map = vm.instantiate_raw(&ce);
            let weak = map.downgrade();
            reset();
            vm.gc_scratch = GcScratch::default();
            let dead = scalar_tree_cycle(Zval::Obj(map.clone()));
            if back_edge {
                // Model a strong back edge separately from the native entries
                // so the registered map itself belongs to the cycle.
                let node = ZObj::from_rc(dead.upgrade().unwrap());
                map.dyn_props
                    .replace(Some(BoxArray::new(ZArray::from_list(vec![Zval::Obj(
                        node,
                    )]))));
            }
            drop(map);
            assert_eq!(status().3, 2);
            assert_eq!(vm.gc_collect_cycles(), 4);
            assert_eq!(vm.gc_scratch.fast_nodes.len(), 2);
            assert_eq!(
                vm.gc_scratch.fast_release.len(),
                if back_edge { 0 } else { 2 }
            );
            assert_eq!(vm.gc_scratch.mixed_nodes.capacity() >= 2, back_edge);
            assert!(weak.upgrade().is_none() && dead.upgrade().is_none());
            assert!(!crate::builtins::classobj::has_active_maps());
            assert!(!crate::builtins::classobj::has_registered_maps());
            assert_eq!(status(), (1, 4, THRESHOLD_DEFAULT, 0));
        }
    }

    #[test]
    fn reassigned_scalar_roots_survive_plain_and_mixed_cycles() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        for mixed in [false, true] {
            reset();
            vm.gc_scratch = GcScratch::default();
            let text = crate::zval::ZStr::from_slice(b"counted scalar");
            let refs = [
                Zval::Null,
                Zval::Bool(false),
                Zval::Long(3),
                Zval::Double(0.5),
                Zval::Str(text.clone()),
            ]
            .map(|value| {
                let r = ZRef::new(Zval::new_arr());
                drop(r.clone());
                assert_ne!(r.0.gc_idx.get(), 0);
                drop(r.set(value));
                r
            });
            push_root(Root::Ref(KernelWeak::new()));
            let dead = scalar_tree_cycle(if mixed {
                Zval::Ref(refs[4].clone())
            } else {
                Zval::Null
            });
            assert_eq!(status(), (0, 0, THRESHOLD_DEFAULT, 7));
            assert_eq!(vm.gc_collect_cycles(), 3);
            assert!(dead.upgrade().is_none());
            assert_eq!(status(), (1, 3, THRESHOLD_DEFAULT, 0));
            assert_eq!(vm.gc_scratch.fast_nodes.len(), 1);
            assert_eq!(vm.gc_scratch.fast_release.len(), usize::from(!mixed));
            assert_eq!(vm.gc_scratch.refs.capacity() >= refs.len(), mixed);
            assert!(
                refs.iter()
                    .all(|r| r.refcount() == 1 && r.0.gc_idx.get() == 0)
            );
            assert_eq!(text.rc_count(), 2);
            assert!(
                matches!(&*refs[4].borrow(), Zval::Str(s) if s.as_bytes() == b"counted scalar")
            );
            drop(refs[0].set(Zval::new_arr()));
            drop(refs[0].clone());
            assert_eq!(status().3, 1);
            assert_eq!(vm.gc_collect_cycles(), 0);
            assert_eq!(status(), (2, 3, THRESHOLD_DEFAULT, 0));
        }
    }

    #[test]
    fn scalar_root_preserves_compaction_order_on_white_destructor_retry() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        vm.capture_output();
        assert_eq!(
            vm.run_direct(
                "class Collectible {
                public $id, $link;
                function __destruct() { echo $this->id; }
            }"
            ),
            0
        );
        let ce = vm.find_class(b"Collectible").unwrap();
        reset();
        let scalar = ZRef::new(Zval::new_arr());
        possible_ref_root(&scalar.0);
        drop(scalar.set(Zval::Null));
        for id in [1, 2] {
            let object = ZObj::new(ce.clone(), vec![Zval::Long(id), Zval::Null], Extra::None);
            object.props.borrow_mut()[1] = Zval::Obj(object.clone());
        }
        assert_eq!(status().3, 3);
        // The last white root fills the black reference's slot first.
        assert_eq!(vm.gc_collect_cycles(), 2);
        assert_eq!(vm.take_output(), b"21");
        assert_eq!(status(), (2, 2, THRESHOLD_DEFAULT, 0));
        assert_eq!((scalar.0.gc_idx.get(), scalar.refcount()), (0, 1));
    }

    #[test]
    fn uninspectable_or_collectable_reference_leaves_the_whole_buffer_intact() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        reset();
        let first = ZRef::new(Zval::new_arr());
        possible_ref_root(&first.0);
        drop(first.set(Zval::Long(7)));
        let dead = scalar_tree_cycle(Zval::Null);
        let last = ZRef::new(Zval::new_arr());
        possible_ref_root(&last.0);
        let mut scratch = GcScratch::default();
        for borrowed in [false, true] {
            let guard = borrowed.then(|| last.borrow_mut());
            assert!(matches!(
                vm.try_gc_run_plain_objects(&[], &mut scratch),
                PlainPass::Skipped
            ));
            assert_eq!((first.0.gc_idx.get(), last.0.gc_idx.get()), (1, 3));
            assert_eq!(status().3, 3);
            assert!(scratch.fast_objs.is_empty() && scratch.slots.is_empty());
            drop(guard);
            drop(last.set(Zval::Null));
        }
        assert_eq!(vm.gc_collect_cycles(), 3);
        assert!(dead.upgrade().is_none());
        assert_eq!(status(), (1, 3, THRESHOLD_DEFAULT, 0));
    }

    #[test]
    fn edgeless_roots_retire_marks_without_a_traversal_stack() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        reset();
        let ce = crate::class::class_by_id(crate::class::reserve_class_id(&"leaf".into()));
        let leaves: Vec<_> = (0..32)
            .map(|i| {
                let leaf = ZObj::new(ce.clone(), vec![Zval::Long(i)], Extra::None);
                leaf.note_possible_root();
                leaf
            })
            .collect();
        let mut scratch = GcScratch::default();
        assert!(matches!(
            vm.try_gc_run_plain_objects(&[], &mut scratch),
            PlainPass::Collected(0, 32)
        ));
        assert_eq!(status(), (1, 0, THRESHOLD_DEFAULT, 0));
        assert_eq!(scratch.fast_stack.capacity(), 0);
        for leaf in &leaves {
            assert_eq!((leaf.gc_idx.get(), leaf.gc_mark.get()), (0, u32::MAX));
            assert_eq!(leaf.refcount(), 1);
        }
        leaves[0].props.borrow_mut()[0] = Zval::Obj(leaves[0].clone());
        drop(leaves);
        assert!(matches!(
            vm.try_gc_run_plain_objects(&[], &mut scratch),
            PlainPass::Collected(1, 1)
        ));
        assert_eq!(status(), (2, 1, THRESHOLD_DEFAULT, 0));
    }

    #[test]
    fn plain_collection_excludes_live_scalar_arrays_and_immutable_literals() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        reset();
        let ce = crate::class::class_by_id(crate::class::reserve_class_id(&"node".into()));
        let array = ArrayHandle::new(ZArray::from_list(vec![Zval::Long(42)]));
        let ptr = ArrayHandle::as_ptr(&array);
        let live = ZObj::new(
            ce.clone(),
            vec![Zval::Null, nested(Zval::Arr(array), 1)],
            Extra::None,
        );
        live.props.borrow_mut()[0] = Zval::Obj(live.clone());
        live.note_possible_root();
        let literal = ArrayHandle::new(ZArray::new());
        register_immutable(&literal);
        let dead = ZObj::new(ce, vec![Zval::Null, Zval::Arr(literal)], Extra::None);
        dead.props.borrow_mut()[0] = Zval::Obj(dead.clone());
        drop(dead);
        let mut scratch = GcScratch::default();
        assert!(matches!(
            vm.try_gc_run_plain_objects(&[], &mut scratch),
            PlainPass::Collected(1, 2)
        ));
        assert_eq!(status(), (1, 1, THRESHOLD_DEFAULT, 0));
        assert_eq!(live.gc_mark.get(), u32::MAX);
        {
            let props = live.props.borrow();
            let Zval::Arr(outer) = &props[1] else {
                panic!("lost outer array");
            };
            let Some((_, Zval::Arr(inner))) = outer.nth_entry(0) else {
                panic!("lost inner array");
            };
            assert_eq!(ArrayHandle::as_ptr(&inner), ptr);
            assert!(matches!(inner.nth_entry(0), Some((_, Zval::Long(42)))));
        }
        drop(live);
        assert_eq!(vm.gc_collect_cycles(), 3);
        assert_eq!(vm.gc_scratch.fast_release.len(), 1);
        assert_eq!(status(), (2, 4, THRESHOLD_DEFAULT, 0));
    }

    #[test]
    fn array_edges_preserve_counts_and_unwind_speculative_holds_on_a_miss() {
        fn check(make: impl FnOnce(&ZObj) -> (Zval, Zval), expected: i64, plain: bool) {
            let mut vm = Vm::new();
            reset();
            let ce = crate::class::class_by_id(crate::class::reserve_class_id(&"node".into()));
            let o = ZObj::new(ce, vec![Zval::Null; 4], Extra::None);
            let weak = o.downgrade();
            let (a, b) = make(&o);
            // Visit a private leaf first. It must count only once on retry.
            {
                let mut props = o.props.borrow_mut();
                props[0] = Zval::Obj(o.clone());
                props[1] = Zval::new_arr();
                props[2] = a;
                props[3] = b;
            }
            drop(o);
            assert_eq!(vm.gc_collect_cycles(), expected);
            assert!(!vm.gc_scratch.fast_nodes.is_empty());
            assert_eq!(vm.gc_scratch.fast_release.len(), usize::from(plain));
            assert_eq!(vm.gc_scratch.mixed_nodes.capacity() == 0, plain);
            assert!(vm.gc_scratch.fast_arrays.is_empty());
            assert!(vm.gc_scratch.fast_array_keys.is_empty());
            assert!(weak.upgrade().is_none());
            assert_eq!(status(), (1, expected, THRESHOLD_DEFAULT, 0));
        }
        let _request = crate::RequestGuard::begin();
        for table in [ZArray::new(), ZArray::from_list(vec![Zval::Long(4)])] {
            let held = ArrayHandle::new(table);
            let len = held.len();
            check(|_| (Zval::Arr(held.clone()), Zval::Null), 2, true);
            check(|_| (Zval::Arr(held.native_alias()), Zval::Null), 2, true);
            check(
                |_| (nested(Zval::Arr(held.clone()), 1), Zval::Null),
                3,
                true,
            );
            check(
                |_| (nested(Zval::Arr(held.native_alias()), 1), Zval::Null),
                3,
                true,
            );
            assert_eq!(ArrayHandle::strong_count(&held), 1);
            assert_eq!(held.len(), len);
            if len != 0 {
                assert!(matches!(held.nth_entry(0), Some((_, Zval::Long(4)))));
            }
            // No surviving owner: two white edges count the table once.
            check(|_| (Zval::Arr(held.clone()), Zval::Arr(held)), 3, true);
        }
        for depth in [0, 1] {
            let array = ArrayHandle::new(ZArray::new());
            let weak = ArrayHandle::downgrade(&array);
            check(
                |_| (nested(Zval::Arr(array), depth), Zval::Null),
                3 + depth as i64,
                false,
            );
            assert!(weak.upgrade().is_none());
        }
        check(|o| (nested(Zval::Obj(o.clone()), 1), Zval::Null), 3, true);
        check(|o| (nested(Zval::Obj(o.clone()), 2), Zval::Null), 4, true);
        check(
            |_| (nested(Zval::Ref(ZRef::new(Zval::Long(1))), 2), Zval::Null),
            4,
            false,
        );
        check(
            |o| {
                (
                    nested(Zval::Ref(ZRef::new(Zval::Obj(o.clone()))), 1),
                    Zval::Null,
                )
            },
            3,
            false,
        );
        check(|_| (nested(Zval::new_arr(), 9), Zval::Null), 12, true);
        let resource = crate::resource::Resource::new(1, crate::resource::ResourceKind::Closed);
        check(
            |_| (nested(Zval::Resource(resource.into()), 2), Zval::Null),
            4,
            false,
        );
    }

    #[test]
    fn shared_scalar_leaves_count_once_only_when_all_owners_die() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        vm.capture_output();
        let exit = vm.run_direct(
            r#"
            class Box {
                public $self, $nested, $empty;
                function __construct($leaf, $empty) {
                    $this->self = $this;
                    $this->nested = [$leaf];
                    $this->empty = $empty;
                }
            }
            class FinalBox extends Box {
                function __destruct() { echo "d"; }
            }
            function collectBoxes($class, $keep) {
                $leaf = [$keep];
                $empty = [$keep];
                unset($empty[0]);
                $a = new $class($leaf, $empty);
                $b = new $class($leaf, $empty);
                unset($a, $b);
                if (!$keep) unset($leaf, $empty);
                $before = gc_status();
                $count = gc_collect_cycles();
                $after = gc_status();
                echo $count, "/", $after['collected'] - $before['collected'],
                    "/", $after['runs'] - $before['runs'], "/", $after['roots'], "\n";
            }
            gc_collect_cycles();
            collectBoxes(Box::class, true);
            collectBoxes(Box::class, false);
            collectBoxes(FinalBox::class, true);
            collectBoxes(FinalBox::class, false);
        "#,
        );
        assert_eq!(exit, 0);
        assert_eq!(
            vm.take_output(),
            b"4/4/1/0\n6/6/1/0\ndd4/4/2/0\ndd6/6/2/0\n"
        );
    }

    #[test]
    fn shared_table_with_repeated_edges_preserves_live_cycles_and_handle_order() {
        let _request = crate::RequestGuard::begin();
        for mixed in [false, true] {
            let mut vm = Vm::new();
            reset();
            let ce = crate::class::class_by_id(crate::class::reserve_class_id(&"node".into()));
            let root = ZObj::new(ce.clone(), vec![Zval::Null; 2], Extra::None);
            let child = ZObj::new(ce.clone(), vec![Zval::Obj(root.clone())], Extra::None);
            let handles = (root.handle(), child.handle());
            let weak = root.downgrade();
            let table = ArrayHandle::new(ZArray::from_list(vec![
                Zval::Obj(child.clone()),
                Zval::Obj(child),
            ]));
            root.props.borrow_mut().fill(Zval::Arr(table.clone()));
            drop(root);
            let reference = ZRef::new(Zval::new_arr());
            if mixed {
                possible_ref_root(&reference.0);
            }
            assert_eq!(vm.gc_collect_cycles(), 0);
            assert_eq!(status(), (1, 0, THRESHOLD_DEFAULT, 0));
            assert_eq!(ArrayHandle::strong_count(&table), 3);
            let root = weak.upgrade().unwrap();
            possible_root(&root);
            drop(root);
            drop(table);
            if mixed {
                possible_ref_root(&reference.0);
            }
            assert_eq!(vm.gc_collect_cycles(), 3);
            assert_eq!(status(), (2, 3, THRESHOLD_DEFAULT, 0));
            assert!(weak.upgrade().is_none());
            assert_eq!(vm.gc_scratch.fast_release.len(), if mixed { 0 } else { 2 });
            let first = ZObj::new_empty(ce.clone(), Extra::None);
            let second = ZObj::new_empty(ce, Extra::None);
            assert_eq!((first.handle(), second.handle()), handles);
        }
    }

    #[test]
    fn scalar_dynamic_properties_drop_keys_without_counting_the_property_table() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        let key = crate::zval::ZStr::from_slice(b"dynamic");
        for empty in [true, false] {
            reset();
            vm.gc_scratch = GcScratch::default();
            let dead = scalar_tree_cycle(Zval::Null);
            let mut props = ZArray::new();
            if !empty {
                props.set(crate::array::Key::Str(key.clone()), Zval::Str(key.clone()));
            }
            dead.upgrade()
                .unwrap()
                .dyn_props
                .replace(Some(BoxArray::new(props)));
            assert_eq!(vm.gc_collect_cycles(), 3);
            assert_eq!(status(), (1, 3, THRESHOLD_DEFAULT, 0));
            assert!(dead.upgrade().is_none());
            assert_eq!(key.rc_count(), 1);
            assert_eq!(vm.gc_scratch.fast_release.len(), 1);
        }
    }

    #[test]
    fn live_captures_and_iterator_backing_keep_their_edges() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        vm.capture_output();
        assert_eq!(
            vm.run_direct(
                r#"
            class Link { public $next, $items; }
            $n = new Link;
            $n->next = $n;
            $value = 7;
            $read = static function () use ($n, &$value) { return [$n, $value]; };
            $it = new ArrayIterator([$n, $read]);
            $dead = new Link;
            $dead->next = $dead;
            $dead->items = [$it, $read];
            unset($dead, $n);
            $before = gc_status();
            $count = gc_collect_cycles();
            $after = gc_status();
            echo $count, "/", $after["collected"] - $before["collected"], "/",
                $after["runs"] - $before["runs"], "/", $after["roots"], "\n";
            $value++;
            echo (int) ($it[0] === $read()[0]), "/", $read()[1], "\n";
        "#
            ),
            0
        );
        assert_eq!(vm.take_output(), b"2/2/1/2\n1/8\n");
        assert_eq!(vm.gc_scratch.fast_release.len(), 1);
    }

    #[test]
    fn white_captures_and_iterators_retry_with_original_array_counts() {
        let _request = crate::RequestGuard::begin();
        for (value, expected) in [
            ("static fn() => $n", b"3/0"),
            ("new ArrayIterator([$n])", b"4/0"),
        ] {
            let mut vm = Vm::new();
            vm.capture_output();
            assert_eq!(
                vm.run_direct(&format!(
                    r#"
                class Link {{ public $items; }}
                $n = new Link;
                $n->items = [{value}];
                unset($n);
                $count = gc_collect_cycles();
                echo $count, "/", gc_status()["roots"];
            "#
                )),
                0
            );
            assert_eq!(vm.take_output(), expected);
            assert!(vm.gc_scratch.fast_release.is_empty());
            assert!(vm.gc_scratch.mixed_nodes.capacity() > 0);
        }
    }

    #[test]
    fn plain_cycle_releases_repeated_edges_and_rebuffers_the_survivor() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        reset();
        let ce = crate::class::class_by_id(crate::class::reserve_class_id(&"node".into()));
        let new = || ZObj::new(ce.clone(), vec![Zval::Null; 5], Extra::None);
        let root = new();
        let child = new();
        let live = new();
        let handles = (root.handle(), child.handle());
        let text = crate::zval::ZStr::from_slice(b"cycle");
        {
            let mut props = root.props.borrow_mut();
            props[0] = Zval::Str(text.clone());
            props[1] = Zval::Obj(child.clone());
            props[2] = Zval::Obj(root.clone());
            props[3] = Zval::Obj(child.clone());
            props[4] = Zval::Obj(live.clone());
        }
        child.props.borrow_mut()[0] = Zval::Obj(root.clone());
        root.note_possible_root();
        // Leave only the root buffered. The first edge discovers the child.
        child.drop_borrow();
        drop(root);
        assert_eq!(status().3, 1);
        assert_eq!(vm.gc_collect_cycles(), 2);
        assert_eq!(live.refcount(), 1);
        assert_eq!(live.gc_mark.get(), u32::MAX);
        assert_eq!(live.gc_idx.get(), 1);
        assert_eq!(FlexRc::weak_count(live.rc()), 0);
        assert_eq!(text.rc_count(), 1);
        let first = new();
        let second = new();
        assert_eq!((first.handle(), second.handle()), handles);
        assert_eq!(vm.gc_collect_cycles(), 0);
        assert_eq!(live.gc_idx.get(), 0);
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
    fn root_buffer_reuses_last_freed_slots_and_evicts_stale_indices() {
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
        assert_eq!(status().3, 2);
        assert_eq!([push(), push()], [4, 3]);
        remove(2);
        assert_eq!(vm.gc_collect_cycles(), 0);
        assert_eq!([push(), push(), push()], [1, 2, 3]);

        remove(2);
        reset();
        assert_eq!([push(), push()], [1, 2]);
        reset();
    }

    #[test]
    fn reference_count_tracks_hole_reuse_and_buffer_clear() {
        let _request = crate::RequestGuard::begin();
        let ce = crate::class::class_by_id(crate::class::reserve_class_id(&"root".into()));
        let object = ZObj::new_empty(ce, Extra::None);
        let mut roots = RootBuffer::new();
        roots.push(Root::object(&object));
        roots.push(Root::Ref(KernelWeak::new()));
        assert_eq!(roots.references, 1);
        roots.remove(2, |_| false);
        assert_eq!(roots.references, 1);
        roots.remove(2, |_| true);
        assert_eq!(roots.references, 0);
        assert_eq!(roots.push(Root::object(&object)), 2);
        assert_eq!(roots.references, 0);
        roots.remove(1, |_| true);
        assert_eq!(roots.push(Root::Ref(KernelWeak::new())), 1);
        assert_eq!(roots.references, 1);
        assert_eq!(roots.slots.len(), 2);
        roots.clear();
        assert_eq!(roots.references, 0);
    }

    #[test]
    fn stale_object_root_does_not_evict_a_reused_slot() {
        let _request = crate::RequestGuard::begin();
        let ce = crate::class::class_by_id(crate::class::reserve_class_id(&"root".into()));
        let stale = ZObj::new(ce.clone(), vec![], Extra::None);
        let live = ZObj::new(ce, vec![], Extra::None);
        live.note_possible_root();
        stale.gc_idx.set(live.gc_idx.get());
        drop(stale);
        assert_eq!(status().3, 1);
        drop(live);
        assert_eq!(status().3, 0);
    }

    #[test]
    fn compact_holes_before_removing_live_roots() {
        // Root 0 is live. The last white root fills the hole first,
        // then root 2 replaces root 0 in the second compaction.
        let slots = [Some(0), None, Some(2), Some(3)];
        let marked: Vec<_> = compact_roots(slots.into_iter(), Option::is_some)
            .flatten()
            .collect();
        assert_eq!(marked, [0, 3, 2]);
        let white: Vec<_> = compact_roots(marked.into_iter(), |&k| k != 0).collect();
        assert_eq!(white, [2, 3]);
    }

    #[test]
    fn mixed_pass_transfers_only_roots_in_compacted_order() {
        let _request = crate::RequestGuard::begin();
        let ce = crate::class::class_by_id(crate::class::reserve_class_id(&"root".into()));
        let a = ZObj::new(ce.clone(), vec![], Extra::None);
        let b = ZObj::new(ce.clone(), vec![], Extra::None);
        let child = ZObj::new(ce, vec![], Extra::None);
        let mut scratch = GcScratch::default();
        a.gc_idx.set(2);
        b.gc_idx.set(4);
        for (key, object) in [&a, &b, &child].into_iter().enumerate() {
            object.gc_mark.set(key as u32);
            scratch.fast_objs.push(Some(object.rc().clone()));
        }
        let mut graph = Graph::default();
        let nodes = scratch.transfer_object_roots(&mut graph, 2);
        assert_eq!(nodes.len(), 2);
        assert!(
            nodes
                .iter()
                .flatten()
                .all(|node| node.rc == 1 && node.kind == NodeKind::Obj)
        );
        assert!(scratch.fast_objs.is_empty());
        assert_eq!(scratch.roots.len(), 2);
        assert!(FlexRc::ptr_eq(scratch.roots[0].as_ref().unwrap(), a.rc()));
        assert!(FlexRc::ptr_eq(scratch.roots[1].as_ref().unwrap(), b.rc()));
        assert_eq!((a.gc_idx.get(), b.gc_idx.get()), (0, 0));
        assert_eq!(graph.len(), 2);
        assert_eq!((graph.object(a.rc()), graph.object(b.rc())), (0, 1));
        assert_eq!((graph.strong_count(0), graph.strong_count(1)), (2, 2));
        assert_eq!(child.gc_mark.get(), u32::MAX);
        assert_eq!(child.refcount(), 1);
        drop(graph);
        assert_eq!((a.gc_mark.get(), b.gc_mark.get()), (u32::MAX, u32::MAX));
    }

    #[test]
    fn rooted_allocation_respects_suppression_and_defers_overflow() {
        use crate::object::object_by_handle;
        let mut vm = Vm::new();
        reset();
        let ce = crate::class::class_by_id(crate::class::reserve_class_id(&"root".into()));
        let allocate =
            || ZObj::new_with_root_from_iter(ce.clone(), [Zval::Null, Zval::Long(8)].into_iter());
        crate::safepoint::assign(crate::safepoint::OVERFLOW, true);
        let overflowed = allocate();
        crate::safepoint::assign(crate::safepoint::OVERFLOW, false);
        assert_eq!(overflowed.gc_idx.get(), 0);
        drop(overflowed);
        let suppressed = suppress_roots(allocate);
        assert_eq!(suppressed.gc_idx.get(), 0);
        let handle = suppressed.handle();
        drop(suppressed);

        THRESHOLD.with(|t| t.set(2));
        with_roots(|roots| roots.borrow_mut().threshold = 2);
        let first = allocate();
        assert_eq!(first.handle(), handle);
        assert_eq!(first.gc_idx.get(), 1);
        assert!(ZObj::ptr_eq(&first, &object_by_handle(handle).unwrap()));
        assert_eq!(first.refcount(), 1);
        assert_eq!(status().3, 1);
        let next = allocate();
        assert!(is_pending());
        assert_eq!(next.gc_idx.get(), 0);
        assert_eq!(next.refcount(), 2);
        vm.gc_safepoint();
        assert!(!is_pending());
        assert_eq!(first.gc_idx.get(), 0);
        assert_eq!(next.gc_idx.get(), 1);
        assert_eq!(next.refcount(), 1);
        assert_eq!(FlexRc::weak_count(next.rc()), 0);
        drop((first, next));
        assert_eq!(status().3, 0);
        assert!(object_by_handle(handle).is_none());
        reset();
    }

    #[test]
    fn holes_precede_threshold_and_collection_reuses_root_storage() {
        let mut vm = Vm::new();
        reset();
        THRESHOLD.with(|t| t.set(3));
        with_roots(|r| r.borrow_mut().threshold = 3);
        let register = || {
            let reference = ZRef::new(Zval::new_arr());
            possible_ref_root(&reference.0);
            reference
        };
        let first = register();
        let second = register();
        drop(first);
        let third = register();
        assert_eq!(third.0.gc_idx.get(), 1);
        assert!(!is_pending());
        let capacity = with_roots(|roots| roots.borrow().slots.capacity());
        let fourth = register();
        assert_eq!(fourth.0.gc_idx.get(), 0);
        assert!(is_pending());
        vm.gc_safepoint();
        assert!(!is_pending());
        assert_eq!(second.0.gc_idx.get(), 0);
        assert_eq!(third.0.gc_idx.get(), 0);
        assert_eq!(fourth.0.gc_idx.get(), 1);
        assert_eq!(
            with_roots(|roots| roots.borrow().slots.capacity()),
            capacity
        );
        drop((second, third, fourth));
        reset();
    }

    #[test]
    fn reset_does_not_rebuffer_owned_overflow_values() {
        reset();
        let owner = ZRef::new(Zval::new_arr());
        defer_overflow(Overflow::Ref(owner.clone()));
        reset();
        assert!(with_roots(|roots| roots.borrow().slots.is_empty()));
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
