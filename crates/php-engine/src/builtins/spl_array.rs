//! SPL ArrayObject / ArrayIterator (`ext/spl/spl_array.c`).

use crate::args::Arguments as CallArgs;
use crate::array::{ArrayHandle, BoxArray};
use std::cell::{Cell, Ref};
use std::rc::{Rc, Weak};

use super::{BuiltinClass, arg, this_obj};
use crate::array::{Key, ZArray};
use crate::class::ClassEntry;
use crate::object::{Extra, ZObj};
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

pub const SPL_ARRAY_STD_PROP_LIST: i64 = 0x0000_0001;
pub const SPL_ARRAY_ARRAY_AS_PROPS: i64 = 0x0000_0002;
pub const SPL_ARRAY_CHILD_ARRAYS_ONLY: i64 = 0x0000_0004;
const SPL_ARRAY_IS_SELF: i64 = 0x0100_0000;
const SPL_ARRAY_USE_OTHER: i64 = 0x0200_0000;
const SPL_ARRAY_INT_MASK: i64 = 0xFFFF_0000;
const SPL_ARRAY_CLONE_MASK: i64 = 0x0100_FFFF;

const DEFAULT_ITERATOR: &str = "ArrayIterator";

/// `intern->array` owns exactly one backing value. A fresh object can
/// defer allocating its empty table until a caller needs its identity.
#[derive(Clone)]
enum Backing {
    Empty,
    Array(ArrayHandle),
    Object(ZObj),
}

impl Backing {
    fn from_argument(a: ArrayHandle) -> Self {
        // The frame and the dereferenced argument are the only owners
        // when PHP can reuse the input. It may still have writable slots.
        if ArrayHandle::strong_count(&a) == 2 {
            return Self::Array(a);
        }
        Self::duplicate(&a)
    }

    // array_dup retains the append index even on an empty input.
    // Only a mixed table with holes needs a compaction pass.
    fn duplicate(a: &ZArray) -> Self {
        let mut copy = a.clone();
        if copy.used() != copy.len() && !copy.is_packed() {
            copy.compact();
        }
        Self::Array(ArrayHandle::new(copy))
    }
}

pub struct SplArrayData {
    backing: Backing,
    flags: i64,
    iterator_class: Option<Rc<str>>,
    cursor: Cursor,
    /// `nApplyCount`: writes are prohibited while a sort is running
    sorting: u32,
}

impl SplArrayData {
    pub(super) fn init_array(&mut self, array: ZArray) {
        self.backing = Backing::Array(ArrayHandle::new(array));
    }

    fn materialize(&mut self) -> &Backing {
        if matches!(self.backing, Backing::Empty) && self.flags & SPL_ARRAY_IS_SELF == 0 {
            self.init_array(ZArray::new());
        }
        &self.backing
    }

    fn direct_array(&self) -> Option<&ZArray> {
        match &self.backing {
            Backing::Array(a) => Some(a),
            _ => None,
        }
    }

    fn backing_object(&self) -> Option<&ZObj> {
        match &self.backing {
            Backing::Object(o) => Some(o),
            _ => None,
        }
    }

    /// `spl_array_get_gc`: the backing store is the only collectable value.
    pub(crate) fn for_each_zval(&self, mut f: impl FnMut(&Zval)) {
        match &self.backing {
            Backing::Empty => {}
            Backing::Array(a) => f(&Zval::Arr(a.clone())),
            Backing::Object(o) => f(&Zval::Obj(o.clone())),
        }
    }

    fn set_iterator_class(&mut self, name: &str) {
        self.iterator_class = (name != DEFAULT_ITERATOR).then(|| Rc::from(name));
    }
}

fn create(_vm: &mut Vm, _ce: &Rc<ClassEntry>) -> Extra {
    Extra::SplArray(Box::new(SplArrayData {
        backing: Backing::Empty,
        flags: 0,
        iterator_class: None,
        cursor: Cursor::default(),
        sorting: 0,
    }))
}

#[inline]
pub fn with_data<R>(o: &ZObj, f: impl FnOnce(&mut SplArrayData) -> R) -> Option<R> {
    match &mut *o.extra.borrow_mut() {
        Extra::SplArray(data) => Some(f(data)),
        _ => None,
    }
}

#[inline]
fn array_data(extra: &Extra) -> Option<&SplArrayData> {
    match extra {
        Extra::SplArray(data) => Some(data),
        _ => None,
    }
}

pub fn is_spl_array(o: &ZObj) -> bool {
    array_data(&o.extra.borrow()).is_some()
}

/// `SPL_ARRAY_STD_PROP_LIST`: dump the object's own properties, not the store.
pub(crate) fn std_prop_list(o: &ZObj) -> bool {
    with_data(o, |d| d.flags & SPL_ARRAY_STD_PROP_LIST != 0).unwrap_or(false)
}

/// `nApplyCount > 0`: a sort is in progress, so writes are prohibited.
pub(crate) fn sorting(o: &ZObj) -> bool {
    with_data(o, |d| d.sorting > 0).unwrap_or(false)
}

fn sorting_error(vm: &mut Vm) {
    vm.plain_error("Modification of ArrayObject during sorting is prohibited");
}

// ---- the backing store ----------------------------------------------------------------------

/// Where `spl_array_get_hash_table` points.
enum Store {
    /// an array owned by that object
    Arr(ZObj, ArrayHandle),
    /// the object's property table
    Obj(ZObj),
}

fn store(o: &ZObj) -> Store {
    // A chain of cloned iterators can be arbitrarily deep. Release each
    // native borrow before following the next owner's live backing store.
    let mut current;
    let mut owner = o;
    loop {
        let Some((backing, flags)) = with_data(owner, |d| (d.materialize().clone(), d.flags))
        else {
            return Store::Arr(owner.clone(), ArrayHandle::new(ZArray::new()));
        };
        if flags & SPL_ARRAY_IS_SELF != 0 {
            return Store::Obj(owner.clone());
        }
        match backing {
            Backing::Empty => unreachable!("a direct table was materialized"),
            Backing::Array(a) => return Store::Arr(owner.clone(), a),
            Backing::Object(b) if flags & SPL_ARRAY_USE_OTHER != 0 => {
                current = b;
                owner = &current;
            }
            // init_store already initialized a lazy property table.
            Backing::Object(b) => return Store::Obj(super::lazy::unwrap_instance(b)),
        }
    }
}

/// `spl_array_get_hash_table_ptr`: an object store is realized before its
/// properties are read, so an uninitialized lazy proxy is initialized here
/// (the only part of the store lookup that needs the `Vm`).
pub(crate) fn init_store(vm: &mut Vm, o: &ZObj) {
    let Some(back) = with_data(o, |d| d.backing_object().cloned()).flatten() else {
        return;
    };
    if super::lazy::must_init(&back) {
        super::lazy::init_lazy(vm, &back);
    }
}

/// `this` as an SPL array with its backing store initialized.
fn this_spl(vm: &mut Vm) -> Option<ZObj> {
    let o = this_obj(vm)?;
    init_store(vm, &o);
    Some(o)
}

/// An object's property table: mangled declared names first, then dynamics.
fn obj_table(obj: &ZObj) -> ZArray {
    let mut a = ZArray::new();
    let props = obj.props.borrow();
    for info in &obj.ce().slots {
        let v = &props[info.slot as usize];
        if v.is_undef() {
            continue;
        }
        a.set(
            Key::Str(crate::vm::objects::mangle_prop_name(info)),
            v.clone(),
        );
    }
    drop(props);
    if let Some(d) = obj.dyn_props.borrow().as_ref() {
        for (k, v) in d.iter() {
            a.set(k.clone(), v.clone());
        }
    }
    a
}

/// Write a sorted store back into `obj`'s property table: the values stay in
/// their slots, but the table order (`prop_order`) becomes `entries`' order, so
/// var_dump/foreach/serialize see the sorted sequence (spl_array_method sorts
/// `std.properties` itself). Keys not in the table are dropped, as the sort
/// moved the table entries around rather than the slots.
///
/// shortcut: `prop_order` is a snapshot, so a later unset+re-add keeps the
/// old position where PHP would move the key to the end; upgrade if a test
/// needs it.
fn write_back(obj: &ZObj, entries: &[(Key, Zval)]) {
    let mut dyn_props = ZArray::new();
    let mut order = Vec::with_capacity(entries.len());
    for (k, v) in entries {
        if let Some(i) = obj_slot(obj, k) {
            obj.props.borrow_mut()[i] = v.clone();
            obj.clear_slot_flag(i, crate::object::SLOT_UNSET);
        } else {
            dyn_props.set(k.clone(), v.clone());
        }
        order.push(k.clone());
    }
    *obj.dyn_props.borrow_mut() = (!dyn_props.is_empty()).then(|| BoxArray::new(dyn_props));
    obj.cold
        .borrow_mut()
        .get_or_insert_with(|| Box::new(crate::object::ObjectCold::default()))
        .prop_order = Some(order);
}

/// `spl_array_skip_protected`: private/protected entries are not visible.
fn visible(k: &Key) -> bool {
    match k {
        Key::Str(s) => s.as_bytes().first() != Some(&0),
        Key::Int(_) => true,
    }
}

/// `spl_array_get_hash_table` as an array (a copy when the store is an object).
pub(crate) fn store_array(o: &ZObj) -> ArrayHandle {
    match store(o) {
        Store::Arr(_, a) => a,
        Store::Obj(obj) => ArrayHandle::new(obj_table(&obj)),
    }
}

/// `getArrayCopy` and `exchangeArray` explicitly duplicate the HashTable;
/// unlike `__serialize`, their return value is not a live backing-table alias.
fn store_copy(o: &ZObj) -> ZArray {
    match store(o) {
        Store::Arr(_, a) => (*a).clone(),
        Store::Obj(obj) => obj_table(&obj),
    }
}

/// `proptable_to_symtable`: numeric-string keys become int keys.
pub(crate) fn store_symtable(o: &ZObj) -> ZArray {
    match store(o) {
        Store::Arr(_, a) => (*a).clone(),
        Store::Obj(obj) => {
            let mut a = ZArray::new();
            for (k, v) in obj_table(&obj).iter() {
                let k = match &*k {
                    Key::Str(s) => Key::from_zstr(s),
                    k => k.clone(),
                };
                a.set(k, v.clone());
            }
            a
        }
    }
}

/// `intern->array` as a zval, unresolved (used by `__debugInfo`/`__serialize`).
fn back_zval(o: &ZObj) -> Zval {
    with_data(o, |d| match d.materialize() {
        Backing::Empty => Zval::Null,
        Backing::Object(b) => Zval::Obj(b.clone()),
        Backing::Array(a) => Zval::Arr(a.native_alias()),
    })
    .unwrap_or(Zval::Null)
}

fn obj_slot(obj: &ZObj, key: &Key) -> Option<usize> {
    let Key::Str(s) = key else { return None };
    let ce = obj.ce();
    ce.slots
        .iter()
        .find(|p| crate::vm::objects::mangle_prop_name(p).as_bytes() == s.as_bytes())
        .map(|p| p.slot as usize)
}

fn obj_get(obj: &ZObj, key: &Key) -> Option<Zval> {
    if let Some(i) = obj_slot(obj, key) {
        let v = &obj.props.borrow()[i];
        return (!v.is_undef()).then(|| v.clone());
    }
    obj.dyn_props
        .borrow()
        .as_ref()
        .and_then(|d| d.query(key, Zval::clone))
}

fn obj_set(obj: &ZObj, key: &Key, v: Zval) {
    if let Some(i) = obj_slot(obj, key) {
        obj.props.borrow_mut()[i] = v;
        obj.clear_slot_flag(i, crate::object::SLOT_UNSET);
        return;
    }
    let mut d = obj.dyn_props.borrow_mut();
    d.get_or_insert_with(|| BoxArray::new(ZArray::new()))
        .set(key.clone(), v);
}

fn obj_unset(obj: &ZObj, key: &Key) {
    if let Some(i) = obj_slot(obj, key) {
        let old = std::mem::take(&mut obj.props.borrow_mut()[i]);
        obj.set_slot_flag(i, crate::object::SLOT_UNSET);
        obj.set_flag(crate::object::oflags::HAS_UNSET_PROP);
        // spl_array_unset_dimension_ex clears the indirect slot and marks the
        // rebuilt table empty before the value's destructor runs
        if !old.is_undef() && obj.flags() & crate::object::oflags::PROPS_REBUILT != 0 {
            obj.set_flag(crate::object::oflags::PROPS_EMPTY_IND);
        }
        drop(old);
        return;
    }
    if let Some(d) = obj.dyn_props.borrow_mut().as_mut() {
        d.remove(key);
    }
}

/// `spl_array_get_hash_table_ptr`: an object backing store initializes when
/// lazy, and a proxy's real instance replaces it (`lazy_object_init`).
/// Returns the object whose properties are the table, or None when the
/// initializer threw (the caller then sees the empty sentinel array).
fn resolve_store_back(vm: &mut Vm, obj: &ZObj) -> Option<ZObj> {
    if !crate::builtins::lazy::must_init(obj) {
        return Some(obj.clone());
    }
    crate::builtins::lazy::init_lazy(vm, obj)
}

/// `spl_array_get_hash_table` lookup, initializing a lazy backing object.
pub(crate) fn store_get_vm(vm: &mut Vm, o: &ZObj, key: &Key) -> Option<Zval> {
    // A direct read needs neither a temporary store owner nor a writable
    // table. Preserve the general path's first GC root registration.
    if o.gc_idx.get() != 0
        && let Some(a) = array_data(&o.extra.borrow()).and_then(SplArrayData::direct_array)
    {
        return a.query(key, crate::kernel::vec::clone_slot);
    }
    match store(o) {
        Store::Arr(_, a) => a.query(key, Zval::clone),
        Store::Obj(obj) => resolve_store_back(vm, &obj)
            .as_ref()
            .and_then(|obj| obj_get(obj, key)),
    }
}

/// Project a plain offset without allocating a Key or exposing the private
/// table to a writer. A missing bucket is distinct from a coercion or an
/// indirect store, which must go through hash_key and the full store path.
#[inline]
fn direct_offset<R>(o: &ZObj, offset: &Zval, read: impl FnOnce(&Zval) -> R) -> Option<Option<R>> {
    if o.gc_idx.get() == 0 {
        return None;
    }
    let extra = o.extra.borrow();
    let array = array_data(&extra)?.direct_array()?;
    match offset {
        Zval::Long(i) => Some(array.query_int(*i, read)),
        Zval::Str(s) => Some(array.query_string_offset(s, read)),
        _ => None,
    }
}

/// Only array-backed iterators use bucket positions. An object's visible
/// properties still use an ordinal because its property table is rebuilt.
// Keep a direct tag so the common local fetch only tests one byte,
// without decoding a niche in the shared registration's vector.
#[derive(Default)]
#[repr(u8)]
enum Cursor {
    Local(Cell<usize>),
    // Bucket zero is a real position, even after its deletion.
    #[default]
    Uninitialized,
    Shared(SharedCursor),
}

/// Only registration or a compaction that retains positions requires a
/// stable cell. Registering a view need not initialize the owner's cursor.
struct SharedCursor {
    position: Rc<Cell<usize>>,
    initialized: bool,
    owner: Weak<Cell<usize>>,
    views: Vec<Weak<Cell<usize>>>,
}

impl Cursor {
    #[inline]
    fn slot(&self) -> Option<&Cell<usize>> {
        match self {
            Self::Local(pos) => Some(pos),
            Self::Shared(cursor) if cursor.initialized => Some(&cursor.position),
            _ => None,
        }
    }

    fn position(&self) -> Option<usize> {
        self.slot().map(Cell::get)
    }

    fn share(&mut self) -> &mut SharedCursor {
        if !matches!(self, Self::Shared(_)) {
            let pos = self.position();
            *self = Self::Shared(SharedCursor {
                position: Rc::new(Cell::new(pos.unwrap_or(0))),
                initialized: pos.is_some(),
                owner: Weak::new(),
                views: Vec::new(),
            });
        }
        let Self::Shared(cursor) = self else {
            unreachable!()
        };
        cursor
    }

    fn reset_store(&mut self) {
        // A former owner must no longer adjust this position. Keep the
        // registration identity of a direct store with outstanding views.
        if let Self::Shared(cursor) = self
            && !cursor.views.is_empty()
        {
            if cursor.owner.strong_count() != 0 {
                cursor.position = Rc::new(Cell::new(0));
            } else {
                cursor.position.set(0);
            }
            cursor.owner = Weak::new();
            cursor.initialized = false;
        } else {
            *self = Self::Uninitialized;
        }
    }

    fn move_to(&mut self, position: usize) {
        match self {
            Self::Local(slot) => slot.set(position),
            Self::Shared(cursor) => {
                cursor.initialized = true;
                cursor.position.set(position);
            }
            Self::Uninitialized => *self = Self::Local(Cell::new(position)),
        }
    }

    fn rewind(&mut self, array: &ZArray) -> usize {
        let first = array.valid_pos(0);
        self.move_to(first);
        first
    }

    /// key() and valid() need no value owner. Probe a live bucket under
    /// one borrow and scan only on a miss. A deletion may expose a later
    /// key without advancing an already initialized cursor.
    fn query_key<R>(&mut self, array: &ZArray, read: impl Fn(&Key) -> R) -> Option<R> {
        let saved = self.position();
        let start = saved.unwrap_or(0);
        let mut at = start;
        let result = array.query_entry_at(start, |key, _| read(key)).or_else(|| {
            at = array.valid_pos(start);
            if at == start {
                return None;
            }
            array.query_entry_at(at, |key, _| read(key))
        });
        if saved.is_none() {
            self.move_to(at);
        }
        result
    }

    fn advance(&mut self, array: &ZArray) {
        if let Some(slot) = self.slot() {
            slot.set(array.next_live_bucket(slot.get()));
        } else {
            self.move_to(array.next_live_bucket(0));
        }
    }

    fn bound_to(&self, owner: &Cursor) -> bool {
        matches!((self, owner), (Self::Shared(view), Self::Shared(root))
            if view.owner.as_ptr() == Rc::as_ptr(&root.position))
    }

    fn set(&mut self, position: usize, owner: &mut Cursor) {
        if self.bound_to(owner) {
            self.move_to(position);
            return;
        }
        // Rebinding retires the previous position, but not views of this object.
        let views = match self {
            Self::Shared(cursor) => std::mem::take(&mut cursor.views),
            _ => Vec::new(),
        };
        let owner = owner.share();
        let position = Rc::new(Cell::new(position));
        if owner.views.len() == owner.views.capacity() {
            owner.views.retain(|p| p.strong_count() != 0);
        }
        owner.views.push(Rc::downgrade(&position));
        *self = Self::Shared(SharedCursor {
            position,
            initialized: true,
            owner: Rc::downgrade(&owner.position),
            views,
        });
    }

    fn for_each(&mut self, mut visit: impl FnMut(&Rc<Cell<usize>>)) {
        let cursor = self.share();
        visit(&cursor.position);
        cursor.views.retain(|weak| {
            let Some(pos) = weak.upgrade() else {
                return false;
            };
            visit(&pos);
            true
        });
    }
}

fn set_position(o: &ZObj, owner: &ZObj, position: usize) {
    if ZObj::ptr_eq(o, owner) {
        with_data(o, |d| d.cursor.move_to(position));
    } else {
        with_data(owner, |root| {
            with_data(o, |view| view.cursor.set(position, &mut root.cursor));
        });
    }
}

/// An insertion into a table with holes can compact buckets. Only keep
/// keys during the mutation, never across a callback or value destruction.
/// The first new bucket is the successor of an old past-the-end cursor.
fn insert_array<R>(
    owner: &ZObj,
    a: &ArrayHandle,
    key: Option<&Key>,
    insert: impl FnOnce() -> R,
) -> R {
    if !a.native_insert_may_move(key) {
        return insert();
    }
    let len = a.len();
    let generation = a.generation();
    let mut saved = Vec::new();
    with_data(owner, |d| {
        d.cursor.for_each(|pos| {
            if pos.get() != 0 {
                let key = a.query_entry_at(a.valid_pos(pos.get()), |key, _| key.clone());
                saved.push((pos.clone(), key));
            }
        })
    });
    let result = insert();
    if generation != a.generation() {
        for (pos, key) in saved {
            pos.set(key.and_then(|key| a.find_pos(&key)).unwrap_or(len));
        }
    }
    result
}

fn store_set(o: &ZObj, key: &Key, v: Zval) {
    match store(o) {
        Store::Arr(owner, a) => {
            // spl_array_write_dimension writes its backing HashTable directly.
            drop(insert_array(&owner, &a, Some(key), || {
                a.native_replace(key.clone(), v)
            }));
        }
        Store::Obj(obj) => obj_set(&obj, key, v),
    }
}

fn store_unset(o: &ZObj, key: &Key) {
    match store(o) {
        Store::Arr(owner, a) => {
            let used = a.used();
            let old = a.native_remove(key);
            if a.used() < used {
                with_data(&owner, |d| {
                    d.cursor.for_each(|pos| pos.set(pos.get().min(a.used())))
                });
            }
            drop(old);
        }
        Store::Obj(obj) => obj_unset(&obj, key),
    }
}

pub(crate) fn store_push(o: &ZObj, v: Zval) {
    match store(o) {
        Store::Arr(owner, a) => {
            drop(insert_array(&owner, &a, None, || a.native_push(v)));
        }
        Store::Obj(obj) => {
            // shortcut: next index recomputed from the int keys (PHP keeps a
            // counter that survives deletions); upgrade if a test needs it.
            let next = obj_table(&obj)
                .iter()
                .filter_map(|(k, _)| match &*k {
                    Key::Int(i) => Some(*i),
                    _ => None,
                })
                .max()
                .map_or(0, |m| m + 1);
            obj_set(&obj, &Key::Int(next), v);
        }
    }
}

/// Sort the resolved store, including a backing object's property table.
fn store_entries(o: &ZObj) -> Vec<(Key, Zval)> {
    match store(o) {
        Store::Arr(_, a) => a.map_entries(|k, v| (k.clone(), v.clone())),
        Store::Obj(obj) => obj_table(&obj).map_entries(|k, v| (k.clone(), v.clone())),
    }
}

/// Write a sorted entry list back to wherever `store` pointed.
fn apply_sorted(o: &ZObj, entries: Vec<(Key, Zval)>) {
    match store(o) {
        Store::Arr(owner, _) => {
            // A key-preserving sort packs live buckets into a mixed table
            // even when the first surviving integer key is not zero.
            let mut sorted = ZArray::from_entries(entries);
            if sorted.len() > 1 {
                sorted.make_hash();
            }
            let mut pending = Backing::Array(ArrayHandle::new(sorted));
            with_data(&owner, |d| std::mem::swap(&mut d.backing, &mut pending));
        }
        Store::Obj(obj) => write_back(&obj, &entries),
    }
}

fn store_count(o: &ZObj) -> i64 {
    match store(o) {
        Store::Arr(_, a) => a.len() as i64,
        Store::Obj(obj) => obj_table(&obj).iter().filter(|(k, _)| visible(k)).count() as i64,
    }
}

/// A borrowed receiver stays alive through the frame or iterator. Preserve
/// the GC notification of releasing a temporary owner without acquiring it.
#[inline]
fn note_receiver_release(o: &ZObj) {
    if o.gc_idx.get() == 0 && o.flags() & crate::object::oflags::FREE_CALLED == 0 {
        o.note_possible_root();
    }
}

/// Borrow only a registered view's current owner. Store replacement can
/// invalidate the registration, and releasing a temporary owner can add
/// a GC root. Leave both cases to the general store lookup.
#[inline]
fn registered_array<'a>(
    o: &ZObj,
    owner: &'a ZObj,
    flags: i64,
    cursor: &Cursor,
) -> Option<Ref<'a, ZArray>> {
    if flags & (SPL_ARRAY_USE_OTHER | SPL_ARRAY_IS_SELF) != SPL_ARRAY_USE_OTHER
        || owner.gc_idx.get() == 0
        || ZObj::ptr_eq(o, owner)
        || super::lazy::must_init(owner)
    {
        return None;
    }
    Ref::filter_map(owner.extra.borrow(), |extra| {
        let root = array_data(extra)?;
        if !cursor.bound_to(&root.cursor) {
            return None;
        }
        root.direct_array()
    })
    .ok()
}

/// End both payload borrows before notifying the collector or returning
/// a value that the caller may release.
#[inline]
fn array_cursor<R>(o: &ZObj, f: impl FnOnce(&mut Cursor, &ZArray) -> R) -> Option<R> {
    let result = with_data(o, |d| match &d.backing {
        Backing::Array(a) => Some(f(&mut d.cursor, a)),
        Backing::Object(owner) => {
            let a = registered_array(o, owner, d.flags, &d.cursor)?;
            Some(f(&mut d.cursor, &a))
        }
        Backing::Empty => None,
    })??;
    note_receiver_release(o);
    Some(result)
}

/// `spl_array_create_ht_iter` and rewind both save the first live bucket.
/// Later reads skip holes without moving a previously initialized cursor.
pub(crate) fn it_rewind(o: &ZObj) -> usize {
    if let Some(first) = array_cursor(o, Cursor::rewind) {
        return first;
    }
    rewind_store(o)
}

fn rewind_store(o: &ZObj) -> usize {
    match store(o) {
        Store::Arr(owner, a) => {
            let first = a.valid_pos(0);
            set_position(o, &owner, first);
            first
        }
        Store::Obj(_) => {
            with_data(o, |d| d.cursor.move_to(0));
            0
        }
    }
}

fn read_position(o: &ZObj) -> usize {
    with_data(o, |d| d.cursor.position())
        .flatten()
        .unwrap_or_else(|| it_rewind(o))
}

/// `spl_array_read_dimension_ex(BP_VAR_W)`: the store slot an `ASSIGN_REF`
/// writes into (PHP returns `ZVAL_INDIRECT`). None = the generic ArrayAccess
/// path applies (overridden offsetGet, a missing `[]` offset, sorting).
pub(crate) fn ref_slot(vm: &mut Vm, o: &ZObj, d: Option<&Zval>) -> Option<super::classes::DimSlot> {
    let d = d?;
    if overrides(o, b"offsetget") || sorting(o) {
        return None;
    }
    let key = hash_key(vm, o, d, OffsetCtx::Write)?;
    match store(o) {
        Store::Arr(owner, arr) => {
            let (p, _) = insert_array(&owner, &arr, Some(&key), || {
                arr.native_lookup_or_insert(key.clone(), Zval::Null)
            });
            Some(super::classes::DimSlot::Array(arr.escaping_bucket_token(p)))
        }
        Store::Obj(obj) => {
            if obj_get(&obj, &key).is_none() {
                obj_set(&obj, &key, Zval::Null);
            }
            if let Some(i) = obj_slot(&obj, &key) {
                return Some(super::classes::DimSlot::NativeDeclared {
                    identity: crate::object::ObjectIdentity::capture(&obj)?,
                    index: i,
                });
            }
            let mut d = obj.dyn_props.borrow_mut();
            let table = d.as_mut()?;
            let position = table.find_pos(&key)?;
            Some(super::classes::DimSlot::Array(
                table.escaping_bucket_token(position),
            ))
        }
    }
}

/// The by-value iterator must be the sole way to reach both the object
/// and its local cursor. Even an otherwise unreachable subclass can see
/// current() in its destructor on an early break. Rewind normally roots
/// the receiver. If collection cleared that root, let the VM restore it.
#[cfg(all(
    not(target_os = "wasi"),
    any(target_arch = "aarch64", target_arch = "x86_64")
))]
#[inline]
pub(crate) fn with_exclusive_array<R>(
    o: &ZObj,
    read: impl FnOnce(&ArrayHandle, &Cell<usize>) -> Option<R>,
) -> Option<R> {
    use crate::object::oflags;
    if o.refcount() != 1
        || o.flags()
            & (oflags::HAS_WEAK | oflags::FREE_CALLED | oflags::LAZY_UNINIT | oflags::LAZY_PROXY)
            != 0
        || o.gc_idx.get() == 0
        || o.ce().magic.dtor.is_some()
    {
        return None;
    }
    let extra = o.extra.try_borrow().ok()?;
    let data = array_data(&extra)?;
    if data.flags & SPL_ARRAY_IS_SELF != 0 || data.sorting != 0 {
        return None;
    }
    let (Backing::Array(array), Cursor::Local(position)) = (&data.backing, &data.cursor) else {
        return None;
    };
    read(array, position)
}

/// Fetch from a direct array or an already registered view of one.
/// The outer option rejects cases requiring the general iterator path.
/// A rejected step must leave both the cursor and first-fetch flag intact.
#[inline(always)]
pub(crate) fn try_fetch_array(
    o: &ZObj,
    first: &mut bool,
    need_key: bool,
) -> Option<Option<(Zval, Zval)>> {
    fetch_array_with(o, first, need_key, std::convert::identity)
}

/// Let a framed fetch consume the owned bucket directly. The consumer may
/// retire either destination, so neither the store nor the iterator payload
/// may still be borrowed when it runs.
#[inline(always)]
pub(crate) fn fetch_array_with<R>(
    o: &ZObj,
    first: &mut bool,
    need_key: bool,
    consume: impl FnOnce(Option<(Zval, Zval)>) -> R,
) -> Option<R> {
    // The general path releases a temporary object owner. Preserve that
    // release when it could add a new GC root.
    if o.gc_idx.get() == 0 {
        return None;
    }
    let extra = o.extra.borrow();
    let d = array_data(&extra)?;
    let entry = if let Some(a) = d.direct_array() {
        fetch_bucket(a, d.cursor.slot()?, first, need_key)
    } else {
        fetch_registered(o, d, first, need_key)?
    };
    drop(extra);
    Some(consume(entry))
}

#[inline(always)]
fn fetch_bucket(
    a: &ZArray,
    slot: &Cell<usize>,
    first: &mut bool,
    need_key: bool,
) -> Option<(Zval, Zval)> {
    // Rewind already positioned the first entry. A read may skip a
    // hole, but only an advance changes the object's shared cursor.
    if *first {
        *first = false;
        return a.cursor_entry(slot.get(), false, need_key).1;
    }
    let (pos, entry) = a.cursor_entry(slot.get(), true, need_key);
    slot.set(pos);
    entry
}

/// A registered view always has a shared position. Validate it before
/// committing either the first-fetch flag or the cursor.
#[inline(never)]
fn fetch_registered(
    o: &ZObj,
    view: &SplArrayData,
    first: &mut bool,
    need_key: bool,
) -> Option<Option<(Zval, Zval)>> {
    let Cursor::Shared(cursor) = &view.cursor else {
        return None;
    };
    if !cursor.initialized {
        return None;
    }
    let a = registered_array(o, view.backing_object()?, view.flags, &view.cursor)?;
    Some(fetch_bucket(&a, &cursor.position, first, need_key))
}

/// `spl_array_it_valid` + `spl_array_it_get_current_data`/`_key`.
pub(crate) fn it_current_vm(vm: &mut Vm, o: &ZObj) -> Option<(Key, Zval)> {
    let (key, value) = current_bucket(vm, o, true)?;
    let key = match key {
        Zval::Long(i) => Key::Int(i),
        Zval::Str(s) => Key::Str(s),
        _ => unreachable!("array bucket keys are integers or strings"),
    };
    Some((key, value))
}

/// Read through the same live-bucket cursor as foreach. A deletion may
/// expose a successor, but only next() advances the saved position.
#[inline]
fn current_bucket(vm: &mut Vm, o: &ZObj, need_key: bool) -> Option<(Zval, Zval)> {
    let pos = {
        let extra = o.extra.borrow();
        let d = array_data(&extra)?;
        let pos = d.cursor.position();
        if let Some(pos) = pos {
            if let Some(a) = d.direct_array() {
                return a.cursor_entry(pos, false, need_key).1;
            }
            // A current read has the same non-advancing semantics as the
            // first fetch, independent of the foreach frame's own flag.
            if let Some(entry) = fetch_registered(o, d, &mut true, need_key) {
                return entry;
            }
        }
        pos
    };
    current_from_store(vm, o, pos, need_key)
}

// Rewind can register a view on another owner. Release the native borrow
// before resolving that store or initializing lazy properties.
#[inline(never)]
fn current_from_store(
    vm: &mut Vm,
    o: &ZObj,
    pos: Option<usize>,
    need_key: bool,
) -> Option<(Zval, Zval)> {
    let pos = pos.unwrap_or_else(|| it_rewind(o));
    match store(o) {
        Store::Arr(_, a) => a.cursor_entry(pos, false, need_key).1,
        Store::Obj(obj) => {
            let obj = resolve_store_back(vm, &obj)?;
            obj_table(&obj)
                .iter()
                .filter(|(k, _)| visible(k))
                .nth(pos)
                .map(|(k, v)| (k.to_zval(), v.clone()))
        }
    }
}

/// Native iterator_to_array reads buckets, including reference wrappers.
/// With no user methods or property handlers the entire walk is callback-free,
/// so one table borrow suffices. The iterator ends just past the last bucket.
pub(super) fn collect_array(it: &ZObj, preserve: bool) -> Option<ZArray> {
    if !it.ce().is_internal() || !is_spl_array(it) {
        return None;
    }
    let Store::Arr(owner, array) = store(it) else {
        return None;
    };
    let mut out = ZArray::with_capacity(array.len());
    array.for_each_entry(|key, value| {
        if preserve {
            let key = match key {
                Key::Int(i) => Key::Int(*i),
                Key::Str(s) => Key::from_zstr(s),
            };
            out.set(key, value.clone());
        } else {
            assert!(out.push_reserved(|| value.clone()));
        }
    });
    set_position(it, &owner, array.used());
    Some(out)
}

/// `spl_array_it_get_current_data` for `foreach ... as &$v`: the entry
/// becomes a reference into the store.
pub(crate) fn it_current_ref_vm(vm: &mut Vm, o: &ZObj) -> Option<(Key, Zval)> {
    let pos = read_position(o);
    let k;
    let r = match store(o) {
        Store::Arr(_, arr) => {
            let p = arr.valid_pos(pos);
            k = arr.query_entry_at(p, |key, _| key.clone())?;
            arr.native_update_at(p, crate::vm::make_ref)
        }
        Store::Obj(obj) => {
            let obj = resolve_store_back(vm, &obj)?;
            k = obj_table(&obj)
                .iter()
                .filter(|(k, _)| visible(k))
                .nth(pos)?
                .0
                .clone();
            if let Some(i) = obj_slot(&obj, &k) {
                let info = obj.ce().slots[i].clone();
                // `spl_array_it_get_current_data`: a readonly typed property
                // cannot become a reference at all
                if info.is_readonly() && info.ty.is_some() {
                    vm.plain_error(format!(
                        "Cannot acquire reference to readonly property {}::${}",
                        crate::class::class_by_id(info.ce).name.c_str(),
                        info.name.to_string_lossy()
                    ));
                    return None;
                }
                let r = crate::vm::make_ref(&mut obj.props.borrow_mut()[i]);
                // the new reference records the typed property as a source so
                // writes stay checked
                if info.ty.is_some() {
                    r.0.sources.borrow_mut().push(info);
                }
                r
            } else {
                let mut d = obj.dyn_props.borrow_mut();
                d.as_mut()?.update(&k, crate::vm::make_ref)?
            }
        }
    };
    Some((k, Zval::Ref(r)))
}

/// `spl_array_it_move_forward`. Normalize a deleted current bucket before
/// moving. A cursor at the end may become valid after an append.
pub(crate) fn it_next(vm: &mut Vm, o: &ZObj) {
    let pos = with_data(o, |d| {
        if let Backing::Array(a) = &d.backing {
            d.cursor.advance(a);
            None
        } else {
            Some(d.cursor.position().unwrap_or(0))
        }
    });
    let Some(Some(pos)) = pos else { return };
    match store(o) {
        Store::Arr(owner, a) => set_position(o, &owner, a.next_live_bucket(pos)),
        Store::Obj(obj) => {
            let n = visible_count(vm, &obj);
            with_data(o, |d| d.cursor.move_to((pos + 1).min(n)));
        }
    }
}

fn visible_count(vm: &mut Vm, obj: &ZObj) -> usize {
    resolve_store_back(vm, obj).map_or(0, |obj| {
        obj_table(&obj).iter().filter(|(k, _)| visible(k)).count()
    })
}

/// `SPL_ARRAY_ARRAY_AS_PROPS`: property access falls back to the store.
fn array_as_props(o: &ZObj) -> bool {
    with_data(o, |d| d.flags & SPL_ARRAY_ARRAY_AS_PROPS != 0).unwrap_or(false)
}

/// `ARRAY_AS_PROPS` set and `std_has_property(..., PROPERTY_EXISTS)`
/// false. A property the current scope cannot see counts as absent (the
/// handler then falls back to the dimension instead of raising a visibility
/// error).
fn props_fallback(vm: &mut Vm, o: &ZObj, name: &ZStr) -> Option<()> {
    if !array_as_props(o) {
        return None;
    }
    let scope = vm.frames.last().and_then(|f| f.scope_entry());
    let ce = o.ce().clone();
    let has = match vm.prop_lookup_inner(&ce, name.as_bytes(), scope.as_ref(), true) {
        crate::vm::objects::PropLookup::Slot(i, _) => !o.props.borrow()[i].is_undef(),
        crate::vm::objects::PropLookup::Hooked(_) => true,
        crate::vm::objects::PropLookup::Dynamic => o
            .dyn_props
            .borrow()
            .as_ref()
            .is_some_and(|d| d.get_str(name.as_bytes()).is_some()),
        crate::vm::objects::PropLookup::Wrong(_) => false,
    };
    (!has).then_some(())
}

fn undefined_key(vm: &mut Vm, key: &Key) {
    vm.error(
        crate::vm::E::WARNING,
        match key {
            Key::Int(i) => format!("Undefined array key {i}"),
            Key::Str(s) => format!("Undefined array key \"{}\"", s.to_string_lossy()),
        },
    );
}

/// `spl_array_read_property` with `ARRAY_AS_PROPS`.
pub(crate) fn read_property(vm: &mut Vm, o: &ZObj, name: &ZStr, is: bool) -> Option<Zval> {
    props_fallback(vm, o, name)?;
    if overrides(o, b"offsetget") {
        // spl_array_read_dimension_ex: an inherited offsetExists() gates the
        // BP_VAR_IS check, then the overridden offsetGet() answers
        let member = Zval::Str(name.clone());
        if is && !has_dimension_in(vm, o, &member, false, true) {
            return Some(Zval::Undef);
        }
        let v = vm.call_method_by_name(&Zval::Obj(o.clone()), b"offsetget", vec![member]);
        return Some(v.unwrap_or(Zval::Undef));
    }
    let key = hash_key(vm, o, &Zval::Str(name.clone()), OffsetCtx::Read)?;
    match store_get_vm(vm, o, &key) {
        Some(v) => Some(v),
        // BP_VAR_IS on a missing key is uninitialized, without a warning
        None if is => Some(Zval::Undef),
        None => {
            undefined_key(vm, &key);
            Some(Zval::Null)
        }
    }
}

/// `spl_array_write_property` with `ARRAY_AS_PROPS`.
pub(crate) fn write_property(vm: &mut Vm, o: &ZObj, name: &ZStr, v: &Zval) -> Option<()> {
    props_fallback(vm, o, name)?;
    if overrides(o, b"offsetset") {
        // spl_array_write_dimension_ex dispatches to the overridden offsetSet
        let _ = vm.call_method_by_name(
            &Zval::Obj(o.clone()),
            b"offsetset",
            vec![Zval::Str(name.clone()), v.clone()],
        );
        return Some(());
    }
    let key = hash_key(vm, o, &Zval::Str(name.clone()), OffsetCtx::Read)?;
    store_set(o, &key, v.clone());
    Some(())
}

/// `spl_array_unset_property` with `ARRAY_AS_PROPS`.
pub(crate) fn unset_property(vm: &mut Vm, o: &ZObj, name: &ZStr) -> Option<()> {
    props_fallback(vm, o, name)?;
    if overrides(o, b"offsetunset") {
        let _ = vm.call_method_by_name(
            &Zval::Obj(o.clone()),
            b"offsetunset",
            vec![Zval::Str(name.clone())],
        );
        return Some(());
    }
    let key = hash_key(vm, o, &Zval::Str(name.clone()), OffsetCtx::Unset)?;
    store_unset(o, &key);
    Some(())
}

/// `spl_array_has_property` with `ARRAY_AS_PROPS`. `exists` is
/// `PROPERTY_EXISTS` (true for `property_exists`, which reports a key
/// holding NULL as present).
pub(crate) fn has_property(
    vm: &mut Vm,
    o: &ZObj,
    name: &ZStr,
    empty: bool,
    exists: bool,
) -> Option<bool> {
    props_fallback(vm, o, name)?;
    let member = Zval::Str(name.clone());
    if overrides(o, b"offsetexists") {
        // spl_array_has_dimension_ex: the overridden offsetExists() decides;
        // empty() and property_exists() (check_empty == 2) then test the
        // value's truthiness via the overridden offsetGet()
        let r =
            vm.call_method_by_name(&Zval::Obj(o.clone()), b"offsetexists", vec![member.clone()]);
        if !r.is_some_and(|v| crate::vm::ops::truthy(&v)) {
            return Some(empty);
        }
        if !empty && !exists {
            return Some(true);
        }
        let t = if overrides(o, b"offsetget") {
            vm.call_method_by_name(&Zval::Obj(o.clone()), b"offsetget", vec![member])
                .is_some_and(|v| crate::vm::ops::truthy(&v))
        } else {
            hash_key(vm, o, &member, OffsetCtx::Isset)
                .and_then(|k| store_get_vm(vm, o, &k))
                .is_some_and(|v| crate::vm::ops::truthy(&v))
        };
        return Some(if empty { !t } else { t });
    }
    Some(has_dimension_in(vm, o, &member, empty, exists))
}

/// `spl_array_read_dimension_ex` under BP_VAR_IS for a class that overrides
/// neither accessor: the store answers, so `offsetExists`/`offsetGet` are not
/// called (PHP passes `check_inherited` and finds no override to run).
pub(crate) fn read_dim_is(vm: &mut Vm, o: &ZObj, d: &Zval) -> Option<Zval> {
    if !is_spl_array(o) || overrides(o, b"offsetget") || overrides(o, b"offsetexists") {
        return None;
    }
    if let Some(value) = direct_offset(o, d, Zval::deref) {
        return Some(value.unwrap_or(Zval::Undef));
    }
    let key = hash_key(vm, o, d, OffsetCtx::Isset)?;
    Some(match store_get_vm(vm, o, &key) {
        // BP_VAR_IS on a missing key is uninitialized, without a warning
        None => Zval::Undef,
        Some(v) => v.deref(),
    })
}

/// `spl_array_has_dimension_ex` for a class without its own offsetExists()
/// or offsetGet(): the store answers directly.
pub(crate) fn has_dimension(vm: &mut Vm, o: &ZObj, d: &Zval, empty: bool) -> Option<bool> {
    // only an SPL array has a store to answer from
    if !is_spl_array(o) {
        return None;
    }
    if overrides(o, b"offsetexists") {
        return None;
    }
    if empty && overrides(o, b"offsetget") {
        // spl_array_has_dimension_ex: without an own offsetExists() the store
        // answers isset(), but empty() still asks offsetGet()
        let Some(key) = hash_key(vm, o, d, OffsetCtx::Isset) else {
            return Some(true);
        };
        if store_get_vm(vm, o, &key).is_none() {
            return Some(true);
        }
        let v = vm.call_method_by_name(&Zval::Obj(o.clone()), b"offsetget", vec![d.clone()]);
        return Some(!v.is_some_and(|v| crate::vm::ops::truthy(&v)));
    }
    Some(has_dimension_in(vm, o, d, empty, false))
}

fn has_dimension_in(vm: &mut Vm, o: &ZObj, d: &Zval, empty: bool, exists: bool) -> bool {
    let Some(key) = hash_key(vm, o, d, OffsetCtx::Isset) else {
        return false;
    };
    match store_get_vm(vm, o, &key) {
        Some(_v) if exists => true,
        Some(v) if empty => !crate::vm::ops::truthy(&v.deref()),
        Some(v) => !v.deref().is_null(),
        None => empty,
    }
}

/// `HAS_SPL_ARRAY_OVERRIDE`: a subclass declared the method.
pub(crate) fn overrides(o: &ZObj, name: &[u8]) -> bool {
    o.ce().methods.get(name).is_some_and(|f| {
        f.scope.is_some_and(|id| {
            let lc = &crate::class::class_by_id(id).lcname;
            !matches!(lc.as_bytes(), b"arrayobject" | b"arrayiterator")
        })
    })
}

/// `spl_array_object_clone`: flags and the iterator class carry over. An
/// ArrayObject duplicates its store; an ArrayIterator shares the original's.
pub(crate) fn clone_data(o: &ZObj) -> Option<Extra> {
    let (mut flags, iter) = with_data(o, |d| {
        (d.flags & SPL_ARRAY_CLONE_MASK, d.iterator_class.clone())
    })?;
    let backing = if flags & SPL_ARRAY_IS_SELF != 0 {
        Backing::Empty
    } else if o.ce().is_subclass_of_name(b"arrayobject") {
        Backing::Array(ArrayHandle::new(store_copy(o)))
    } else {
        // spl_array_object_new_ex keeps the original iterator itself.
        // Reconstructing it must redirect the clone and release the old table.
        flags |= SPL_ARRAY_USE_OTHER;
        Backing::Object(o.clone())
    };
    Some(Extra::SplArray(Box::new(SplArrayData {
        backing,
        flags,
        iterator_class: iter,
        cursor: Cursor::default(),
        sorting: 0,
    })))
}

fn zval_to_key(v: &Zval) -> Key {
    match v {
        Zval::Long(i) => Key::Int(*i),
        Zval::Str(s) => Key::from_zstr(s),
        _ => Key::Int(0),
    }
}

/// `illegal_container_offset`'s `type` argument.
#[derive(Clone, Copy)]
pub(crate) enum OffsetCtx {
    Read,
    Unset,
    Isset,
    /// BP_VAR_W / BP_VAR_RW: a missing key is created, with a warning
    Write,
}

fn indirect_modification_notice(vm: &mut Vm, o: &ZObj) {
    vm.notice(format!(
        "Indirect modification of overloaded element of {} has no effect",
        o.class_name().c_str()
    ));
}

/// `spl_array_read_dimension_ex` for a write context (`$ao['k']['k2'] = ...`).
/// The store returns a reference to the slot (created as NULL when missing),
/// so the nested write lands in the backing array.
pub(crate) fn read_dim_w(
    vm: &mut Vm,
    o: &ZObj,
    d: Option<&Zval>,
    mode: crate::vm::paths::FetchMode,
) -> Option<Zval> {
    // FETCH_DIM_INCDEC is a BP_VAR_RW fetch: a missing key warns and is created
    let rw = matches!(
        mode,
        crate::vm::paths::FetchMode::Rw | crate::vm::paths::FetchMode::IncDec
    );
    let unset = mode == crate::vm::paths::FetchMode::Unset;
    if overrides(o, b"offsetget") {
        if d.is_none() {
            // spl_array_read_dimension_ex passes an UNDEF offset, which the
            // callee sees as a missing argument; rv stays uninitialized, so
            // the fetch reports the indirect modification
            vm.call_method_by_name(&Zval::Obj(o.clone()), b"offsetget", vec![Zval::Undef]);
            indirect_modification_notice(vm, o);
            return Some(Zval::Undef);
        }
        return None;
    }
    let Some(d) = d else {
        // read_dimension returns uninitialized for a NULL offset, which PHP
        // reports like any other temporary result
        indirect_modification_notice(vm, o);
        return Some(Zval::Undef);
    };
    if sorting(o) {
        sorting_error(vm);
        return Some(Zval::Undef);
    }
    let ctx = if unset {
        OffsetCtx::Unset
    } else {
        OffsetCtx::Write
    };
    let Some(key) = hash_key(vm, o, d, ctx) else {
        if unset {
            indirect_modification_notice(vm, o);
        }
        return Some(Zval::Undef);
    };
    match store(o) {
        Store::Arr(owner, arr) => {
            if !arr.contains_key(&key) {
                if unset {
                    indirect_modification_notice(vm, o);
                    return Some(Zval::Undef);
                }
                if rw {
                    undefined_key(vm, &key);
                }
            }
            let (position, _) = insert_array(&owner, &arr, Some(&key), || {
                arr.native_lookup_or_insert(key.clone(), Zval::Null)
            });
            let r = arr.native_update_at(position, crate::vm::make_ref);
            Some(Zval::Ref(r))
        }
        Store::Obj(obj) => {
            if obj_get(&obj, &key).is_none() {
                if unset {
                    indirect_modification_notice(vm, o);
                    return Some(Zval::Undef);
                }
                if rw {
                    undefined_key(vm, &key);
                }
                obj_set(&obj, &key, Zval::Null);
            }
            let r = if let Some(i) = obj_slot(&obj, &key) {
                crate::vm::make_ref(&mut obj.props.borrow_mut()[i])
            } else {
                let mut d = obj.dyn_props.borrow_mut();
                d.as_mut()?.update(&key, crate::vm::make_ref)?
            };
            Some(Zval::Ref(r))
        }
    }
}

/// `get_hash_key` + `illegal_container_offset`: None means the offset type
/// is illegal and the TypeError has been thrown.
fn hash_key(vm: &mut Vm, o: &ZObj, v: &Zval, ctx: OffsetCtx) -> Option<Key> {
    let v = v.deref();
    let key = match &v {
        Zval::Null => {
            vm.error(
                crate::vm::E::DEPRECATED,
                "Using null as an array offset is deprecated, use an empty string instead",
            );
            Key::Str(ZStr::new(Vec::new()))
        }
        Zval::Bool(b) => Key::Int(*b as i64),
        // get_hash_key: IS_RESOURCE warns, IS_DOUBLE loses precision with a
        // deprecation (dval_to_lval_safe)
        Zval::Double(d) => Key::Int(vm.dval_to_lval_safe(*d)),
        Zval::Resource(r) => {
            vm.warn(format!(
                "Resource ID#{} used as offset, casting to integer ({})",
                r.id, r.id
            ));
            Key::Int(r.id)
        }
        Zval::Long(_) | Zval::Str(_) => zval_to_key(&v),
        _ => {
            let ty = v.type_name();
            let class = o.class_name().c_str();
            let msg = match ctx {
                OffsetCtx::Isset => format!("Cannot access offset of type {ty} in isset or empty"),
                OffsetCtx::Unset => format!("Cannot unset offset of type {ty} on {class}"),
                OffsetCtx::Read | OffsetCtx::Write => {
                    format!("Cannot access offset of type {ty} on {class}")
                }
            };
            vm.throw_error("TypeError", msg);
            return None;
        }
    };
    // object stores key their property table by string
    Some(match key {
        Key::Int(i) if matches!(store(o), Store::Obj(_)) => {
            Key::Str(ZStr::new(i.to_string().into_bytes()))
        }
        k => k,
    })
}

// ---- ArrayObject / ArrayIterator ------------------------------------------------------------

/// `Z_PARAM_CLASS` with `ArrayIterator` as the base class.
fn parse_class_arg(vm: &mut Vm, args: &mut CallArgs, argno: usize, base: &str) -> Option<String> {
    let name = vm.zval_to_bytes_silent(&arg(args, argno - 1));
    let ce = vm.find_class(&name);
    let lc = base.to_ascii_lowercase();
    if !ce
        .as_ref()
        .is_some_and(|ce| ce.is_subclass_of_name(lc.as_bytes()))
    {
        vm.arg_type_error(
            argno,
            &format!(
                "must be a class name derived from {}, {} given",
                base,
                String::from_utf8_lossy(&name)
            ),
        );
        return None;
    }
    Some(String::from_utf8_lossy(ce.unwrap().name.as_bytes()).into_owned())
}

/// Objects whose `get_properties` handler is not the std one.
fn overloaded_props(o: &ZObj) -> bool {
    #[cfg(all(unix, feature = "ext-ev"))]
    if super::ev::has_object_properties(o) {
        return true;
    }
    if super::spl_fixed::is_fixed(o) {
        return true;
    }
    matches!(
        o.ce().lcname.as_bytes(),
        b"closure"
            | b"generator"
            | b"datetime"
            | b"datetimeimmutable"
            | b"datetimezone"
            | b"dateinterval"
            | b"dateperiod"
    )
}

/// `spl_array_set_array`: install a new backing store.
fn set_array(vm: &mut Vm, o: &ZObj, array: Zval, flags: i64, just_array: bool) {
    if sorting(o) {
        sorting_error(vm);
        return;
    }
    let mut ar_flags = flags & !SPL_ARRAY_INT_MASK;
    let mut backing = match array {
        Zval::Arr(a) => Backing::from_argument(a),
        Zval::Obj(src) => {
            let (file, line) = vm.current_location();
            let fname = vm.current_function_name();
            let name = if o.ce().is_subclass_of_name(b"arrayiterator") {
                "ArrayIterator"
            } else {
                "ArrayObject"
            };
            vm.error_at(
                crate::vm::E::DEPRECATED,
                &format!("{fname}(): Using an object as a backing array for {name} is deprecated, as it allows violating class constraints and invariants"),
                file,
                line,
            );
            if vm.exception.is_some() || vm.bailout || vm.is_exiting() {
                return;
            }
            if is_spl_array(&src) {
                if just_array {
                    ar_flags = with_data(&src, |d| d.flags).unwrap_or(0) & !SPL_ARRAY_INT_MASK;
                }
                if ZObj::ptr_eq(o, &src) {
                    ar_flags |= SPL_ARRAY_IS_SELF;
                    Backing::Empty
                } else {
                    ar_flags |= SPL_ARRAY_USE_OTHER;
                    Backing::Object(src)
                }
            } else if overloaded_props(&src) {
                vm.throw_error(
                    "InvalidArgumentException",
                    format!(
                        "Overloaded object of type {} is not compatible with {}",
                        src.class_name().c_str(),
                        o.class_name().c_str()
                    ),
                );
                return;
            } else if src.ce().is_enum() {
                vm.throw_error(
                    "InvalidArgumentException",
                    format!("Enums are not compatible with {}", o.class_name().c_str()),
                );
                return;
            } else {
                Backing::Object(src)
            }
        }
        _ => return,
    };
    // Release the displaced owner after the native data borrow ends.
    with_data(o, |d| {
        std::mem::swap(&mut d.backing, &mut backing);
        d.cursor.reset_store();
        d.flags = (d.flags & !(SPL_ARRAY_IS_SELF | SPL_ARRAY_USE_OTHER)) | ar_flags;
    });
}

fn construct(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(frame) = vm.frames.last() else {
        return Zval::Null;
    };
    let Some(o) = frame.this.as_ref() else {
        return Zval::Null;
    };
    // the args vec is nparams wide after default filling, so "given" must come
    // from NUM_ARGS(), not has_arg (spl_array.c:1006, 1016, 1022)
    let nargs = frame.num_args as usize;
    // An untouched store has no lazy owner to initialize, cursor to
    // retire or displaced value to release. Install it in one native borrow.
    if nargs <= 2
        && with_data(o, |d| {
            if !matches!(d.backing, Backing::Empty) || d.flags != 0 || d.sorting != 0 {
                return false;
            }
            if nargs == 0 {
                return true;
            }
            let flags = if nargs == 2 {
                let Some(Zval::Long(flags)) = args.deref_value(1) else {
                    return false;
                };
                flags & !SPL_ARRAY_INT_MASK
            } else {
                0
            };
            // Inspect the frame slot itself. With no local owner, a
            // shared argument already needs an eager array_dup.
            args.matching_prefix(1, |value| {
                let Zval::Arr(a) = value else {
                    return false;
                };
                d.backing = if ArrayHandle::strong_count(a) == 1 {
                    Backing::Array(a.clone())
                } else {
                    Backing::duplicate(a)
                };
                d.flags = flags;
                true
            }) == 1
        }) == Some(true)
    {
        note_receiver_release(o);
        return Zval::Null;
    }
    // Initializing a lazy store can reenter PHP and move the frame.
    let o = o.clone();
    init_store(vm, &o);
    if nargs == 0 {
        return Zval::Null; /* nothing to do */
    }
    // parse_parameters("|AlC") validates every argument before the body
    let flags = if nargs > 1
        && let Zval::Long(i) = arg(args, 1)
    {
        i
    } else {
        0
    };
    if nargs > 2 {
        let Some(iter_class) = parse_class_arg(vm, args, 3, DEFAULT_ITERATOR) else {
            return Zval::Null;
        };
        with_data(&o, |d| d.set_iterator_class(&iter_class));
    }
    // just_array: inherit the flags of a passed ArrayObject/ArrayIterator
    set_array(vm, &o, arg(args, 0), flags, nargs == 1);
    Zval::Null
}

fn offset_exists(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_spl(vm) else {
        return Zval::Null;
    };
    let raw = arg(args, 0);
    if let Some(value) = direct_offset(&o, &raw, |_| ()) {
        return Zval::Bool(value.is_some());
    }
    let Some(key) = hash_key(vm, &o, &raw, OffsetCtx::Isset) else {
        return Zval::Bool(false);
    };
    // offsetExists reports an offset holding NULL as present
    Zval::Bool(store_get_vm(vm, &o, &key).is_some())
}

fn offset_get(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_spl(vm) else {
        return Zval::Null;
    };
    let raw = arg(args, 0);
    if let Some(value) = direct_offset(&o, &raw, crate::kernel::vec::clone_slot) {
        return value.unwrap_or_else(|| {
            undefined_key(vm, &zval_to_key(&raw));
            Zval::Null
        });
    }
    let Some(key) = hash_key(vm, &o, &raw, OffsetCtx::Read) else {
        return Zval::Null;
    };
    match store_get_vm(vm, &o, &key) {
        Some(v) => v,
        None => {
            undefined_key(vm, &key);
            Zval::Null
        }
    }
}

fn offset_set(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_spl(vm) else {
        return Zval::Null;
    };
    if sorting(&o) {
        sorting_error(vm);
        return Zval::Null;
    }
    let k = arg(args, 0);
    let v = arg(args, 1);
    if k.is_null() {
        store_push(&o, v);
        return Zval::Null;
    }
    let Some(key) = hash_key(vm, &o, &k, OffsetCtx::Read) else {
        return Zval::Null;
    };
    store_set(&o, &key, v);
    Zval::Null
}

fn offset_unset(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_spl(vm) else {
        return Zval::Null;
    };
    if sorting(&o) {
        sorting_error(vm);
        return Zval::Null;
    }
    let raw = arg(args, 0);
    let Some(key) = hash_key(vm, &o, &raw, OffsetCtx::Unset) else {
        return Zval::Null;
    };
    store_unset(&o, &key);
    Zval::Null
}

fn append(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_spl(vm) else {
        return Zval::Null;
    };
    if let Store::Obj(_) = store(&o) {
        vm.plain_error(format!(
            "Cannot append properties to objects, use {}::offsetSet() instead",
            o.class_name().c_str()
        ));
        return Zval::Null;
    }
    if sorting(&o) {
        sorting_error(vm);
        return Zval::Null;
    }
    let v = arg(args, 0);
    store_push(&o, v);
    Zval::Null
}

fn get_array_copy(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_spl(vm) else {
        return Zval::Null;
    };
    Zval::arr(store_copy(&o))
}

fn count(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    // Direct tables need neither a temporary store owner nor lazy
    // initialization. Self-backed and delegated objects still need both.
    let Some(o) = vm.frames.last().and_then(|frame| frame.this.as_ref()) else {
        return Zval::Null;
    };
    let direct = {
        let extra = o.extra.borrow();
        array_data(&extra).and_then(|d| match &d.backing {
            Backing::Array(a) => Some(a.len()),
            Backing::Empty if d.flags & SPL_ARRAY_IS_SELF == 0 => Some(0),
            _ => None,
        })
    };
    if let Some(len) = direct {
        note_receiver_release(o);
        return Zval::Long(len as i64);
    }
    let Some(o) = this_spl(vm) else {
        return Zval::Null;
    };
    Zval::Long(store_count(&o))
}

fn get_flags(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    with_data(&o, |d| Zval::Long(d.flags & !SPL_ARRAY_INT_MASK)).unwrap_or(Zval::Null)
}

fn set_flags(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let f = match arg(args, 0) {
        Zval::Long(i) => i,
        _ => 0,
    };
    with_data(&o, |d| {
        d.flags = (d.flags & SPL_ARRAY_INT_MASK) | (f & !SPL_ARRAY_INT_MASK)
    });
    Zval::Null
}

fn asort(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_spl(vm) else {
        return Zval::Null;
    };
    if sort_fn_missing(vm, "asort") {
        return Zval::Null;
    }
    let flags = match arg(args, 0) {
        Zval::Long(f) => f,
        _ => 0,
    };
    let mut entries = store_entries(&o);
    entries.sort_by(|a, b| {
        let c = crate::builtins::array::sort_compare(vm, &a.1.deref(), &b.1.deref(), flags);
        c.cmp(&0)
    });
    apply_sorted(&o, entries);
    Zval::Bool(true)
}

fn ksort(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_spl(vm) else {
        return Zval::Null;
    };
    if sort_fn_missing(vm, "ksort") {
        return Zval::Null;
    }
    let flags = match arg(args, 0) {
        Zval::Long(f) => f,
        _ => 0,
    };
    let mut entries = store_entries(&o);
    entries.sort_by(|a, b| {
        let c = crate::builtins::array::key_compare(vm, &a.0, &b.0, flags);
        c.cmp(&0)
    });
    apply_sorted(&o, entries);
    Zval::Bool(true)
}

fn uasort(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_spl(vm) else {
        return Zval::Null;
    };
    if sort_fn_missing(vm, "uasort") {
        return Zval::Null;
    }
    let cb = arg(args, 0);
    let call = match crate::builtins::array::prepare_cb(vm, &cb) {
        Some(c) => c,
        None => return Zval::Null,
    };
    sort_with(vm, &o, |vm, a, b| {
        vm.invoke_call(
            crate::builtins::array::clone_call(&call),
            vec![a.1.deref(), b.1.deref()],
        )
    })
}

fn uksort(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_spl(vm) else {
        return Zval::Null;
    };
    if sort_fn_missing(vm, "uksort") {
        return Zval::Null;
    }
    let cb = arg(args, 0);
    let call = match crate::builtins::array::prepare_cb(vm, &cb) {
        Some(c) => c,
        None => return Zval::Null,
    };
    sort_with(vm, &o, |vm, a, b| {
        vm.invoke_call(
            crate::builtins::array::clone_call(&call),
            vec![a.0.to_zval(), b.0.to_zval()],
        )
    })
}

/// `spl_array_method`: the global sort function must still exist (it can be
/// removed with `disable_functions`); then `nApplyCount` guards writes.
fn sort_fn_missing(vm: &mut Vm, name: &str) -> bool {
    if vm.find_function(name.as_bytes()).is_some() {
        return false;
    }
    vm.plain_error(format!(
        "Cannot call method {name} when function {name} is disabled"
    ));
    true
}

fn sort_with(
    vm: &mut Vm,
    o: &ZObj,
    cmp: impl Fn(&mut Vm, &(Key, Zval), &(Key, Zval)) -> Option<Zval>,
) -> Zval {
    with_data(o, |d| d.sorting += 1);
    let mut entries = store_entries(o);
    entries.sort_by(|a, b| match cmp(vm, a, b) {
        Some(r) => crate::vm::ops::to_long(&r).cmp(&0),
        None => std::cmp::Ordering::Equal,
    });
    with_data(o, |d| d.sorting -= 1);
    apply_sorted(o, entries);
    if vm.exception.is_some() {
        return Zval::Null;
    }
    Zval::Bool(true)
}

fn natsort(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_spl(vm) else {
        return Zval::Null;
    };
    if sort_fn_missing(vm, "natsort") {
        return Zval::Null;
    }
    let mut entries = store_entries(&o);
    entries.sort_by(|a, b| {
        let x = vm.zval_to_bytes_silent(&a.1.deref());
        let y = vm.zval_to_bytes_silent(&b.1.deref());
        crate::builtins::string::strnatcmp_ex(&x, &y, false).cmp(&0)
    });
    apply_sorted(&o, entries);
    Zval::Bool(true)
}

fn natcasesort(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_spl(vm) else {
        return Zval::Null;
    };
    if sort_fn_missing(vm, "natcasesort") {
        return Zval::Null;
    }
    let mut entries = store_entries(&o);
    entries.sort_by(|a, b| {
        let x = vm.zval_to_bytes_silent(&a.1.deref());
        let y = vm.zval_to_bytes_silent(&b.1.deref());
        crate::builtins::string::strnatcmp_ex(&x, &y, true).cmp(&0)
    });
    apply_sorted(&o, entries);
    Zval::Bool(true)
}

fn serialize(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_spl(vm) else {
        return Zval::Null;
    };
    let flags = with_data(&o, |d| d.flags & SPL_ARRAY_CLONE_MASK).unwrap_or(0);
    let members = vm.object_std_props(&o, false);
    let s = super::serialize::serialize_seq(vm, |vm, buf| {
        buf.extend_from_slice(b"x:");
        super::serialize::ser_value(vm, buf, &Zval::Long(flags));
        if flags & SPL_ARRAY_IS_SELF == 0 {
            super::serialize::ser_value(vm, buf, &back_zval(&o));
            buf.push(b';');
        }
        buf.extend_from_slice(b"m:");
        super::serialize::ser_value(vm, buf, &Zval::Arr(ArrayHandle::new(members)));
    });
    Zval::Str(s)
}

/// `object_properties_load`: match the mangled name, else a public property by
/// plain name, else a dynamic property.
fn load_members(vm: &mut Vm, o: &ZObj, members: &ArrayHandle) {
    let ce = o.ce().clone();
    for (k, v) in members.iter() {
        let (key, name) = match &*k {
            Key::Str(s) => {
                let (_, plain) = crate::vm::objects::unmangle(s.as_bytes());
                let found = ce.slots.iter().find(|p| {
                    crate::vm::objects::mangle_prop_name(p).as_bytes() == s.as_bytes()
                        || (p.flags & crate::func::acc::PUBLIC != 0 && p.name.as_bytes() == plain)
                });
                match found {
                    Some(info) => {
                        o.props.borrow_mut()[info.slot as usize] = v.clone();
                        o.clear_slot_flag(info.slot as usize, crate::object::SLOT_UNSET);
                        continue;
                    }
                    None => (
                        Key::Str(s.clone()),
                        String::from_utf8_lossy(plain).into_owned(),
                    ),
                }
            }
            Key::Int(i) => {
                let s = i.to_string();
                (Key::Str(ZStr::from(s.as_str())), s)
            }
        };
        // object_properties_load: a non-declared key is a dynamic property,
        // with the usual deprecation for classes that forbid them.
        if vm.check_dynamic_creation_unser(o, name.as_bytes()) != Some(true) {
            return;
        }
        let mut d = o.dyn_props.borrow_mut();
        d.get_or_insert_with(|| BoxArray::new(ZArray::new()))
            .set(key, v.clone());
    }
}

fn unserialize(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_spl(vm) else {
        return Zval::Null;
    };
    let data = match arg(args, 0) {
        Zval::Str(s) => s,
        _ => return Zval::Null,
    };
    if data.is_empty() {
        return Zval::Null;
    }
    if sorting(&o) {
        sorting_error(vm);
        return Zval::Null;
    }
    let mut u = super::serialize::SeqUnser::new(vm, &data);
    let mut err = true;
    'parse: {
        if u.peek() != b'x' {
            break 'parse;
        }
        u.skip();
        if u.peek() != b':' {
            break 'parse;
        }
        u.skip();
        let Some(Zval::Long(flags)) = u.value(vm) else {
            break 'parse;
        };
        // the flags value already consumed its ';' (`--p` in the C code)
        if u.pos() == 0 || u.byte_at(u.pos() - 1) != b';' {
            break 'parse;
        }
        if flags & SPL_ARRAY_IS_SELF != 0 {
            with_data(&o, |d| {
                d.flags = (d.flags & !SPL_ARRAY_CLONE_MASK) | (flags & SPL_ARRAY_CLONE_MASK);
                d.backing = Backing::Empty;
                d.cursor.reset_store();
            });
        } else {
            if !matches!(u.peek(), b'a' | b'O' | b'C' | b'r') {
                break 'parse;
            }
            let Some(arr) = u.value(vm) else {
                break 'parse;
            };
            if !matches!(arr.deref(), Zval::Arr(_) | Zval::Obj(_)) {
                break 'parse;
            }
            with_data(&o, |d| {
                d.flags = (d.flags & !SPL_ARRAY_CLONE_MASK) | (flags & SPL_ARRAY_CLONE_MASK);
            });
            set_array(vm, &o, arr.deref(), 0, true);
            if u.peek() != b';' {
                break 'parse;
            }
            u.skip();
        }
        if u.peek() != b'm' {
            break 'parse;
        }
        u.skip();
        if u.peek() != b':' {
            break 'parse;
        }
        u.skip();
        let Some(Zval::Arr(members)) = u.value(vm) else {
            break 'parse;
        };
        load_members(vm, &o, &members);
        err = false;
    }
    let at = u.pos();
    u.finish(vm);
    if err {
        vm.throw_error(
            "UnexpectedValueException",
            format!("Error at offset {at} of {} bytes", data.len()),
        );
    }
    Zval::Null
}

fn php_serialize(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_spl(vm) else {
        return Zval::Null;
    };
    let flags = with_data(&o, |d| d.flags & SPL_ARRAY_CLONE_MASK).unwrap_or(0);
    let mut a = ZArray::new();
    a.push(Zval::Long(flags));
    a.push(if flags & SPL_ARRAY_IS_SELF != 0 {
        Zval::Null
    } else {
        back_zval(&o)
    });
    a.push(Zval::Arr(ArrayHandle::new(vm.object_std_props(&o, false))));
    a.push(
        with_data(&o, |d| d.iterator_class.clone())
            .flatten()
            .map_or(Zval::Null, |name| {
                Zval::Str(ZStr::from_slice(name.as_bytes()))
            }),
    );
    Zval::Arr(ArrayHandle::new(a))
}

fn php_unserialize(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_spl(vm) else {
        return Zval::Null;
    };
    let Zval::Arr(data) = arg(args, 0) else {
        return Zval::Null;
    };
    let (flags, storage, members, iter) = (
        data.query_int(0, Zval::deref),
        data.query_int(1, Zval::deref),
        data.query_int(2, Zval::deref),
        data.query_int(3, Zval::deref),
    );
    let flags_ok = matches!(flags, Some(Zval::Long(_)));
    let members_ok = matches!(members, Some(Zval::Arr(_)));
    let iter_ok = matches!(iter, None | Some(Zval::Null) | Some(Zval::Str(_)));
    if !flags_ok || !members_ok || storage.is_none() || !iter_ok {
        vm.throw_error(
            "UnexpectedValueException",
            "Incomplete or ill-typed serialization data",
        );
        return Zval::Null;
    }
    let Some(Zval::Long(flags)) = flags else {
        return Zval::Null;
    };
    let Some(Zval::Arr(members)) = members else {
        return Zval::Null;
    };
    with_data(&o, |d| {
        d.flags = (d.flags & !SPL_ARRAY_CLONE_MASK) | (flags & SPL_ARRAY_CLONE_MASK);
    });
    if flags & SPL_ARRAY_IS_SELF != 0 {
        with_data(&o, |d| {
            d.backing = Backing::Empty;
            d.cursor.reset_store();
        });
    } else {
        let storage = storage.unwrap();
        if !matches!(storage, Zval::Arr(_) | Zval::Obj(_)) {
            vm.throw_error(
                "InvalidArgumentException",
                "Passed variable is not an array or object",
            );
            return Zval::Null;
        }
        set_array(vm, &o, storage.deref(), 0, true);
    }
    load_members(vm, &o, &members);
    if vm.exception.is_some() {
        return Zval::Null;
    }
    if let Some(Zval::Str(name)) = iter {
        let Some(ce) = vm.find_class(name.as_bytes()) else {
            vm.throw_error(
                "UnexpectedValueException",
                format!(
                    "Cannot deserialize ArrayObject with iterator class '{}'; no such class exists",
                    name.to_string_lossy()
                ),
            );
            return Zval::Null;
        };
        if !ce.is_subclass_of_name(b"iterator") {
            vm.throw_error(
                "UnexpectedValueException",
                format!(
                    "Cannot deserialize ArrayObject with iterator class '{}'; this class does not implement the Iterator interface",
                    name.to_string_lossy()
                ),
            );
            return Zval::Null;
        }
        let name = String::from_utf8_lossy(ce.name.as_bytes()).into_owned();
        with_data(&o, |d| d.set_iterator_class(&name));
    }
    Zval::Null
}

fn get_iterator(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_spl(vm) else {
        return Zval::Null;
    };
    let cname = with_data(&o, |d| d.iterator_class.clone()).flatten();
    let Some(ce) = vm.find_class(cname.as_deref().unwrap_or(DEFAULT_ITERATOR).as_bytes()) else {
        return Zval::Null;
    };
    let flags = with_data(&o, |d| d.flags).unwrap_or(0);
    let iter = vm.instantiate_raw(&ce);
    // spl_array_object_new_ex(ce, this, 0): the iterator shares this store
    // and keeps the clone-mask flags
    with_data(&iter, |d| {
        d.backing = Backing::Object(o.clone());
        d.flags |= SPL_ARRAY_USE_OTHER | flags & SPL_ARRAY_CLONE_MASK;
    });
    Zval::Obj(iter)
}

fn exchange_array(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_spl(vm) else {
        return Zval::Null;
    };
    if sorting(&o) {
        sorting_error(vm);
        return Zval::Null;
    }
    let new = arg(args, 0);
    if !matches!(new, Zval::Arr(_) | Zval::Obj(_)) {
        vm.arg_type_error(
            1,
            &format!("must be of type array, {} given", new.type_name()),
        );
        return Zval::Null;
    }
    let old = store_copy(&o);
    set_array(vm, &o, new, 0, true);
    Zval::arr(old)
}

fn set_iterator_class(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let class = match parse_class_arg(vm, args, 1, DEFAULT_ITERATOR) {
        Some(c) => c,
        None => return Zval::Null,
    };
    with_data(&o, |d| d.set_iterator_class(&class));
    Zval::Null
}

fn get_iterator_class(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    with_data(&o, |d| {
        let name = d.iterator_class.as_deref().unwrap_or(DEFAULT_ITERATOR);
        Zval::Str(ZStr::from_slice(name.as_bytes()))
    })
    .unwrap_or(Zval::Null)
}

fn debug_info(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    // spl_array_get_debug_info: std props plus a private `storage` member
    let mut arr = ZArray::new();
    for (k, v, _) in super::var::debug_props_std(vm, &o) {
        arr.set(k, v);
    }
    let is_self = with_data(&o, |d| d.flags & SPL_ARRAY_IS_SELF != 0).unwrap_or(false);
    if !is_self {
        let name = if o.ce().is_subclass_of_name(b"arrayiterator") {
            "ArrayIterator"
        } else {
            "ArrayObject"
        };
        let key = ZStr::new([&[0u8][..], name.as_bytes(), &[0u8][..], b"storage"].concat());
        arr.set(Key::Str(key), back_zval(&o));
    }
    Zval::Arr(ArrayHandle::new(arr))
}

// ---- ArrayIterator methods ------------------------------------------------------------------

#[inline]
fn array_method<R>(vm: &Vm, f: impl FnOnce(&mut Cursor, &ZArray) -> R) -> Option<R> {
    array_cursor(vm.frames.last()?.this.as_ref()?, f)
}

fn rewind(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    if array_method(vm, Cursor::rewind).is_some() {
        return Zval::Null;
    }
    let Some(o) = this_spl(vm) else {
        return Zval::Null;
    };
    rewind_store(&o);
    Zval::Null
}

fn current(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    if let Some(entry) = array_method(vm, |cursor, array| {
        let pos = cursor.position();
        let (at, entry) = array.cursor_entry(pos.unwrap_or(0), false, false);
        // The first observation initializes the cursor. A later read
        // through a deleted bucket must leave its saved position intact.
        if pos.is_none() {
            cursor.move_to(at);
        }
        entry
    }) {
        return entry.map_or(Zval::Null, |(_, v)| v.unref());
    }
    this_spl(vm)
        .and_then(|o| current_bucket(vm, &o, false))
        .map_or(Zval::Null, |(_, v)| v.unref())
}

fn key(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    if let Some(key) = array_method(vm, |cursor, array| cursor.query_key(array, Key::to_zval)) {
        return key.unwrap_or(Zval::Null);
    }
    this_spl(vm)
        .and_then(|o| current_bucket(vm, &o, true))
        .map_or(Zval::Null, |(key, _)| key)
}

fn next(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    if array_method(vm, Cursor::advance).is_some() {
        return Zval::Null;
    }
    let Some(o) = this_spl(vm) else {
        return Zval::Null;
    };
    it_next(vm, &o);
    Zval::Null
}

fn valid(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    if let Some(valid) = array_method(vm, |cursor, array| {
        cursor.query_key(array, |_| ()).is_some()
    }) {
        return Zval::Bool(valid);
    }
    let Some(o) = this_spl(vm) else {
        return Zval::Null;
    };
    let pos = read_position(&o);
    Zval::Bool(match store(&o) {
        Store::Arr(_, a) => a.valid_pos(pos) < a.used(),
        Store::Obj(obj) => pos < visible_count(vm, &obj),
    })
}

fn seek(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_spl(vm) else {
        return Zval::Null;
    };
    let opos = match arg(args, 0) {
        Zval::Long(i) => i,
        _ => 0,
    };
    // A negative seek leaves the cursor alone. A nonnegative seek
    // rewinds even when the requested ordinal is beyond the last item.
    if opos >= 0 {
        let n = usize::try_from(opos).unwrap_or(usize::MAX);
        match store(&o) {
            Store::Arr(owner, a) => {
                let mut p = n.min(a.used());
                if a.len() != a.used() && n < a.len() {
                    p = a.valid_pos(0);
                    for _ in 0..n {
                        p = a.valid_pos(p + 1);
                    }
                } else if n >= a.len() {
                    p = a.used();
                }
                set_position(&o, &owner, p);
                if p < a.used() {
                    return Zval::Null;
                }
            }
            Store::Obj(obj) => {
                let len = visible_count(vm, &obj);
                with_data(&o, |d| d.cursor.move_to(n.min(len)));
                if n < len {
                    return Zval::Null;
                }
            }
        }
    }
    vm.throw_error(
        "OutOfBoundsException",
        format!("Seek position {opos} is out of range"),
    );
    Zval::Null
}

// ---- RecursiveArrayIterator -------------------------------------------------------------------

/// The current element, dereferenced (`spl_array_get_current_data`).
fn current_entry(vm: &mut Vm) -> Option<(ZObj, Zval)> {
    let o = this_obj(vm)?;
    let (_, value) = current_bucket(vm, &o, false)?;
    Some((o, value.unref()))
}

fn has_children(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some((o, v)) = current_entry(vm) else {
        return Zval::Bool(false);
    };
    let arrays_only =
        with_data(&o, |d| d.flags & SPL_ARRAY_CHILD_ARRAYS_ONLY != 0).unwrap_or(false);
    Zval::Bool(matches!(v, Zval::Arr(_)) || (matches!(v, Zval::Obj(_)) && !arrays_only))
}

fn get_children(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some((o, v)) = current_entry(vm) else {
        return Zval::Null;
    };
    let flags = with_data(&o, |d| d.flags).unwrap_or(0);
    let ce = o.ce().clone();
    if let Zval::Obj(child) = &v
        && flags & SPL_ARRAY_CHILD_ARRAYS_ONLY == 0
        && child.ce().instance_of(&ce)
    {
        return v.clone();
    }
    // spl_instantiate_child_arg: new self(current, flags), constructor errors fatal
    let Some(iter) = vm.instantiate(&ce) else {
        return Zval::Null;
    };
    if let Some(ctor) = ce.magic.ctor.clone() {
        let mut call = crate::vm::Call::new(ctor);
        call.this = Some(iter.clone());
        call.called_scope = Some(ce.id);
        call.is_ctor = true;
        vm.invoke_call(call, vec![v, Zval::Long(flags)]);
        if vm.exception.is_some() {
            return Zval::Null;
        }
    }
    Zval::Obj(iter)
}

const RECURSIVE_ARRAY_ITERATOR_METHODS: &[(&str, crate::func::BuiltinFn)] =
    &[("haschildren", has_children), ("getchildren", get_children)];

const ARRAY_OBJECT_METHODS: &[(&str, crate::func::BuiltinFn)] = &[
    ("__construct", construct),
    ("offsetexists", offset_exists),
    ("offsetget", offset_get),
    ("offsetset", offset_set),
    ("offsetunset", offset_unset),
    ("append", append),
    ("getarraycopy", get_array_copy),
    ("count", count),
    ("getflags", get_flags),
    ("setflags", set_flags),
    ("asort", asort),
    ("ksort", ksort),
    ("uasort", uasort),
    ("uksort", uksort),
    ("natsort", natsort),
    ("natcasesort", natcasesort),
    ("unserialize", unserialize),
    ("serialize", serialize),
    ("__serialize", php_serialize),
    ("__unserialize", php_unserialize),
    ("getiterator", get_iterator),
    ("exchangearray", exchange_array),
    ("setiteratorclass", set_iterator_class),
    ("getiteratorclass", get_iterator_class),
    ("__debuginfo", debug_info),
];

const ARRAY_ITERATOR_METHODS: &[(&str, crate::func::BuiltinFn)] = &[
    ("__construct", construct),
    ("offsetexists", offset_exists),
    ("offsetget", offset_get),
    ("offsetset", offset_set),
    ("offsetunset", offset_unset),
    ("append", append),
    ("getarraycopy", get_array_copy),
    ("count", count),
    ("getflags", get_flags),
    ("setflags", set_flags),
    ("asort", asort),
    ("ksort", ksort),
    ("uasort", uasort),
    ("uksort", uksort),
    ("natsort", natsort),
    ("natcasesort", natcasesort),
    ("unserialize", unserialize),
    ("serialize", serialize),
    ("__serialize", php_serialize),
    ("__unserialize", php_unserialize),
    ("__debuginfo", debug_info),
    ("rewind", rewind),
    ("current", current),
    ("key", key),
    ("next", next),
    ("valid", valid),
    ("seek", seek),
];

pub static ARRAY_OBJECT: BuiltinClass = BuiltinClass {
    name: "arrayobject",
    methods: ARRAY_OBJECT_METHODS,
    create: Some(create),
    no_new: false,
    no_clone: false,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

pub static ARRAY_ITERATOR: BuiltinClass = BuiltinClass {
    name: "arrayiterator",
    methods: ARRAY_ITERATOR_METHODS,
    create: Some(create),
    no_new: false,
    no_clone: false,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

pub static RECURSIVE_ARRAY_ITERATOR: BuiltinClass = BuiltinClass {
    name: "recursivearrayiterator",
    methods: RECURSIVE_ARRAY_ITERATOR_METHODS,
    create: Some(create),
    no_new: false,
    no_clone: false,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duplicate_compacts_mixed_holes_but_keeps_packed_indices() {
        let _request = crate::RequestGuard::begin();
        let mut a = ZArray::from_list(vec![Zval::Long(1), Zval::Long(2)]);
        a.remove(&Key::Int(0));
        let Backing::Array(copy) = Backing::duplicate(&a) else {
            unreachable!()
        };
        assert_eq!(copy.used(), 2);
        assert!(copy.contains_int(1));
        a.set(Key::from("field"), Zval::Long(3));
        a.set(Key::from("last"), Zval::Long(4));
        a.remove(&Key::from("field"));
        let Backing::Array(copy) = Backing::duplicate(&a) else {
            unreachable!()
        };
        assert_eq!(copy.used(), copy.len());
        assert_eq!(copy.next_index(), a.next_index());
        let owner = ArrayHandle::new(a);
        let _alias = owner.clone();
        let Backing::Array(copy) = Backing::from_argument(owner.clone()) else {
            unreachable!()
        };
        assert!(!ArrayHandle::ptr_eq(&copy, &owner));
    }

    #[test]
    fn first_fetch_skips_holes_without_moving_the_shared_cursor() {
        let _request = crate::RequestGuard::begin();
        let mut a = ZArray::from_list(vec![Zval::Null, Zval::Long(3), Zval::Long(4)]);
        a.remove(&Key::Int(0));
        let slot = Cell::new(0);
        let mut first = true;
        assert!(matches!(
            fetch_bucket(&a, &slot, &mut first, true),
            Some((Zval::Long(1), Zval::Long(3)))
        ));
        assert!(!first);
        assert_eq!(slot.get(), 0);
        assert!(matches!(
            fetch_bucket(&a, &slot, &mut first, false),
            Some((Zval::Undef, Zval::Long(4)))
        ));
        assert_eq!(slot.get(), 2);
        assert!(fetch_bucket(&a, &slot, &mut first, true).is_none());
        assert_eq!(slot.get(), 3);
    }
}
