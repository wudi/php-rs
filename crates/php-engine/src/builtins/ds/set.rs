//! Ds\\Set methods.

use crate::args::Arguments as CallArgs;
use crate::object::ZObj;
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

use super::common::*;
use super::keys::find_index;
use super::storage::{Table, clone_value, normalize_slice};
use super::{SetData, new_set};
use crate::builtins::{arg, has_arg};

pub(super) fn set_construct(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_set(vm) else {
        return Zval::Null;
    };
    if has_arg(args, 0) && !set_add_all(vm, &o, &arg(args, 0)) {
        return Zval::Null;
    }
    Zval::Null
}

pub(super) fn set_add(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_set(vm) else {
        return Zval::Null;
    };
    for i in 0..args.len() {
        if !set_add_one(vm, &o, arg(args, i)) {
            return Zval::Null;
        }
    }
    Zval::Null
}

pub(super) fn set_allocate(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_set(vm) else {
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
    o.native(|d: &mut SetData| d.table.allocate(capacity as u32));
    Zval::Null
}

pub(super) fn set_capacity(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    this_set(vm)
        .and_then(|o| o.native(|d: &mut SetData| Zval::Long(d.table.capacity as i64)))
        .unwrap_or(Zval::Long(0))
}

pub(super) fn set_clear(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    if let Some(o) = this_set(vm) {
        let dropped = o.native(|d: &mut SetData| d.table.clear());
        drop(dropped);
    }
    Zval::Null
}

pub(super) fn set_contains(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_set(vm) else {
        return Zval::Bool(false);
    };
    if args.is_empty() {
        return Zval::Bool(true);
    }
    for i in 0..args.len() {
        if find_index(vm, &o, &arg(args, i), false).is_none() {
            return Zval::Bool(false);
        }
    }
    Zval::Bool(true)
}

pub(super) fn set_copy(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    this_set(vm).map(|o| copy_set(vm, &o)).unwrap_or(Zval::Null)
}

pub(super) fn set_count(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    this_set(vm)
        .and_then(|o| o.native(|d: &mut SetData| Zval::Long(d.table.len() as i64)))
        .unwrap_or(Zval::Long(0))
}

fn other_set(vm: &mut Vm, args: &CallArgs) -> Option<ZObj> {
    match arg(args, 0) {
        Zval::Obj(o) if o.native(|_: &mut SetData| ()).is_some() => Some(o),
        other => {
            vm.throw_error(
                "TypeError",
                format!(
                    "{}(): Argument #1 ($set) must be of type Ds\\Set, {} given",
                    vm.current_function_name(),
                    other.value_name()
                ),
            );
            None
        }
    }
}

fn set_from_values(vm: &mut Vm, values: Vec<Zval>) -> Zval {
    let out = new_set(vm, Table::new());
    let Zval::Obj(dst) = &out else {
        return Zval::Null;
    };
    for v in values {
        if !set_add_one(vm, dst, v) {
            return Zval::Null;
        }
    }
    out
}

pub(super) fn set_diff(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_set(vm) else {
        return Zval::Null;
    };
    let Some(other) = other_set(vm, args) else {
        return Zval::Null;
    };
    let values = o
        .native(|d: &mut SetData| d.table.keys())
        .unwrap_or_default();
    let mut keep = Vec::new();
    for v in values {
        if find_index(vm, &other, &v, false).is_none() {
            if vm.exception.is_some() {
                return Zval::Null;
            }
            keep.push(v);
        }
    }
    set_from_values(vm, keep)
}

pub(super) fn set_intersect(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_set(vm) else {
        return Zval::Null;
    };
    let Some(other) = other_set(vm, args) else {
        return Zval::Null;
    };
    let values = o
        .native(|d: &mut SetData| d.table.keys())
        .unwrap_or_default();
    let mut keep = Vec::new();
    for v in values {
        if find_index(vm, &other, &v, false).is_some() {
            keep.push(v);
        } else if vm.exception.is_some() {
            return Zval::Null;
        }
    }
    set_from_values(vm, keep)
}

pub(super) fn set_xor(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_set(vm) else {
        return Zval::Null;
    };
    let Some(other) = other_set(vm, args) else {
        return Zval::Null;
    };
    let mut keep = Vec::new();
    for v in o
        .native(|d: &mut SetData| d.table.keys())
        .unwrap_or_default()
    {
        if find_index(vm, &other, &v, false).is_none() {
            if vm.exception.is_some() {
                return Zval::Null;
            }
            keep.push(v);
        }
    }
    for v in other
        .native(|d: &mut SetData| d.table.keys())
        .unwrap_or_default()
    {
        if find_index(vm, &o, &v, false).is_none() {
            if vm.exception.is_some() {
                return Zval::Null;
            }
            keep.push(v);
        }
    }
    set_from_values(vm, keep)
}

pub(super) fn set_union(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_set(vm) else {
        return Zval::Null;
    };
    let Some(other) = other_set(vm, args) else {
        return Zval::Null;
    };
    let mut values = o
        .native(|d: &mut SetData| d.table.keys())
        .unwrap_or_default();
    values.extend(
        other
            .native(|d: &mut SetData| d.table.keys())
            .unwrap_or_default(),
    );
    set_from_values(vm, values)
}

pub(super) fn set_filter(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_set(vm) else {
        return Zval::Null;
    };
    let cb = if passed(vm, 0) && !arg(args, 0).is_null() {
        match required_callable(vm, args, 0) {
            Some(cb) => Some(cb),
            None => return Zval::Null,
        }
    } else {
        None
    };
    let values = o
        .native(|d: &mut SetData| d.table.keys())
        .unwrap_or_default();
    let mut keep = Vec::new();
    for v in values {
        let ok = if let Some(cb) = &cb {
            vm.call_value(cb, vec![v.clone()])
                .is_some_and(|r| vm.is_true(&r))
        } else {
            vm.is_true(&v)
        };
        if vm.exception.is_some() {
            return Zval::Null;
        }
        if ok {
            keep.push(v);
        }
    }
    set_from_values(vm, keep)
}

fn set_index(vm: &mut Vm, obj: &ZObj, index: i64) -> Option<usize> {
    let size = obj.native(|d: &mut SetData| d.table.len()).unwrap_or(0);
    if index < 0 || index as usize >= size {
        index_error(vm, index, size);
        None
    } else {
        Some(index as usize)
    }
}

pub(super) fn set_first(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_set(vm) else {
        return Zval::Null;
    };
    match o
        .native(|d: &mut SetData| d.table.get_at(0).map(|(k, _)| k))
        .flatten()
    {
        Some(v) => v,
        None => empty_error(vm),
    }
}

pub(super) fn set_last(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_set(vm) else {
        return Zval::Null;
    };
    let n = o.native(|d: &mut SetData| d.table.len()).unwrap_or(0);
    if n == 0 {
        return empty_error(vm);
    }
    o.native(|d: &mut SetData| d.table.get_at(n - 1).map(|(k, _)| k))
        .flatten()
        .unwrap_or(Zval::Null)
}

pub(super) fn set_get(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_set(vm) else {
        return Zval::Null;
    };
    let Some(i) = set_index(vm, &o, long_arg(args, 0)) else {
        return Zval::Null;
    };
    o.native(|d: &mut SetData| d.table.get_at(i).map(|(k, _)| k))
        .flatten()
        .unwrap_or(Zval::Null)
}

pub(super) fn set_join(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_set(vm) else {
        return Zval::Null;
    };
    let glue = if has_arg(args, 0) {
        vm.to_zstr(&arg(args, 0)).unwrap_or_default()
    } else {
        ZStr::empty()
    };
    let values = o
        .native(|d: &mut SetData| d.table.keys())
        .unwrap_or_default();
    join_values(vm, &values, glue.as_bytes()).unwrap_or(Zval::Null)
}

pub(super) fn set_map(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_set(vm) else {
        return Zval::Null;
    };
    let Some(cb) = required_callable(vm, args, 0) else {
        return Zval::Null;
    };
    let values = o
        .native(|d: &mut SetData| d.table.keys())
        .unwrap_or_default();
    let mut mapped = Vec::new();
    for v in values {
        let Some(r) = vm.call_value(&cb, vec![v]) else {
            return Zval::Null;
        };
        mapped.push(r);
    }
    set_from_values(vm, mapped)
}

pub(super) fn set_merge(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_set(vm) else {
        return Zval::Null;
    };
    let table = o
        .native(|d: &mut SetData| d.table.clone())
        .unwrap_or_else(Table::new);
    let out = new_set(vm, table);
    let Zval::Obj(dst) = &out else {
        return Zval::Null;
    };
    if !set_add_all(vm, dst, &arg(args, 0)) {
        return Zval::Null;
    }
    out
}

pub(super) fn set_reduce(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_set(vm) else {
        return Zval::Null;
    };
    let Some(cb) = required_callable(vm, args, 0) else {
        return Zval::Null;
    };
    let mut carry = if has_arg(args, 1) {
        arg(args, 1)
    } else {
        Zval::Null
    };
    for v in o
        .native(|d: &mut SetData| d.table.keys())
        .unwrap_or_default()
    {
        let Some(r) = vm.call_value(&cb, vec![carry, v]) else {
            return Zval::Null;
        };
        carry = r;
    }
    carry
}

pub(super) fn set_remove(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_set(vm) else {
        return Zval::Null;
    };
    for i in 0..args.len() {
        if let Some(idx) = find_index(vm, &o, &arg(args, i), false) {
            o.native(|d: &mut SetData| d.table.remove_physical(idx));
        } else if vm.exception.is_some() {
            return Zval::Null;
        }
    }
    Zval::Null
}

pub(super) fn set_reverse(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    if let Some(o) = this_set(vm) {
        o.native(|d: &mut SetData| d.table.reverse());
    }
    Zval::Null
}

pub(super) fn set_reversed(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_set(vm) else {
        return Zval::Null;
    };
    let mut table = o
        .native(|d: &mut SetData| d.table.clone())
        .unwrap_or_else(Table::new);
    table.reverse();
    new_set(vm, table)
}

pub(super) fn set_slice(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_set(vm) else {
        return Zval::Null;
    };
    let Some(length) = slice_length(vm, args) else {
        return Zval::Null;
    };
    let size = o
        .native(|d: &mut SetData| d.table.len() as i64)
        .unwrap_or(0);
    let (start, len) = normalize_slice(long_arg(args, 0), length, size);
    let values = o
        .native(|d: &mut SetData| d.table.keys())
        .unwrap_or_default();
    set_from_values(vm, values.into_iter().skip(start).take(len).collect())
}

fn sort_set(vm: &mut Vm, obj: &ZObj, cb: Option<&Zval>) {
    let mut buckets = obj
        .native(|d: &mut SetData| {
            d.table
                .buckets
                .iter()
                .filter(|b| !b.deleted)
                .cloned()
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    sort_by_value(vm, &mut buckets, cb, |b| clone_value(&b.key));
    if vm.exception.is_some() {
        return;
    }
    let pairs = buckets
        .into_iter()
        .filter(|b| !b.deleted)
        .map(|b| (b.hash, b.key, b.value))
        .collect();
    let dropped = obj.native(|d: &mut SetData| d.table.replace_live(pairs));
    drop(dropped);
}

pub(super) fn set_sort(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_set(vm) else {
        return Zval::Null;
    };
    let Some(cb) = optional_callable(vm, args, 0) else {
        return Zval::Null;
    };
    sort_set(vm, &o, cb.as_ref());
    Zval::Null
}

pub(super) fn set_sorted(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_set(vm) else {
        return Zval::Null;
    };
    let Some(cb) = optional_callable(vm, args, 0) else {
        return Zval::Null;
    };
    let copy = copy_set(vm, &o);
    let Zval::Obj(c) = &copy else {
        return Zval::Null;
    };
    sort_set(vm, c, cb.as_ref());
    copy
}

pub(super) fn set_sum(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_set(vm) else {
        return Zval::Long(0);
    };
    sum_values(
        vm,
        o.native(|d: &mut SetData| d.table.keys())
            .unwrap_or_default(),
    )
}

pub(super) fn set_to_array_m(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    this_set(vm)
        .map(|o| Zval::arr(set_to_array(&o)))
        .unwrap_or(Zval::Null)
}

pub(super) fn set_json(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    set_to_array_m(vm, args)
}

pub(super) fn set_is_empty(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    Zval::Bool(
        this_set(vm)
            .and_then(|o| o.native(|d: &mut SetData| d.table.is_empty()))
            .unwrap_or(true),
    )
}

pub(super) fn set_get_iterator(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    super::seq::seq_get_iterator(vm, args)
}

pub(super) fn set_offset_exists(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    throw(vm, "Error", "Array access by key is not supported")
}

pub(super) fn set_offset_get(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    match arg(args, 0) {
        Zval::Long(_) => set_get(vm, args),
        other => throw(
            vm,
            "TypeError",
            format!("Index must be of type integer, {} given", other.type_name()),
        ),
    }
}

pub(super) fn set_offset_set(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    if arg(args, 0).is_null() {
        let Some(o) = this_set(vm) else {
            return Zval::Null;
        };
        let _ = set_add_one(vm, &o, arg(args, 1));
        Zval::Null
    } else {
        throw(vm, "Error", "Array access by key is not supported")
    }
}

pub(super) fn set_offset_unset(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    set_offset_exists(vm, args)
}

pub(super) fn set_serialize(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    set_to_array_m(vm, args)
}

pub(super) fn set_unserialize(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_set(vm) else {
        return Zval::Null;
    };
    let dropped = o.native(|d: &mut SetData| d.table.clear());
    drop(dropped);
    let _ = set_add_all(vm, &o, &arg(args, 0));
    Zval::Null
}
