//! SPL SplHeap / SplMinHeap / SplMaxHeap / SplPriorityQueue
//! (`ext/spl/spl_heap.c`).
//!
//! A binary heap stored exactly as Zend stores it: `elements[0]` is the top,
//! `insert` sifts up and `delete_top` sifts down. Because a comparator that
//! throws leaves the sift half done, the flags (corrupted / write-locked) are
//! modelled too and decide which later operations are refused.

use crate::args::Arguments as CallArgs;
use crate::array::ArrayHandle;
use std::rc::Rc;

use super::{BuiltinClass, arg, this_obj};
use crate::array::{Key, ZArray};
use crate::class::ClassEntry;
use crate::object::{Extra, ZObj};
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

const CORRUPTED: u32 = 0x1;
const WRITE_LOCKED: u32 = 0x2;

const EXTR_DATA: i64 = 1;
const EXTR_BOTH: i64 = 3;
const EXTR_MASK: i64 = 3;

#[derive(Clone)]
pub(crate) struct HeapElem {
    data: Zval,
    priority: Zval,
}

impl HeapElem {
    /// `spl_heap_object_get_gc`: every zval the heap keeps alive.
    pub(crate) fn for_each_zval(&self, f: &mut dyn FnMut(&Zval)) {
        f(&self.data);
        f(&self.priority);
    }
}

pub(crate) struct HeapData {
    pub(crate) elems: Vec<HeapElem>,
    flags: u32,
    extract: i64,
    /// `SplPriorityQueue`
    pqueue: bool,
    /// `SplMinHeap`: the comparator is reversed
    min: bool,
    /// the subclass declared `compare()`
    fptr_cmp: bool,
}

fn create(_vm: &mut Vm, ce: &Rc<ClassEntry>) -> Extra {
    // spl_heap_object_new_ex walks up to the class that initialises the heap
    let mut anchor = ce.clone();
    while !matches!(
        anchor.lcname.as_bytes(),
        b"splheap" | b"splminheap" | b"splmaxheap" | b"splpriorityqueue"
    ) {
        let Some(p) = anchor.parent.clone() else {
            break;
        };
        anchor = p;
    }
    let pqueue = anchor.lcname.as_bytes() == b"splpriorityqueue";
    let min = anchor.lcname.as_bytes() == b"splminheap";
    // `inherited`: only then does Zend cache the user comparator
    let fptr_cmp = !Rc::ptr_eq(&anchor, ce)
        && ce.methods.get(b"compare".as_slice()).is_some_and(|f| {
            f.scope
                .is_some_and(|id| crate::class::class_by_id(id).lcname != anchor.lcname)
        });
    Extra::Native(Box::new(HeapData {
        elems: Vec::new(),
        flags: 0,
        extract: if pqueue { EXTR_DATA } else { 0 },
        pqueue,
        min,
        fptr_cmp,
    }))
}

pub(crate) fn is_heap(o: &ZObj) -> bool {
    o.native::<HeapData, ()>(|_| ()).is_some()
}

pub(crate) fn with_heap<R>(o: &ZObj, f: impl FnOnce(&mut HeapData) -> R) -> Option<R> {
    o.native::<HeapData, R>(f)
}

pub(crate) fn clone_data(o: &ZObj) -> Option<Extra> {
    let d = with_heap(o, |d| HeapData {
        elems: d.elems.clone(),
        flags: d.flags,
        extract: d.extract,
        pqueue: d.pqueue,
        min: d.min,
        fptr_cmp: d.fptr_cmp,
    })?;
    Some(Extra::Native(Box::new(d)))
}

fn this_heap(vm: &Vm) -> Option<ZObj> {
    let o = this_obj(vm)?;
    is_heap(&o).then_some(o)
}

/// `spl_ptr_heap_cmp_cb_helper` plus the max/min wrappers: > 0 means `a` sits
/// above `b`.
fn compare(vm: &mut Vm, o: &ZObj, a: &Zval, b: &Zval, min: bool) -> i32 {
    if vm.exception.is_some() {
        return 0;
    }
    if with_heap(o, |d| d.fptr_cmp).unwrap_or(false) {
        let r = vm.call_method_by_name(
            &Zval::Obj(o.clone()),
            b"compare",
            vec![a.deref(), b.deref()],
        );
        if vm.exception.is_some() {
            return 0;
        }
        let l = r.map(|v| crate::vm::ops::to_long(&v)).unwrap_or(0);
        return l.signum() as i32;
    }
    let c = if min {
        vm.compare(b, a)
    } else {
        vm.compare(a, b)
    };
    c.signum()
}

/// `spl_heap_consistency_validations`.
fn validate(vm: &mut Vm, o: &ZObj, write: bool) -> bool {
    let (corrupted, locked) = with_heap(o, |d| {
        (d.flags & CORRUPTED != 0, d.flags & WRITE_LOCKED != 0)
    })
    .unwrap_or((false, false));
    if corrupted {
        vm.throw_error(
            "RuntimeException",
            "Heap is corrupted, heap properties are no longer ensured.",
        );
        return false;
    }
    if write && locked {
        vm.throw_error(
            "RuntimeException",
            "Heap cannot be changed when it is already being modified.",
        );
        return false;
    }
    true
}

/// `spl_ptr_heap_insert`: sift up along the path, shifting parents down.
fn insert_raw(vm: &mut Vm, o: &ZObj, elem: HeapElem) {
    let min = with_heap(o, |d| {
        d.flags |= WRITE_LOCKED;
        d.min
    })
    .unwrap_or(false);
    // `pos` starts at the new slot, which is one past the end
    let mut pos = with_heap(o, |d| d.elems.len()).unwrap_or(0);
    while pos > 0 {
        let parent =
            with_heap(o, |d| d.elems[(pos - 1) / 2].priority.deref()).unwrap_or(Zval::Null);
        if compare(vm, o, &parent, &elem.priority, min) >= 0 {
            break;
        }
        with_heap(o, |d| {
            if pos < d.elems.len() {
                d.elems[pos] = d.elems[(pos - 1) / 2].clone();
            } else {
                let p = d.elems[(pos - 1) / 2].clone();
                d.elems.push(p);
            }
        });
        pos = (pos - 1) / 2;
    }
    with_heap(o, |d| {
        if pos < d.elems.len() {
            d.elems[pos] = elem;
        } else {
            d.elems.push(elem);
        }
        d.flags &= !WRITE_LOCKED;
        if vm.exception.is_some() {
            d.flags |= CORRUPTED;
        }
    });
}

/// `spl_ptr_heap_delete_top`; returns the removed top element.
fn delete_top(vm: &mut Vm, o: &ZObj) -> Option<HeapElem> {
    let (count, min) = with_heap(o, |d| {
        if d.elems.is_empty() {
            return (0, false);
        }
        d.flags |= WRITE_LOCKED;
        (d.elems.len(), d.min)
    })
    .unwrap_or((0, false));
    if count == 0 {
        return None;
    }
    let limit = (count - 1) / 2;
    let top = with_heap(o, |d| d.elems[0].clone())?;
    // `bottom = spl_heap_elem(heap, --heap->count)`: the old last slot, which is
    // outside the new count but still holds the element
    let bottom = with_heap(o, |d| d.elems.pop()).flatten();
    let mut parent = 0usize;
    while parent < limit {
        let mut child = parent * 2 + 1;
        let n = with_heap(o, |d| d.elems.len()).unwrap_or(0);
        if child + 1 < n {
            let (c0, c1) = with_heap(o, |d| {
                (
                    d.elems[child].priority.deref(),
                    d.elems[child + 1].priority.deref(),
                )
            })
            .unwrap_or((Zval::Null, Zval::Null));
            if compare(vm, o, &c1, &c0, min) > 0 {
                child += 1;
            }
        }
        let child_p = with_heap(o, |d| d.elems[child].priority.deref()).unwrap_or(Zval::Null);
        let bp = bottom
            .as_ref()
            .map(|b| b.priority.deref())
            .unwrap_or(Zval::Null);
        if compare(vm, o, &bp, &child_p, min) < 0 {
            with_heap(o, |d| d.elems[parent] = d.elems[child].clone());
            parent = child;
        } else {
            break;
        }
    }
    // `if (to != bottom) copy(to, bottom)`: when the sift stopped at the slot the
    // bottom element already occupies there is nothing to move
    if let Some(b) = bottom {
        with_heap(o, |d| {
            if parent < d.elems.len() {
                d.elems[parent] = b;
            }
        });
    }
    with_heap(o, |d| {
        d.flags &= !WRITE_LOCKED;
        if vm.exception.is_some() {
            d.flags |= CORRUPTED;
        }
    });
    Some(top)
}

/// `spl_pqueue_extract_helper`.
fn extract_value(d: &HeapData, e: &HeapElem) -> Zval {
    if d.extract & EXTR_BOTH == EXTR_BOTH {
        let mut a = ZArray::new();
        a.set(Key::from_bytes(b"data"), e.data.deref());
        a.set(Key::from_bytes(b"priority"), e.priority.deref());
        return Zval::Arr(ArrayHandle::new(a));
    }
    if d.extract & EXTR_DATA != 0 {
        return e.data.deref();
    }
    e.priority.deref()
}

/// The value `top()`/`current()`/`extract()` report for an element.
fn out_value(o: &ZObj, e: &HeapElem) -> Zval {
    match with_heap(o, |d| (d.pqueue, extract_value(d, e))).unwrap_or((false, Zval::Null)) {
        (true, v) => v,
        (false, _) => e.data.deref(),
    }
}

// ---- iterator (spl_heap_it_*) ---------------------------------------------------------------

pub(crate) fn iter_valid(o: &ZObj) -> bool {
    with_heap(o, |d| !d.elems.is_empty()).unwrap_or(false)
}

pub(crate) fn iter_key(o: &ZObj) -> Zval {
    Zval::Long(with_heap(o, |d| d.elems.len() as i64 - 1).unwrap_or(-1))
}

pub(crate) fn iter_current(vm: &mut Vm, o: &ZObj) -> Zval {
    if !validate(vm, o, false) {
        return Zval::Null;
    }
    match with_heap(o, |d| d.elems.first().cloned()).flatten() {
        Some(e) => out_value(o, &e),
        None => Zval::Null,
    }
}

/// `spl_heap_it_move_forward`.
pub(crate) fn iter_next(vm: &mut Vm, o: &ZObj) {
    if !validate(vm, o, true) {
        return;
    }
    delete_top(vm, o);
}

// ---- methods --------------------------------------------------------------------------------

fn insert(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_heap(vm) else {
        return Zval::Bool(true);
    };
    if !validate(vm, &o, true) {
        return Zval::Null;
    }
    let elem = if with_heap(&o, |d| d.pqueue).unwrap_or(false) {
        HeapElem {
            data: arg(args, 0),
            priority: arg(args, 1),
        }
    } else {
        let v = arg(args, 0);
        HeapElem {
            data: v.clone(),
            priority: v,
        }
    };
    insert_raw(vm, &o, elem);
    Zval::Bool(true)
}

fn extract(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_heap(vm) else {
        return Zval::Null;
    };
    if !validate(vm, &o, true) {
        return Zval::Null;
    }
    match delete_top(vm, &o) {
        Some(e) => out_value(&o, &e),
        None => {
            vm.throw_error("RuntimeException", "Can't extract from an empty heap");
            Zval::Null
        }
    }
}

fn top(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_heap(vm) else {
        return Zval::Null;
    };
    if !validate(vm, &o, false) {
        return Zval::Null;
    }
    match with_heap(&o, |d| d.elems.first().cloned()).flatten() {
        Some(e) => out_value(&o, &e),
        None => {
            vm.throw_error("RuntimeException", "Can't peek at an empty heap");
            Zval::Null
        }
    }
}

fn count(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_heap(vm) else {
        return Zval::Long(0);
    };
    Zval::Long(with_heap(&o, |d| d.elems.len() as i64).unwrap_or(0))
}

fn is_empty(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_heap(vm) else {
        return Zval::Bool(true);
    };
    Zval::Bool(with_heap(&o, |d| d.elems.is_empty()).unwrap_or(true))
}

fn rewind(_vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    Zval::Null
}

fn valid(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_heap(vm) else {
        return Zval::Bool(false);
    };
    Zval::Bool(with_heap(&o, |d| !d.elems.is_empty()).unwrap_or(false))
}

fn current(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_heap(vm) else {
        return Zval::Null;
    };
    match with_heap(&o, |d| d.elems.first().cloned()).flatten() {
        Some(e) => out_value(&o, &e),
        None => Zval::Null,
    }
}

fn key(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_heap(vm) else {
        return Zval::Long(-1);
    };
    // heap->count - 1, with the size_t underflow at 0 giving -1
    Zval::Long(with_heap(&o, |d| d.elems.len() as i64 - 1).unwrap_or(-1))
}

fn next(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_heap(vm) else {
        return Zval::Null;
    };
    if !validate(vm, &o, true) {
        return Zval::Null;
    }
    delete_top(vm, &o);
    Zval::Null
}

fn is_corrupted(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_heap(vm) else {
        return Zval::Bool(false);
    };
    Zval::Bool(with_heap(&o, |d| d.flags & CORRUPTED != 0).unwrap_or(false))
}

fn recover(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_heap(vm) else {
        return Zval::Bool(true);
    };
    with_heap(&o, |d| d.flags &= !CORRUPTED);
    Zval::Bool(true)
}

fn set_extract_flags(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let v = crate::vm::ops::to_long(&arg(args, 0)) & EXTR_MASK;
    if v == 0 {
        vm.throw_error("RuntimeException", "Must specify at least one extract flag");
        return Zval::Null;
    }
    let Some(o) = this_heap(vm) else {
        return Zval::Long(v);
    };
    with_heap(&o, |d| d.extract = v);
    Zval::Long(v)
}

fn get_extract_flags(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_heap(vm) else {
        return Zval::Long(0);
    };
    Zval::Long(with_heap(&o, |d| d.extract).unwrap_or(0))
}

/// `SplPriorityQueue::compare` and `SplMaxHeap::compare` (`object == NULL`).
fn priority_compare(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    Zval::Long(vm.compare(&arg(args, 0).deref(), &arg(args, 1).deref()) as i64)
}

fn min_compare(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    Zval::Long(vm.compare(&arg(args, 1).deref(), &arg(args, 0).deref()) as i64)
}

fn debug_info(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_heap(vm) else {
        return Zval::Arr(ArrayHandle::new(ZArray::new()));
    };
    let mut a = vm.object_to_array(&o, true);
    let (flags, corrupted, elems, pqueue) = with_heap(&o, |d| {
        (
            d.extract,
            d.flags & CORRUPTED != 0,
            d.elems.clone(),
            d.pqueue,
        )
    })
    .unwrap_or((0, false, Vec::new(), false));
    let mut heap = ZArray::new();
    for e in &elems {
        if pqueue {
            let mut entry = ZArray::new();
            entry.set(Key::from_bytes(b"data"), e.data.deref());
            entry.set(Key::from_bytes(b"priority"), e.priority.deref());
            heap.push(Zval::Arr(ArrayHandle::new(entry)));
        } else {
            heap.push(e.data.deref());
        }
    }
    // `spl_heap_object_get_debug_info` is called with the builtin class, so
    // subclasses still report SplHeap / SplPriorityQueue private names
    let class: &[u8] = if pqueue {
        b"SplPriorityQueue"
    } else {
        b"SplHeap"
    };
    a.set(mangled(class, b"flags"), Zval::Long(flags));
    a.set(mangled(class, b"isCorrupted"), Zval::Bool(corrupted));
    a.set(mangled(class, b"heap"), Zval::Arr(ArrayHandle::new(heap)));
    Zval::Arr(ArrayHandle::new(a))
}

/// `spl_set_private_debug_info_property`.
fn mangled(class: &[u8], name: &[u8]) -> Key {
    let mut k = vec![0u8];
    k.extend_from_slice(class);
    k.push(0);
    k.extend_from_slice(name);
    Key::Str(ZStr::new(k))
}

fn php_serialize(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_heap(vm) else {
        return Zval::Arr(ArrayHandle::new(ZArray::new()));
    };
    if !validate(vm, &o, false) {
        return Zval::Null;
    }
    if with_heap(&o, |d| d.flags & WRITE_LOCKED != 0).unwrap_or(false) {
        vm.throw_error(
            "RuntimeException",
            "Cannot serialize heap while it is being modified.",
        );
        return Zval::Null;
    }
    let props = vm.object_to_array(&o, false);
    let (flags, elems, pqueue) =
        with_heap(&o, |d| (d.extract, d.elems.clone(), d.pqueue)).unwrap_or((0, Vec::new(), false));
    let mut state = ZArray::new();
    state.set(Key::from_bytes(b"flags"), Zval::Long(flags));
    let mut list = ZArray::new();
    for e in &elems {
        if pqueue {
            let mut entry = ZArray::new();
            entry.set(Key::from_bytes(b"data"), e.data.deref());
            entry.set(Key::from_bytes(b"priority"), e.priority.deref());
            list.push(Zval::Arr(ArrayHandle::new(entry)));
        } else {
            list.push(e.data.deref());
        }
    }
    state.set(
        Key::from_bytes(b"heap_elements"),
        Zval::Arr(ArrayHandle::new(list)),
    );
    let mut out = ZArray::new();
    out.set(Key::Int(0), Zval::Arr(ArrayHandle::new(props)));
    out.set(Key::Int(1), Zval::Arr(ArrayHandle::new(state)));
    Zval::Arr(ArrayHandle::new(out))
}

/// `spl_heap_unserialize_internal_state`.
fn unserialize_state(vm: &mut Vm, o: &ZObj, state: &ZArray, pqueue: bool) -> bool {
    let Some(Zval::Long(flags)) = state.query_str(b"flags", Zval::deref) else {
        return false;
    };
    if pqueue {
        if flags & EXTR_MASK == 0 {
            return false;
        }
    } else if flags != 0 {
        return false;
    }
    with_heap(o, |d| d.extract = flags & EXTR_MASK);
    let Some(Zval::Arr(list)) = state.query_str(b"heap_elements", Zval::deref) else {
        return false;
    };
    for (_, val) in list.iter() {
        let val = val.deref();
        if pqueue {
            let Zval::Arr(entry) = &val else {
                return false;
            };
            if entry.len() != 2 {
                return false;
            }
            let (Some(data), Some(priority)) = (
                entry.query_str(b"data", Zval::deref),
                entry.query_str(b"priority", Zval::deref),
            ) else {
                return false;
            };
            insert_raw(vm, o, HeapElem { data, priority });
        } else {
            insert_raw(
                vm,
                o,
                HeapElem {
                    data: val.clone(),
                    priority: val,
                },
            );
        }
        if vm.exception.is_some() {
            return false;
        }
    }
    true
}

fn php_unserialize(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_heap(vm) else {
        return Zval::Null;
    };
    let pqueue = with_heap(&o, |d| d.pqueue).unwrap_or(false);
    // SplHeap validates (write) up front; SplPriorityQueue only at the end
    if !pqueue && !validate(vm, &o, true) {
        return Zval::Null;
    }
    let bad = |vm: &mut Vm| {
        vm.throw_error(
            "Exception",
            format!(
                "Invalid serialization data for {} object",
                o.class_name().c_str()
            ),
        );
    };
    let Zval::Arr(data) = arg(args, 0) else {
        bad(vm);
        return Zval::Null;
    };
    let (Some(props), Some(state)) = (
        data.query_int(0, Zval::deref),
        data.query_int(1, Zval::deref),
    ) else {
        bad(vm);
        return Zval::Null;
    };
    let (Zval::Arr(props), Zval::Arr(state)) = (props, state) else {
        bad(vm);
        return Zval::Null;
    };
    if data.len() != 2 {
        bad(vm);
        return Zval::Null;
    }
    super::spl_storage::load_members(vm, &o, &props);
    if vm.exception.is_some() || !unserialize_state(vm, &o, &state, pqueue) {
        if vm.exception.is_none() {
            bad(vm);
        }
        return Zval::Null;
    }
    if !validate(vm, &o, false) {
        return Zval::Null;
    }
    Zval::Null
}

const HEAP_METHODS: &[(&str, crate::func::BuiltinFn)] = &[
    ("insert", insert),
    ("extract", extract),
    ("top", top),
    ("count", count),
    ("isempty", is_empty),
    ("rewind", rewind),
    ("current", current),
    ("key", key),
    ("next", next),
    ("valid", valid),
    ("recoverfromcorruption", recover),
    ("iscorrupted", is_corrupted),
    ("__debuginfo", debug_info),
    ("__serialize", php_serialize),
    ("__unserialize", php_unserialize),
];

const PQUEUE_METHODS: &[(&str, crate::func::BuiltinFn)] = &[
    ("insert", insert),
    ("extract", extract),
    ("top", top),
    ("count", count),
    ("isempty", is_empty),
    ("rewind", rewind),
    ("current", current),
    ("key", key),
    ("next", next),
    ("valid", valid),
    ("recoverfromcorruption", recover),
    ("iscorrupted", is_corrupted),
    ("__debuginfo", debug_info),
    ("__serialize", php_serialize),
    ("__unserialize", php_unserialize),
    ("compare", priority_compare),
    ("setextractflags", set_extract_flags),
    ("getextractflags", get_extract_flags),
];

const fn builtin(
    name: &'static str,
    methods: &'static [(&'static str, crate::func::BuiltinFn)],
) -> BuiltinClass {
    BuiltinClass {
        name,
        methods,
        create: Some(create),
        no_new: false,
        no_clone: false,
        inherit_to_implementors: false,
        on_inherit: None,
        ctor_error: None,
    }
}

pub static SPL_HEAP: BuiltinClass = builtin("splheap", HEAP_METHODS);

const MIN_HEAP_METHODS: &[(&str, crate::func::BuiltinFn)] = &[("compare", min_compare)];

const MAX_HEAP_METHODS: &[(&str, crate::func::BuiltinFn)] = &[("compare", priority_compare)];

pub static SPL_MIN_HEAP: BuiltinClass = builtin("splminheap", MIN_HEAP_METHODS);

pub static SPL_MAX_HEAP: BuiltinClass = builtin("splmaxheap", MAX_HEAP_METHODS);

pub static SPL_PRIORITY_QUEUE: BuiltinClass = builtin("splpriorityqueue", PQUEUE_METHODS);

impl crate::object::NativeData for HeapData {
    fn trace(&self, visit: &mut dyn FnMut(&crate::zval::Zval)) {
        for e in &self.elems {
            e.for_each_zval(visit);
        }
    }
}
