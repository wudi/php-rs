//! Ds\Heap methods.

use crate::args::Arguments as CallArgs;
use crate::array::ZArray;
use crate::vm::Vm;
use crate::zval::Zval;

use super::HeapData;
use super::common::*;
use crate::builtins::{arg, has_arg};

pub(super) fn heap_construct(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_heap(vm) else {
        return Zval::Null;
    };
    if has_arg(args, 1) && !arg(args, 1).is_null() {
        let Some(cb) = required_callable(vm, args, 1) else {
            return Zval::Null;
        };
        o.native(|d: &mut HeapData| d.comparator = Some(cb));
    }
    if has_arg(args, 0) {
        let Some(items) = collect_values(vm, &arg(args, 0)) else {
            return Zval::Null;
        };
        for (_, v) in items {
            heap_push_one(vm, &o, v);
            if vm.exception.is_some() {
                return Zval::Null;
            }
        }
    }
    Zval::Null
}

pub(super) fn heap_allocate(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_heap(vm) else {
        return Zval::Null;
    };
    let capacity = long_arg(args, 0);
    if capacity < 0 {
        return throw(
            vm,
            "OutOfRangeException",
            format!("Capacity must be non-negative, {capacity} given"),
        );
    }
    o.native(|d: &mut HeapData| d.heap.allocate(capacity as u32));
    Zval::Null
}

pub(super) fn heap_capacity(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    this_heap(vm)
        .and_then(|o| o.native(|d: &mut HeapData| Zval::Long(d.heap.capacity as i64)))
        .unwrap_or(Zval::Long(0))
}

pub(super) fn heap_push(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_heap(vm) else {
        return Zval::Null;
    };
    for i in 0..args.len() {
        heap_push_one(vm, &o, arg(args, i));
        if vm.exception.is_some() {
            return Zval::Null;
        }
    }
    Zval::Null
}

pub(super) fn heap_pop(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    this_heap(vm)
        .and_then(|o| heap_pop_one(vm, &o))
        .unwrap_or(Zval::Null)
}

pub(super) fn heap_peek(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_heap(vm) else {
        return Zval::Null;
    };
    match o.native(|d: &mut HeapData| d.heap.peek()).flatten() {
        Some(v) => v,
        None => empty_error(vm),
    }
}

pub(super) fn heap_count(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    this_heap(vm)
        .and_then(|o| o.native(|d: &mut HeapData| Zval::Long(d.heap.len() as i64)))
        .unwrap_or(Zval::Long(0))
}

pub(super) fn heap_clear(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    if let Some(o) = this_heap(vm) {
        let dropped = o.native(|d: &mut HeapData| d.heap.clear());
        drop(dropped);
    }
    Zval::Null
}

pub(super) fn heap_is_empty(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    Zval::Bool(
        this_heap(vm)
            .and_then(|o| o.native(|d: &mut HeapData| d.heap.is_empty()))
            .unwrap_or(true),
    )
}

pub(super) fn heap_copy(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    this_heap(vm)
        .map(|o| copy_heap(vm, &o))
        .unwrap_or(Zval::Null)
}

pub(super) fn heap_to_array_m(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_heap(vm) else {
        return Zval::Null;
    };
    let mut a = ZArray::new();
    for v in heap_sorted(vm, &o) {
        a.push(v);
    }
    Zval::arr(a)
}

pub(super) fn heap_json(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    heap_to_array_m(vm, args)
}

pub(super) fn heap_serialize(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    heap_to_array_m(vm, args)
}

pub(super) fn heap_unserialize(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_heap(vm) else {
        return Zval::Null;
    };
    let dropped = o.native(|d: &mut HeapData| d.heap.clear());
    drop(dropped);
    let Some(items) = collect_values(vm, &arg(args, 0)) else {
        return Zval::Null;
    };
    for (_, v) in items {
        heap_push_one(vm, &o, v);
    }
    Zval::Null
}

pub(super) fn heap_get_iterator(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    super::seq::seq_get_iterator(vm, args)
}
