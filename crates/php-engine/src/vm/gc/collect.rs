//! Mixed graph trial deletion, destructor reruns and ordered release.

use super::plain::PlainPass;
use super::roots::{Root, compact_roots};
use super::trace::{
    Trace, WeakLinks, destroy_children, plain_properties, reachable, trace_owner, zval_key,
};
use super::{
    Color, GC_FLAG_ACTIVE, GC_FLAG_COLLECTING, GcScratch, Key, STATS, hrtime, needs_dtor,
    next_white, set_flag,
};
use crate::array::{ArrayHandle, BoxArray, FastHashMap, FastHashSet, WeakArray, ZArray};
use crate::kernel::rc::{FlexRc, KernelRc, KernelWeak, RootObjectSlot, STORE};
use crate::object::{Extra, ObjectIdentity, ZObj, ZObject, oflags, with_root_slots};
use crate::vm::Vm;
use crate::zval::{Reference, Zval};
use std::cell::RefCell;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Identity {
    Obj(*const ZObject),
    Arr(*const ZArray),
    Ref(*const Reference),
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum NodeKind {
    Obj,
    Arr,
    Ref,
}

pub(super) struct Node {
    pub(super) rc: isize,
    // Typed holds outlive the weak registry. Keep the dispatch tag beside
    // the color so teardown needs neither an address nor a graph lookup.
    pub(super) kind: NodeKind,
    pub(super) color: Color,
    /// Position in the corresponding typed hold vector during destruction.
    pub(super) hold: usize,
    pub(super) extra_root: bool,
    /// Trial deletion reached this node through a heap edge, not just a root.
    pub(super) has_incoming: bool,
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
    fn release_edge(&mut self, graph: &Graph, key: Key, objects: &[ZObj]) -> bool {
        if self.rc == 0 {
            // Dead objects already have a pinned owner, reindexed after
            // any destructor callbacks. No store lookup or upgrade is needed.
            self.rc = if self.kind == NodeKind::Obj {
                objects[self.hold].refcount() as isize - 1
            } else {
                graph.strong_count(key) - 1
            };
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

pub(super) enum StrongNode {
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

#[derive(Default)]
pub(super) struct Registry {
    // Until the first destructor, the active collection has exclusive use
    // of gc_mark. Afterwards only held garbage has a stable address.
    after_callbacks: bool,
    pub(super) indices: FastHashMap<Identity, Key>,
    // The weak handle already identifies the allocation. Only callbacks
    // need a separate address index for the remaining held garbage.
    entries: Vec<Option<WeakNode>>,
}

#[derive(Default)]
pub(super) struct Graph {
    pub(super) registry: RefCell<Registry>,
}

impl Graph {
    fn reserve(&self, additional: usize) {
        let mut registry = self.registry.borrow_mut();
        registry.entries.reserve(additional);
    }

    pub(super) fn len(&self) -> usize {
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
    pub(super) fn object(&self, value: &FlexRc<ZObject, Zval>) -> Key {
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

    pub(super) fn array(&self, value: &ArrayHandle) -> Key {
        self.remember(Identity::Arr(ArrayHandle::as_ptr(value)), || {
            WeakNode::Arr(ArrayHandle::downgrade(value))
        })
    }

    pub(super) fn reference(&self, value: &KernelRc<Reference>) -> Key {
        self.remember(Identity::Ref(KernelRc::as_ptr(value)), || {
            WeakNode::Ref(KernelRc::downgrade(value))
        })
    }

    #[inline]
    pub(super) fn strong_count(&self, key: Key) -> isize {
        let registry = self.registry.borrow();
        registry.entries[key]
            .as_ref()
            .map_or(0, |node| node.strong_count(registry.mark(key)))
    }

    #[inline]
    pub(super) fn upgrade(&self, key: Key) -> Option<StrongNode> {
        let registry = self.registry.borrow();
        registry.entries[key].as_ref()?.upgrade(registry.mark(key))
    }

    fn holds_object(&self, object: &ZObj) -> bool {
        self.registry
            .borrow()
            .indices
            .contains_key(&Identity::Obj(object.as_ptr()))
    }

    pub(super) fn before_destructors(&self, nodes: &[Option<Node>]) {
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

    pub(super) fn clear(&self) {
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

impl GcScratch {
    /// The plain walk discovered a mixed graph or a white destructor.
    /// Keep the compacted root order and root marks. Only
    /// children discovered speculatively must lose their marks and holds.
    /// Their indices are disjoint from the root prefix, so they cannot
    /// change a root's count. Seed each trial node while its owner is hot.
    pub(super) fn transfer_object_roots(
        &mut self,
        graph: &mut Graph,
        count: usize,
    ) -> Vec<Option<Node>> {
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

    pub(super) fn gather_roots(&mut self, graph: &mut Graph, carry: &[ZObj]) -> usize {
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

/// For ordinary graphs the grey pass sees all strong edges in release
/// order. Retain only indices, never PHP owners. A native tracer can
/// invalidate previous ranges, while conditional edges need a local
/// revisit during the ordered scan. Limit scratch space for graphs with
/// many duplicate edges to a linear multiple of the node count.
#[derive(Default)]
pub(super) struct StrongEdges {
    ranges: Vec<std::ops::Range<usize>>,
    pub(super) targets: Vec<Key>,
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

    pub(super) fn new(capacity: usize) -> Self {
        Self {
            ranges: Vec::with_capacity(capacity),
            targets: Vec::with_capacity(capacity),
            valid_from: 0,
        }
    }

    fn invalidate(&mut self) {
        self.valid_from = self.targets.len();
    }

    pub(super) fn scanned(&self, key: Key) -> Option<&[Key]> {
        let range = self.ranges.get(key)?;
        // An empty range at the boundary could predate invalidation or
        // be an unvisited slot. In either case trace it again.
        (range.start >= self.valid_from && range.end > self.valid_from)
            .then(|| &self.targets[range.clone()])
    }

    /// Trace straight into the final adjacency list. Even when this node
    /// invalidates the snapshot, its edges must be consumed once in order
    /// before discarding the storage. Tracers can expose temporary owners.
    pub(super) fn trace(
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
            if self.node(k).color != Color::White {
                continue;
            }
            if self.graph.strong_count(k) == 0 {
                // A native trace can have visited a temporary that was not
                // retained. Expired handles are not collectable heap nodes.
                self.node(k).color = Color::Black;
                continue;
            }
            let n = self.nodes[k].as_mut().unwrap();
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
        objects: &[ZObj],
        work: &mut Traversal,
    ) -> Vec<usize> {
        if let Some(snapshot) = &work.strong {
            return self.snapshot_release_order(starts, garbage, objects, snapshot);
        }
        // A garbage root is destroyed when the collector reaches its slot.
        // A child is destroyed inline only on the last incoming release.
        // Record the post-order without dropping any typed hold yet.
        enum Release {
            Root(Key),
            Edge(Key),
            Finish(usize),
        }
        let mut release_order = Vec::with_capacity(objects.len());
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
                if edge && !node.release_edge(&self.graph, key, objects) {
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
        objects: &[ZObj],
        snapshot: &StrongEdges,
    ) -> Vec<usize> {
        if objects.len() <= 1 {
            return Vec::new();
        }
        let mut order = Vec::with_capacity(objects.len());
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
                    if node.color == Color::Dead && node.release_edge(&self.graph, child, objects) {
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
            if order.len() == objects.len() {
                break;
            }
        }
        order
    }
}

impl Vm<'_> {
    /// One collection pass. Returns the count, roots scanned, and, if destructors ran, the
    /// objects to keep as roots for the rerun.
    pub(super) fn gc_run(
        &mut self,
        carry: Vec<ZObj>,
        scratch: &mut GcScratch,
    ) -> (usize, usize, Option<Vec<ZObj>>) {
        // The complete collection pass owns only collector bookkeeping. Keep
        // its allocations outside the request heap accounting, including root
        // discovery before the graph is built.
        let _gc_pause = crate::mem::pause();
        let transferred = match self.try_gc_run_plain_objects(&carry, scratch) {
            PlainPass::Collected(count, scanned) => return (count, scanned, None),
            PlainPass::Mixed(count) if scratch.slots.is_empty() => Some(count),
            PlainPass::Skipped | PlainPass::Mixed(_) => None,
        };
        self.gc_run_mixed(carry, scratch, transferred)
    }

    // Keep the graph, traversal and destructor state off the dense pass's
    // stack. Each walk has a distinct entry point in sampling profiles.
    #[inline(never)]
    fn gc_run_mixed(
        &mut self,
        carry: Vec<ZObj>,
        scratch: &mut GcScratch,
        transferred: Option<usize>,
    ) -> (usize, usize, Option<Vec<ZObj>>) {
        let mut graph = Graph::default();
        let (root_count, nodes) = if let Some(count) = transferred {
            (count, scratch.transfer_object_roots(&mut graph, count))
        } else {
            // Reference roots were only provisionally excluded. Undo
            // every speculative hold before seeding mixed trial counts.
            for owner in scratch.fast_objs.drain(..).flatten() {
                owner.gc_mark.set(u32::MAX);
            }
            let count = scratch.gather_roots(&mut graph, &carry);
            (count, std::mem::take(&mut scratch.mixed_nodes))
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
        let release_order = c.object_release_order(&starts, &garbage, &held_objs, &mut work);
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
}
