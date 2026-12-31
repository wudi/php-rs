//! Ds\\Map methods.

use crate::args::Arguments as CallArgs;
use crate::array::{Key, ZArray};
use crate::object::ZObj;
use crate::vm::Vm;
use crate::zval::Zval;

use super::common::*;
use super::keys::find_index;
use super::storage::{Seq, Table, clone_value, normalize_slice};
use super::{MapData, new_map, new_pair, new_seq, new_set};
use crate::builtins::{arg, has_arg};

pub(super) fn map_construct(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_map(vm) else {
        return Zval::Null;
    };
    if has_arg(args, 0) && !map_put_all(vm, &o, &arg(args, 0)) {
        return Zval::Null;
    }
    Zval::Null
}

pub(super) fn map_allocate(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_map(vm) else {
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
    o.native(|d: &mut MapData| d.table.allocate(capacity as u32));
    Zval::Null
}

pub(super) fn map_capacity(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    this_map(vm)
        .and_then(|o| o.native(|d: &mut MapData| Zval::Long(d.table.capacity as i64)))
        .unwrap_or(Zval::Long(0))
}

pub(super) fn map_apply(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_map(vm) else {
        return Zval::Null;
    };
    let Some(cb) = required_callable(vm, args, 0) else {
        return Zval::Null;
    };
    let pairs = o
        .native(|d: &mut MapData| d.table.pairs())
        .unwrap_or_default();
    for (i, (k, v)) in pairs.into_iter().enumerate() {
        let Some(r) = vm.call_value(&cb, vec![k, v]) else {
            return Zval::Null;
        };
        let old = o.native(|d: &mut MapData| d.table.set_value_at(i, r));
        drop(old);
    }
    Zval::Null
}

pub(super) fn map_clear(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    if let Some(o) = this_map(vm) {
        let dropped = o.native(|d: &mut MapData| d.table.clear());
        drop(dropped);
    }
    Zval::Null
}

pub(super) fn map_copy(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    this_map(vm).map(|o| copy_map(vm, &o)).unwrap_or(Zval::Null)
}

pub(super) fn map_count(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    this_map(vm)
        .and_then(|o| o.native(|d: &mut MapData| Zval::Long(d.table.len() as i64)))
        .unwrap_or(Zval::Long(0))
}

fn other_map(vm: &mut Vm, args: &CallArgs) -> Option<ZObj> {
    match arg(args, 0) {
        Zval::Obj(o) if o.native(|_: &mut MapData| ()).is_some() => Some(o),
        other => {
            vm.throw_error(
                "TypeError",
                format!(
                    "{}(): Argument #1 ($map) must be of type Ds\\Map, {} given",
                    vm.current_function_name(),
                    other.value_name()
                ),
            );
            None
        }
    }
}

fn map_filter_keys(vm: &mut Vm, left: &ZObj, right: &ZObj, keep_in_right: bool, xor: bool) -> Zval {
    let pairs = left
        .native(|d: &mut MapData| d.table.pairs())
        .unwrap_or_default();
    let mut table = Table::new();
    let tmp = new_map(vm, Table::new());
    let Zval::Obj(out) = tmp else {
        return Zval::Null;
    };
    for (k, v) in pairs {
        let in_right = find_index(vm, right, &k, true).is_some();
        if vm.exception.is_some() {
            return Zval::Null;
        }
        let keep = if xor {
            !in_right
        } else if keep_in_right {
            in_right
        } else {
            !in_right
        };
        if keep && !map_put_one(vm, &out, k, v) {
            return Zval::Null;
        }
    }
    if xor {
        let other = right
            .native(|d: &mut MapData| d.table.pairs())
            .unwrap_or_default();
        for (k, v) in other {
            let in_left = find_index(vm, left, &k, true).is_some();
            if vm.exception.is_some() {
                return Zval::Null;
            }
            if !in_left && !map_put_one(vm, &out, k, v) {
                return Zval::Null;
            }
        }
    }
    table = out
        .native(|d: &mut MapData| d.table.clone())
        .unwrap_or(table);
    new_map(vm, table)
}

pub(super) fn map_diff(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_map(vm) else {
        return Zval::Null;
    };
    let Some(other) = other_map(vm, args) else {
        return Zval::Null;
    };
    map_filter_keys(vm, &o, &other, false, false)
}

pub(super) fn map_intersect(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_map(vm) else {
        return Zval::Null;
    };
    let Some(other) = other_map(vm, args) else {
        return Zval::Null;
    };
    map_filter_keys(vm, &o, &other, true, false)
}

pub(super) fn map_xor(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_map(vm) else {
        return Zval::Null;
    };
    let Some(other) = other_map(vm, args) else {
        return Zval::Null;
    };
    map_filter_keys(vm, &o, &other, false, true)
}

pub(super) fn map_union(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_map(vm) else {
        return Zval::Null;
    };
    let Some(other) = other_map(vm, args) else {
        return Zval::Null;
    };
    let table = o
        .native(|d: &mut MapData| d.table.clone())
        .unwrap_or_else(Table::new);
    let out = new_map(vm, table);
    let Zval::Obj(dst) = &out else {
        return Zval::Null;
    };
    let pairs = other
        .native(|d: &mut MapData| d.table.pairs())
        .unwrap_or_default();
    for (k, v) in pairs {
        if !map_put_one(vm, dst, k, v) {
            return Zval::Null;
        }
    }
    out
}

pub(super) fn map_filter(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_map(vm) else {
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
    let pairs = o
        .native(|d: &mut MapData| d.table.pairs())
        .unwrap_or_default();
    let out = new_map(vm, Table::new());
    let Zval::Obj(dst) = &out else {
        return Zval::Null;
    };
    for (k, v) in pairs {
        let keep = if let Some(cb) = &cb {
            vm.call_value(cb, vec![k.clone(), v.clone()])
                .is_some_and(|r| vm.is_true(&r))
        } else {
            vm.is_true(&v)
        };
        if vm.exception.is_some() {
            return Zval::Null;
        }
        if keep && !map_put_one(vm, dst, k, v) {
            return Zval::Null;
        }
    }
    out
}

fn map_pair_at(vm: &mut Vm, obj: &ZObj, index: usize) -> Zval {
    match obj
        .native(|d: &mut MapData| d.table.get_at(index))
        .flatten()
    {
        Some((k, v)) => new_pair(vm, k, v),
        None => empty_error(vm),
    }
}

pub(super) fn map_first(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_map(vm) else {
        return Zval::Null;
    };
    if o.native(|d: &mut MapData| d.table.is_empty())
        .unwrap_or(true)
    {
        return empty_error(vm);
    }
    map_pair_at(vm, &o, 0)
}

pub(super) fn map_last(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_map(vm) else {
        return Zval::Null;
    };
    let n = o.native(|d: &mut MapData| d.table.len()).unwrap_or(0);
    if n == 0 {
        return empty_error(vm);
    }
    map_pair_at(vm, &o, n - 1)
}

pub(super) fn map_skip(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_map(vm) else {
        return Zval::Null;
    };
    let index = long_arg(args, 0);
    let size = o.native(|d: &mut MapData| d.table.len()).unwrap_or(0);
    if index < 0 || index as usize >= size {
        return index_error(vm, index, size);
    }
    map_pair_at(vm, &o, index as usize)
}

pub(super) fn map_get(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_map(vm) else {
        return Zval::Null;
    };
    let key = arg(args, 0);
    if let Some(i) = find_index(vm, &o, &key, true) {
        return o
            .native(|d: &mut MapData| d.table.value_at_physical(i))
            .flatten()
            .unwrap_or(Zval::Null);
    }
    if vm.exception.is_some() {
        return Zval::Null;
    }
    if passed(vm, 1) {
        arg(args, 1)
    } else {
        throw(vm, "OutOfBoundsException", "Key not found")
    }
}

pub(super) fn map_has_key(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_map(vm) else {
        return Zval::Bool(false);
    };
    Zval::Bool(find_index(vm, &o, &arg(args, 0), true).is_some())
}

pub(super) fn map_has_value(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_map(vm) else {
        return Zval::Bool(false);
    };
    let needle = arg(args, 0);
    let values = o
        .native(|d: &mut MapData| d.table.values())
        .unwrap_or_default();
    for v in values {
        if crate::vm::ops::is_identical(vm, &v, &needle) {
            return Zval::Bool(true);
        }
    }
    Zval::Bool(false)
}

pub(super) fn map_put(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_map(vm) else {
        return Zval::Null;
    };
    let _ = map_put_one(vm, &o, arg(args, 0), arg(args, 1));
    Zval::Null
}

pub(super) fn map_put_all_m(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_map(vm) else {
        return Zval::Null;
    };
    let _ = map_put_all(vm, &o, &arg(args, 0));
    Zval::Null
}

pub(super) fn map_remove(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_map(vm) else {
        return Zval::Null;
    };
    let key = arg(args, 0);
    if let Some(i) = find_index(vm, &o, &key, true) {
        return o
            .native(|d: &mut MapData| d.table.remove_physical(i).map(|(_, v)| v))
            .flatten()
            .unwrap_or(Zval::Null);
    }
    if vm.exception.is_some() {
        return Zval::Null;
    }
    if passed(vm, 1) {
        arg(args, 1)
    } else {
        throw(vm, "OutOfBoundsException", "Key not found")
    }
}

pub(super) fn map_keys(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_map(vm) else {
        return Zval::Null;
    };
    let table = o
        .native(|d: &mut MapData| d.table.clone())
        .unwrap_or_else(Table::new);
    new_set(vm, table)
}

pub(super) fn map_values(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_map(vm) else {
        return Zval::Null;
    };
    let mut seq = Seq::new();
    if let Some(values) = o.native(|d: &mut MapData| d.table.values()) {
        for v in values {
            seq.push(v);
        }
    }
    new_seq(vm, seq)
}

pub(super) fn map_pairs(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_map(vm) else {
        return Zval::Null;
    };
    let pairs = o
        .native(|d: &mut MapData| d.table.pairs())
        .unwrap_or_default();
    let mut seq = Seq::new();
    for (k, v) in pairs {
        seq.push(new_pair(vm, k, v));
    }
    new_seq(vm, seq)
}

pub(super) fn map_merge(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_map(vm) else {
        return Zval::Null;
    };
    let table = o
        .native(|d: &mut MapData| d.table.clone())
        .unwrap_or_else(Table::new);
    let out = new_map(vm, table);
    let Zval::Obj(dst) = &out else {
        return Zval::Null;
    };
    if !map_put_all(vm, dst, &arg(args, 0)) {
        return Zval::Null;
    }
    out
}

pub(super) fn map_map(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_map(vm) else {
        return Zval::Null;
    };
    let Some(cb) = required_callable(vm, args, 0) else {
        return Zval::Null;
    };
    let pairs = o
        .native(|d: &mut MapData| d.table.pairs())
        .unwrap_or_default();
    let out = new_map(vm, Table::new());
    let Zval::Obj(dst) = &out else {
        return Zval::Null;
    };
    for (k, v) in pairs {
        let Some(r) = vm.call_value(&cb, vec![k.clone(), v]) else {
            return Zval::Null;
        };
        if !map_put_one(vm, dst, k, r) {
            return Zval::Null;
        }
    }
    out
}

pub(super) fn map_reduce(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_map(vm) else {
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
    let pairs = o
        .native(|d: &mut MapData| d.table.pairs())
        .unwrap_or_default();
    for (k, v) in pairs {
        let Some(r) = vm.call_value(&cb, vec![carry, k, v]) else {
            return Zval::Null;
        };
        carry = r;
    }
    carry
}

pub(super) fn map_reverse(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    if let Some(o) = this_map(vm) {
        o.native(|d: &mut MapData| d.table.reverse());
    }
    Zval::Null
}

pub(super) fn map_reversed(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_map(vm) else {
        return Zval::Null;
    };
    let mut table = o
        .native(|d: &mut MapData| d.table.clone())
        .unwrap_or_else(Table::new);
    table.reverse();
    new_map(vm, table)
}

pub(super) fn map_slice(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_map(vm) else {
        return Zval::Null;
    };
    let Some(length) = slice_length(vm, args) else {
        return Zval::Null;
    };
    let size = o
        .native(|d: &mut MapData| d.table.len() as i64)
        .unwrap_or(0);
    let (start, len) = normalize_slice(long_arg(args, 0), length, size);
    let pairs = o
        .native(|d: &mut MapData| d.table.pairs())
        .unwrap_or_default();
    let out = new_map(vm, Table::new());
    let Zval::Obj(dst) = &out else {
        return Zval::Null;
    };
    for (k, v) in pairs.into_iter().skip(start).take(len) {
        if !map_put_one(vm, dst, k, v) {
            return Zval::Null;
        }
    }
    out
}

fn sort_map(vm: &mut Vm, obj: &ZObj, by_key: bool, cb: Option<&Zval>) {
    let mut pairs = obj
        .native(|d: &mut MapData| {
            d.table
                .buckets
                .iter()
                .filter(|b| !b.deleted)
                .map(|b| (b.hash, clone_value(&b.key), clone_value(&b.value)))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    sort_by_value(vm, &mut pairs, cb, |(_, key, value)| {
        if by_key { key.clone() } else { value.clone() }
    });
    if vm.exception.is_some() {
        return;
    }
    let dropped = obj.native(|d: &mut MapData| d.table.replace_live(pairs));
    drop(dropped);
}

pub(super) fn map_sort(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_map(vm) else {
        return Zval::Null;
    };
    let Some(cb) = optional_callable(vm, args, 0) else {
        return Zval::Null;
    };
    sort_map(vm, &o, false, cb.as_ref());
    Zval::Null
}

pub(super) fn map_sorted(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_map(vm) else {
        return Zval::Null;
    };
    let Some(cb) = optional_callable(vm, args, 0) else {
        return Zval::Null;
    };
    let copy = copy_map(vm, &o);
    let Zval::Obj(c) = &copy else {
        return Zval::Null;
    };
    sort_map(vm, c, false, cb.as_ref());
    copy
}

pub(super) fn map_ksort(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_map(vm) else {
        return Zval::Null;
    };
    let Some(cb) = optional_callable(vm, args, 0) else {
        return Zval::Null;
    };
    sort_map(vm, &o, true, cb.as_ref());
    Zval::Null
}

pub(super) fn map_ksorted(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_map(vm) else {
        return Zval::Null;
    };
    let Some(cb) = optional_callable(vm, args, 0) else {
        return Zval::Null;
    };
    let copy = copy_map(vm, &o);
    let Zval::Obj(c) = &copy else {
        return Zval::Null;
    };
    sort_map(vm, c, true, cb.as_ref());
    copy
}

pub(super) fn map_sum(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_map(vm) else {
        return Zval::Long(0);
    };
    let values = o
        .native(|d: &mut MapData| d.table.values())
        .unwrap_or_default();
    sum_values(vm, values)
}

pub(super) fn map_to_array_m(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_map(vm) else {
        return Zval::Null;
    };
    map_to_array(vm, &o).map(Zval::arr).unwrap_or(Zval::Null)
}

pub(super) fn map_json(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_map(vm) else {
        return Zval::Null;
    };
    let Some(arr) = map_to_array(vm, &o) else {
        return Zval::Null;
    };
    let Some(ce) = vm.find_class(b"stdClass") else {
        return Zval::Null;
    };
    let obj = vm.instantiate_raw(&ce);
    let mut props = ZArray::new();
    for (k, v) in arr_entries(&arr) {
        props.set(k, v);
    }
    *obj.dyn_props.borrow_mut() = Some(crate::array::BoxArray::new(props));
    Zval::Obj(obj)
}

fn arr_entries(arr: &ZArray) -> Vec<(Key, Zval)> {
    let mut out = Vec::new();
    arr.for_each_entry(|k, v| out.push((k.clone(), v.deref())));
    out
}

pub(super) fn map_is_empty(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    Zval::Bool(
        this_map(vm)
            .and_then(|o| o.native(|d: &mut MapData| d.table.is_empty()))
            .unwrap_or(true),
    )
}

pub(super) fn map_get_iterator(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    super::seq::seq_get_iterator(vm, _args)
}

pub(super) fn map_offset_exists(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_map(vm) else {
        return Zval::Bool(false);
    };
    let key = arg(args, 0);
    if let Some(i) = find_index(vm, &o, &key, true) {
        let exists = o
            .native(|d: &mut MapData| d.table.value_at_physical(i).is_some_and(|v| !v.is_null()))
            .unwrap_or(false);
        Zval::Bool(exists)
    } else {
        Zval::Bool(false)
    }
}

pub(super) fn map_offset_get(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    map_get(vm, args)
}

pub(super) fn map_offset_set(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let offset = arg(args, 0);
    if offset.is_null() && !has_arg(args, 0) {
        return throw(
            vm,
            "OutOfBoundsException",
            "Array access push syntax is not supported",
        );
    }
    map_put(vm, args)
}

pub(super) fn map_offset_unset(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_map(vm) else {
        return Zval::Null;
    };
    if let Some(i) = find_index(vm, &o, &arg(args, 0), true) {
        o.native(|d: &mut MapData| d.table.remove_physical(i));
    }
    Zval::Null
}

pub(super) fn map_serialize(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_map(vm) else {
        return Zval::Null;
    };
    let pairs = o
        .native(|d: &mut MapData| d.table.pairs())
        .unwrap_or_default();
    let mut arr = ZArray::new();
    for (k, v) in pairs {
        let mut pair = ZArray::new();
        pair.push(k);
        pair.push(v);
        arr.push(Zval::arr(pair));
    }
    Zval::arr(arr)
}

pub(super) fn map_unserialize(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_map(vm) else {
        return Zval::Null;
    };
    let dropped = o.native(|d: &mut MapData| d.table.clear());
    drop(dropped);
    let data = arg(args, 0);
    let Zval::Arr(a) = data else {
        return Zval::Null;
    };
    let mut rows = Vec::new();
    a.for_each_entry(|_, v| rows.push(v.deref()));
    for row in rows {
        let Zval::Arr(pair) = row else { continue };
        let mut kv = Vec::new();
        pair.for_each_entry(|_, v| kv.push(v.deref()));
        if kv.len() >= 2 {
            let _ = map_put_one(vm, &o, kv[0].clone(), kv[1].clone());
        }
    }
    Zval::Null
}
