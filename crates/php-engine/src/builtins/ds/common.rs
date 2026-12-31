//! Shared helpers for Ds collection methods.

use crate::args::Arguments as CallArgs;
use crate::array::ZArray;
use crate::object::ZObj;
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

use super::keys::{find_index, key_hash};
use super::storage::{Heap, Seq, Table, clone_value};
use super::{HeapData, MapData, SeqData, SetData, new_heap, new_map, new_seq, new_set};
use crate::builtins::{arg, has_arg, this_obj};

pub(super) fn passed(vm: &Vm, i: usize) -> bool {
    vm.frames.last().is_some_and(|f| (f.num_args as usize) > i)
}

pub(super) fn throw(vm: &mut Vm, class: &str, msg: impl AsRef<str>) -> Zval {
    vm.throw_error(class, msg);
    Zval::Null
}

pub(super) fn index_error(vm: &mut Vm, index: i64, size: usize) -> Zval {
    if size == 0 {
        throw(
            vm,
            "OutOfRangeException",
            format!("Index out of range: {index}"),
        )
    } else {
        throw(
            vm,
            "OutOfRangeException",
            format!(
                "Index out of range: {index}, expected 0 <= x <= {}",
                size - 1
            ),
        )
    }
}

pub(super) fn empty_error(vm: &mut Vm) -> Zval {
    throw(vm, "UnderflowException", "Unexpected empty state")
}

pub(super) fn need_traversable(vm: &mut Vm) -> Zval {
    throw(
        vm,
        "InvalidArgumentException",
        "Value must be an array or traversable object",
    )
}

pub(super) fn this_seq(vm: &Vm) -> Option<ZObj> {
    let o = this_obj(vm)?;
    o.native(|_: &mut SeqData| ()).map(|_| o)
}

pub(super) fn this_map(vm: &Vm) -> Option<ZObj> {
    let o = this_obj(vm)?;
    o.native(|_: &mut MapData| ()).map(|_| o)
}

pub(super) fn this_set(vm: &Vm) -> Option<ZObj> {
    let o = this_obj(vm)?;
    o.native(|_: &mut SetData| ()).map(|_| o)
}

pub(super) fn this_heap(vm: &Vm) -> Option<ZObj> {
    let o = this_obj(vm)?;
    o.native(|_: &mut HeapData| ()).map(|_| o)
}

pub(super) fn long_arg(args: &CallArgs, i: usize) -> i64 {
    crate::vm::ops::to_long(&arg(args, i))
}

pub(super) fn collect_values(vm: &mut Vm, values: &Zval) -> Option<Vec<(Zval, Zval)>> {
    let values = values.deref();
    match values {
        Zval::Arr(a) => {
            let mut out = Vec::new();
            a.for_each_entry(|k, v| out.push((k.to_zval(), v.deref())));
            Some(out)
        }
        Zval::Obj(o) if o.ce().is_subclass_of_name(b"traversable") => {
            let mut out = Vec::new();
            vm.iterate_object(&o, &mut |_, k, v| {
                out.push((k, v.deref()));
                true
            });
            if vm.exception.is_some() {
                None
            } else {
                Some(out)
            }
        }
        _ => {
            need_traversable(vm);
            None
        }
    }
}

pub(super) fn seq_push_all(vm: &mut Vm, obj: &ZObj, values: &Zval) -> bool {
    let Some(items) = collect_values(vm, values) else {
        return false;
    };
    obj.native(|d: &mut SeqData| {
        for (_, v) in items {
            d.seq.push(v);
        }
    });
    true
}

pub(super) fn set_add_all(vm: &mut Vm, obj: &ZObj, values: &Zval) -> bool {
    let Some(items) = collect_values(vm, values) else {
        return false;
    };
    for (_, v) in items {
        if !set_add_one(vm, obj, v) {
            return false;
        }
    }
    true
}

pub(super) fn map_put_all(vm: &mut Vm, obj: &ZObj, values: &Zval) -> bool {
    let Some(items) = collect_values(vm, values) else {
        return false;
    };
    for (k, v) in items {
        if !map_put_one(vm, obj, k, v) {
            return false;
        }
    }
    true
}

pub(super) fn set_add_one(vm: &mut Vm, obj: &ZObj, value: Zval) -> bool {
    if find_index(vm, obj, &value, false).is_some() {
        return vm.exception.is_none();
    }
    if vm.exception.is_some() {
        return false;
    }
    let Some(hash) = key_hash(vm, &value) else {
        return false;
    };
    obj.native(|d: &mut SetData| d.table.put(None, hash, value, Zval::Bool(true)));
    true
}

pub(super) fn map_put_one(vm: &mut Vm, obj: &ZObj, key: Zval, value: Zval) -> bool {
    let found = find_index(vm, obj, &key, true);
    if vm.exception.is_some() {
        return false;
    }
    let Some(hash) = key_hash(vm, &key) else {
        return false;
    };
    obj.native(|d: &mut MapData| d.table.put(found, hash, key, value));
    true
}

pub(super) fn seq_to_array(obj: &ZObj) -> ZArray {
    let mut a = ZArray::new();
    if let Some(values) = obj.native(|d: &mut SeqData| d.seq.snapshot()) {
        for v in values {
            a.push(v);
        }
    }
    a
}

pub(super) fn set_to_array(obj: &ZObj) -> ZArray {
    let mut a = ZArray::new();
    if let Some(values) = obj.native(|d: &mut SetData| d.table.keys()) {
        for v in values {
            a.push(v);
        }
    }
    a
}

pub(super) fn map_to_array(vm: &mut Vm, obj: &ZObj) -> Option<ZArray> {
    let pairs = obj.native(|d: &mut MapData| d.table.pairs())?;
    let mut a = ZArray::new();
    for (k, v) in pairs {
        let key = vm.dim_to_key(&k, crate::vm::execute::DimCtx::Write)?;
        a.set(key, v);
    }
    Some(a)
}

pub(super) fn copy_seq(vm: &mut Vm, obj: &ZObj) -> Zval {
    let seq = obj
        .native(|d: &mut SeqData| d.seq.clone())
        .unwrap_or_else(Seq::new);
    new_seq(vm, seq)
}

pub(super) fn copy_map(vm: &mut Vm, obj: &ZObj) -> Zval {
    let table = obj
        .native(|d: &mut MapData| d.table.clone())
        .unwrap_or_else(Table::new);
    new_map(vm, table)
}

pub(super) fn copy_set(vm: &mut Vm, obj: &ZObj) -> Zval {
    let table = obj
        .native(|d: &mut SetData| d.table.clone())
        .unwrap_or_else(Table::new);
    new_set(vm, table)
}

pub(super) fn copy_heap(vm: &mut Vm, obj: &ZObj) -> Zval {
    let (heap, comparator) = obj
        .native(|d: &mut HeapData| (d.heap.clone(), d.comparator.clone()))
        .unwrap_or_else(|| (Heap::new(), None));
    new_heap(vm, heap, comparator)
}

pub(super) fn sum_values(vm: &mut Vm, values: impl IntoIterator<Item = Zval>) -> Zval {
    let mut sum = Zval::Long(0);
    for v in values {
        sum = add_num(vm, &sum, &v.deref());
        if vm.exception.is_some() {
            return Zval::Null;
        }
    }
    sum
}

pub(super) fn add_num(vm: &mut Vm, a: &Zval, b: &Zval) -> Zval {
    use crate::opcode::Opcode;
    vm.binary_op(Opcode::Add, a, b)
}

pub(super) fn join_values(vm: &mut Vm, values: &[Zval], glue: &[u8]) -> Option<Zval> {
    if values.is_empty() {
        return Some(Zval::Str(ZStr::empty()));
    }
    if values.len() == 1 {
        return vm.to_zstr(&values[0]).map(Zval::Str);
    }
    let mut out = Vec::new();
    for (i, v) in values.iter().enumerate() {
        if i > 0 {
            out.extend_from_slice(glue);
        }
        let s = vm.to_zstr(v)?;
        out.extend_from_slice(s.as_bytes());
    }
    Some(Zval::Str(ZStr::new(out)))
}

pub(super) fn user_compare(vm: &mut Vm, cb: &Zval, a: &Zval, b: &Zval) -> i32 {
    let Some(r) = vm.call_value(cb, vec![a.deref(), b.deref()]) else {
        return 0;
    };
    crate::vm::ops::to_long(&r) as i32
}

pub(super) fn sort_values(vm: &mut Vm, values: &mut Vec<Zval>, cb: Option<&Zval>) {
    sort_by_value(vm, values, cb, Zval::clone);
}

/// Stable O(n log n) sort that tolerates inconsistent user comparators.
pub(super) fn sort_by_value<T>(
    vm: &mut Vm,
    items: &mut Vec<T>,
    cb: Option<&Zval>,
    key: impl Fn(&T) -> Zval,
) {
    if items.len() < 2 {
        return;
    }
    let keys = items.iter().map(key).collect();
    let order = crate::builtins::array::sorted_order(vm, keys, &mut |vm, a, b| match cb {
        Some(cb) => user_compare(vm, cb, a, b),
        None => vm.compare(a, b),
    });
    let mut slots: Vec<Option<T>> = items.drain(..).map(Some).collect();
    items.extend(order.into_iter().filter_map(|i| slots[i].take()));
}

pub(super) fn optional_callable(vm: &mut Vm, args: &CallArgs, i: usize) -> Option<Option<Zval>> {
    if !has_arg(args, i) || arg(args, i).is_null() {
        return Some(None);
    }
    let cb = arg(args, i);
    if vm.is_callable(&cb, None) {
        Some(Some(cb))
    } else {
        vm.throw_error(
            "TypeError",
            format!(
                "{}(): Argument #{} must be a valid callback or null, invalid callback given",
                vm.current_function_name(),
                i + 1
            ),
        );
        None
    }
}

pub(super) fn required_callable(vm: &mut Vm, args: &CallArgs, i: usize) -> Option<Zval> {
    let cb = arg(args, i);
    if vm.is_callable(&cb, None) {
        Some(cb)
    } else {
        vm.throw_error(
            "TypeError",
            format!(
                "{}(): Argument #{} must be a valid callback, invalid callback given",
                vm.current_function_name(),
                i + 1
            ),
        );
        None
    }
}

pub(super) fn heap_compare(vm: &mut Vm, obj: &ZObj, a: &Zval, b: &Zval) -> i32 {
    let cb = obj
        .native(|d: &mut HeapData| d.comparator.clone())
        .flatten();
    if let Some(cb) = cb {
        user_compare(vm, &cb, a, b)
    } else {
        vm.compare(a, b)
    }
}

pub(super) fn heap_push_one(vm: &mut Vm, obj: &ZObj, value: Zval) {
    obj.native(|d: &mut HeapData| {
        d.heap.ensure_insert_capacity();
        d.heap.nodes.push(value);
    });
    let mut i = obj
        .native(|d: &mut HeapData| d.heap.nodes.len().saturating_sub(1))
        .unwrap_or(0);
    while i > 0 {
        if vm.exception.is_some() {
            return;
        }
        let parent = (i - 1) / 2;
        let (cur, par) = obj
            .native(|d: &mut HeapData| {
                (
                    clone_value(&d.heap.nodes[i]),
                    clone_value(&d.heap.nodes[parent]),
                )
            })
            .unwrap_or((Zval::Null, Zval::Null));
        if heap_compare(vm, obj, &cur, &par) <= 0 {
            break;
        }
        obj.native(|d: &mut HeapData| {
            if i < d.heap.nodes.len() && parent < d.heap.nodes.len() {
                d.heap.nodes.swap(i, parent);
            }
        });
        i = parent;
    }
}

pub(super) fn heap_pop_one(vm: &mut Vm, obj: &ZObj) -> Option<Zval> {
    let len = obj.native(|d: &mut HeapData| d.heap.len()).unwrap_or(0);
    if len == 0 {
        empty_error(vm);
        return None;
    }
    let top = obj.native(|d: &mut HeapData| clone_value(&d.heap.nodes[0]))?;
    obj.native(|d: &mut HeapData| {
        let last = d.heap.nodes.pop().unwrap();
        if !d.heap.nodes.is_empty() {
            d.heap.nodes[0] = last;
        }
        d.heap.shrink_if_needed();
    });
    let n = obj.native(|d: &mut HeapData| d.heap.len()).unwrap_or(0);
    let mut i = 0;
    while i < n / 2 {
        if vm.exception.is_some() {
            break;
        }
        let left = i * 2 + 1;
        let right = left + 1;
        let mut best = left;
        if right < n {
            let (l, r) = obj
                .native(|d: &mut HeapData| {
                    (
                        clone_value(&d.heap.nodes[left]),
                        clone_value(&d.heap.nodes[right]),
                    )
                })
                .unwrap_or((Zval::Null, Zval::Null));
            if heap_compare(vm, obj, &l, &r) < 0 {
                best = right;
            }
        }
        let (bottom, child) = obj
            .native(|d: &mut HeapData| {
                (
                    clone_value(&d.heap.nodes[i]),
                    clone_value(&d.heap.nodes[best]),
                )
            })
            .unwrap_or((Zval::Null, Zval::Null));
        if heap_compare(vm, obj, &bottom, &child) >= 0 {
            break;
        }
        obj.native(|d: &mut HeapData| {
            if best < d.heap.nodes.len() {
                d.heap.nodes.swap(i, best);
            }
        });
        i = best;
    }
    Some(top)
}

pub(super) fn heap_iter_values(vm: &mut Vm, obj: &ZObj) -> Vec<Zval> {
    heap_sorted(vm, obj)
}

pub(super) fn heap_push_public(vm: &mut Vm, obj: &ZObj, value: Zval) {
    heap_push_one(vm, obj, value);
}

pub(super) fn heap_pop_public(vm: &mut Vm, obj: &ZObj) -> Option<Zval> {
    heap_pop_one(vm, obj)
}

pub(super) fn heap_sorted(vm: &mut Vm, obj: &ZObj) -> Vec<Zval> {
    let (heap, comparator) = obj
        .native(|d: &mut HeapData| (d.heap.clone(), d.comparator.clone()))
        .unwrap_or_else(|| (Heap::new(), None));
    let tmp = new_heap(vm, heap, comparator);
    let Zval::Obj(tmp) = tmp else {
        return Vec::new();
    };
    let mut out = Vec::new();
    while tmp
        .native(|d: &mut HeapData| !d.heap.is_empty())
        .unwrap_or(false)
    {
        let Some(v) = heap_pop_one(vm, &tmp) else {
            break;
        };
        out.push(v);
    }
    out
}

pub(super) fn slice_length(vm: &mut Vm, args: &CallArgs) -> Option<Option<i64>> {
    if !has_arg(args, 1) || arg(args, 1).is_null() {
        return Some(None);
    }
    match arg(args, 1) {
        Zval::Long(n) => Some(Some(n)),
        other => {
            vm.throw_error(
                "TypeError",
                format!(
                    "Length must be of type integer, {} given",
                    other.type_name()
                ),
            );
            None
        }
    }
}

pub(super) fn seq_index(vm: &mut Vm, obj: &ZObj, index: i64, allow_end: bool) -> Option<usize> {
    let size = obj.native(|d: &mut SeqData| d.seq.len()).unwrap_or(0);
    let max = if allow_end {
        size as i64
    } else {
        size as i64 - 1
    };
    if index < 0 || index > max || (!allow_end && size == 0) {
        index_error(vm, index, size);
        None
    } else {
        Some(index as usize)
    }
}

// ---- functions -------------------------------------------------------------

pub(super) fn fn_seq(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let seq = Seq::new();
    let obj = new_seq(vm, seq);
    if has_arg(args, 0) {
        let Zval::Obj(o) = &obj else {
            return Zval::Null;
        };
        if !seq_push_all(vm, o, &arg(args, 0)) {
            return Zval::Null;
        }
    }
    obj
}

pub(super) fn fn_map(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let obj = new_map(vm, Table::new());
    if has_arg(args, 0) {
        let Zval::Obj(o) = &obj else {
            return Zval::Null;
        };
        if !map_put_all(vm, o, &arg(args, 0)) {
            return Zval::Null;
        }
    }
    obj
}

pub(super) fn fn_set(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let obj = new_set(vm, Table::new());
    if has_arg(args, 0) {
        let Zval::Obj(o) = &obj else {
            return Zval::Null;
        };
        if !set_add_all(vm, o, &arg(args, 0)) {
            return Zval::Null;
        }
    }
    obj
}

pub(super) fn fn_heap(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let comparator = if has_arg(args, 1) && !arg(args, 1).is_null() {
        match required_callable(vm, args, 1) {
            Some(cb) => Some(cb),
            None => return Zval::Null,
        }
    } else {
        None
    };
    let obj = new_heap(vm, Heap::new(), comparator);
    if has_arg(args, 0) {
        let Zval::Obj(o) = &obj else {
            return Zval::Null;
        };
        let Some(items) = collect_values(vm, &arg(args, 0)) else {
            return Zval::Null;
        };
        for (_, v) in items {
            heap_push_one(vm, o, v);
            if vm.exception.is_some() {
                return Zval::Null;
            }
        }
    }
    obj
}
