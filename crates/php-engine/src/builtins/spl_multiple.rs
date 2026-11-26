//! SPL MultipleIterator (`ext/spl/spl_observer.c`).
//!
//! It is a `SplObjectStorage` whose stored "info" is the iterator's key label
//! and whose stored objects are the sub-iterators, so the element list and its
//! insertion order come straight from the storage.

use crate::args::Arguments as CallArgs;
use crate::array::ArrayHandle;
use std::rc::Rc;

use super::{BuiltinClass, arg, has_arg, this_obj};
use crate::array::{Key, ZArray};
use crate::class::ClassEntry;
use crate::object::{Extra, ZObj};
use crate::vm::Vm;
use crate::zval::Zval;

const MIT_NEED_ALL: i64 = 1;
const MIT_KEYS_ASSOC: i64 = 2;

pub(crate) struct MiData {
    pub(crate) items: Vec<(ZObj, Zval)>,
    flags: i64,
}

impl MiData {
    pub(crate) fn for_each_zval(&self, f: &mut dyn FnMut(&Zval)) {
        for (o, v) in &self.items {
            f(&Zval::Obj(o.clone()));
            f(v);
        }
    }
}

fn create(_vm: &mut Vm, _ce: &Rc<ClassEntry>) -> Extra {
    Extra::Native(Box::new(MiData {
        items: Vec::new(),
        flags: MIT_NEED_ALL,
    }))
}

pub(crate) fn is_mi(o: &ZObj) -> bool {
    o.native::<MiData, ()>(|_| ()).is_some()
}

fn with_mi<R>(o: &ZObj, f: impl FnOnce(&mut MiData) -> R) -> Option<R> {
    o.native::<MiData, R>(f)
}

pub(crate) fn clone_data(o: &ZObj) -> Option<Extra> {
    let d = with_mi(o, |d| MiData {
        items: d.items.clone(),
        flags: d.flags,
    })?;
    Some(Extra::Native(Box::new(d)))
}

fn this_mi(vm: &Vm) -> Option<ZObj> {
    let o = this_obj(vm)?;
    is_mi(&o).then_some(o)
}

/// Every sub-iterator, in attachment order.
fn iterators(o: &ZObj) -> Vec<ZObj> {
    with_mi(o, |d| d.items.iter().map(|(it, _)| it.clone()).collect()).unwrap_or_default()
}

/// `zend_call_known_instance_method_with_0_params` on a sub-iterator.
fn call_it(vm: &mut Vm, it: &ZObj, method: &[u8]) -> Option<Zval> {
    vm.call_method_by_name(&Zval::Obj(it.clone()), method, vec![])
}

fn construct(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_mi(vm) else {
        return Zval::Null;
    };
    let flags = match arg(args, 0) {
        Zval::Long(i) => i,
        _ => MIT_NEED_ALL,
    };
    with_mi(&o, |d| d.flags = flags);
    Zval::Null
}

fn get_flags(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_mi(vm) else {
        return Zval::Null;
    };
    with_mi(&o, |d| Zval::Long(d.flags)).unwrap_or(Zval::Null)
}

fn set_flags(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_mi(vm) else {
        return Zval::Null;
    };
    let f = match arg(args, 0) {
        Zval::Long(i) => i,
        _ => 0,
    };
    with_mi(&o, |d| d.flags = f);
    Zval::Null
}

fn attach_iterator(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_mi(vm) else {
        return Zval::Null;
    };
    let Zval::Obj(it) = arg(args, 0) else {
        return Zval::Null;
    };
    let info = if has_arg(args, 1) {
        arg(args, 1).deref()
    } else {
        Zval::Null
    };
    if !info.is_null() {
        let infos = with_mi(&o, |d| {
            d.items.iter().map(|(_, v)| v.deref()).collect::<Vec<_>>()
        })
        .unwrap_or_default();
        if infos
            .iter()
            .any(|v| crate::vm::ops::is_identical(vm, v, &info))
        {
            vm.throw_error("InvalidArgumentException", "Key duplication error");
            return Zval::Null;
        }
    }
    with_mi(&o, |d| {
        match d.items.iter().position(|(x, _)| ZObj::ptr_eq(x, &it)) {
            Some(i) => d.items[i].1 = info,
            None => d.items.push((it, info)),
        }
    });
    Zval::Null
}

fn detach_iterator(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_mi(vm) else {
        return Zval::Null;
    };
    let Zval::Obj(it) = arg(args, 0) else {
        return Zval::Null;
    };
    with_mi(&o, |d| {
        if let Some(i) = d.items.iter().position(|(x, _)| ZObj::ptr_eq(x, &it)) {
            d.items.remove(i);
        }
    });
    Zval::Null
}

fn contains_iterator(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_mi(vm) else {
        return Zval::Null;
    };
    let Zval::Obj(it) = arg(args, 0) else {
        return Zval::Bool(false);
    };
    Zval::Bool(with_mi(&o, |d| d.items.iter().any(|(x, _)| ZObj::ptr_eq(x, &it))).unwrap_or(false))
}

fn count_iterators(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_mi(vm) else {
        return Zval::Null;
    };
    Zval::Long(with_mi(&o, |d| d.items.len() as i64).unwrap_or(0))
}

fn rewind(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_mi(vm) else {
        return Zval::Null;
    };
    for it in iterators(&o) {
        if vm.exception.is_some() {
            break;
        }
        call_it(vm, &it, b"rewind");
    }
    Zval::Null
}

fn next(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_mi(vm) else {
        return Zval::Null;
    };
    for it in iterators(&o) {
        if vm.exception.is_some() {
            break;
        }
        call_it(vm, &it, b"next");
    }
    Zval::Null
}

fn valid(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_mi(vm) else {
        return Zval::Null;
    };
    let its = iterators(&o);
    if its.is_empty() {
        return Zval::Bool(false);
    }
    let expect = with_mi(&o, |d| d.flags & MIT_NEED_ALL != 0).unwrap_or(false);
    for it in its {
        if vm.exception.is_some() {
            break;
        }
        let v = call_it(vm, &it, b"valid").is_some_and(|v| crate::vm::ops::truthy(&v));
        if expect != v {
            return Zval::Bool(!expect);
        }
    }
    Zval::Bool(expect)
}

/// `spl_multiple_iterator_get_all`.
fn get_all(vm: &mut Vm, o: &ZObj, current: bool) -> Zval {
    let its = with_mi(o, |d| d.items.clone()).unwrap_or_default();
    if its.is_empty() {
        vm.throw_error(
            "RuntimeException",
            format!(
                "Called {}() on an invalid iterator",
                if current { "current" } else { "key" }
            ),
        );
        return Zval::Null;
    }
    let flags = with_mi(o, |d| d.flags).unwrap_or(0);
    let mut out = ZArray::new();
    for (it, info) in its {
        if vm.exception.is_some() {
            break;
        }
        let info = info.deref();
        let ok = call_it(vm, &it, b"valid").is_some_and(|v| crate::vm::ops::truthy(&v));
        let v = if ok {
            match call_it(vm, &it, if current { b"current" } else { b"key" }) {
                Some(v) => v,
                None => {
                    if vm.exception.is_none() {
                        vm.throw_error("RuntimeException", "Failed to call sub iterator method");
                    }
                    return Zval::Null;
                }
            }
        } else if flags & MIT_NEED_ALL != 0 {
            vm.throw_error(
                "RuntimeException",
                format!(
                    "Called {}() with non valid sub iterator",
                    if current { "current" } else { "key" }
                ),
            );
            return Zval::Null;
        } else {
            Zval::Null
        };
        if flags & MIT_KEYS_ASSOC != 0 {
            match &info {
                Zval::Long(i) => {
                    out.set(Key::Int(*i), v);
                }
                Zval::Str(s) => {
                    out.set(Key::from_zstr(s), v);
                }
                _ => {
                    vm.throw_error(
                        "InvalidArgumentException",
                        "Sub-Iterator is associated with NULL",
                    );
                    return Zval::Null;
                }
            }
        } else {
            out.push(v);
        }
    }
    Zval::Arr(ArrayHandle::new(out))
}

fn current(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_mi(vm) else {
        return Zval::Null;
    };
    get_all(vm, &o, true)
}

fn key(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_mi(vm) else {
        return Zval::Null;
    };
    get_all(vm, &o, false)
}

/// `__debugInfo` is `SplObjectStorage::__debugInfo`, so the member is mangled
/// with the parent class name even though the object is a MultipleIterator.
fn debug_info(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_mi(vm) else {
        return Zval::Arr(ArrayHandle::new(ZArray::new()));
    };
    let mut a = vm.object_to_array(&o, true);
    let storage = with_mi(&o, |d| {
        let mut e = ZArray::new();
        for (obj, info) in &d.items {
            let mut entry = ZArray::new();
            entry.set(Key::from_bytes(b"obj"), Zval::Obj(obj.clone()));
            entry.set(Key::from_bytes(b"inf"), info.deref());
            e.push(Zval::Arr(ArrayHandle::new(entry)));
        }
        ArrayHandle::new(e)
    })
    .unwrap_or_else(|| ArrayHandle::new(ZArray::new()));
    let mut k = vec![0u8];
    k.extend_from_slice(b"SplObjectStorage");
    k.push(0);
    k.extend_from_slice(b"storage");
    a.set(Key::Str(crate::zval::ZStr::new(k)), Zval::Arr(storage));
    Zval::Arr(ArrayHandle::new(a))
}

/// `spl_multiple_iterator_write_dimension`: `$mi[$iterator] = $info`.
pub(crate) fn write_dim(vm: &mut Vm, o: &ZObj, key: &Zval, info: Zval) -> bool {
    let Zval::Obj(it) = key.deref() else {
        return false;
    };
    if !it.ce().is_subclass_of_name(b"iterator") {
        vm.throw_error(
            "TypeError",
            "Can only attach objects that implement the Iterator interface",
        );
        return true;
    }
    attach_keyed(vm, o, &it, info);
    true
}

fn attach_keyed(vm: &mut Vm, o: &ZObj, it: &ZObj, info: Zval) {
    let _ = vm;
    with_mi(o, |d| {
        match d.items.iter().position(|(x, _)| ZObj::ptr_eq(x, it)) {
            Some(i) => d.items[i].1 = info,
            None => d.items.push((it.clone(), info)),
        }
    });
}

const MI_METHODS: &[(&str, crate::func::BuiltinFn)] = &[
    ("__construct", construct),
    ("getflags", get_flags),
    ("setflags", set_flags),
    ("attachiterator", attach_iterator),
    ("detachiterator", detach_iterator),
    ("containsiterator", contains_iterator),
    ("countiterators", count_iterators),
    ("rewind", rewind),
    ("valid", valid),
    ("key", key),
    ("current", current),
    ("next", next),
    ("__debuginfo", debug_info),
];

pub static MULTIPLE_ITERATOR: BuiltinClass = BuiltinClass {
    name: "multipleiterator",
    methods: MI_METHODS,
    create: Some(create),
    no_new: false,
    no_clone: false,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

impl crate::object::NativeData for MiData {
    fn trace(&self, visit: &mut dyn FnMut(&crate::zval::Zval)) {
        self.for_each_zval(visit);
    }
}
