//! Enumerate strong and conditional edges in tracing and destruction order.

use super::Key;
use super::collect::{Graph, StrongNode};
use crate::array::ArrayHandle;
use crate::kernel::rc::FlexRc;
use crate::object::{Extra, ZObject, oflags};
use crate::zval::Zval;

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
pub(super) fn zval_key(graph: &Graph, v: &Zval, out: &mut Vec<Key>) {
    if let Some(key) = value_key(graph, v) {
        out.push(key);
    }
}

fn frame_children(graph: &Graph, f: &crate::vm::Frame, out: &mut Vec<Key>) {
    for v in &f.slots {
        zval_key(graph, v, out);
    }
    for v in f.args().into_iter().flatten() {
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
pub(super) enum Trace {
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
pub(super) fn plain_properties(object: &ZObject) -> bool {
    object.flags.get() & (oflags::FREE_CALLED | oflags::LAZY_UNINIT | oflags::LAZY_PROXY) == 0
        && object.dyn_props.borrow().is_none()
        && matches!(*object.extra.borrow(), Extra::None)
}

// The mixed walks inspect WeakMap roles before tracing strong edges. Use
// the same temporary owner for both and release it before counting children.
pub(super) fn trace_owner(graph: &Graph, owner: Option<StrongNode>, out: &mut Vec<Key>) -> Trace {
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
pub(super) fn destroy_children(graph: &Graph, k: Key, out: &mut Vec<Key>) {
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

/// A map can itself be a key. Inspect both roles independently, releasing
/// the temporary owner before trial deletion reads any strong count.
pub(super) struct WeakLinks {
    ptr: *const ZObject,
    key: bool,
    map: bool,
}

impl WeakLinks {
    pub(super) fn for_owner(owner: Option<&StrongNode>) -> Option<Self> {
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

    pub(super) fn key_edges(&self, graph: &Graph) -> Vec<(Key, Key)> {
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

    pub(super) fn map_edges(&self, graph: &Graph) -> Vec<(Key, Key)> {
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
pub(super) fn reachable(graph: &Graph, k: Key, out: &mut Vec<Key>) -> Trace {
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
