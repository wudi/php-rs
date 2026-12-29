//! Dense trial deletion for objects and arrays with stable edges.

use super::roots::{Root, compact_roots};
use super::{Color, GcScratch, RootBuffer, STATS, hrtime, needs_dtor, next_white, suppress_roots};
use crate::array::ArrayHandle;
use crate::kernel::rc::FlexRc;
use crate::object::{Extra, ZObj, ZObject, oflags, with_root_slots, with_roots};
use crate::vm::Vm;
use crate::zval::Zval;

#[derive(Clone, Copy, PartialEq)]
enum FastPayload {
    Plain,
    DynamicProperties,
    EmptyMap,
    LiveOnly,
    Array,
}

#[derive(Clone, Copy)]
pub(super) struct FastGcNode {
    // Trial count after discounting the collector hold and visited edges.
    // White nodes reuse it for the remaining edges during ordered release.
    remaining: u32,
    // Objects count private scalar tables here. Array nodes instead index
    // their own hold in fast_arrays and have no folded children.
    arrays: u32,
    payload: FastPayload,
    color: Color,
    // Save the real owner count while the header is hot. The sentinel
    // falls back to the pinned header for exceptionally high fan-in.
    incoming: u16,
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
            incoming: u16::try_from(remaining).unwrap_or(u16::MAX),
            edge_end: 0,
        }
    }

    #[inline]
    fn child(owners: usize, temporary: usize) -> Option<Self> {
        let incoming = owners.checked_sub(temporary)?;
        let mut node = Self::new(incoming);
        node.remaining = u32::try_from(incoming.checked_sub(1)?).unwrap_or(u32::MAX);
        Some(node)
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

pub(super) enum PlainPass {
    Skipped,
    Collected(usize, usize),
    /// Object roots own trial holds. With reference roots the original
    /// buffer also remains available for mixed root discovery.
    Mixed(usize),
}

fn scalar_payload(value: &Zval) -> bool {
    matches!(
        value,
        Zval::Null | Zval::Bool(_) | Zval::Long(_) | Zval::Double(_) | Zval::Str(_)
    )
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

impl GcScratch {
    /// A buffered reference can have been reassigned since its insertion.
    /// A scalar has no outgoing edges. An object already in the root
    /// buffer will be traced anyway. Its reference owner remains external
    /// because the dense walk rejects edges to non-scalar references.
    /// Keep the original buffer intact until that proof succeeds.
    fn try_live_ref_roots(
        &mut self,
        roots: &RootBuffer,
        objects: &[crate::kernel::rc::ObjectSlot],
    ) -> Option<usize> {
        let mut references = 0;
        for (index, root) in roots.slots.iter().enumerate() {
            if let Root::Ref(weak) = root
                && let Some(owner) = weak.upgrade()
            {
                if owner.gc_idx.get() as usize != index + 1 {
                    return None;
                }
                let value = owner.val.try_borrow().ok()?;
                if !scalar_payload(&value) {
                    let Zval::Obj(target) = &*value else {
                        return None;
                    };
                    let slot_index = target.gc_idx.get().checked_sub(1)? as usize;
                    let Root::Obj(handle, slot) = roots.slots.get(slot_index)? else {
                        return None;
                    };
                    if target.gc_mark.get() != u32::MAX
                        || !std::ptr::eq(slot.as_ptr(), target.inner())
                        || !objects.get(*handle as usize)?.ptr_eq(target.inner())
                    {
                        return None;
                    }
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
            let node = FastGcNode::child(child.refcount(), temporary)?;
            child.gc_mark.set(key);
            self.fast_nodes.push(node);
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
        let owners = ArrayHandle::strong_count(array);
        let key = self.fast_objs.len() as u32;
        // A sole real owner cannot occur on another edge. A previously
        // discovered table would also have a collector hold by now.
        if owners != 1 + temporary {
            match self.fast_array_keys.entry(ArrayHandle::as_ptr(array)) {
                std::collections::hash_map::Entry::Occupied(entry) => {
                    let existing = *entry.get();
                    let node = &mut self.fast_nodes[existing as usize];
                    node.remaining = node.remaining.checked_sub(1)?;
                    self.fast_edges.push(existing);
                    return Some(());
                }
                std::collections::hash_map::Entry::Vacant(entry) => {
                    entry.insert(key);
                }
            }
        }
        let mut node = FastGcNode::child(owners, temporary)?;
        node.payload = FastPayload::Array;
        node.arrays = self.fast_arrays.len() as u32;
        self.fast_arrays.push(array.clone());
        self.fast_nodes.push(node);
        self.fast_objs.push(None);
        self.fast_edges.push(key);
        Some(())
    }

    fn trace_array(&mut self, k: usize, limit: usize) -> Option<()> {
        let array = &self.fast_arrays[self.fast_nodes[k].arrays as usize];
        if array.has_only_scalars() {
            return Some(());
        }
        // The queue can grow as we discover children. This table already
        // has a trial count, so a short pin cannot affect a back edge.
        self.trace_table(&array.clone(), limit)
    }

    fn trace_table(&mut self, array: &crate::array::ZArray, limit: usize) -> Option<()> {
        if array.len() >= limit.checked_sub(self.fast_edges.len())? {
            return None;
        }
        array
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
                        Zval::Ref(r) if r.0.val.try_borrow().is_ok_and(|v| scalar_payload(&v)) => {}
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
        let declared_start = self.fast_edges.len();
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
        if let Some(table) = &*dynamic {
            if !matches!(*extra, Extra::None) {
                return None;
            }
            // Dynamic buckets precede declared slots during release. When
            // both contribute edges the mixed walk must recover that order.
            if !table.has_only_scalars() {
                if declared_start != self.fast_edges.len() {
                    return None;
                }
                self.trace_table(table, limit)?;
            }
            self.fast_nodes[k].payload = FastPayload::DynamicProperties;
        } else if !matches!(*extra, Extra::None) {
            self.fast_nodes[k].payload = self.trace_extra(&extra, limit)?;
        }
        if needs_dtor(obj) {
            self.fast_nodes[k].payload = FastPayload::LiveOnly;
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
}

impl Vm<'_> {
    /// Fast cycle collector for objects and arrays with stable edges.
    /// Uses intrusive `ZObject::gc_mark`
    /// for O(1) dense node lookup and batch-releases handles in a single `STORE`
    /// borrow. Falls back cleanly to the general collector on any non-plain node.
    pub(super) fn try_gc_run_plain_objects(
        &mut self,
        carry: &[ZObj],
        scratch: &mut GcScratch,
    ) -> PlainPass {
        let pass = self.gc_run_dense(carry, scratch);
        // End speculative array holds before mixed trial counts are read.
        scratch.fast_array_keys.clear();
        scratch.fast_arrays.clear();
        pass
    }

    #[inline(never)]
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
                return scratch.try_live_ref_roots(roots, objects);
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
                if node.payload == FastPayload::LiveOnly {
                    stack.clear();
                    return PlainPass::Mixed(root_count);
                }
                if node.payload != FastPayload::Array {
                    object_count += 1;
                    scalar_arrays += node.arrays as usize;
                }
                // Every real owner is a white incoming edge. Ordinary
                // graphs need only the dense node and edge arrays here.
                node.remaining = if node.incoming != u16::MAX {
                    u32::from(node.incoming)
                } else {
                    let owners = match &objs[ku as usize] {
                        Some(obj) => FlexRc::strong_count(obj),
                        None => {
                            ArrayHandle::strong_count(&scratch.fast_arrays[node.arrays as usize])
                        }
                    };
                    // Tracer temporaries are gone. Only the trial hold remains.
                    debug_assert!(owners - 1 <= edges.len());
                    (owners - 1) as u32
                };
                garbage.push(ku);
                let children = FastGcNode::children(nodes, edges, ku as usize);
                next = next_white(children, stack, |child| {
                    nodes[child as usize].color.take_white()
                })
                .or_else(|| stack.pop());
            }
        }

        // No more mixed exits. Retire the original reference slots
        // before releasing any properties that can buffer surviving owners.
        if !scratch.slots.is_empty() {
            // The dense prefix already pins every validated object root.
            // Avoid a second table lookup and retain/release for each one.
            for obj in objs[..root_count].iter().flatten() {
                obj.gc_idx.set(0);
            }
            with_roots(|roots| {
                let mut roots = roots.borrow_mut();
                for entry in &roots.slots {
                    if let Root::Ref(weak) = entry
                        && let Some(owner) = weak.upgrade()
                    {
                        owner.gc_idx.set(0);
                    }
                }
                roots.clear();
            });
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
                            let range = FastGcNode::edge_range(nodes, child as usize);
                            if !range.is_empty() {
                                rel_stack.push((child, range));
                            } else if nodes[child as usize].payload != FastPayload::Array {
                                release_order.push(child);
                            }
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
                    FastPayload::DynamicProperties => drop(o.dyn_props.borrow_mut().take()),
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
