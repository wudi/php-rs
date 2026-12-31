//! Ds hash-table key hashing and equality, including `Ds\Key`.

use crate::object::ZObj;
use crate::vm::Vm;
use crate::zval::Zval;

pub(super) fn implements_key(o: &ZObj) -> bool {
    o.ce().is_subclass_of_name(b"ds\\key")
}

fn double_hash(d: f64) -> u32 {
    let d = if d == 0.0 { 0.0 } else { d };
    let bits = d.to_bits();
    (bits ^ (bits >> 32)) as u32
}

/// Hash of a key whose lookup cannot run PHP code.
#[inline]
pub(super) fn plain_hash(key: &Zval) -> Option<u32> {
    Some(match key {
        Zval::Long(n) => *n as u32,
        Zval::Double(d) => double_hash(*d),
        Zval::Str(s) => s.array_hash() as u32,
        Zval::Bool(true) => 1,
        Zval::Bool(false) | Zval::Null => 0,
        _ => return None,
    })
}

fn scalar_hash(vm: &mut Vm, value: &Zval) -> Option<u32> {
    Some(match value.deref() {
        Zval::Long(n) => n as u32,
        Zval::Double(d) => double_hash(d),
        Zval::Str(s) => s.array_hash() as u32,
        Zval::Bool(true) => 1,
        Zval::Bool(false) | Zval::Null | Zval::Undef => 0,
        Zval::Resource(r) => r.id as u32,
        Zval::Arr(_) => {
            let serialized = crate::builtins::serialize::serialize_value(vm, &value.deref())?;
            serialized.array_hash() as u32
        }
        Zval::Obj(o) => o.handle(),
        Zval::Ref(_) | Zval::Indirect(_) => 0,
    })
}

fn hash_from_key_result(vm: &mut Vm, hash: Zval) -> Option<u32> {
    Some(match hash.deref() {
        Zval::Long(n) => n as u32,
        Zval::Double(d) => double_hash(d),
        Zval::Str(s) => s.array_hash() as u32,
        Zval::Bool(true) => 1,
        Zval::Bool(false) | Zval::Null | Zval::Undef => 0,
        other => {
            vm.throw_error(
                "UnexpectedValueException",
                format!("Object hash must be scalar, {} given", other.type_name()),
            );
            return None;
        }
    })
}

/// Hash a map/set key. Releases no payload borrow; callers must not hold one.
pub(super) fn key_hash(vm: &mut Vm, key: &Zval) -> Option<u32> {
    let key = key.deref();
    if let Zval::Obj(o) = &key
        && implements_key(o)
    {
        let hash = vm.call_method_by_name(&Zval::Obj(o.clone()), b"hash", vec![])?;
        if vm.exception.is_some() {
            return None;
        }
        return hash_from_key_result(vm, hash);
    }
    scalar_hash(vm, &key)
}

/// Equality used by Ds tables. `stored` is the bucket key.
pub(super) fn keys_equal(vm: &mut Vm, stored: &Zval, lookup: &Zval) -> bool {
    let stored = stored.deref();
    let lookup = lookup.deref();
    if let Zval::Obj(o) = &stored
        && implements_key(o)
    {
        let Zval::Obj(other) = &lookup else {
            return false;
        };
        if !std::rc::Rc::ptr_eq(o.ce(), other.ce()) {
            return false;
        }
        let result = vm.call_method_by_name(
            &Zval::Obj(o.clone()),
            b"equals",
            vec![Zval::Obj(other.clone())],
        );
        return matches!(result, Some(Zval::Bool(true)));
    }
    crate::vm::ops::is_identical(vm, &stored, &lookup)
}

pub(super) fn find_index(vm: &mut Vm, obj: &ZObj, key: &Zval, map: bool) -> Option<usize> {
    if let Some(hash) = plain_hash(key) {
        return if map {
            obj.native(|d: &mut super::MapData| d.table.find_plain(hash, key))
        } else {
            obj.native(|d: &mut super::SetData| d.table.find_plain(hash, key))
        }
        .flatten();
    }
    let hash = key_hash(vm, key)?;
    if vm.exception.is_some() {
        return None;
    }
    let candidates = if map {
        obj.native(|d: &mut super::MapData| d.table.candidate_keys(hash))
    } else {
        obj.native(|d: &mut super::SetData| d.table.candidate_keys(hash))
    }
    .unwrap_or_default();
    for (index, stored) in candidates {
        if keys_equal(vm, &stored, key) {
            return Some(index);
        }
        if vm.exception.is_some() {
            return None;
        }
    }
    None
}
