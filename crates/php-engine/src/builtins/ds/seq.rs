//! Ds\Seq methods.

use crate::args::Arguments as CallArgs;
use crate::vm::Vm;
use crate::zval::Zval;

use super::common::*;
use super::storage::{Seq, normalize_slice};
use super::{SeqData, new_seq};
use crate::builtins::{arg, has_arg, this_obj};
use crate::zval::ZStr;

pub(super) fn seq_construct(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_seq(vm) else {
        return Zval::Null;
    };
    if has_arg(args, 0) && !seq_push_all(vm, &o, &arg(args, 0)) {
        return Zval::Null;
    }
    Zval::Null
}

pub(super) fn seq_allocate(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_seq(vm) else {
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
    o.native(|d: &mut SeqData| d.seq.allocate(capacity as u32));
    Zval::Null
}

pub(super) fn seq_capacity(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    this_seq(vm)
        .and_then(|o| o.native(|d: &mut SeqData| Zval::Long(d.seq.capacity as i64)))
        .unwrap_or(Zval::Long(0))
}

pub(super) fn seq_apply(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_seq(vm) else {
        return Zval::Null;
    };
    let Some(cb) = required_callable(vm, args, 0) else {
        return Zval::Null;
    };
    let n = o.native(|d: &mut SeqData| d.seq.len()).unwrap_or(0);
    for i in 0..n {
        let Some(v) = o.native(|d: &mut SeqData| d.seq.get_cloned(i)).flatten() else {
            break;
        };
        let Some(r) = vm.call_value(&cb, vec![v]) else {
            return Zval::Null;
        };
        let old = o.native(|d: &mut SeqData| d.seq.set(i, r));
        drop(old);
    }
    Zval::Null
}

pub(super) fn seq_clear(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    if let Some(o) = this_seq(vm) {
        let dropped = o.native(|d: &mut SeqData| d.seq.clear());
        drop(dropped);
    }
    Zval::Null
}

pub(super) fn seq_contains(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_seq(vm) else {
        return Zval::Bool(false);
    };
    if args.is_empty() {
        return Zval::Bool(true);
    }
    let values = o
        .native(|d: &mut SeqData| d.seq.snapshot())
        .unwrap_or_default();
    for i in 0..args.len() {
        let needle = arg(args, i);
        let mut found = false;
        for v in &values {
            if crate::vm::ops::is_identical(vm, v, &needle) {
                found = true;
                break;
            }
        }
        if !found {
            return Zval::Bool(false);
        }
    }
    Zval::Bool(true)
}

pub(super) fn seq_copy(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    this_seq(vm).map(|o| copy_seq(vm, &o)).unwrap_or(Zval::Null)
}

pub(super) fn seq_count(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    this_seq(vm)
        .and_then(|o| o.native(|d: &mut SeqData| Zval::Long(d.seq.len() as i64)))
        .unwrap_or(Zval::Long(0))
}

pub(super) fn seq_filter(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_seq(vm) else {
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
        .native(|d: &mut SeqData| d.seq.snapshot())
        .unwrap_or_default();
    let mut out = Seq::new();
    for v in values {
        let keep = if let Some(cb) = &cb {
            vm.call_value(cb, vec![v.clone()])
                .is_some_and(|r| vm.is_true(&r))
        } else {
            vm.is_true(&v)
        };
        if vm.exception.is_some() {
            return Zval::Null;
        }
        if keep {
            out.push(v);
        }
    }
    new_seq(vm, out)
}

pub(super) fn seq_find(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_seq(vm) else {
        return Zval::Bool(false);
    };
    let needle = arg(args, 0);
    let values = o
        .native(|d: &mut SeqData| d.seq.snapshot())
        .unwrap_or_default();
    for (i, v) in values.iter().enumerate() {
        if crate::vm::ops::is_identical(vm, v, &needle) {
            return Zval::Long(i as i64);
        }
    }
    Zval::Bool(false)
}

pub(super) fn seq_first(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_seq(vm) else {
        return Zval::Null;
    };
    match o.native(|d: &mut SeqData| d.seq.first()).flatten() {
        Some(v) => v,
        None => empty_error(vm),
    }
}

pub(super) fn seq_last(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_seq(vm) else {
        return Zval::Null;
    };
    match o.native(|d: &mut SeqData| d.seq.last()).flatten() {
        Some(v) => v,
        None => empty_error(vm),
    }
}

pub(super) fn seq_get(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_seq(vm) else {
        return Zval::Null;
    };
    let index = long_arg(args, 0);
    let Some(i) = seq_index(vm, &o, index, false) else {
        return Zval::Null;
    };
    o.native(|d: &mut SeqData| d.seq.get_cloned(i))
        .flatten()
        .unwrap_or(Zval::Null)
}

pub(super) fn seq_set(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_seq(vm) else {
        return Zval::Null;
    };
    let index = long_arg(args, 0);
    let Some(i) = seq_index(vm, &o, index, false) else {
        return Zval::Null;
    };
    let value = arg(args, 1);
    let old = o.native(|d: &mut SeqData| d.seq.set(i, value));
    drop(old);
    Zval::Null
}

pub(super) fn seq_insert(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_seq(vm) else {
        return Zval::Null;
    };
    let index = long_arg(args, 0);
    let Some(i) = seq_index(vm, &o, index, true) else {
        return Zval::Null;
    };
    let mut values = Vec::new();
    for n in 1..args.len() {
        values.push(arg(args, n));
    }
    o.native(|d: &mut SeqData| d.seq.insert(i, values));
    Zval::Null
}

pub(super) fn seq_is_empty(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    Zval::Bool(
        this_seq(vm)
            .and_then(|o| o.native(|d: &mut SeqData| d.seq.is_empty()))
            .unwrap_or(true),
    )
}

pub(super) fn seq_join(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_seq(vm) else {
        return Zval::Null;
    };
    let glue = if has_arg(args, 0) {
        vm.to_zstr(&arg(args, 0)).unwrap_or_default()
    } else {
        ZStr::empty()
    };
    let values = o
        .native(|d: &mut SeqData| d.seq.snapshot())
        .unwrap_or_default();
    join_values(vm, &values, glue.as_bytes()).unwrap_or(Zval::Null)
}

pub(super) fn seq_json(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    this_seq(vm)
        .map(|o| Zval::arr(seq_to_array(&o)))
        .unwrap_or(Zval::Null)
}

pub(super) fn seq_map(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_seq(vm) else {
        return Zval::Null;
    };
    let Some(cb) = required_callable(vm, args, 0) else {
        return Zval::Null;
    };
    let values = o
        .native(|d: &mut SeqData| d.seq.snapshot())
        .unwrap_or_default();
    let mut out = Seq::new();
    for v in values {
        let Some(r) = vm.call_value(&cb, vec![v]) else {
            return Zval::Null;
        };
        out.push(r);
    }
    new_seq(vm, out)
}

pub(super) fn seq_merge(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_seq(vm) else {
        return Zval::Null;
    };
    let mut seq = o
        .native(|d: &mut SeqData| d.seq.clone())
        .unwrap_or_else(Seq::new);
    let tmp = new_seq(vm, seq.clone());
    let Zval::Obj(t) = tmp else {
        return Zval::Null;
    };
    if !seq_push_all(vm, &t, &arg(args, 0)) {
        return Zval::Null;
    }
    seq = t.native(|d: &mut SeqData| d.seq.clone()).unwrap_or(seq);
    new_seq(vm, seq)
}

pub(super) fn seq_pop(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_seq(vm) else {
        return Zval::Null;
    };
    match o.native(|d: &mut SeqData| d.seq.pop()).flatten() {
        Some(v) => v,
        None => empty_error(vm),
    }
}

pub(super) fn seq_shift(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_seq(vm) else {
        return Zval::Null;
    };
    match o.native(|d: &mut SeqData| d.seq.shift()).flatten() {
        Some(v) => v,
        None => empty_error(vm),
    }
}

pub(super) fn seq_push(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_seq(vm) else {
        return Zval::Null;
    };
    o.native(|d: &mut SeqData| {
        for i in 0..args.len() {
            d.seq.push(arg(args, i));
        }
    });
    Zval::Null
}

pub(super) fn seq_unshift(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_seq(vm) else {
        return Zval::Null;
    };
    let mut values = Vec::new();
    for i in 0..args.len() {
        values.push(arg(args, i));
    }
    o.native(|d: &mut SeqData| d.seq.unshift(values));
    Zval::Null
}

pub(super) fn seq_reduce(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_seq(vm) else {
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
    let values = o
        .native(|d: &mut SeqData| d.seq.snapshot())
        .unwrap_or_default();
    for v in values {
        let Some(r) = vm.call_value(&cb, vec![carry, v]) else {
            return Zval::Null;
        };
        carry = r;
    }
    carry
}

pub(super) fn seq_remove(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_seq(vm) else {
        return Zval::Null;
    };
    let index = long_arg(args, 0);
    let Some(i) = seq_index(vm, &o, index, false) else {
        return Zval::Null;
    };
    o.native(|d: &mut SeqData| d.seq.remove(i))
        .flatten()
        .unwrap_or(Zval::Null)
}

pub(super) fn seq_reverse(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    if let Some(o) = this_seq(vm) {
        o.native(|d: &mut SeqData| d.seq.reverse());
    }
    Zval::Null
}

pub(super) fn seq_reversed(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_seq(vm) else {
        return Zval::Null;
    };
    let mut seq = o
        .native(|d: &mut SeqData| d.seq.clone())
        .unwrap_or_else(Seq::new);
    seq.reverse();
    new_seq(vm, seq)
}

pub(super) fn seq_rotate(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    if let Some(o) = this_seq(vm) {
        o.native(|d: &mut SeqData| d.seq.rotate(long_arg(args, 0)));
    }
    Zval::Null
}

pub(super) fn seq_slice(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_seq(vm) else {
        return Zval::Null;
    };
    let Some(length) = slice_length(vm, args) else {
        return Zval::Null;
    };
    let size = o.native(|d: &mut SeqData| d.seq.len() as i64).unwrap_or(0);
    let (start, len) = normalize_slice(long_arg(args, 0), length, size);
    let mut out = Seq::new();
    o.native(|d: &mut SeqData| {
        for v in d.seq.snapshot().into_iter().skip(start).take(len) {
            let _ = out.push(v);
        }
    });
    new_seq(vm, out)
}

pub(super) fn seq_sort(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_seq(vm) else {
        return Zval::Null;
    };
    let Some(cb) = optional_callable(vm, args, 0) else {
        return Zval::Null;
    };
    let mut values = o
        .native(|d: &mut SeqData| d.seq.snapshot())
        .unwrap_or_default();
    sort_values(vm, &mut values, cb.as_ref());
    if vm.exception.is_some() {
        return Zval::Null;
    }
    let dropped = o.native(|d: &mut SeqData| d.seq.replace_values(values));
    drop(dropped);
    Zval::Null
}

pub(super) fn seq_sorted(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_seq(vm) else {
        return Zval::Null;
    };
    let Some(cb) = optional_callable(vm, args, 0) else {
        return Zval::Null;
    };
    let mut values = o
        .native(|d: &mut SeqData| d.seq.snapshot())
        .unwrap_or_default();
    sort_values(vm, &mut values, cb.as_ref());
    if vm.exception.is_some() {
        return Zval::Null;
    }
    let mut seq = Seq::new();
    for v in values {
        seq.push(v);
    }
    new_seq(vm, seq)
}

pub(super) fn seq_sum(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_seq(vm) else {
        return Zval::Long(0);
    };
    let values = o
        .native(|d: &mut SeqData| d.seq.snapshot())
        .unwrap_or_default();
    sum_values(vm, values)
}

pub(super) fn seq_to_array_m(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    this_seq(vm)
        .map(|o| Zval::arr(seq_to_array(&o)))
        .unwrap_or(Zval::Null)
}

pub(super) fn seq_get_iterator(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    this_obj(vm).map(Zval::Obj).unwrap_or(Zval::Null)
}

pub(super) fn seq_offset_exists(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_seq(vm) else {
        return Zval::Bool(false);
    };
    let index = long_arg(args, 0);
    let exists = o
        .native(|d: &mut SeqData| {
            if index < 0 || index as usize >= d.seq.len() {
                false
            } else {
                !d.seq
                    .get(index as usize)
                    .map(|v| v.deref().is_null())
                    .unwrap_or(true)
            }
        })
        .unwrap_or(false);
    Zval::Bool(exists)
}

pub(super) fn seq_offset_get(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    seq_get(vm, args)
}

pub(super) fn seq_offset_set(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_seq(vm) else {
        return Zval::Null;
    };
    let offset = arg(args, 0);
    let value = arg(args, 1);
    if offset.is_null() {
        o.native(|d: &mut SeqData| d.seq.push(value));
        return Zval::Null;
    }
    match offset {
        Zval::Long(index) => {
            let Some(i) = seq_index(vm, &o, index, false) else {
                return Zval::Null;
            };
            let old = o.native(|d: &mut SeqData| d.seq.set(i, value));
            drop(old);
            Zval::Null
        }
        other => throw(
            vm,
            "TypeError",
            format!("Index must be of type integer, {} given", other.type_name()),
        ),
    }
}

pub(super) fn seq_offset_unset(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    seq_remove(vm, args);
    Zval::Null
}

pub(super) fn seq_serialize(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    seq_to_array_m(vm, _args)
}

pub(super) fn seq_unserialize(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_seq(vm) else {
        return Zval::Null;
    };
    let dropped = o.native(|d: &mut SeqData| d.seq.clear());
    drop(dropped);
    let _ = seq_push_all(vm, &o, &arg(args, 0));
    Zval::Null
}
