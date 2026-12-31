//! PECL ds 2.0.0: Seq, Map, Set, Heap, Pair and Ds\Key.

mod common;
mod direct;
mod heap;
mod keys;
mod map;
mod pair;
mod seq;
mod set;
mod storage;

use std::rc::Rc;

use crate::array::ZArray;
use crate::builtins::BuiltinClass;
use crate::builtins::classes::ObjectHandlers;
use crate::class::ClassEntry;
use crate::extension::{ClassDefinition, ExtensionDefinition, FunctionDefinition};
use crate::object::{Extra, NativeData, ZObj};
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

use super::ext_kit::{info_rows, required};
use common::*;
use heap::*;
use map::*;
use pair::*;
use seq::*;
use set::*;
use storage::{Heap, Seq, Table};

pub(in crate::builtins::ds) struct SeqData {
    pub seq: Seq,
}
pub(in crate::builtins::ds) struct MapData {
    pub table: Table,
}
pub(in crate::builtins::ds) struct SetData {
    pub table: Table,
}
pub(in crate::builtins::ds) struct HeapData {
    pub heap: Heap,
    pub comparator: Option<Zval>,
}

impl NativeData for SeqData {
    fn trace(&self, visit: &mut dyn FnMut(&Zval)) {
        self.seq.for_each(visit);
    }
}
impl NativeData for MapData {
    fn trace(&self, visit: &mut dyn FnMut(&Zval)) {
        for b in &self.table.buckets {
            if !matches!(b.key, Zval::Undef) {
                visit(&b.key);
                visit(&b.value);
            }
        }
    }
}
impl NativeData for SetData {
    fn trace(&self, visit: &mut dyn FnMut(&Zval)) {
        for b in &self.table.buckets {
            if !matches!(b.key, Zval::Undef) {
                visit(&b.key);
                visit(&b.value);
            }
        }
    }
}
impl NativeData for HeapData {
    fn trace(&self, visit: &mut dyn FnMut(&Zval)) {
        for v in &self.heap.nodes {
            visit(v);
        }
        if let Some(cb) = &self.comparator {
            visit(cb);
        }
    }
}

fn create_seq(_vm: &mut Vm, _ce: &Rc<ClassEntry>) -> Extra {
    Extra::Native(Box::new(SeqData { seq: Seq::new() }))
}
fn create_map(_vm: &mut Vm, _ce: &Rc<ClassEntry>) -> Extra {
    Extra::Native(Box::new(MapData {
        table: Table::new(),
    }))
}
fn create_set(_vm: &mut Vm, _ce: &Rc<ClassEntry>) -> Extra {
    Extra::Native(Box::new(SetData {
        table: Table::new(),
    }))
}
fn create_heap(_vm: &mut Vm, _ce: &Rc<ClassEntry>) -> Extra {
    Extra::Native(Box::new(HeapData {
        heap: Heap::new(),
        comparator: None,
    }))
}

fn clone_seq(_vm: &mut Vm, o: &ZObj) -> Option<Extra> {
    o.native(|d: &mut SeqData| Extra::Native(Box::new(SeqData { seq: d.seq.clone() })))
}
fn clone_map(_vm: &mut Vm, o: &ZObj) -> Option<Extra> {
    o.native(|d: &mut MapData| {
        Extra::Native(Box::new(MapData {
            table: d.table.clone(),
        }))
    })
}
fn clone_set(_vm: &mut Vm, o: &ZObj) -> Option<Extra> {
    o.native(|d: &mut SetData| {
        Extra::Native(Box::new(SetData {
            table: d.table.clone(),
        }))
    })
}
fn clone_heap(_vm: &mut Vm, o: &ZObj) -> Option<Extra> {
    o.native(|d: &mut HeapData| {
        Extra::Native(Box::new(HeapData {
            heap: d.heap.clone(),
            comparator: d.comparator.clone(),
        }))
    })
}

pub(in crate::builtins::ds) fn new_seq(vm: &mut Vm, seq: Seq) -> Zval {
    let Some(ce) = vm.find_class(b"Ds\\Seq") else {
        return Zval::Null;
    };
    let obj = vm.instantiate_raw(&ce);
    obj.native(|d: &mut SeqData| d.seq = seq);
    Zval::Obj(obj)
}
pub(in crate::builtins::ds) fn new_map(vm: &mut Vm, table: Table) -> Zval {
    let Some(ce) = vm.find_class(b"Ds\\Map") else {
        return Zval::Null;
    };
    let obj = vm.instantiate_raw(&ce);
    obj.native(|d: &mut MapData| d.table = table);
    Zval::Obj(obj)
}
pub(in crate::builtins::ds) fn new_set(vm: &mut Vm, table: Table) -> Zval {
    let Some(ce) = vm.find_class(b"Ds\\Set") else {
        return Zval::Null;
    };
    let obj = vm.instantiate_raw(&ce);
    obj.native(|d: &mut SetData| d.table = table);
    Zval::Obj(obj)
}
pub(in crate::builtins::ds) fn new_heap(vm: &mut Vm, heap: Heap, comparator: Option<Zval>) -> Zval {
    let Some(ce) = vm.find_class(b"Ds\\Heap") else {
        return Zval::Null;
    };
    let obj = vm.instantiate_raw(&ce);
    obj.native(|d: &mut HeapData| {
        d.heap = heap;
        d.comparator = comparator;
    });
    Zval::Obj(obj)
}

pub(in crate::builtins::ds) fn new_pair(vm: &mut Vm, key: Zval, value: Zval) -> Zval {
    let Some(ce) = vm.find_class(b"Ds\\Pair") else {
        return Zval::Null;
    };
    let obj = vm.instantiate_raw(&ce);
    if let Some(slot) = obj.props.borrow_mut().get_mut(0) {
        *slot = key;
    }
    if let Some(slot) = obj.props.borrow_mut().get_mut(1) {
        *slot = value;
    }
    obj.set_slot_flag(0, crate::object::SLOT_RO_INIT);
    obj.set_slot_flag(1, crate::object::SLOT_RO_INIT);
    Zval::Obj(obj)
}

fn is_seq(o: &ZObj) -> bool {
    o.native(|_: &mut SeqData| ()).is_some()
}
fn is_map(o: &ZObj) -> bool {
    o.native(|_: &mut MapData| ()).is_some()
}
fn is_set(o: &ZObj) -> bool {
    o.native(|_: &mut SetData| ()).is_some()
}

pub(crate) fn foreach_start(vm: &mut Vm, o: &ZObj) -> Option<ZObj> {
    if is_seq(o) {
        let seq = o.native(|d: &mut SeqData| d.seq.clone())?;
        return match new_seq(vm, seq) {
            Zval::Obj(c) => Some(c),
            _ => None,
        };
    }
    if is_map(o) {
        let table = o.native(|d: &mut MapData| d.table.clone())?;
        return match new_map(vm, table) {
            Zval::Obj(c) => Some(c),
            _ => None,
        };
    }
    if is_set(o) {
        let table = o.native(|d: &mut SetData| d.table.clone())?;
        return match new_set(vm, table) {
            Zval::Obj(c) => Some(c),
            _ => None,
        };
    }
    if o.native(|_: &mut HeapData| ()).is_some() {
        let (heap, comparator) = o
            .native(|d: &mut HeapData| (d.heap.clone(), d.comparator.clone()))
            .unwrap_or_else(|| (Heap::new(), None));
        return match new_heap(vm, heap, comparator) {
            Zval::Obj(c) => Some(c),
            _ => None,
        };
    }
    None
}

pub(crate) fn foreach_at(vm: &mut Vm, o: &ZObj, pos: usize) -> Option<(Zval, Zval)> {
    if is_seq(o) {
        return o
            .native(|d: &mut SeqData| d.seq.get_cloned(pos).map(|v| (Zval::Long(pos as i64), v)))
            .flatten();
    }
    if is_map(o) {
        return o.native(|d: &mut MapData| d.table.get_at(pos)).flatten();
    }
    if is_set(o) {
        return o
            .native(|d: &mut SetData| {
                d.table
                    .get_at(pos)
                    .map(|(k, _)| (Zval::Long(pos as i64), k))
            })
            .flatten();
    }
    if o.native(|_: &mut HeapData| ()).is_some() {
        if o.native(|d: &mut HeapData| d.heap.is_empty())
            .unwrap_or(true)
        {
            return None;
        }
        let v = common::heap_pop_public(vm, o)?;
        return Some((Zval::Long(pos as i64), v));
    }
    None
}

fn integer_index(vm: &mut Vm, d: &Zval) -> Option<i64> {
    match d.deref() {
        Zval::Long(n) => Some(n),
        other => {
            vm.throw_error(
                "TypeError",
                format!("Index must be of type integer, {} given", other.type_name()),
            );
            None
        }
    }
}

pub(crate) fn dim_read(vm: &mut Vm, o: &ZObj, d: &Zval, is: bool) -> Option<Zval> {
    if is_seq(o) {
        let Some(index) = integer_index(vm, d) else {
            return Some(Zval::Undef);
        };
        let size = o.native(|d: &mut SeqData| d.seq.len()).unwrap_or(0);
        if index < 0 || index as usize >= size {
            if is {
                return Some(Zval::Undef);
            }
            if size == 0 {
                vm.throw_error(
                    "OutOfRangeException",
                    format!("Index out of range: {index}"),
                );
            } else {
                vm.throw_error(
                    "OutOfRangeException",
                    format!(
                        "Index out of range: {index}, expected 0 <= x <= {}",
                        size - 1
                    ),
                );
            }
            return Some(Zval::Undef);
        }
        return o
            .native(|data: &mut SeqData| data.seq.get_cloned(index as usize))
            .flatten();
    }
    if is_map(o) {
        let found = keys::find_index(vm, o, d, true);
        if vm.exception.is_some() {
            return Some(Zval::Undef);
        }
        if let Some(i) = found {
            return o
                .native(|data: &mut MapData| data.table.value_at_physical(i))
                .flatten();
        }
        if is {
            return Some(Zval::Undef);
        }
        vm.throw_error("OutOfBoundsException", "Key not found");
        return Some(Zval::Undef);
    }
    if is_set(o) {
        let Some(index) = integer_index(vm, d) else {
            return Some(Zval::Undef);
        };
        let size = o.native(|d: &mut SetData| d.table.len()).unwrap_or(0);
        if index < 0 || index as usize >= size {
            if size == 0 {
                vm.throw_error(
                    "OutOfRangeException",
                    format!("Index out of range: {index}"),
                );
            } else {
                vm.throw_error(
                    "OutOfRangeException",
                    format!(
                        "Index out of range: {index}, expected 0 <= x <= {}",
                        size - 1
                    ),
                );
            }
            return Some(Zval::Undef);
        }
        return o
            .native(|data: &mut SetData| data.table.get_at(index as usize).map(|(k, _)| k))
            .flatten();
    }
    None
}

pub(crate) fn dim_read_w(vm: &mut Vm, o: &ZObj, d: Option<&Zval>) -> Option<Zval> {
    if is_seq(o) {
        let Some(d) = d else {
            return dim_read(vm, o, &Zval::Null, false);
        };
        let Some(index) = integer_index(vm, d) else {
            return Some(Zval::Undef);
        };
        let size = o.native(|data: &mut SeqData| data.seq.len()).unwrap_or(0);
        if index < 0 || index as usize >= size {
            let _ = dim_read(vm, o, d, false);
            return Some(Zval::Undef);
        }
        return o
            .native(|data: &mut SeqData| data.seq.value_ref(index as usize))
            .flatten();
    }
    if is_map(o) {
        let Some(d) = d else {
            vm.throw_error(
                "OutOfBoundsException",
                "Array access push syntax is not supported",
            );
            return Some(Zval::Undef);
        };
        let found = keys::find_index(vm, o, d, true);
        if let Some(i) = found {
            return o
                .native(|data: &mut MapData| data.table.value_ref_at_physical(i))
                .flatten();
        }
        vm.throw_error("OutOfBoundsException", "Key not found");
        return Some(Zval::Undef);
    }
    if is_set(o) {
        return Some(Zval::Undef);
    }
    None
}

pub(crate) fn dim_write(vm: &mut Vm, o: &ZObj, d: Option<&Zval>, v: &Zval) -> bool {
    if is_seq(o) {
        match d {
            None => {
                o.native(|data: &mut SeqData| data.seq.push(v.clone()));
            }
            Some(d) => {
                let Some(index) = integer_index(vm, d) else {
                    return true;
                };
                let size = o.native(|data: &mut SeqData| data.seq.len()).unwrap_or(0);
                if index < 0 || index as usize >= size {
                    let _ = dim_read(vm, o, d, false);
                    return true;
                }
                o.native(|data: &mut SeqData| {
                    if let Some(old) = data.seq.set(index as usize, v.clone()) {
                        drop(old);
                    }
                });
            }
        }
        return true;
    }
    if is_map(o) {
        let Some(d) = d else {
            vm.throw_error(
                "OutOfBoundsException",
                "Array access push syntax is not supported",
            );
            return true;
        };
        let found = keys::find_index(vm, o, d, true);
        if vm.exception.is_some() {
            return true;
        }
        let Some(hash) = keys::key_hash(vm, d) else {
            return true;
        };
        o.native(|data: &mut MapData| data.table.put(found, hash, d.deref(), v.clone()));
        return true;
    }
    if is_set(o) {
        if d.is_none() {
            let found = keys::find_index(vm, o, v, false);
            if found.is_none()
                && vm.exception.is_none()
                && let Some(hash) = keys::key_hash(vm, v)
            {
                o.native(|data: &mut SetData| {
                    data.table.put(None, hash, v.clone(), Zval::Bool(true))
                });
            }
        } else {
            vm.throw_error("Error", "Array access by key is not supported");
        }
        return true;
    }
    false
}

pub(crate) fn dim_isset(vm: &mut Vm, o: &ZObj, d: &Zval, empty: bool) -> Option<bool> {
    if is_seq(o) {
        let Zval::Long(index) = d.deref() else {
            return Some(false);
        };
        let exists = o
            .native(|data: &mut SeqData| {
                if index < 0 || index as usize >= data.seq.len() {
                    false
                } else {
                    let v = data.seq.get_cloned(index as usize).unwrap_or(Zval::Null);
                    if empty {
                        vm_truthy_later(&v)
                    } else {
                        !v.is_null()
                    }
                }
            })
            .unwrap_or(false);
        let _ = vm;
        return Some(exists);
    }
    if is_map(o) {
        let found = keys::find_index(vm, o, d, true);
        let Some(i) = found else {
            return Some(false);
        };
        let v = o
            .native(|data: &mut MapData| data.table.value_at_physical(i))
            .flatten()
            .unwrap_or(Zval::Null);
        return Some(if empty {
            crate::vm::ops::truthy(&v)
        } else {
            !v.is_null()
        });
    }
    if is_set(o) {
        vm.throw_error("Error", "Array access by key is not supported");
        return Some(false);
    }
    None
}

fn vm_truthy_later(v: &Zval) -> bool {
    crate::vm::ops::truthy(v)
}

pub(crate) fn dim_unset(vm: &mut Vm, o: &ZObj, d: &Zval) -> bool {
    if is_seq(o) {
        let index = match d.deref() {
            Zval::Long(n) => n,
            other => crate::vm::ops::to_long(&other),
        };
        let size = o.native(|data: &mut SeqData| data.seq.len()).unwrap_or(0);
        if index >= 0 && (index as usize) < size {
            let dropped = o.native(|data: &mut SeqData| data.seq.remove(index as usize));
            drop(dropped);
        }
        return true;
    }
    if is_map(o) {
        if let Some(i) = keys::find_index(vm, o, d, true) {
            let dropped = o.native(|data: &mut MapData| data.table.remove_physical(i));
            drop(dropped);
        }
        return true;
    }
    if is_set(o) {
        vm.throw_error("Error", "Array access by key is not supported");
        return true;
    }
    false
}

fn debug_seq(_vm: &mut Vm, o: &ZObj) -> ZArray {
    let mut a = ZArray::new();
    if let Some(values) = o.native(|d: &mut SeqData| d.seq.snapshot()) {
        for v in values {
            a.push(v);
        }
    }
    a
}
fn debug_set(_vm: &mut Vm, o: &ZObj) -> ZArray {
    let mut a = ZArray::new();
    if let Some(values) = o.native(|d: &mut SetData| d.table.keys()) {
        for v in values {
            a.push(v);
        }
    }
    a
}
fn debug_map(vm: &mut Vm, o: &ZObj) -> ZArray {
    let mut a = ZArray::new();
    if let Some(pairs) = o.native(|d: &mut MapData| d.table.pairs()) {
        for (k, v) in pairs {
            a.push(new_pair(vm, k, v));
        }
    }
    a
}
fn debug_heap(vm: &mut Vm, o: &ZObj) -> ZArray {
    let mut a = ZArray::new();
    for v in common::heap_iter_values(vm, o) {
        a.push(v);
    }
    a
}

fn compare_same(a: &Zval, b: &Zval, pred: fn(&ZObj) -> bool) -> Option<i32> {
    let (Zval::Obj(x), Zval::Obj(y)) = (a.deref(), b.deref()) else {
        return None;
    };
    if pred(&x) && pred(&y) { Some(0) } else { None }
}
fn cmp_seq(_vm: &mut Vm, a: &Zval, b: &Zval) -> Option<i32> {
    compare_same(a, b, is_seq)
}
fn cmp_map(_vm: &mut Vm, a: &Zval, b: &Zval) -> Option<i32> {
    compare_same(a, b, is_map)
}
fn cmp_set(_vm: &mut Vm, a: &Zval, b: &Zval) -> Option<i32> {
    compare_same(a, b, is_set)
}
fn cmp_heap(_vm: &mut Vm, a: &Zval, b: &Zval) -> Option<i32> {
    compare_same(a, b, |o| o.native(|_: &mut HeapData| ()).is_some())
}

fn cast_true(_o: &ZObj) -> bool {
    true
}
fn cast_seq(_o: &ZObj) -> ZStr {
    ZStr::from_slice(b"object(Ds\\Seq)")
}
fn cast_map(_o: &ZObj) -> ZStr {
    ZStr::from_slice(b"object(Ds\\Map)")
}
fn cast_set(_o: &ZObj) -> ZStr {
    ZStr::from_slice(b"object(Ds\\Set)")
}
fn cast_heap(_o: &ZObj) -> ZStr {
    ZStr::from_slice(b"object(Ds\\Heap)")
}
fn cast_pair(_o: &ZObj) -> ZStr {
    ZStr::from_slice(b"object(Ds\\Pair)")
}

fn ser_values(vm: &mut Vm, values: Vec<Zval>) -> Vec<u8> {
    crate::builtins::serialize::serialize_seq(vm, |vm, buf| {
        for v in &values {
            crate::builtins::serialize::ser_value(vm, buf, v);
        }
    })
    .as_bytes()
    .to_vec()
}

fn c_ser_seq(vm: &mut Vm, o: &ZObj) -> Vec<u8> {
    ser_values(
        vm,
        o.native(|d: &mut SeqData| d.seq.snapshot())
            .unwrap_or_default(),
    )
}
fn c_ser_set(vm: &mut Vm, o: &ZObj) -> Vec<u8> {
    ser_values(
        vm,
        o.native(|d: &mut SetData| d.table.keys())
            .unwrap_or_default(),
    )
}
fn c_ser_heap(vm: &mut Vm, o: &ZObj) -> Vec<u8> {
    let values = common::heap_iter_values(vm, o);
    ser_values(vm, values)
}
fn c_ser_map(vm: &mut Vm, o: &ZObj) -> Vec<u8> {
    let pairs = o
        .native(|d: &mut MapData| d.table.pairs())
        .unwrap_or_default();
    crate::builtins::serialize::serialize_seq(vm, |vm, buf| {
        for (k, v) in &pairs {
            crate::builtins::serialize::ser_value(vm, buf, k);
            crate::builtins::serialize::ser_value(vm, buf, v);
        }
    })
    .as_bytes()
    .to_vec()
}

fn c_unser_seq(vm: &mut Vm, o: &ZObj, buf: &[u8]) -> bool {
    let dropped = o.native(|d: &mut SeqData| d.seq.clear());
    drop(dropped);
    let mut u = crate::builtins::serialize::SeqUnser::new(vm, buf);
    let end = buf.len();
    while u.pos() < end {
        let Some(v) = u.value(vm) else {
            u.finish(vm);
            return false;
        };
        o.native(|d: &mut SeqData| d.seq.push(v.deref()));
    }
    u.finish(vm);
    true
}
fn c_unser_set(vm: &mut Vm, o: &ZObj, buf: &[u8]) -> bool {
    let dropped = o.native(|d: &mut SetData| d.table.clear());
    drop(dropped);
    let mut u = crate::builtins::serialize::SeqUnser::new(vm, buf);
    let end = buf.len();
    while u.pos() < end {
        let Some(v) = u.value(vm) else {
            u.finish(vm);
            return false;
        };
        let value = v.deref();
        let found = keys::find_index(vm, o, &value, false);
        if found.is_none()
            && vm.exception.is_none()
            && let Some(hash) = keys::key_hash(vm, &value)
        {
            o.native(|d: &mut SetData| d.table.put(None, hash, value, Zval::Bool(true)));
        }
    }
    u.finish(vm);
    vm.exception.is_none()
}
fn c_unser_map(vm: &mut Vm, o: &ZObj, buf: &[u8]) -> bool {
    let dropped = o.native(|d: &mut MapData| d.table.clear());
    drop(dropped);
    let mut u = crate::builtins::serialize::SeqUnser::new(vm, buf);
    let end = buf.len();
    while u.pos() < end {
        let Some(k) = u.value(vm) else {
            u.finish(vm);
            return false;
        };
        let Some(v) = u.value(vm) else {
            u.finish(vm);
            return false;
        };
        let key = k.deref();
        let value = v.deref();
        let found = keys::find_index(vm, o, &key, true);
        if vm.exception.is_some() {
            u.finish(vm);
            return false;
        }
        if let Some(hash) = keys::key_hash(vm, &key) {
            o.native(|d: &mut MapData| d.table.put(found, hash, key, value));
        } else {
            u.finish(vm);
            return false;
        }
    }
    u.finish(vm);
    true
}
fn c_unser_heap(vm: &mut Vm, o: &ZObj, buf: &[u8]) -> bool {
    let dropped = o.native(|d: &mut HeapData| d.heap.clear());
    drop(dropped);
    let mut u = crate::builtins::serialize::SeqUnser::new(vm, buf);
    let end = buf.len();
    while u.pos() < end {
        let Some(v) = u.value(vm) else {
            u.finish(vm);
            return false;
        };
        common::heap_push_public(vm, o, v.deref());
        if vm.exception.is_some() {
            u.finish(vm);
            return false;
        }
    }
    u.finish(vm);
    true
}

static SEQ: BuiltinClass = BuiltinClass {
    name: "ds\\seq",
    methods: &[
        ("__construct", seq_construct),
        ("allocate", seq_allocate),
        ("apply", seq_apply),
        ("capacity", seq_capacity),
        ("clear", seq_clear),
        ("contains", seq_contains),
        ("copy", seq_copy),
        ("count", seq_count),
        ("filter", seq_filter),
        ("find", seq_find),
        ("first", seq_first),
        ("get", seq_get),
        ("getiterator", seq_get_iterator),
        ("insert", seq_insert),
        ("isempty", seq_is_empty),
        ("join", seq_join),
        ("jsonserialize", seq_json),
        ("last", seq_last),
        ("map", seq_map),
        ("merge", seq_merge),
        ("pop", seq_pop),
        ("push", seq_push),
        ("reduce", seq_reduce),
        ("remove", seq_remove),
        ("reverse", seq_reverse),
        ("reversed", seq_reversed),
        ("rotate", seq_rotate),
        ("set", seq_set),
        ("shift", seq_shift),
        ("slice", seq_slice),
        ("sort", seq_sort),
        ("sorted", seq_sorted),
        ("sum", seq_sum),
        ("toarray", seq_to_array_m),
        ("unshift", seq_unshift),
        ("__serialize", seq_serialize),
        ("__unserialize", seq_unserialize),
        ("offsetexists", seq_offset_exists),
        ("offsetget", seq_offset_get),
        ("offsetset", seq_offset_set),
        ("offsetunset", seq_offset_unset),
    ],
    create: Some(create_seq),
    no_new: false,
    no_clone: false,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

static MAP: BuiltinClass = BuiltinClass {
    name: "ds\\map",
    methods: &[
        ("__construct", map_construct),
        ("allocate", map_allocate),
        ("apply", map_apply),
        ("capacity", map_capacity),
        ("clear", map_clear),
        ("copy", map_copy),
        ("count", map_count),
        ("diff", map_diff),
        ("filter", map_filter),
        ("first", map_first),
        ("get", map_get),
        ("getiterator", map_get_iterator),
        ("haskey", map_has_key),
        ("hasvalue", map_has_value),
        ("intersect", map_intersect),
        ("isempty", map_is_empty),
        ("jsonserialize", map_json),
        ("keys", map_keys),
        ("ksort", map_ksort),
        ("ksorted", map_ksorted),
        ("last", map_last),
        ("map", map_map),
        ("merge", map_merge),
        ("pairs", map_pairs),
        ("put", map_put),
        ("putall", map_put_all_m),
        ("reduce", map_reduce),
        ("remove", map_remove),
        ("reverse", map_reverse),
        ("reversed", map_reversed),
        ("skip", map_skip),
        ("slice", map_slice),
        ("sort", map_sort),
        ("sorted", map_sorted),
        ("sum", map_sum),
        ("toarray", map_to_array_m),
        ("union", map_union),
        ("values", map_values),
        ("xor", map_xor),
        ("__serialize", map_serialize),
        ("__unserialize", map_unserialize),
        ("offsetexists", map_offset_exists),
        ("offsetget", map_offset_get),
        ("offsetset", map_offset_set),
        ("offsetunset", map_offset_unset),
    ],
    create: Some(create_map),
    no_new: false,
    no_clone: false,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

static SET: BuiltinClass = BuiltinClass {
    name: "ds\\set",
    methods: &[
        ("__construct", set_construct),
        ("add", set_add),
        ("allocate", set_allocate),
        ("capacity", set_capacity),
        ("clear", set_clear),
        ("contains", set_contains),
        ("copy", set_copy),
        ("count", set_count),
        ("diff", set_diff),
        ("filter", set_filter),
        ("first", set_first),
        ("get", set_get),
        ("getiterator", set_get_iterator),
        ("intersect", set_intersect),
        ("isempty", set_is_empty),
        ("join", set_join),
        ("jsonserialize", set_json),
        ("last", set_last),
        ("map", set_map),
        ("merge", set_merge),
        ("reduce", set_reduce),
        ("remove", set_remove),
        ("reverse", set_reverse),
        ("reversed", set_reversed),
        ("slice", set_slice),
        ("sort", set_sort),
        ("sorted", set_sorted),
        ("sum", set_sum),
        ("toarray", set_to_array_m),
        ("union", set_union),
        ("xor", set_xor),
        ("__serialize", set_serialize),
        ("__unserialize", set_unserialize),
        ("offsetexists", set_offset_exists),
        ("offsetget", set_offset_get),
        ("offsetset", set_offset_set),
        ("offsetunset", set_offset_unset),
    ],
    create: Some(create_set),
    no_new: false,
    no_clone: false,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

static HEAP: BuiltinClass = BuiltinClass {
    name: "ds\\heap",
    methods: &[
        ("__construct", heap_construct),
        ("allocate", heap_allocate),
        ("capacity", heap_capacity),
        ("clear", heap_clear),
        ("copy", heap_copy),
        ("count", heap_count),
        ("getiterator", heap_get_iterator),
        ("isempty", heap_is_empty),
        ("jsonserialize", heap_json),
        ("peek", heap_peek),
        ("pop", heap_pop),
        ("push", heap_push),
        ("toarray", heap_to_array_m),
        ("__serialize", heap_serialize),
        ("__unserialize", heap_unserialize),
    ],
    create: Some(create_heap),
    no_new: false,
    no_clone: false,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

static PAIR: BuiltinClass = BuiltinClass {
    name: "ds\\pair",
    methods: &[
        ("__construct", pair_construct),
        ("jsonserialize", pair_to_array),
        ("toarray", pair_to_array),
        ("__serialize", pair_to_array),
        ("__unserialize", pair_unserialize),
    ],
    create: None,
    no_new: false,
    no_clone: false,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

static KEY: BuiltinClass = BuiltinClass::new("ds\\key", &[]);

const BY_REF: Option<(&str, &str)> = Some(("Error", "Iterating by reference is not supported"));

static SEQ_HANDLERS: ObjectHandlers = ObjectHandlers {
    direct_methods: direct::SEQ,
    cast_bool: Some(cast_true),
    cast_string: Some(cast_seq),
    compare: Some(cmp_seq),
    debug_info: Some(debug_seq),
    serialize: Some(c_ser_seq),
    unserialize: Some(c_unser_seq),
    dim_read: Some(dim_read),
    dim_read_w: Some(dim_read_w),
    dim_write: Some(dim_write),
    dim_isset: Some(dim_isset),
    dim_unset: Some(dim_unset),
    foreach: Some(crate::builtins::classes::NativeForeach {
        start: foreach_start,
        fetch: foreach_at,
        by_ref: BY_REF,
    }),
    ..ObjectHandlers::NONE
};
static MAP_HANDLERS: ObjectHandlers = ObjectHandlers {
    direct_methods: direct::MAP,
    cast_bool: Some(cast_true),
    cast_string: Some(cast_map),
    compare: Some(cmp_map),
    debug_info: Some(debug_map),
    serialize: Some(c_ser_map),
    unserialize: Some(c_unser_map),
    dim_read: Some(dim_read),
    dim_read_w: Some(dim_read_w),
    dim_write: Some(dim_write),
    dim_isset: Some(dim_isset),
    dim_unset: Some(dim_unset),
    foreach: Some(crate::builtins::classes::NativeForeach {
        start: foreach_start,
        fetch: foreach_at,
        by_ref: BY_REF,
    }),
    ..ObjectHandlers::NONE
};
static SET_HANDLERS: ObjectHandlers = ObjectHandlers {
    direct_methods: direct::SET,
    cast_bool: Some(cast_true),
    cast_string: Some(cast_set),
    compare: Some(cmp_set),
    debug_info: Some(debug_set),
    serialize: Some(c_ser_set),
    unserialize: Some(c_unser_set),
    dim_read: Some(dim_read),
    dim_read_w: Some(dim_read_w),
    dim_write: Some(dim_write),
    dim_isset: Some(dim_isset),
    dim_unset: Some(dim_unset),
    foreach: Some(crate::builtins::classes::NativeForeach {
        start: foreach_start,
        fetch: foreach_at,
        by_ref: BY_REF,
    }),
    ..ObjectHandlers::NONE
};
static HEAP_HANDLERS: ObjectHandlers = ObjectHandlers {
    direct_methods: direct::HEAP,
    cast_bool: Some(cast_true),
    cast_string: Some(cast_heap),
    compare: Some(cmp_heap),
    debug_info: Some(debug_heap),
    serialize: Some(c_ser_heap),
    unserialize: Some(c_unser_heap),
    foreach: Some(crate::builtins::classes::NativeForeach {
        start: foreach_start,
        fetch: foreach_at,
        by_ref: BY_REF,
    }),
    ..ObjectHandlers::NONE
};
static PAIR_HANDLERS: ObjectHandlers = ObjectHandlers {
    cast_bool: Some(cast_true),
    cast_string: Some(cast_pair),
    ..ObjectHandlers::NONE
};

static CLASSES: &[ClassDefinition] = &[
    ClassDefinition {
        name: "Ds\\Key",
        declaration: "namespace Ds; interface Key { public function equals($other): bool; public function hash(); }",
        handlers: &KEY,
        clone: None,
    },
    ClassDefinition {
        name: "Ds\\Pair",
        declaration: r#"namespace Ds; /** @strict-properties */ final readonly class Pair implements \JsonSerializable {
            public mixed $key; public mixed $value;
            public function __construct($key, $value) {}
            public function jsonSerialize(): array {}
            public function toArray(): array {}
            public function __serialize(): array {}
            public function __unserialize(array $data): void {}
        }"#,
        handlers: &PAIR,
        clone: None,
    },
    ClassDefinition {
        name: "Ds\\Seq",
        declaration: r#"namespace Ds; /** @strict-properties */ final class Seq implements \Countable, \IteratorAggregate, \JsonSerializable, \ArrayAccess {
            public const MIN_CAPACITY = 8;
            public function __construct($values = []) {}
            public function allocate(int $capacity): void {}
            public function apply(callable $callback): void {}
            public function capacity(): int {}
            public function clear(): void {}
            public function contains(...$values): bool {}
            public function copy(): Seq {}
            public function count(): int {}
            public function filter(?callable $callback = null): Seq {}
            public function find($value) {}
            public function first() {}
            public function getIterator(): \Traversable {}
            public function get(int $index) {}
            public function insert(int $index, ...$values): void {}
            public function isEmpty(): bool {}
            public function join(string $glue = ""): string {}
            public function jsonSerialize(): array {}
            public function last() {}
            public function map(callable $callback): Seq {}
            public function merge($values): Seq {}
            public function pop() {}
            public function push(...$values): void {}
            public function reduce(callable $callback, $initial = null) {}
            public function remove(int $index) {}
            public function reverse(): void {}
            public function reversed(): Seq {}
            public function rotate(int $rotations): void {}
            public function set(int $index, $value): void {}
            public function shift() {}
            public function slice(int $index, $length = null): Seq {}
            public function sort(?callable $comparator = null): void {}
            public function sorted(?callable $comparator = null): Seq {}
            public function sum() {}
            public function toArray(): array {}
            public function unshift(...$values): void {}
            public function __serialize(): array {}
            public function __unserialize(array $data): void {}
            public function offsetExists(mixed $offset): bool {}
            public function offsetGet(mixed $offset): mixed {}
            public function offsetSet(mixed $offset, mixed $value): void {}
            public function offsetUnset(mixed $offset): void {}
        }"#,
        handlers: &SEQ,
        clone: Some(clone_seq),
    },
    ClassDefinition {
        name: "Ds\\Map",
        declaration: r#"namespace Ds; /** @strict-properties */ final class Map implements \Countable, \IteratorAggregate, \JsonSerializable, \ArrayAccess {
            public const MIN_CAPACITY = 8;
            public function __construct($values = []) {}
            public function allocate(int $capacity): void {}
            public function apply(callable $callback): void {}
            public function capacity(): int {}
            public function clear(): void {}
            public function copy(): Map {}
            public function count(): int {}
            public function diff(Map $map): Map {}
            public function filter(?callable $callback = null): Map {}
            public function first(): Pair {}
            public function get($key, $default = null) {}
            public function getIterator(): \Traversable {}
            public function hasKey($key): bool {}
            public function hasValue($value): bool {}
            public function intersect(Map $map): Map {}
            public function isEmpty(): bool {}
            public function jsonSerialize(): mixed {}
            public function keys(): Set {}
            public function ksort(?callable $comparator = null): void {}
            public function ksorted(?callable $comparator = null): Map {}
            public function last(): Pair {}
            public function map(callable $callback): Map {}
            public function merge($values): Map {}
            public function pairs(): Seq {}
            public function put($key, $value): void {}
            public function putAll($values): void {}
            public function reduce(callable $callback, $initial = null) {}
            public function remove($key, $default = null) {}
            public function reverse(): void {}
            public function reversed(): Map {}
            public function skip(int $position): Pair {}
            public function slice(int $index, $length = null): Map {}
            public function sort(?callable $comparator = null): void {}
            public function sorted(?callable $comparator = null): Map {}
            public function sum() {}
            public function toArray(): array {}
            public function union(Map $map): Map {}
            public function values(): Seq {}
            public function xor(Map $map): Map {}
            public function __serialize(): array {}
            public function __unserialize(array $data): void {}
            public function offsetExists(mixed $offset): bool {}
            public function offsetGet(mixed $offset): mixed {}
            public function offsetSet(mixed $offset, mixed $value): void {}
            public function offsetUnset(mixed $offset): void {}
        }"#,
        handlers: &MAP,
        clone: Some(clone_map),
    },
    ClassDefinition {
        name: "Ds\\Set",
        declaration: r#"namespace Ds; /** @strict-properties */ final class Set implements \Countable, \IteratorAggregate, \JsonSerializable, \ArrayAccess {
            public const MIN_CAPACITY = 8;
            public function __construct($values = []) {}
            public function add(...$values): void {}
            public function allocate(int $capacity): void {}
            public function capacity(): int {}
            public function clear(): void {}
            public function contains(...$values): bool {}
            public function copy(): Set {}
            public function count(): int {}
            public function diff(Set $set): Set {}
            public function filter(?callable $callback = null): Set {}
            public function first() {}
            public function get(int $index) {}
            public function getIterator(): \Traversable {}
            public function intersect(Set $set): Set {}
            public function isEmpty(): bool {}
            public function join(string $glue = ""): string {}
            public function jsonSerialize(): array {}
            public function last() {}
            public function map(callable $callback): Set {}
            public function merge($values): Set {}
            public function reduce(callable $callback, $initial = null) {}
            public function remove(...$values): void {}
            public function reverse(): void {}
            public function reversed(): Set {}
            public function slice(int $index, $length = null): Set {}
            public function sort(?callable $comparator = null): void {}
            public function sorted(?callable $comparator = null): Set {}
            public function sum() {}
            public function toArray(): array {}
            public function union(Set $set): Set {}
            public function xor(Set $set): Set {}
            public function __serialize(): array {}
            public function __unserialize(array $data): void {}
            public function offsetExists(mixed $offset): bool {}
            public function offsetGet(mixed $offset): mixed {}
            public function offsetSet(mixed $offset, mixed $value): void {}
            public function offsetUnset(mixed $offset): void {}
        }"#,
        handlers: &SET,
        clone: Some(clone_set),
    },
    ClassDefinition {
        name: "Ds\\Heap",
        declaration: r#"namespace Ds; /** @strict-properties */ final class Heap implements \Countable, \IteratorAggregate, \JsonSerializable {
            public const MIN_CAPACITY = 8;
            public function __construct($values = [], ?callable $comparator = null) {}
            public function allocate(int $capacity): void {}
            public function capacity(): int {}
            public function clear(): void {}
            public function copy(): Heap {}
            public function count(): int {}
            public function getIterator(): \Traversable {}
            public function isEmpty(): bool {}
            public function jsonSerialize(): array {}
            public function peek() {}
            public function pop() {}
            public function push(...$values): void {}
            public function toArray(): array {}
            public function __serialize(): array {}
            public function __unserialize(array $data): void {}
        }"#,
        handlers: &HEAP,
        clone: Some(clone_heap),
    },
];

static FUNCTIONS: &[FunctionDefinition] = ext_functions! {
    Ds::seq "($values = [])" => fn_seq,
    Ds::map "($values = [])" => fn_map,
    Ds::set "($values = [])" => fn_set,
    Ds::heap "($values = [], ?callable $comparator = null)" => fn_heap,
};

static OBJECT_HANDLERS: &[(&BuiltinClass, &ObjectHandlers)] = &[
    (&SEQ, &SEQ_HANDLERS),
    (&MAP, &MAP_HANDLERS),
    (&SET, &SET_HANDLERS),
    (&HEAP, &HEAP_HANDLERS),
    (&PAIR, &PAIR_HANDLERS),
];

pub(super) const DEFINITION: ExtensionDefinition = ExtensionDefinition::new("ds")
    .with_info(|_, _| info_rows(&[("ds support", "enabled"), ("ds version", "2.0.0")]))
    .with_version(|| "2.0.0")
    .with_dependencies(&[required("json"), required("spl")])
    .with_functions(FUNCTIONS)
    .with_classes(CLASSES)
    .with_object_handlers(OBJECT_HANDLERS);
