//! SPL SplDoublyLinkedList / SplQueue / SplStack (`ext/spl/spl_dllist.c`).
//!
//! Elements carry a node id so the cursor survives mutations: like Zend's
//! `traverse_pointer`, a removed node ends the iteration, while pushes and
//! other removals are seen live.

use crate::args::Arguments as CallArgs;
use crate::array::{ArrayHandle, BoxArray};
use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

use super::{BuiltinClass, arg, this_obj};
use crate::array::{Key, ZArray};
use crate::class::ClassEntry;
use crate::object::{Extra, ZObj};
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

const IT_MODE_DELETE: i64 = 1;
const IT_MODE_LIFO: i64 = 2;
const IT_MODE_MASK: i64 = 3;
/// the LIFO/FIFO bit is fixed (SplStack/SplQueue)
const IT_MODE_FIX: i64 = 4;

pub(crate) struct DllData {
    pub(crate) items: VecDeque<(u64, Zval)>,
    next_id: u64,
    pub(crate) flags: i64,
    /// `traverse_pointer`
    pub(crate) cur: Option<u64>,
    /// `traverse_position`
    pub(crate) pos: i64,
}

impl DllData {
    /// `spl_dllist_object_get_gc`.
    pub(crate) fn for_each_zval(&self, f: &mut dyn FnMut(&Zval)) {
        for (_, v) in &self.items {
            f(v);
        }
    }

    fn push(&mut self, v: Zval) {
        let id = self.next_id;
        self.next_id += 1;
        self.items.push_back((id, v));
    }

    fn index_of(&self, id: u64) -> Option<usize> {
        self.items.iter().position(|(i, _)| *i == id)
    }

    /// Physical index of logical offset `index`: LIFO walks from the tail
    /// (`spl_ptr_llist_offset`).
    fn phys(&self, index: i64) -> usize {
        if self.flags & IT_MODE_LIFO != 0 {
            (self.items.len() as i64 - 1 - index) as usize
        } else {
            index as usize
        }
    }
}

/// `spl_dllist_it_helper_rewind`.
fn rewind_state(d: &mut DllData, cur: &mut Option<u64>, pos: &mut i64, flags: i64) {
    if flags & IT_MODE_LIFO != 0 {
        *pos = d.items.len() as i64 - 1;
        *cur = d.items.back().map(|(i, _)| *i);
    } else {
        *pos = 0;
        *cur = d.items.front().map(|(i, _)| *i);
    }
}

/// `spl_dllist_it_helper_move_forward`.
fn advance_state(d: &mut DllData, cur: &mut Option<u64>, pos: &mut i64, flags: i64) {
    let Some(old) = *cur else { return };
    let Some(i) = d.index_of(old) else {
        *cur = None;
        return;
    };
    if flags & IT_MODE_LIFO != 0 {
        *pos -= 1;
        *cur = i.checked_sub(1).map(|p| d.items[p].0);
        if flags & IT_MODE_DELETE != 0 {
            d.items.pop_back();
        }
    } else {
        *cur = d.items.get(i + 1).map(|(id, _)| *id);
        if flags & IT_MODE_DELETE != 0 {
            d.items.pop_front();
        } else {
            *pos += 1;
        }
    }
}

// ---- native state ---------------------------------------------------------------------------

fn create(_vm: &mut Vm, ce: &Rc<ClassEntry>) -> Extra {
    let flags = if ce.is_subclass_of_name(b"splstack") {
        IT_MODE_FIX | IT_MODE_LIFO
    } else if ce.is_subclass_of_name(b"splqueue") {
        IT_MODE_FIX
    } else {
        0
    };
    Extra::Native(Box::new(RefCell::new(DllData {
        items: VecDeque::new(),
        next_id: 0,
        flags,
        cur: None,
        pos: 0,
    })))
}

pub(crate) fn is_dll(o: &ZObj) -> bool {
    o.native::<RefCell<DllData>, ()>(|_| ()).is_some()
}

pub(crate) fn with_dll<R>(o: &ZObj, f: impl FnOnce(&mut DllData) -> R) -> Option<R> {
    o.native::<RefCell<DllData>, R>(|c| f(&mut c.borrow_mut()))
}

/// `spl_dllist_object_clone`: a copied list whose cursor restarts at the head.
pub(crate) fn clone_data(o: &ZObj) -> Option<Extra> {
    let d = with_dll(o, |d| DllData {
        items: d.items.clone(),
        next_id: d.next_id,
        flags: d.flags,
        cur: d.items.front().map(|(i, _)| *i),
        pos: 0,
    })?;
    Some(Extra::Native(Box::new(RefCell::new(d))))
}

fn this_dll(vm: &Vm) -> Option<ZObj> {
    let o = this_obj(vm)?;
    is_dll(&o).then_some(o)
}

/// True when `ce` still uses the native iterator. `zend_implement_iterator`
/// switches to the user-iterator protocol as soon as a subclass overrides any
/// of the five Iterator methods.
pub(crate) fn native_iter(ce: &ClassEntry) -> bool {
    if !ce.is_subclass_of_name(b"spldoublylinkedlist") {
        return false;
    }
    [&b"rewind"[..], b"valid", b"current", b"key", b"next"]
        .iter()
        .all(|n| {
            ce.methods.get(*n).and_then(|f| f.scope).is_some_and(|id| {
                crate::class::class_by_id(id).lcname.as_bytes() == b"spldoublylinkedlist"
            })
        })
}

/// Iterator state after `rewind()`; `None` when the list is empty.
pub(crate) fn iter_start(o: &ZObj) -> Option<(Option<u64>, i64, i64)> {
    with_dll(o, |d| {
        let (mut cur, mut pos) = (None, 0);
        let f = d.flags;
        rewind_state(d, &mut cur, &mut pos, f);
        (cur, pos, f)
    })
}

pub(crate) fn advance(o: &ZObj, cur: &mut Option<u64>, pos: &mut i64, flags: i64) {
    with_dll(o, |d| advance_state(d, cur, pos, flags));
}

pub(crate) fn value_of(o: &ZObj, id: u64) -> Option<Zval> {
    with_dll(o, |d| d.index_of(id).map(|i| d.items[i].1.deref()))?
}

// ---- methods --------------------------------------------------------------------------------

fn push(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let v = arg(args, 0);
    if let Some(o) = this_dll(vm) {
        with_dll(&o, |d| d.push(v));
    }
    Zval::Null
}

fn unshift(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let v = arg(args, 0);
    if let Some(o) = this_dll(vm) {
        with_dll(&o, |d| {
            let id = d.next_id;
            d.next_id += 1;
            d.items.push_front((id, v));
        });
    }
    Zval::Null
}

fn pop(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_dll(vm) else {
        return Zval::Null;
    };
    match with_dll(&o, |d| d.items.pop_back().map(|(_, v)| v.deref())).flatten() {
        Some(v) => v,
        None => {
            vm.throw_error("RuntimeException", "Can't pop from an empty datastructure");
            Zval::Null
        }
    }
}

fn shift(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_dll(vm) else {
        return Zval::Null;
    };
    match with_dll(&o, |d| d.items.pop_front().map(|(_, v)| v.deref())).flatten() {
        Some(v) => v,
        None => {
            vm.throw_error(
                "RuntimeException",
                "Can't shift from an empty datastructure",
            );
            Zval::Null
        }
    }
}

fn top(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_dll(vm) else {
        return Zval::Null;
    };
    match with_dll(&o, |d| d.items.back().map(|(_, v)| v.deref())).flatten() {
        Some(v) => v,
        None => {
            vm.throw_error("RuntimeException", "Can't peek at an empty datastructure");
            Zval::Null
        }
    }
}

fn bottom(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_dll(vm) else {
        return Zval::Null;
    };
    match with_dll(&o, |d| d.items.front().map(|(_, v)| v.deref())).flatten() {
        Some(v) => v,
        None => {
            vm.throw_error("RuntimeException", "Can't peek at an empty datastructure");
            Zval::Null
        }
    }
}

fn count(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_dll(vm) else {
        return Zval::Long(0);
    };
    Zval::Long(with_dll(&o, |d| d.items.len() as i64).unwrap_or(0))
}

fn is_empty(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_dll(vm) else {
        return Zval::Bool(true);
    };
    // count_elements(): an overridden count() decides
    let n = vm
        .call_method_by_name(&Zval::Obj(o), b"count", vec![])
        .map(|v| crate::vm::ops::to_long(&v))
        .unwrap_or(0);
    Zval::Bool(n == 0)
}

fn set_iterator_mode(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let value = crate::vm::ops::to_long(&arg(args, 0));
    let Some(o) = this_dll(vm) else {
        return Zval::Long(0);
    };
    let r = with_dll(&o, |d| {
        if d.flags & IT_MODE_FIX != 0 && (d.flags & IT_MODE_LIFO) != (value & IT_MODE_LIFO) {
            return None;
        }
        d.flags = (value & IT_MODE_MASK) | (d.flags & IT_MODE_FIX);
        Some(d.flags)
    });
    match r.flatten() {
        Some(f) => Zval::Long(f),
        None => {
            vm.throw_error(
                "RuntimeException",
                "Iterators' LIFO/FIFO modes for SplStack/SplQueue objects are frozen",
            );
            Zval::Null
        }
    }
}

fn get_iterator_mode(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_dll(vm) else {
        return Zval::Long(0);
    };
    Zval::Long(with_dll(&o, |d| d.flags).unwrap_or(0))
}

fn offset_exists(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let index = crate::vm::ops::to_long(&arg(args, 0));
    let Some(o) = this_dll(vm) else {
        return Zval::Bool(false);
    };
    Zval::Bool(with_dll(&o, |d| index >= 0 && index < d.items.len() as i64).unwrap_or(false))
}

fn offset_get(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let index = crate::vm::ops::to_long(&arg(args, 0));
    let Some(o) = this_dll(vm) else {
        return Zval::Null;
    };
    let v = with_dll(&o, |d| {
        if index < 0 || index >= d.items.len() as i64 {
            return None;
        }
        Some(d.items[d.phys(index)].1.deref())
    });
    match v.flatten() {
        Some(v) => v,
        None => {
            vm.arg_error("OutOfRangeException", 1, "is out of range");
            Zval::Null
        }
    }
}

fn offset_set(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let index = arg(args, 0);
    let value = arg(args, 1);
    let Some(o) = this_dll(vm) else {
        return Zval::Null;
    };
    if matches!(index, Zval::Null) {
        with_dll(&o, |d| d.push(value));
        return Zval::Null;
    }
    let index = crate::vm::ops::to_long(&index);
    let ok = with_dll(&o, |d| {
        if index < 0 || index >= d.items.len() as i64 {
            return false;
        }
        let i = d.phys(index);
        d.items[i].1 = value;
        true
    });
    if !ok.unwrap_or(false) {
        vm.arg_error("OutOfRangeException", 1, "is out of range");
    }
    Zval::Null
}

fn offset_unset(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let index = crate::vm::ops::to_long(&arg(args, 0));
    let Some(o) = this_dll(vm) else {
        return Zval::Null;
    };
    let ok = with_dll(&o, |d| {
        if index < 0 || index >= d.items.len() as i64 {
            return false;
        }
        let i = d.phys(index);
        let (id, _) = d.items.remove(i).unwrap();
        // `if (intern->traverse_pointer == element)` invalidates the cursor
        if d.cur == Some(id) {
            d.cur = None;
        }
        true
    });
    if !ok.unwrap_or(false) {
        vm.arg_error("OutOfRangeException", 1, "is out of range");
    }
    Zval::Null
}

fn add(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let index = crate::vm::ops::to_long(&arg(args, 0));
    let value = arg(args, 1);
    let Some(o) = this_dll(vm) else {
        return Zval::Null;
    };
    let ok = with_dll(&o, |d| {
        let n = d.items.len() as i64;
        if index < 0 || index > n {
            return false;
        }
        if index == n {
            d.push(value);
        } else {
            let i = d.phys(index);
            let id = d.next_id;
            d.next_id += 1;
            d.items.insert(i, (id, value));
        }
        true
    });
    if !ok.unwrap_or(false) {
        vm.arg_error("OutOfRangeException", 1, "is out of range");
    }
    Zval::Null
}

fn rewind(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_dll(vm) else {
        return Zval::Null;
    };
    with_dll(&o, |d| {
        let (mut cur, mut pos) = (None, 0);
        let f = d.flags;
        rewind_state(d, &mut cur, &mut pos, f);
        d.cur = cur;
        d.pos = pos;
    });
    Zval::Null
}

fn current(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_dll(vm) else {
        return Zval::Null;
    };
    with_dll(&o, |d| {
        d.cur
            .and_then(|id| d.index_of(id))
            .map(|i| d.items[i].1.deref())
            .unwrap_or(Zval::Null)
    })
    .unwrap_or(Zval::Null)
}

fn key(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_dll(vm) else {
        return Zval::Long(0);
    };
    Zval::Long(with_dll(&o, |d| d.pos).unwrap_or(0))
}

fn next(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_dll(vm) else {
        return Zval::Null;
    };
    with_dll(&o, |d| {
        let mut cur = d.cur;
        let mut pos = d.pos;
        let f = d.flags;
        advance_state(d, &mut cur, &mut pos, f);
        d.cur = cur;
        d.pos = pos;
    });
    Zval::Null
}

fn prev(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_dll(vm) else {
        return Zval::Null;
    };
    with_dll(&o, |d| {
        let mut cur = d.cur;
        let mut pos = d.pos;
        let f = d.flags ^ IT_MODE_LIFO;
        advance_state(d, &mut cur, &mut pos, f);
        d.cur = cur;
        d.pos = pos;
    });
    Zval::Null
}

fn valid(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_dll(vm) else {
        return Zval::Bool(false);
    };
    Zval::Bool(with_dll(&o, |d| d.cur.is_some()).unwrap_or(false))
}

fn debug_info(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_dll(vm) else {
        return Zval::Arr(ArrayHandle::new(ZArray::new()));
    };
    let mut a = vm.object_to_array(&o, true);
    let (flags, elems) = with_dll(&o, |d| {
        let mut e = ZArray::new();
        for (_, v) in &d.items {
            e.push(v.clone());
        }
        (d.flags, ArrayHandle::new(e))
    })
    .unwrap_or((0, ArrayHandle::new(ZArray::new())));
    a.set(mangled(b"flags"), Zval::Long(flags));
    a.set(mangled(b"dllist"), Zval::Arr(elems));
    Zval::Arr(ArrayHandle::new(a))
}

/// `spl_set_private_debug_info_property(SplDoublyLinkedList, ...)`.
fn mangled(name: &[u8]) -> Key {
    let mut k = vec![0u8];
    k.extend_from_slice(b"SplDoublyLinkedList");
    k.push(0);
    k.extend_from_slice(name);
    Key::Str(ZStr::new(k))
}

fn serialize(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_dll(vm) else {
        return Zval::Null;
    };
    let flags = with_dll(&o, |d| d.flags).unwrap_or(0);
    let s = super::serialize::serialize_seq(vm, |vm, buf| {
        super::serialize::ser_value(vm, buf, &Zval::Long(flags));
        let mut cur = with_dll(&o, |d| d.items.front().map(|(i, _)| *i)).flatten();
        while let Some(id) = cur {
            let Some(i) = with_dll(&o, |d| d.index_of(id)).flatten() else {
                break;
            };
            let v = with_dll(&o, |d| d.items[i].1.clone()).unwrap_or(Zval::Null);
            // Zend takes `next` before serializing: an element freed by the
            // current element's own __serialize() ends the walk.
            let next = with_dll(&o, |d| d.items.get(i + 1).map(|(i, _)| *i)).flatten();
            buf.push(b':');
            super::serialize::ser_value(vm, buf, &v);
            if vm.exception.is_some() || with_dll(&o, |d| d.index_of(id)).flatten().is_none() {
                break;
            }
            cur = next.filter(|n| with_dll(&o, |d| d.index_of(*n)).flatten().is_some());
        }
    });
    Zval::Str(s)
}

fn unserialize(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_dll(vm) else {
        return Zval::Null;
    };
    let data = match arg(args, 0) {
        Zval::Str(s) => s,
        _ => return Zval::Null,
    };
    if data.is_empty() {
        return Zval::Null;
    }
    with_dll(&o, |d| {
        d.items.clear();
        d.cur = None;
        d.pos = 0;
    });
    let mut u = super::serialize::SeqUnser::new(vm, &data);
    let flags = match u.value(vm) {
        Some(Zval::Long(f)) => Some(f),
        _ => None,
    };
    let mut err = flags.is_none();
    if let Some(f) = flags {
        with_dll(&o, |d| d.flags = f as i32 as i64);
        while u.peek() == b':' {
            u.skip();
            let Some(v) = u.value(vm) else {
                err = true;
                break;
            };
            with_dll(&o, |d| d.push(v));
        }
    }
    let at = u.pos();
    u.finish(vm);
    if err || at != data.len() {
        vm.throw_error(
            "UnexpectedValueException",
            format!("Error at offset {at} of {} bytes", data.len()),
        );
    }
    Zval::Null
}

fn php_serialize(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_dll(vm) else {
        return Zval::Null;
    };
    let (flags, elems) = with_dll(&o, |d| {
        let mut e = ZArray::new();
        for (_, v) in &d.items {
            e.push(v.clone());
        }
        (d.flags, ArrayHandle::new(e))
    })
    .unwrap_or((0, ArrayHandle::new(ZArray::new())));
    let members = ArrayHandle::new(vm.object_to_array(&o, false));
    let mut out = ZArray::new();
    out.set(Key::Int(0), Zval::Long(flags));
    out.set(Key::Int(1), Zval::Arr(elems));
    out.set(Key::Int(2), Zval::Arr(members));
    Zval::Arr(ArrayHandle::new(out))
}

fn php_unserialize(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_dll(vm) else {
        return Zval::Null;
    };
    let Zval::Arr(data) = arg(args, 0) else {
        return Zval::Null;
    };
    let (flags, storage, members) = (
        data.query_int(0, Zval::deref),
        data.query_int(1, Zval::deref),
        data.query_int(2, Zval::deref),
    );
    let (Some(Zval::Long(flags)), Some(Zval::Arr(storage)), Some(Zval::Arr(members))) =
        (flags, storage, members)
    else {
        vm.throw_error(
            "UnexpectedValueException",
            "Incomplete or ill-typed serialization data",
        );
        return Zval::Null;
    };
    with_dll(&o, |d| {
        d.flags = flags as i32 as i64;
        for (_, v) in storage.iter() {
            d.push(v.clone());
        }
    });
    load_members(&o, &members);
    Zval::Null
}

/// `object_properties_load`: match the stored (mangled) name, else a public
/// property by plain name, else a dynamic property.
fn load_members(o: &ZObj, members: &ArrayHandle) {
    let ce = o.ce().clone();
    for (k, v) in members.iter() {
        let key = match &*k {
            Key::Str(s) => {
                let (_, plain) = crate::vm::objects::unmangle(s.as_bytes());
                if let Some(info) = ce.slots.iter().find(|p| {
                    crate::vm::objects::mangle_prop_name(p).as_bytes() == s.as_bytes()
                        || (p.flags & crate::func::acc::PUBLIC != 0 && p.name.as_bytes() == plain)
                }) {
                    o.props.borrow_mut()[info.slot as usize] = v.clone();
                    continue;
                }
                Key::Str(s.clone())
            }
            Key::Int(i) => Key::Str(ZStr::from(i.to_string().as_str())),
        };
        let mut d = o.dyn_props.borrow_mut();
        d.get_or_insert_with(|| BoxArray::new(ZArray::new()))
            .set(key, v.clone());
    }
}

const DLLIST_METHODS: &[(&str, crate::func::BuiltinFn)] = &[
    ("add", add),
    ("pop", pop),
    ("shift", shift),
    ("push", push),
    ("unshift", unshift),
    ("top", top),
    ("bottom", bottom),
    ("__debuginfo", debug_info),
    ("count", count),
    ("isempty", is_empty),
    ("setiteratormode", set_iterator_mode),
    ("getiteratormode", get_iterator_mode),
    ("offsetexists", offset_exists),
    ("offsetget", offset_get),
    ("offsetset", offset_set),
    ("offsetunset", offset_unset),
    ("rewind", rewind),
    ("current", current),
    ("key", key),
    ("prev", prev),
    ("next", next),
    ("valid", valid),
    ("unserialize", unserialize),
    ("serialize", serialize),
    ("__serialize", php_serialize),
    ("__unserialize", php_unserialize),
];

pub static SPL_DOUBLY_LINKED_LIST: BuiltinClass = BuiltinClass {
    name: "spldoublylinkedlist",
    methods: DLLIST_METHODS,
    create: Some(create),
    no_new: false,
    no_clone: false,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

pub static SPL_QUEUE: BuiltinClass = BuiltinClass {
    name: "splqueue",
    methods: &[("enqueue", push), ("dequeue", shift)],
    create: Some(create),
    no_new: false,
    no_clone: false,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

pub static SPL_STACK: BuiltinClass = BuiltinClass {
    name: "splstack",
    methods: &[],
    create: Some(create),
    no_new: false,
    no_clone: false,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

impl crate::object::NativeData for DllData {
    fn trace(&self, visit: &mut dyn FnMut(&crate::zval::Zval)) {
        self.for_each_zval(visit);
    }
}
