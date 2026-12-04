//! SPL SplObjectStorage (`ext/spl/spl_observer.c`, except MultipleIterator).
//!
//! Zend stores elements in a `HashTable` keyed by object handle (or by a
//! subclass `getHash()` string), so iteration follows insertion order and a
//! detached element simply disappears. `intern->index` is the iterator's
//! logical position and is only reset by `rewind`/`seek` and the bulk
//! operations, exactly like the C code.

use crate::args::Arguments as CallArgs;
use crate::array::{ArrayHandle, BoxArray};
use std::rc::Rc;

use super::{BuiltinClass, arg, has_arg, this_obj};
use crate::array::{Key, ZArray};
use crate::class::{ClassEntry, class_by_id};
use crate::object::{Extra, ZObj};
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

pub(crate) struct StorageData {
    /// bucket order = insertion order, like Zend's `intern->storage`
    pub(crate) items: Vec<(ZObj, Zval, ZStr)>,
    /// `intern->index`
    pub(crate) index: usize,
}

impl StorageData {
    /// `spl_object_storage_get_gc`: every stored object and its info.
    pub(crate) fn for_each_zval(&self, f: &mut dyn FnMut(&Zval)) {
        for (o, v, _) in &self.items {
            f(&Zval::Obj(o.clone()));
            f(v);
        }
    }

    /// The bucket matching `key`: object handle, or the `getHash()` string.
    fn find(&self, key: &Key) -> Option<usize> {
        match key {
            Key::Int(h) => self
                .items
                .iter()
                .position(|(o, _, _)| o.handle() == *h as u32),
            Key::Str(s) => self
                .items
                .iter()
                .position(|(_, _, k)| !k.is_empty() && k.as_bytes() == s.as_bytes()),
        }
    }

    /// `spl_object_storage_attach`: an existing element keeps its position
    /// and only has its info replaced.
    fn attach(&mut self, key: &Key, obj: &ZObj, info: Zval) {
        match self.find(key) {
            Some(i) => self.items[i].1 = info,
            None => {
                let s = match key {
                    Key::Str(s) => s.clone(),
                    Key::Int(_) => ZStr::default(),
                };
                self.items.push((obj.clone(), info, s));
            }
        }
    }
}

fn create(_vm: &mut Vm, _ce: &Rc<ClassEntry>) -> Extra {
    Extra::Native(Box::new(StorageData {
        items: Vec::new(),
        index: 0,
    }))
}

pub(crate) fn is_storage(o: &ZObj) -> bool {
    o.native::<StorageData, ()>(|_| ()).is_some()
}

pub(crate) fn with_storage<R>(o: &ZObj, f: impl FnOnce(&mut StorageData) -> R) -> Option<R> {
    o.native::<StorageData, R>(f)
}

pub(crate) fn clone_data(o: &ZObj) -> Option<Extra> {
    let d = with_storage(o, |d| StorageData {
        items: d.items.clone(),
        index: 0,
    })?;
    Some(Extra::Native(Box::new(d)))
}

fn this_storage(vm: &Vm) -> Option<ZObj> {
    let o = this_obj(vm)?;
    is_storage(&o).then_some(o)
}

/// The subclass overrides `getHash()` (`intern->fptr_get_hash`).
fn overrides_get_hash(ce: &ClassEntry) -> bool {
    ce.methods.get(b"gethash".as_slice()).is_some_and(|f| {
        f.scope
            .is_some_and(|id| class_by_id(id).lcname.as_bytes() != b"splobjectstorage")
    })
}

/// `spl_object_storage_get_hash`.
fn hash_of(vm: &mut Vm, o: &ZObj, obj: &ZObj) -> Option<Key> {
    if !overrides_get_hash(o.ce()) {
        return Some(Key::Int(obj.handle() as i64));
    }
    let r = vm.call_method_by_name(
        &Zval::Obj(o.clone()),
        b"gethash",
        vec![Zval::Obj(obj.clone())],
    )?;
    match r.deref() {
        Zval::Str(s) => Some(Key::Str(s)),
        v => {
            if vm.exception.is_none() {
                vm.type_error(format!(
                    "{}::getHash(): Return value must be of type string, {} returned",
                    o.class_name().c_str(),
                    v.value_name()
                ));
            }
            None
        }
    }
}

fn find_keyed(o: &ZObj, key: &Key) -> Option<usize> {
    with_storage(o, |d| d.find(key)).flatten()
}

fn attach_keyed(o: &ZObj, key: &Key, obj: &ZObj, info: Zval) {
    with_storage(o, |d| d.attach(key, obj, info));
}

/// `arg_type_error` for an `object` parameter.
fn want_object(vm: &mut Vm, argno: usize, v: &Zval) -> Option<ZObj> {
    match v {
        Zval::Obj(o) => Some(o.clone()),
        _ => {
            vm.arg_error(
                "TypeError",
                argno,
                &format!("must be of type object, {} given", v.value_name()),
            );
            None
        }
    }
}

fn want_storage(vm: &mut Vm, argno: usize, v: &Zval) -> Option<ZObj> {
    match v {
        Zval::Obj(o) if is_storage(o) => Some(o.clone()),
        _ => {
            vm.arg_error(
                "TypeError",
                argno,
                &format!("must be of type SplObjectStorage, {} given", v.value_name()),
            );
            None
        }
    }
}

/// `object_properties_load`.
pub(crate) fn load_members(vm: &mut Vm, o: &ZObj, members: &ArrayHandle) {
    let ce = o.ce().clone();
    for (k, v) in members.iter() {
        let (key, name) = match &*k {
            Key::Str(s) => {
                let (_, plain) = crate::vm::objects::unmangle(s.as_bytes());
                if let Some(info) = ce.slots.iter().find(|p| {
                    crate::vm::objects::mangle_prop_name(p).as_bytes() == s.as_bytes()
                        || (p.flags & crate::func::acc::PUBLIC != 0 && p.name.as_bytes() == plain)
                }) {
                    o.props.borrow_mut()[info.slot as usize] = v.clone();
                    continue;
                }
                (Key::Str(s.clone()), plain.to_vec())
            }
            Key::Int(i) => {
                let s = i.to_string();
                (Key::Str(ZStr::from(s.as_str())), s.into_bytes())
            }
        };
        // object_properties_load: dynamic creation still warns
        if !vm.check_dynamic_creation_unser(o, &name).unwrap_or(false) {
            return;
        }
        let mut d = o.dyn_props.borrow_mut();
        d.get_or_insert_with(|| BoxArray::new(ZArray::new()))
            .set(key, v.clone());
    }
}

// ---- methods --------------------------------------------------------------------------------

fn attach(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_storage(vm) else {
        return Zval::Null;
    };
    let Some(obj) = want_object(vm, 1, &arg(args, 0)) else {
        return Zval::Null;
    };
    let info = if has_arg(args, 1) {
        arg(args, 1)
    } else {
        Zval::Null
    };
    if let Some(key) = hash_of(vm, &o, &obj) {
        attach_keyed(&o, &key, &obj, info);
    }
    Zval::Null
}

fn detach(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_storage(vm) else {
        return Zval::Null;
    };
    let Some(obj) = want_object(vm, 1, &arg(args, 0)) else {
        return Zval::Null;
    };
    if let Some(key) = hash_of(vm, &o, &obj) {
        with_storage(&o, |d| {
            if let Some(i) = d.find(&key) {
                d.items.remove(i);
            }
            d.index = 0;
        });
    }
    Zval::Null
}

fn contains(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_storage(vm) else {
        return Zval::Bool(false);
    };
    let Some(obj) = want_object(vm, 1, &arg(args, 0)) else {
        return Zval::Bool(false);
    };
    match hash_of(vm, &o, &obj) {
        Some(key) => Zval::Bool(find_keyed(&o, &key).is_some()),
        None => Zval::Bool(false),
    }
}

fn count(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_storage(vm) else {
        return Zval::Long(0);
    };
    // COUNT_RECURSIVE counts the storage like an array of arrays
    if matches!(arg(args, 0), Zval::Long(1)) {
        let n = with_storage(&o, |d| {
            let mut n = d.items.len();
            if d.items
                .iter()
                .any(|(_, v, _)| matches!(v.deref(), Zval::Arr(_) | Zval::Obj(_)))
            {
                // php_count_recursive descends only into arrays; each element
                // is an array of two values, so the elements themselves count
                n += 0;
            }
            n
        })
        .unwrap_or(0);
        return Zval::Long(n as i64);
    }
    Zval::Long(with_storage(&o, |d| d.items.len() as i64).unwrap_or(0))
}

fn add_all(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_storage(vm) else {
        return Zval::Long(0);
    };
    let Some(other) = want_storage(vm, 1, &arg(args, 0)) else {
        return Zval::Null;
    };
    // SPL_SAFE_HASH_FOREACH_PTR: getHash() on `self` may append to `other`
    let mut i = 0;
    loop {
        let Some((obj, info)) = with_storage(&other, |d| {
            d.items.get(i).map(|(k, v, _)| (k.clone(), v.deref()))
        })
        .flatten() else {
            break;
        };
        i += 1;
        if let Some(key) = hash_of(vm, &o, &obj) {
            attach_keyed(&o, &key, &obj, info);
        }
    }
    with_storage(&o, |d| d.index = 0);
    Zval::Long(with_storage(&o, |d| d.items.len() as i64).unwrap_or(0))
}

fn remove_all(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_storage(vm) else {
        return Zval::Long(0);
    };
    let Some(other) = want_storage(vm, 1, &arg(args, 0)) else {
        return Zval::Null;
    };
    // the C loop walks the other storage's own cursor, so detaching from
    // `self` (same object) visits every element exactly once
    let objs: Vec<ZObj> = with_storage(&other, |d| {
        d.items.iter().map(|(k, _, _)| k.clone()).collect()
    })
    .unwrap_or_default();
    for obj in objs {
        if let Some(key) = hash_of(vm, &o, &obj) {
            with_storage(&o, |d| {
                if let Some(i) = d.find(&key) {
                    d.items.remove(i);
                }
            });
        }
    }
    with_storage(&o, |d| d.index = 0);
    Zval::Long(with_storage(&o, |d| d.items.len() as i64).unwrap_or(0))
}

/// `SPL_SAFE_HASH_FOREACH_PTR`: walk the storage by index while a `getHash()`
/// callback may append to it, so entries added during the loop are visited too
/// (their index is beyond the ones already seen). `keep` returning false marks
/// the element for removal; removals are deferred so the indices stay stable.
///
/// shortcut: Zend's table also compacts holes when an insert resizes it, which
/// shifts the indices under the loop; this walk keeps them fixed, so a
/// re-entrant run that grows the table diverges (SplObjectStorage
/// concurrent_deletion). Upgrade if a test needs that count.
fn walk_with_appends(
    vm: &mut Vm,
    o: &ZObj,
    mut keep: impl FnMut(&mut Vm, &ZObj) -> bool,
) -> Vec<Key> {
    let mut order: Vec<ZObj> =
        with_storage(o, |d| d.items.iter().map(|(k, _, _)| k.clone()).collect())
            .unwrap_or_default();
    let mut drop_keys = Vec::new();
    let mut i = 0;
    while i < order.len() {
        let obj = order[i].clone();
        i += 1;
        if !keep(vm, &obj)
            && let Some(key) = hash_of(vm, o, &obj)
        {
            drop_keys.push(key);
        }
        // the callbacks may have appended entries at the tail
        with_storage(o, |d| {
            for (k, _, _) in d.items.iter().skip(order.len()) {
                order.push(k.clone());
            }
        });
    }
    drop_keys
}

fn remove_all_except(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_storage(vm) else {
        return Zval::Long(0);
    };
    let Some(other) = want_storage(vm, 1, &arg(args, 0)) else {
        return Zval::Null;
    };
    // spl_object_storage_contains(other, ...): a throwing getHash() counts as
    // contained (spl_observer.c:420)
    let drop_keys = walk_with_appends(vm, &o, |vm, obj| match hash_of(vm, &other, obj) {
        Some(key) => find_keyed(&other, &key).is_some(),
        None => true,
    });
    with_storage(&o, |d| {
        for key in &drop_keys {
            if let Some(i) = d.find(key) {
                d.items.remove(i);
            }
        }
        d.index = 0;
    });
    Zval::Long(with_storage(&o, |d| d.items.len() as i64).unwrap_or(0))
}

fn rewind(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    if let Some(o) = this_storage(vm) {
        with_storage(&o, |d| d.index = 0);
    }
    Zval::Null
}

fn valid(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_storage(vm) else {
        return Zval::Bool(false);
    };
    Zval::Bool(with_storage(&o, |d| d.index < d.items.len()).unwrap_or(false))
}

fn key(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_storage(vm) else {
        return Zval::Long(0);
    };
    Zval::Long(with_storage(&o, |d| d.index as i64).unwrap_or(0))
}

fn current(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_storage(vm) else {
        return Zval::Null;
    };
    let v = with_storage(&o, |d| {
        d.items.get(d.index).map(|(k, _, _)| Zval::Obj(k.clone()))
    })
    .flatten();
    match v {
        Some(v) => v,
        None => {
            vm.throw_error("RuntimeException", "Called current() on invalid iterator");
            Zval::Null
        }
    }
}

fn next(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    if let Some(o) = this_storage(vm) {
        with_storage(&o, |d| d.index += 1);
    }
    Zval::Null
}

fn get_info(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_storage(vm) else {
        return Zval::Null;
    };
    with_storage(&o, |d| d.items.get(d.index).map(|(_, v, _)| v.deref()))
        .flatten()
        .unwrap_or(Zval::Null)
}

fn set_info(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_storage(vm) else {
        return Zval::Null;
    };
    let v = arg(args, 0);
    with_storage(&o, |d| {
        if let Some(e) = d.items.get_mut(d.index) {
            e.1 = v;
        }
    });
    Zval::Null
}

fn seek(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_storage(vm) else {
        return Zval::Null;
    };
    let pos = match arg(args, 0) {
        Zval::Long(i) => i,
        _ => 0,
    };
    let n = with_storage(&o, |d| d.items.len()).unwrap_or(0) as i64;
    if pos < 0 || pos >= n {
        vm.throw_error(
            "OutOfBoundsException",
            format!("Seek position {pos} is out of range"),
        );
        return Zval::Null;
    }
    with_storage(&o, |d| d.index = pos as usize);
    Zval::Null
}

fn get_hash(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(obj) = want_object(vm, 1, &arg(args, 0)) else {
        return Zval::Null;
    };
    // php_spl_object_hash(): "%016zx" then 16 zeros
    Zval::str(format!("{:016x}0000000000000000", obj.handle()))
}

fn offset_get(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_storage(vm) else {
        return Zval::Null;
    };
    let Some(obj) = want_object(vm, 1, &arg(args, 0)) else {
        return Zval::Null;
    };
    let found = hash_of(vm, &o, &obj)
        .and_then(|key| find_keyed(&o, &key))
        .and_then(|i| with_storage(&o, |d| d.items[i].1.deref()));
    match found {
        Some(v) => v,
        None => {
            vm.throw_error("UnexpectedValueException", "Object not found");
            Zval::Null
        }
    }
}

fn debug_info(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_storage(vm) else {
        return Zval::Arr(ArrayHandle::new(ZArray::new()));
    };
    let mut a = vm.object_std_props(&o, true);
    let storage = with_storage(&o, |d| {
        let mut e = ZArray::new();
        for (obj, info, _) in &d.items {
            let mut entry = ZArray::new();
            entry.set(Key::from_bytes(b"obj"), Zval::Obj(obj.clone()));
            entry.set(Key::from_bytes(b"inf"), info.deref());
            e.push(Zval::Arr(ArrayHandle::new(entry)));
        }
        ArrayHandle::new(e)
    })
    .unwrap_or_else(|| ArrayHandle::new(ZArray::new()));
    a.set(mangled(b"storage"), Zval::Arr(storage));
    Zval::Arr(ArrayHandle::new(a))
}

/// `spl_set_private_debug_info_property(SplObjectStorage, ...)`.
fn mangled(name: &[u8]) -> Key {
    let mut k = vec![0u8];
    k.extend_from_slice(b"SplObjectStorage");
    k.push(0);
    k.extend_from_slice(name);
    Key::Str(ZStr::new(k))
}

/// The `[obj0, info0, obj1, info1, ...]` array `__serialize()` emits.
fn pairs_array(o: &ZObj) -> ArrayHandle {
    let mut a = ZArray::new();
    with_storage(o, |d| {
        for (obj, info, _) in &d.items {
            a.push(Zval::Obj(obj.clone()));
            a.push(info.deref());
        }
    });
    ArrayHandle::new(a)
}

fn serialize(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_storage(vm) else {
        return Zval::Null;
    };
    let s = super::serialize::serialize_seq(vm, |vm, buf| {
        let n = with_storage(&o, |d| d.items.len()).unwrap_or(0);
        super::serialize::ser_value(vm, buf, &Zval::Long(n as i64));
        for i in 0..n {
            let Some((obj, info)) = with_storage(&o, |d| {
                d.items.get(i).map(|(k, v, _)| (k.clone(), v.deref()))
            })
            .flatten() else {
                break;
            };
            super::serialize::ser_value(vm, buf, &Zval::Obj(obj));
            buf.push(b',');
            super::serialize::ser_value(vm, buf, &info);
            buf.push(b';');
            if vm.exception.is_some() {
                return;
            }
        }
        buf.extend_from_slice(b"m:");
        let members = Zval::Arr(ArrayHandle::new(vm.object_to_array(&o, false)));
        super::serialize::ser_value(vm, buf, &members);
    });
    let mut out = b"x:".to_vec();
    out.extend_from_slice(&s);
    Zval::Str(ZStr::new(out))
}

fn unserialize(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_storage(vm) else {
        return Zval::Null;
    };
    let data = match arg(args, 0) {
        Zval::Str(s) => s,
        _ => return Zval::Null,
    };
    if data.is_empty() {
        return Zval::Null;
    }
    with_storage(&o, |d| {
        d.items.clear();
        d.index = 0;
    });
    let mut u = super::serialize::SeqUnser::new(vm, &data);
    let mut bad = !(data.len() >= 2 && data[0] == b'x' && data[1] == b':');
    if bad {
        // `*p != 'x' || *++p != ':'`: the offset only moves on when the 'x'
        // matched, which is what the reported error offset names
        if data.first() == Some(&b'x') {
            u.skip();
        }
    } else {
        u.skip();
        u.skip();
        match u.value(vm) {
            // a negative count drops out before the ';' is consumed, so the
            // reported offset is `--p` from just past the number
            Some(Zval::Long(n)) if n < 0 => {
                bad = true;
                u.set_pos(u.pos().saturating_sub(1));
            }
            Some(Zval::Long(n)) => {
                // the `;` after the count was consumed with it (`--p` in C)
                for _ in 0..n {
                    if !matches!(u.peek(), b'O' | b'C' | b'r') {
                        bad = true;
                        break;
                    }
                    let obj = match u.value(vm) {
                        Some(Zval::Obj(x)) => x,
                        _ => {
                            bad = true;
                            break;
                        }
                    };
                    let mut info = Zval::Null;
                    if u.peek() == b',' {
                        u.skip();
                        match u.value(vm) {
                            Some(v) => info = v,
                            None => {
                                bad = true;
                                break;
                            }
                        }
                    }
                    if u.peek() != b';' {
                        bad = true;
                        break;
                    }
                    u.skip();
                    if let Some(key) = hash_of(vm, &o, &obj) {
                        attach_keyed(&o, &key, &obj, info);
                    } else {
                        bad = true;
                        break;
                    }
                }
                if !bad {
                    bad = u.peek() != b'm';
                    if !bad {
                        u.skip();
                        bad = u.peek() != b':';
                    }
                    if !bad {
                        u.skip();
                        match u.value(vm) {
                            Some(Zval::Arr(m)) => load_members(vm, &o, &m),
                            _ => bad = true,
                        }
                    }
                }
            }
            _ => bad = true,
        }
    }
    let err_at = u.pos();
    u.finish(vm);
    if bad && vm.exception.is_none() {
        vm.throw_error(
            "UnexpectedValueException",
            format!("Error at offset {err_at} of {} bytes", data.len()),
        );
    }
    Zval::Null
}

fn php_serialize(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_storage(vm) else {
        return Zval::Null;
    };
    let storage = pairs_array(&o);
    let members = ArrayHandle::new(vm.object_to_array(&o, false));
    let mut out = ZArray::new();
    out.set(Key::Int(0), Zval::Arr(storage));
    out.set(Key::Int(1), Zval::Arr(members));
    Zval::Arr(ArrayHandle::new(out))
}

fn php_unserialize(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_storage(vm) else {
        return Zval::Null;
    };
    let Zval::Arr(data) = arg(args, 0) else {
        return Zval::Null;
    };
    let (Some(Zval::Arr(storage)), Some(Zval::Arr(members))) = (
        data.query_int(0, Zval::deref),
        data.query_int(1, Zval::deref),
    ) else {
        vm.throw_error(
            "UnexpectedValueException",
            "Incomplete or ill-typed serialization data",
        );
        return Zval::Null;
    };
    if storage.len() % 2 != 0 {
        vm.throw_error("UnexpectedValueException", "Odd number of elements");
        return Zval::Null;
    }
    let mut it = storage.iter();
    while let (Some((_, kv)), Some((_, vv))) = (it.next(), it.next()) {
        let Zval::Obj(obj) = kv.deref() else {
            vm.throw_error("UnexpectedValueException", "Non-object key");
            return Zval::Null;
        };
        let Some(key) = hash_of(vm, &o, &obj) else {
            return Zval::Null;
        };
        attach_keyed(&o, &key, &obj, vv.deref());
    }
    load_members(vm, &o, &members);
    Zval::Null
}

/// `spl_object_storage_compare_objects`: equal keys and `==` infos.
pub(crate) fn compare_storages(vm: &mut Vm, a: &ZObj, b: &ZObj) -> i32 {
    let (Some(ia), Some(ib)) = (
        with_storage(a, |d| d.items.clone()),
        with_storage(b, |d| d.items.clone()),
    ) else {
        return 1;
    };
    if ia.len() != ib.len() {
        return 1;
    }
    for (obj, info, _) in &ia {
        let Some(i) = with_storage(b, |d| {
            d.items
                .iter()
                .position(|(o, _, _)| o.handle() == obj.handle())
        })
        .flatten() else {
            return 1;
        };
        let other = with_storage(b, |d| d.items[i].1.deref()).unwrap_or(Zval::Null);
        if vm.compare(&info.deref(), &other) != 0 {
            return 1;
        }
    }
    0
}

// ---- native dimension handlers --------------------------------------------------------------
//
// `spl_object_storage_*_dimension`: the subclass override flags decide whether
// Zend takes the fast path or falls back to `zend_std_*` (the offset* methods).

fn overrides(ce: &ClassEntry, name: &[u8]) -> bool {
    ce.methods.get(name).is_some_and(|f| {
        f.scope
            .is_some_and(|id| class_by_id(id).lcname.as_bytes() != b"splobjectstorage")
    })
}

pub(crate) fn overrides_read_dim(o: &ZObj) -> bool {
    let ce = o.ce();
    overrides_get_hash(ce) || overrides(ce, b"offsetget") || overrides(ce, b"offsetexists")
}

pub(crate) fn overrides_write_dim(o: &ZObj) -> bool {
    let ce = o.ce();
    overrides_get_hash(ce) || overrides(ce, b"offsetset")
}

pub(crate) fn overrides_unset_dim(o: &ZObj) -> bool {
    let ce = o.ce();
    overrides_get_hash(ce) || overrides(ce, b"offsetunset")
}

pub(crate) fn read_dim(vm: &mut Vm, o: &ZObj, key: &ZObj, is: bool) -> Zval {
    let Some(k) = hash_of(vm, o, key) else {
        return Zval::Null;
    };
    match find_keyed(o, &k).and_then(|i| with_storage(o, |d| d.items[i].1.deref())) {
        Some(v) => v,
        None => {
            if !is {
                vm.throw_error("UnexpectedValueException", "Object not found");
            }
            Zval::Null
        }
    }
}

pub(crate) fn write_dim(vm: &mut Vm, o: &ZObj, key: &ZObj, info: Zval) {
    if let Some(k) = hash_of(vm, o, key) {
        attach_keyed(o, &k, key, info);
    }
}

pub(crate) fn has_dim(vm: &mut Vm, o: &ZObj, key: &ZObj, empty: bool) -> bool {
    let Some(k) = hash_of(vm, o, key) else {
        return false;
    };
    match find_keyed(o, &k).and_then(|i| with_storage(o, |d| d.items[i].1.deref())) {
        // spl_object_storage_has_dimension: check_empty tests the info, but
        // offsetExists() semantics (true even for null) apply otherwise
        Some(v) => {
            if empty {
                !crate::vm::ops::truthy(&v)
            } else {
                true
            }
        }
        None => empty,
    }
}

pub(crate) fn unset_dim(vm: &mut Vm, o: &ZObj, key: &ZObj) {
    if let Some(k) = hash_of(vm, o, key) {
        with_storage(o, |d| {
            if let Some(i) = d.find(&k) {
                d.items.remove(i);
            }
        });
    }
}

const STORAGE_METHODS: &[(&str, crate::func::BuiltinFn)] = &[
    ("attach", attach),
    ("detach", detach),
    ("contains", contains),
    ("addall", add_all),
    ("removeall", remove_all),
    ("removeallexcept", remove_all_except),
    ("getinfo", get_info),
    ("setinfo", set_info),
    ("count", count),
    ("rewind", rewind),
    ("valid", valid),
    ("key", key),
    ("current", current),
    ("next", next),
    ("seek", seek),
    ("unserialize", unserialize),
    ("serialize", serialize),
    ("offsetexists", contains),
    ("offsetget", offset_get),
    ("offsetset", attach),
    ("offsetunset", detach),
    ("gethash", get_hash),
    ("__serialize", php_serialize),
    ("__unserialize", php_unserialize),
    ("__debuginfo", debug_info),
];

pub static SPL_OBJECT_STORAGE: BuiltinClass = BuiltinClass {
    name: "splobjectstorage",
    methods: STORAGE_METHODS,
    create: Some(create),
    no_new: false,
    no_clone: false,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

impl crate::object::NativeData for StorageData {
    fn trace(&self, visit: &mut dyn FnMut(&crate::zval::Zval)) {
        self.for_each_zval(visit);
    }
}
