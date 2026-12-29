//! Class/object functions (PHP builtins, SPL helpers).

#![forbid(unsafe_code)]

use crate::args::Arguments as CallArgs;
use crate::array::ArrayHandle;
use std::borrow::Cow;
use std::rc::Rc;

use super::{BuiltinClass, arg, has_arg};
use crate::array::{FastBuildHasher, FastHashMap, Key, ZArray};
use crate::class::ClassEntry;
use crate::func::{BuiltinFn, acc};
use crate::object::{Extra, WeakZObj, ZObj};
use crate::vm::Vm;
use crate::vm::objects::unmangle;
use crate::zval::{ZRef, ZStr, Zval};

fn sensitive_value_ctor(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = vm.this() else {
        return Zval::Null;
    };
    let v = arg(args, 0);
    if let Some(slot) = o.props.borrow_mut().first_mut() {
        *slot = v;
    }
    Zval::Null
}

fn sensitive_value_get(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    vm.this()
        .and_then(|o| o.props.borrow().first().cloned())
        .unwrap_or(Zval::Null)
}

fn sensitive_value_debug(_vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    Zval::new_arr()
}

pub static SENSITIVE_PARAMETER_VALUE: BuiltinClass = BuiltinClass::new(
    "sensitiveparametervalue",
    &[
        ("__construct", sensitive_value_ctor),
        ("getvalue", sensitive_value_get),
        ("__debuginfo", sensitive_value_debug),
    ],
);

pub static STDCLASS: BuiltinClass = BuiltinClass::new("stdclass", &[]);

// ---- weakrefs.c -------------------------------------------------------------------

/// A `WeakZObj` in the object's native slot; `get()` upgrades it.
struct WeakRefData(WeakZObj);

type WeakRefIndex = FastHashMap<*const crate::object::ZObject, WeakZObj>;

thread_local! {
    /// One live WeakReference per referent. WeakRefData holds the referent's
    /// allocation, so its address stays unique even after the PHP handle is reused.
    static WEAKREFS: std::cell::RefCell<WeakRefIndex> =
        const { std::cell::RefCell::new(WeakRefIndex::with_hasher(FastBuildHasher)) };
}

impl Drop for WeakRefData {
    fn drop(&mut self) {
        // A replacement may already exist if destruction reentered PHP.
        let _ = WEAKREFS.try_with(|refs| {
            let mut refs = refs.borrow_mut();
            let key = self.0.as_ptr();
            // GC can detach native state while still pinning the object.
            if let std::collections::hash_map::Entry::Occupied(entry) = refs.entry(key)
                && entry
                    .get()
                    .upgrade()
                    .is_none_or(|r| r.flags.get() & crate::object::oflags::FREE_CALLED != 0)
            {
                entry.remove();
            }
        });
    }
}

fn weakref_create(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Zval::Obj(o) = arg(args, 0) else {
        return Zval::Null;
    };
    let key = o.as_ptr();
    // Registration sets HAS_WEAK for the lifetime of the referent. Its
    // first WeakReference needs only the insertion into the index.
    if o.flags() & crate::object::oflags::HAS_WEAK != 0
        && let Some(r) = WEAKREFS.with(|refs| refs.borrow().get(&key).and_then(WeakZObj::upgrade))
    {
        return Zval::Obj(ZObj::from_rc(r));
    }
    let Some(ce) = vm.find_class(b"WeakReference") else {
        return Zval::Null;
    };
    let r = vm.instantiate_raw(&ce);
    o.set_flag(crate::object::oflags::HAS_WEAK);
    r.set_flag(crate::object::oflags::HAS_WEAK);
    r.native::<WeakRefData, ()>(|d| d.0 = o.downgrade());
    WEAKREFS.with(|refs| refs.borrow_mut().insert(key, r.downgrade()));
    Zval::Obj(r)
}

fn weakref_get(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = vm.this() else {
        return Zval::Null;
    };
    let Some(w) = o.native::<WeakRefData, Option<WeakZObj>>(|d| Some(d.0.clone())) else {
        return Zval::Null;
    };
    let Some(w) = w else { return Zval::Null };
    match w.upgrade() {
        Some(rc) => Zval::Obj(crate::object::ZObj::from_rc(rc)),
        None => Zval::Null,
    }
}

/// `weakref_get_properties_for(DEBUG)`: `["object" => $obj]` while the
/// referent is alive.
pub fn debug_props_weakref(o: &ZObj) -> ZArray {
    let mut a = ZArray::new();
    let w = o.native::<WeakRefData, Option<WeakZObj>>(|d| Some(d.0.clone()));
    let v = match w.flatten().and_then(|w| w.upgrade()) {
        Some(rc) => Zval::Obj(crate::object::ZObj::from_rc(rc)),
        None => Zval::Null,
    };
    a.set(Key::Str(ZStr::from_slice(b"object")), v);
    a
}

pub static WEAK_REFERENCE: BuiltinClass = BuiltinClass {
    name: "weakreference",
    methods: &[
        ("create", weakref_create),
        ("get", weakref_get),
        ("__construct", weakref_ctor),
    ],
    create: Some(|_, _| Extra::Native(Box::new(WeakRefData(WeakZObj::new())))),
    no_new: false,
    no_clone: false,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

fn weakref_ctor(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    // weakrefs.c: weakref_constructor
    vm.plain_error(
        "Direct instantiation of WeakReference is not allowed, use WeakReference::create instead",
    );
    Zval::Null
}

use super::weakmap_storage::WeakMapBody;
/// `weakmap`: weak keys, strong values, insertion ordered.
pub use super::weakmap_storage::WeakMapData;

thread_local! {
    /// live WeakMaps, so the collector can find the entries of a key
    static WEAKMAPS: std::cell::RefCell<Vec<WeakZObj>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

pub fn register_map(o: &ZObj) {
    WEAKMAPS.with(|m| {
        let mut m = m.borrow_mut();
        m.retain(|w| w.strong_count() > 0);
        m.push(o.downgrade());
    });
}

/// Prune expired registrations once per collection, outside the graph walk.
pub(crate) fn prune_maps() {
    WEAKMAPS.with(|maps| maps.borrow_mut().retain(|map| map.strong_count() > 0));
}

pub(crate) fn has_registered_maps() -> bool {
    WEAKMAPS.with(|maps| !maps.borrow().is_empty())
}

/// Empty maps contribute no conditional edges. Keep their registrations for
/// later writes and inspect the raw owners without buffering new object roots.
pub(crate) fn has_active_maps() -> bool {
    WEAKMAPS.with(|maps| {
        let mut maps = maps.borrow_mut();
        maps.retain(|map| map.strong_count() != 0);
        maps.iter().any(|map| {
            let Some(owner) = map.upgrade() else {
                return false;
            };
            let Ok(extra) = owner.extra.try_borrow() else {
                return true;
            };
            !empty_map(&extra)
        })
    })
}

/// Neither the registry scan nor a directly reachable map can assume
/// that an inaccessible body has no conditional edges.
pub(crate) fn empty_map(extra: &Extra) -> bool {
    let Extra::Native(data) = extra else {
        return false;
    };
    data.downcast_ref::<WeakMapData>().is_some_and(|map| {
        map.body
            .try_borrow()
            .is_ok_and(|body| body.entries.is_empty())
    })
}

/// Pin every live map before releasing the registry borrow. Keep the
/// first pin inline even when the registry also contains expired maps.
fn live_map_snapshot(maps: &[WeakZObj]) -> impl Iterator<Item = ZObj> + use<> {
    let mut live = maps
        .iter()
        .filter_map(|map| map.upgrade().map(ZObj::from_rc));
    let first = live.next();
    let rest: Vec<_> = live.collect();
    first.into_iter().chain(rest)
}

fn for_each_live_map(mut f: impl FnMut(&ZObj)) {
    let snapshot = WEAKMAPS.with(|maps| live_map_snapshot(&maps.borrow()));
    for map in snapshot {
        f(&map);
    }
}

/// True when some WeakMap still has an entry for this object.
pub fn has_weak_entry(o: &ZObj) -> bool {
    let p = o.as_ptr();
    let mut found = false;
    for_each_key_entry(p, |_, _| found = true);
    found
}

/// Entries whose weak key is `key`: `(map, value)`. The callback must not
/// re-enter the map. Clones are the caller's concern; this only borrows.
pub(crate) fn for_each_key_entry(
    key: *const crate::object::ZObject,
    mut f: impl FnMut(&crate::kernel::rc::KernelRc<crate::object::ZObject>, &Zval),
) {
    for_each_live_map(|map| {
        with_map(map, |d| {
            // Each key occurs at most once per map. The weak allocation
            // preserves its address, so only pin the matching key.
            if let Some((k, v)) = d.entries.iter().find(|(k, _)| k.as_ptr() == key)
                && let Some(_pin) = k.upgrade()
            {
                f(map.rc(), v);
            }
        });
    });
}

/// Entries stored in this WeakMap: `(key, value)`.
pub(crate) fn for_each_map_entry(
    map_ptr: *const crate::object::ZObject,
    mut f: impl FnMut(&crate::kernel::rc::KernelRc<crate::object::ZObject>, &Zval),
) {
    for_each_live_map(|map| {
        if map.as_ptr() != map_ptr {
            return;
        }
        with_map(map, |d| {
            for (k, v) in d.entries.iter() {
                let Some(k) = k.upgrade() else { continue };
                f(&k, v);
            }
        });
    });
}

/// `weakrefs_notify`: a freed object's WeakMap entry (and its value) is
/// released with it. The value is dropped outside the map's borrow.
pub fn notify_freed(o: &crate::object::ZObject) {
    let p = o as *const crate::object::ZObject;
    // an object can also be freed during thread-local teardown
    let _ = WEAKMAPS.try_with(|maps| {
        let Ok(registry) = maps.try_borrow() else {
            return;
        };
        // A WeakReference alone also sets HAS_WEAK.
        if registry.is_empty() {
            return;
        }
        let snapshot = live_map_snapshot(&registry);
        drop(registry);
        let mut dropped = Vec::new();
        for map in snapshot {
            with_map(&map, |d| {
                let mut i = 0;
                while i < d.entries.len() {
                    let key = &d.entries[i].0;
                    if key.as_ptr() == p || key.strong_count() == 0 {
                        dropped.push(d.remove(i));
                    } else {
                        i += 1;
                    }
                }
            });
        }
        drop(dropped);
    });
}

/// `gc_collect_white`: an entry dies with its key. The values are returned
/// still alive so the collector can dismantle a value that is itself garbage
/// before the last `Rc` drops.
pub fn purge_collected_keys(dead: &crate::array::FastHashSet<usize>) -> Vec<Zval> {
    let mut held = Vec::new();
    if dead.is_empty() {
        return held;
    }
    for_each_live_map(|map| {
        with_map(map, |d| {
            let mut i = 0;
            while i < d.entries.len() {
                let dead_key = match d.entries[i].0.upgrade() {
                    Some(k) => dead.contains(&(crate::kernel::rc::KernelRc::as_ptr(&k) as usize)),
                    None => true,
                };
                if dead_key {
                    held.push(d.remove(i));
                } else {
                    i += 1;
                }
            }
        });
    });
    held
}

pub fn is_weakmap(o: &ZObj) -> bool {
    o.ce().lcname.as_bytes() == b"weakmap"
}

fn map_body(o: &ZObj) -> Option<Rc<std::cell::RefCell<WeakMapBody>>> {
    o.native::<WeakMapData, _>(|data| data.body.clone())
}

fn with_map<R>(o: &ZObj, f: impl FnOnce(&mut WeakMapBody) -> R) -> Option<R> {
    let body = map_body(o)?;
    let result = f(&mut body.borrow_mut());
    Some(result)
}

fn with_live_map<R>(o: &ZObj, f: impl FnOnce(&mut WeakMapBody) -> R) -> Option<R> {
    let body = map_body(o)?;
    let removed = body.borrow_mut().purge();
    drop(removed);
    let result = f(&mut body.borrow_mut());
    Some(result)
}

/// `weakmap_clone_obj`: the entries are copied (same weak keys).
pub fn clone_data(o: &ZObj) -> Option<Extra> {
    if !is_weakmap(o) {
        return None;
    }
    with_map(o, |d| {
        Extra::Native(Box::new(WeakMapData::from_entries(d.entries.clone())))
    })
}

fn find(d: &WeakMapBody, o: &ZObj) -> Option<usize> {
    d.entries.iter().position(|(k, _)| {
        k.upgrade()
            .is_some_and(|x| ZObj::ptr_eq(&ZObj::from_rc(x), o))
    })
}

fn key_arg(vm: &mut Vm, v: &Zval) -> Option<ZObj> {
    match v.deref() {
        Zval::Obj(o) => Some(o),
        _ => {
            vm.type_error("WeakMap key must be an object");
            None
        }
    }
}

fn not_contained(vm: &mut Vm, o: &ZObj) {
    vm.plain_error(format!(
        "Object {}#{} not contained in WeakMap",
        o.class_name().c_str(),
        o.handle()
    ));
}

fn weakmap_offset_get(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(map) = vm.this() else {
        return Zval::Null;
    };
    let Some(key) = key_arg(vm, &arg(args, 0)) else {
        return Zval::Null;
    };
    let v = with_live_map(&map, |d| find(d, &key).map(|i| d.entries[i].1.clone())).flatten();
    match v {
        Some(v) => v.deref(),
        None => {
            not_contained(vm, &key);
            Zval::Null
        }
    }
}

fn weakmap_offset_set(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(map) = vm.this() else {
        return Zval::Null;
    };
    let v = arg(args, 1);
    set_dim(vm, &map, Some(arg(args, 0)), v);
    Zval::Null
}

fn weakmap_offset_exists(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(map) = vm.this() else {
        return Zval::Bool(false);
    };
    let Some(key) = key_arg(vm, &arg(args, 0)) else {
        return Zval::Bool(false);
    };
    let found = with_live_map(&map, |d| {
        find(d, &key).is_some_and(|i| !matches!(d.entries[i].1.deref(), Zval::Null))
    })
    .unwrap_or(false);
    Zval::Bool(found)
}

fn weakmap_offset_unset(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(map) = vm.this() else {
        return Zval::Null;
    };
    let Some(key) = key_arg(vm, &arg(args, 0)) else {
        return Zval::Null;
    };
    // a key that is not in the map is not an error
    let removed = with_live_map(&map, |d| find(d, &key).map(|i| d.remove(i)));
    drop(removed);
    Zval::Null
}

fn weakmap_count(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(map) = vm.this() else {
        return Zval::Long(0);
    };
    let n = with_live_map(&map, |d| d.entries.len() as i64).unwrap_or(0);
    Zval::Long(n)
}

/// `weakmap_write_dimension`: append is an error, keys must be objects,
/// an existing key keeps its position.
pub fn set_dim(vm: &mut Vm, map: &ZObj, key: Option<Zval>, v: Zval) {
    let Some(key) = key else {
        vm.plain_error("Cannot append to WeakMap");
        return;
    };
    let Some(key) = key_arg(vm, &key) else {
        return;
    };
    let replaced = with_live_map(map, |d| match find(d, &key) {
        Some(i) => Some(std::mem::replace(&mut d.entries[i].1, v)),
        None => {
            key.set_flag(crate::object::oflags::HAS_WEAK);
            d.push(key.downgrade(), v);
            None
        }
    });
    drop(replaced);
}

/// `weakmap_read_dimension`: `None`-mode is a read; `want_ref` makes the
/// stored value a reference (BP_VAR_W/RW).
pub fn read_dim(vm: &mut Vm, map: &ZObj, key: Option<&Zval>, want_ref: bool, is: bool) -> Zval {
    let Some(key) = key else {
        vm.plain_error("Cannot append to WeakMap");
        return Zval::Undef;
    };
    let Some(key) = key_arg(vm, key) else {
        return Zval::Undef;
    };
    let v = with_live_map(map, |d| {
        let i = find(d, &key)?;
        let cur = d.entries[i].1.clone();
        if want_ref {
            // `weakmap_read_dimension`: ZVAL_MAKE_REF, then the caller's
            // ZVAL_UNREF turns a single-owner result back into a value
            return Some(match cur {
                Zval::Ref(_) => cur,
                v => {
                    let r = ZRef::new(v);
                    d.entries[i].1 = Zval::Ref(r.clone());
                    Zval::Ref(r)
                }
            });
        }
        Some(cur)
    })
    .flatten();
    match v {
        Some(v) if want_ref => v,
        Some(v) => v.deref(),
        None if is => Zval::Undef,
        None => {
            not_contained(vm, &key);
            Zval::Undef
        }
    }
}

/// `weakmap_read_dimension` for the VM's W/RW fetch: the entry's zval is
/// returned directly (`ZVAL_MAKE_REF` + the caller's `ZVAL_UNREF` cancel out
/// when nothing else holds the reference, leaving a plain value).
pub(crate) fn read_dim_slot(
    vm: &mut Vm,
    map: &ZObj,
    key: Option<&Zval>,
) -> Option<super::classes::DimSlot> {
    let key = key_arg(vm, key?)?;
    let (slot, retired) = with_live_map(map, |d| {
        let i = find(d, &key)?;
        // fetch_dimension_address unwraps a sole-owner reference returned
        // by the handler. Move its payload without another PHP owner, then
        // release its sources/registry metadata after the map borrow ends.
        let retired = if matches!(&d.entries[i].1, Zval::Ref(reference) if reference.refcount() == 1) {
            let Zval::Ref(reference) = std::mem::replace(&mut d.entries[i].1, Zval::Undef) else {
                unreachable!()
            };
            d.entries[i].1 = reference.0.val.replace(Zval::Undef);
            Some(reference)
        } else {
            None
        };
        let slot = match &d.entries[i].1 {
            Zval::Ref(reference) => super::classes::DimSlot::NativeReference(
                crate::reference_identity::ReferenceIdentity::capture(reference),
            ),
            _ => super::classes::DimSlot::WeakMapEntry(d.location(i)),
        };
        Some((slot, retired))
    }).flatten()?;
    drop(retired);
    Some(slot)
}

pub fn has_dim(vm: &mut Vm, map: &ZObj, key: &Zval, empty: bool) -> bool {
    let Some(key) = key_arg(vm, key) else {
        return empty;
    };
    let v = with_live_map(map, |d| find(d, &key).map(|i| d.entries[i].1.clone())).flatten();
    match v {
        // `read_dimension(BP_VAR_IS)` yields NULL, which empty() sees as empty
        None => empty,
        Some(v) if empty => !crate::vm::ops::truthy(&v.deref()),
        Some(v) => !matches!(v.deref(), Zval::Null),
    }
}

pub fn unset_dim(vm: &mut Vm, map: &ZObj, key: &Zval) {
    let Some(key) = key_arg(vm, key) else {
        return;
    };
    let removed = with_live_map(map, |d| find(d, &key).map(|i| d.remove(i)));
    drop(removed);
}

/// One `foreach` step: `(key object, value)`. `pos` skips freed keys.
pub fn iter_fetch(map: &ZObj, pos: &mut usize, by_ref: bool) -> Option<(Zval, Zval)> {
    with_live_map(map, |d| {
        let (k, v) = d.entries.get_mut(*pos)?;
        let k = ZObj::from_rc(k.upgrade()?);
        let v = if by_ref {
            if let Zval::Ref(r) = v {
                Zval::Ref(r.clone())
            } else {
                let r = ZRef::new(v.deref());
                *v = Zval::Ref(r.clone());
                Zval::Ref(r)
            }
        } else {
            v.deref()
        };
        *pos += 1;
        Some((Zval::Obj(k), v))
    })
    .flatten()
}

pub fn iter_len(map: &ZObj) -> usize {
    with_live_map(map, |d| d.entries.len()).unwrap_or(0)
}

pub struct WeakMapIterData {
    map: ZObj,
    pos: usize,
    _wrapper: crate::object::IterHandle,
}

pub fn is_weakmap_iter(o: &ZObj) -> bool {
    match &*o.extra.borrow() {
        Extra::Native(d) => d.is::<WeakMapIterData>(),
        _ => false,
    }
}

fn weakmap_get_iterator(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(map) = vm.this() else {
        return Zval::Null;
    };
    let Some(ce) = vm.find_class_noload(b"internaliterator") else {
        return Zval::Null;
    };
    let it = vm.instantiate_raw(&ce);
    *it.extra.borrow_mut() = Extra::Native(Box::new(WeakMapIterData {
        map,
        pos: 0,
        _wrapper: crate::object::IterHandle::take(),
    }));
    Zval::Obj(it)
}

fn weakmap_iter_entry(o: &ZObj) -> Option<(ZObj, Zval)> {
    let (map, pos) = o.native(|d: &mut WeakMapIterData| (d.map.clone(), d.pos))?;
    with_live_map(&map, |d| {
        let (key, value) = d.entries.get(pos)?;
        Some((ZObj::from_rc(key.upgrade()?), value.deref()))
    })
    .flatten()
}

pub fn weakmap_iter_current(o: &ZObj) -> Zval {
    weakmap_iter_entry(o)
        .map(|(_, value)| value)
        .unwrap_or(Zval::Null)
}

pub fn weakmap_iter_key(o: &ZObj) -> Zval {
    weakmap_iter_entry(o)
        .map(|(key, _)| Zval::Obj(key))
        .unwrap_or(Zval::Null)
}

pub fn weakmap_iter_valid(o: &ZObj) -> bool {
    weakmap_iter_entry(o).is_some()
}

pub fn weakmap_iter_next(o: &ZObj) {
    o.native(|d: &mut WeakMapIterData| d.pos += 1);
}

pub fn weakmap_iter_rewind(o: &ZObj) {
    o.native(|d: &mut WeakMapIterData| d.pos = 0);
}

/// `weakmap_get_properties_for(DEBUG)`: a list of `["key", "value"]`
/// pairs.
pub fn debug_props(map: &ZObj) -> ZArray {
    let mut out = ZArray::new();
    with_live_map(map, |d| {
        for (k, v) in d.entries.iter() {
            let Some(k) = k.upgrade() else { continue };
            let mut pair = ZArray::new();
            pair.set(
                Key::Str(ZStr::from_slice(b"key")),
                Zval::Obj(ZObj::from_rc(k)),
            );
            pair.set(Key::Str(ZStr::from_slice(b"value")), v.clone());
            out.push(Zval::arr(pair));
        }
    });
    out
}

pub static WEAK_MAP: BuiltinClass = BuiltinClass {
    name: "weakmap",
    methods: &[
        ("offsetget", weakmap_offset_get),
        ("offsetset", weakmap_offset_set),
        ("offsetexists", weakmap_offset_exists),
        ("offsetunset", weakmap_offset_unset),
        ("count", weakmap_count),
        ("getiterator", weakmap_get_iterator),
    ],
    create: Some(|_, _| Extra::Native(Box::new(WeakMapData::from_entries(Vec::new())))),
    no_new: false,
    no_clone: false,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

// ---- attributes.c ---------------------------------------------------------------------

fn set_prop(o: &ZObj, i: usize, v: Zval) {
    if let Some(slot) = o.props.borrow_mut().get_mut(i) {
        *slot = v;
    }
}

/// `Attribute::__construct`: `$flags` defaults to `Attribute::TARGET_ALL`.
fn attribute_ctor(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let flags = match args.first().map(|v| v.deref()) {
        None => 127,
        Some(Zval::Long(l)) => l,
        Some(Zval::Undef) => 127,
        Some(v) => {
            vm.type_error(format!(
                "Attribute::__construct(): Argument #1 ($flags) must be of type int, {} given",
                v.value_name()
            ));
            return Zval::Null;
        }
    };
    if let Some(o) = vm.this() {
        set_prop(&o, 0, Zval::Long(flags));
    }
    Zval::Null
}

/// `Deprecated::__construct(?string $message = null, ?string $since = null)`.
/// `?string` coercion for the `Deprecated`/`NoDiscard` constructors
/// (`Z_PARAM_STR_OR_NULL`): strict types reject a non-string outright, weak
/// mode only accepts scalars the engine can convert silently.
fn attr_str_arg(vm: &mut Vm, class: &str, args: &CallArgs, i: usize, name: &str) -> Option<Zval> {
    let v = match args.get(i).as_deref() {
        Some(Zval::Undef) | None => return Some(Zval::Null),
        Some(v) => v.deref(),
    };
    let s = match &v {
        Zval::Null => return Some(Zval::Null),
        Zval::Str(s) => s.clone(),
        Zval::Bool(true) => ZStr::from("1"),
        Zval::Bool(false) => ZStr::from(""),
        Zval::Long(l) => ZStr::from(l.to_string().as_str()),
        Zval::Double(f) => ZStr::from(format!("{f}").as_str()),
        _ => {
            let err = |vm: &mut Vm| {
                vm.type_error(format!(
                    "{class}::__construct(): Argument #{} (${name}) must be of type ?string, {} given",
                    i + 1,
                    v.value_name()
                ));
            };
            err(vm);
            return None;
        }
    };
    // a deprecation-free coercion unless strict types: arrays/objects above are
    // already errors, so only the scalar conversions reach here
    Some(Zval::Str(s))
}

/// `Deprecated::__construct(?string $message = null, ?string $since = null)`;
/// both properties are readonly, so a repeat call throws.
fn deprecated_ctor(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = vm.this() else {
        return Zval::Null;
    };
    for (i, name) in ["message", "since"].iter().enumerate() {
        let Some(v) = attr_str_arg(vm, "Deprecated", args, i, name) else {
            return Zval::Null;
        };
        if set_readonly_prop(vm, &o, i, name, v).is_none() {
            return Zval::Null;
        }
    }
    Zval::Null
}

/// `NoDiscard::__construct(?string $message = null)`.
fn nodiscard_ctor(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = vm.this() else {
        return Zval::Null;
    };
    let Some(v) = attr_str_arg(vm, "NoDiscard", args, 0, "message") else {
        return Zval::Null;
    };
    set_readonly_prop(vm, &o, 0, "message", v);
    Zval::Null
}

/// `update_property_ex` on a readonly property: the second write throws
/// (attributes.c's `The assignment might fail due to 'readonly'`).
fn set_readonly_prop(vm: &mut Vm, o: &ZObj, slot: usize, name: &str, v: Zval) -> Option<()> {
    let prop = o.ce().props.get(name.as_bytes())?;
    if prop.is_readonly() {
        if !matches!(o.props.borrow().get(slot), Some(Zval::Undef) | None) {
            vm.throw_error(
                "Error",
                format!(
                    "Cannot modify readonly property {}::${name}",
                    o.class_name().to_string_lossy()
                ),
            );
            return None;
        }
        // an uninitialized readonly slot may be written once
        o.props.borrow().get(slot)?;
    }
    set_prop(o, slot, v);
    Some(())
}

/// `ReturnTypeWillChange`/`AllowDynamicProperties`/`SensitiveParameter`/`Override`
/// take no parameters and store nothing.
fn noop_attr_ctor(_vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    Zval::Null
}

pub static ATTRIBUTE: BuiltinClass =
    BuiltinClass::new("attribute", &[("__construct", attribute_ctor)]);
pub static RETURN_TYPE_WILL_CHANGE: BuiltinClass =
    BuiltinClass::new("returntypewillchange", &[("__construct", noop_attr_ctor)]);
pub static ALLOW_DYNAMIC_PROPERTIES: BuiltinClass =
    BuiltinClass::new("allowdynamicproperties", &[("__construct", noop_attr_ctor)]);
pub static SENSITIVE_PARAMETER: BuiltinClass =
    BuiltinClass::new("sensitiveparameter", &[("__construct", noop_attr_ctor)]);
pub static OVERRIDE: BuiltinClass =
    BuiltinClass::new("override", &[("__construct", noop_attr_ctor)]);
pub static DEPRECATED: BuiltinClass =
    BuiltinClass::new("deprecated", &[("__construct", deprecated_ctor)]);
pub static NODISCARD: BuiltinClass =
    BuiltinClass::new("nodiscard", &[("__construct", nodiscard_ctor)]);

fn caller_scope(vm: &Vm) -> Option<Rc<ClassEntry>> {
    let fi = vm.caller_frame_idx();
    vm.frames[fi].scope.clone()
}

fn get_class(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    match args.deref_value(0) {
        Some(Zval::Obj(o)) => Zval::Str(o.class_name().clone()),
        None | Some(Zval::Undef) => {
            let Some(scope) = caller_scope(vm) else {
                vm.plain_error("get_class() without arguments must be called from within a class");
                return Zval::Null;
            };
            // builtin_functions.c:637: still allowed, but deprecated
            vm.deprecated("Calling get_class() without arguments is deprecated");
            if vm.exception.is_some() {
                return Zval::Null;
            }
            Zval::Str(scope.name.clone())
        }
        Some(other) => {
            vm.type_error(format!(
                "get_class(): Argument #1 ($object) must be of type object, {} given",
                other.value_name()
            ));
            Zval::Null
        }
    }
}

fn get_parent_class(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let ce = if !has_arg(args, 0) {
        vm.deprecated("Calling get_parent_class() without arguments is deprecated");
        caller_scope(vm)
    } else {
        match arg(args, 0) {
            Zval::Obj(o) => Some(o.ce().clone()),
            Zval::Str(s) => match vm.find_class(&s) {
                Some(c) => Some(c),
                None => {
                    vm.type_error(
                        "get_parent_class(): Argument #1 ($object_or_class) must be an object or a valid class name, string given",
                    );
                    return Zval::Null;
                }
            },
            other => {
                vm.type_error(format!(
                    "get_parent_class(): Argument #1 ($object_or_class) must be an object or a valid class name, {} given",
                    other.value_name()
                ));
                return Zval::Null;
            }
        }
    };
    match ce.and_then(|c| c.parent.clone()) {
        Some(p) => Zval::Str(p.name.clone()),
        None => Zval::Bool(false),
    }
}

fn get_called_class(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let fi = vm.caller_frame_idx();
    match vm.frames[fi].called_scope.clone() {
        Some(c) => Zval::Str(c.name.clone()),
        None => {
            vm.plain_error("get_called_class() must be called from within a class");
            Zval::Null
        }
    }
}

/// `check_property_access` for an unmangled property name: failure when
/// the name resolves to a non-public property in the current scope.
fn shadowed_unmangled(
    vm: &mut Vm,
    ce: &Rc<ClassEntry>,
    name: &[u8],
    scope: Option<&Rc<ClassEntry>>,
) -> bool {
    match vm.prop_lookup_inner(ce, name, scope, true) {
        crate::vm::objects::PropLookup::Slot(_, info)
        | crate::vm::objects::PropLookup::Hooked(info) => info.flags & acc::PUBLIC == 0,
        _ => false,
    }
}

fn get_object_vars(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Zval::Obj(o) = arg(args, 0) else {
        return Zval::Null;
    };
    if crate::vm::objects::plain_stdclass(&o) {
        let props = o.dyn_props.borrow();
        let Some(props) = props.as_ref() else {
            return Zval::arr(ZArray::new());
        };
        // Plain stdClass has no declared slots or scope-dependent visibility.
        // Convert property names to array keys and unwrap unshared references
        // the same way as the standard object-vars walk.
        let mut out = ZArray::with_capacity(props.len());
        for (key, value) in props.iter() {
            let key = match &*key {
                Key::Str(name) => Key::from_zstr(name),
                key => key.clone(),
            };
            if out.get(&key).is_none() {
                let value = match &*value {
                    Zval::Ref(reference) if reference.refcount() == 1 => reference.get(),
                    value => value.clone(),
                };
                out.set(key, value);
            }
        }
        return Zval::arr(out);
    }
    let scope = caller_scope(vm);
    // an object with its own `get_properties` handler (SimpleXMLElement) hands
    // its table back as is, without the scope filtering
    if let Some(a) = crate::builtins::classes::object_properties_hook(vm, &o, false, true) {
        #[cfg(all(unix, feature = "ext-ev"))]
        if super::ev::has_object_properties(&o) {
            let mut visible = ZArray::new();
            for (key, value) in a.iter() {
                let key = if let Key::Str(name) = &*key {
                    if !vm.prop_name_accessible(o.ce(), name, scope.as_ref()) {
                        continue;
                    }
                    let (_, plain) = crate::vm::objects::unmangle(name.as_bytes());
                    Key::from_bytes(plain)
                } else {
                    key.clone()
                };
                if visible.get(&key).is_none() {
                    visible.set(key, value.clone());
                }
            }
            return Zval::arr(visible);
        }
        return Zval::arr(a);
    }
    let mut out = ZArray::new();
    let ce = o.ce().clone();
    let resolved;
    let o = if crate::builtins::lazy::must_init(&o) {
        match crate::builtins::lazy::init_lazy(vm, &o) {
            Some(inst) => {
                resolved = inst;
                resolved
            }
            None => return Zval::Null,
        }
    } else {
        o
    };
    // `get_properties_for(PROP_PURPOSE_GET_OBJECT_VARS)`: a class
    // with hooked properties builds its table from the property info. An
    // object with its own `get_properties` handler (SimpleXMLElement) keeps
    // handing its table back as is, without the scope filtering.
    if crate::builtins::classes::hooked_props(&o) {
        let table = vm.hooked_object_props(
            &o,
            crate::vm::objects::HookedProps::ObjectVars(scope.as_ref().map(|scope| scope.id)),
        );
        let entries = table.iter().filter_map(|(k, v)| {
            let Key::Str(s) = &*k else { return None };
            // `check_property_access` runs on the table's own key, then
            // `unmangle_property_name_ex` names the result
            let (cls, plain) = crate::vm::objects::unmangle(s.as_bytes());
            let visible = match cls {
                None => true,
                Some(b"*") => crate::vm::objects::check_protected(&ce, scope.as_ref()),
                Some(c) => scope.as_ref().is_some_and(|sc| sc.name.as_bytes() == c),
            };
            visible.then(|| (Key::Str(ZStr::from_slice(plain)), v.clone()))
        });
        #[cfg(all(unix, feature = "ext-ev"))]
        if super::ev::has_object_properties(&o) {
            return Zval::arr(ZArray::from_property_buckets(entries));
        }
        for (key, value) in entries {
            if out.get(&key).is_none() {
                out.set(key, value);
            }
        }
        return Zval::arr(out);
    }
    for info in &ce.slots {
        // check the live refcount: cloning the property table first would
        // bump a sole reference to 2 and hide the unwrap
        let v = {
            let props = o.props.borrow();
            let Some(v) = props.get(info.slot as usize) else {
                continue;
            };
            if v.is_undef() {
                continue;
            }
            match v {
                Zval::Ref(r) if r.refcount() == 1 => r.get(),
                v => v.clone(),
            }
        };
        if !vm.prop_visible(info, &ce, scope.as_ref()) {
            continue;
        }
        // `check_property_access` on an unmangled name fails when the
        // scope's property is private or protected: the child's public
        // property, and a dynamic one, are shadowed.
        if info.flags & acc::PUBLIC != 0
            && shadowed_unmangled(vm, &ce, info.name.as_bytes(), scope.as_ref())
        {
            continue;
        }
        let key = Key::Str(info.name.clone());
        // `hash_str_add_new`: the first writer wins.
        // A reference nothing else holds was copied by value above
        // (`Z_REFCOUNT == 1`), so a later write to the property does not
        // show up in this array (bug 71336).
        if out.get(&key).is_none() {
            out.set(key, v);
        }
    }
    if let Some(d) = o.dyn_props.borrow().as_ref() {
        for (k, v) in d.iter() {
            let key = match &*k {
                Key::Str(s) => Key::from_zstr(s),
                k => k.clone(),
            };
            if out.get(&key).is_some() {
                continue;
            }
            if let Key::Str(s) = &key
                && shadowed_unmangled(vm, &ce, s.as_bytes(), scope.as_ref())
            {
                continue;
            }
            let v = match &*v {
                Zval::Ref(r) if r.refcount() == 1 => r.get(),
                v => v.clone(),
            };
            out.set(key, v);
        }
    }
    // DateInterval/DatePeriod install a `get_properties` handler that appends
    // their native fields to the standard table
    if let Some(a) = crate::builtins::datetime::object_vars_props(vm, &o) {
        for (k, v) in a.iter() {
            if out.get(&k).is_none() {
                out.set(k.clone(), v.clone());
            }
        }
    }
    Zval::arr(out)
}

fn get_mangled_object_vars(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Zval::Obj(o) = arg(args, 0) else {
        return Zval::Null;
    };
    // `get_properties_no_lazy_init` uses the std properties table, not
    // `get_properties_for` (which is what an array cast goes through), and
    // `proptable_to_symtable` turns a numeric name into an int key.
    #[cfg(all(unix, feature = "ext-ev"))]
    let props = super::ev::properties(vm, &o, false).unwrap_or_else(|| vm.object_props_no_init(&o));
    #[cfg(not(all(unix, feature = "ext-ev")))]
    let props = vm.object_props_no_init(&o);
    let mut out = ZArray::with_capacity(props.len());
    for (k, v) in props.iter() {
        let k = match &*k {
            Key::Str(s) => Key::from_zstr(s),
            k => k.clone(),
        };
        out.set(k, v.clone());
    }
    Zval::arr(out)
}

fn get_class_vars(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let ce = match arg(args, 0).deref() {
        Zval::Obj(o) => o.ce().clone(),
        Zval::Str(s) => match vm.find_class(&s) {
            Some(c) => c,
            None => {
                // Z_PARAM_CLASS
                vm.type_error(format!(
                    "get_class_vars(): Argument #1 ($class) must be a valid class name, {} given",
                    s.to_string_lossy()
                ));
                return Zval::Null;
            }
        },
        other => {
            vm.type_error(format!(
                "get_class_vars(): Argument #1 ($class) must be a valid class name, {} given",
                other.value_name()
            ));
            return Zval::Null;
        }
    };
    vm.init_class_defaults(&ce);
    vm.init_statics(&ce);
    let scope = caller_scope(vm);
    let mut out = ZArray::new();
    let defaults = ce.defaults.borrow().clone();
    // `add_class_vars` runs twice: non-static properties, then statics. Within
    // each pass `properties_info` order is the class's own properties first,
    // then inherited ones.
    for statics in [false, true] {
        for info in ce.props.values() {
            if info.is_static() != statics
                || info.is_virtual()
                || !vm.prop_visible(info, &ce, scope.as_ref())
            {
                continue;
            }
            // uninitialized typed properties come back as NULL
            let v = if statics {
                ce.statics[info.slot as usize].borrow().deref()
            } else {
                defaults[info.slot as usize].clone()
            };
            out.set(
                Key::Str(info.name.clone()),
                if v.is_undef() { Zval::Null } else { v },
            );
        }
    }
    Zval::arr(out)
}

fn get_class_methods(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    // Z_PARAM_OBJ_OR_CLASS_NAME: the message names the given value's type
    let given = arg(args, 0);
    let ce = match &given {
        Zval::Obj(o) => o.ce().clone(),
        Zval::Str(s) => match vm.find_class(s) {
            Some(c) => c,
            None => {
                vm.type_error(
                    "get_class_methods(): Argument #1 ($object_or_class) must be an object or a valid class name, string given",
                );
                return Zval::Null;
            }
        },
        other => {
            vm.type_error(format!(
                "get_class_methods(): Argument #1 ($object_or_class) must be an object or a valid class name, {} given",
                other.value_name()
            ));
            return Zval::Null;
        }
    };
    let scope = caller_scope(vm);
    let mut out = ZArray::new();
    for f in ce.methods.values() {
        let visible = if f.flags & acc::PUBLIC != 0 {
            true
        } else if f.flags & acc::PRIVATE != 0 {
            scope.as_ref().map(|s| s.id) == f.scope
        } else {
            f.scope.is_some_and(|s| {
                crate::vm::objects::check_protected(&crate::class::class_by_id(s), scope.as_ref())
            })
        };
        if visible {
            out.push(Zval::Str(f.name.clone()));
        }
    }
    Zval::arr(out)
}

fn method_exists(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let mut buffer = [0; 128];
    let m = lookup_name_arg(vm, args, 1, &mut buffer, true);
    let subject = arg(args, 0);
    let resolved;
    let (ce, obj) = match &subject {
        Zval::Obj(o) => (o.ce(), Some(o)),
        Zval::Str(s) => {
            let Some(c) = vm.find_class(s) else {
                return Zval::Bool(false);
            };
            resolved = c;
            (&resolved, None)
        }
        other => {
            vm.type_error(format!(
                "method_exists(): Argument #1 ($object_or_class) must be of type object|string, {} given",
                other.value_name()
            ));
            return Zval::Null;
        }
    };
    if let Some(f) = ce.methods.get(m.as_ref()) {
        // a private method of an ancestor is a "shadow" for a class-name
        // lookup, but an object lookup ignores visibility
        use crate::func::acc;
        let private = f.flags & acc::PRIVATE != 0;
        let own = f.scope == Some(ce.id);
        return Zval::Bool(obj.is_some() || !private || own);
    }
    // `get_closure_invoke_method` is a handler, not a function-table
    // entry, so method_exists() special-cases it for both the class name and
    // an object (builtin_functions.c)
    if ce.lcname.as_bytes() == b"closure" && m.as_ref() == b"__invoke" {
        return Zval::Bool(true);
    }
    if let Some(o) = obj {
        // PDO's driver methods come from the object handler, not the class
        if super::pdo::driver_method(vm, o, &m).is_some() {
            return Zval::Bool(true);
        }
        // SPL delegating iterators forward to the inner iterator
        if super::spl_iterators::forward_lowercase(o, &m).is_some() {
            return Zval::Bool(true);
        }
    }
    Zval::Bool(false)
}

fn property_exists(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let subject = arg(args, 0);
    match subject {
        Zval::Obj(o) => {
            // No autoload here. Keep the original string for both the
            // declared-property lookup and any native property handler.
            let name = object_lookup_name(vm, args);
            if crate::vm::objects::plain_stdclass(&o) {
                let found = name.first() != Some(&0)
                    && o.dyn_props
                        .borrow()
                        .as_ref()
                        .is_some_and(|props| props.query_zstr(&name, |_| ()).is_some());
                o.drop_borrow();
                return Zval::Bool(found);
            }
            if declared_property_exists(o.ce(), &name) {
                return Zval::Bool(true);
            }
            // An ancestor's private property may be visible to the caller.
            let scope = caller_scope(vm);
            Zval::Bool(vm.property_exists_scoped(&o, &name, scope.as_ref()))
        }
        Zval::Str(s) => {
            let mut buffer = [0; 128];
            let name = lookup_name_arg(vm, args, 1, &mut buffer, false);
            Zval::Bool(
                vm.find_class(&s)
                    .is_some_and(|ce| declared_property_exists(&ce, &name)),
            )
        }
        other => {
            vm.type_error(format!(
                "property_exists(): Argument #1 ($object_or_class) must be of type object|string, {} given",
                other.value_name()
            ));
            Zval::Null
        }
    }
}

fn object_lookup_name(vm: &Vm, args: &CallArgs) -> ZStr {
    args.string_value(1)
        .unwrap_or_else(|| ZStr::new(vm.zval_to_bytes_silent(&arg(args, 1))))
}

fn declared_property_exists(ce: &ClassEntry, name: &[u8]) -> bool {
    ce.props
        .get(name)
        .is_some_and(|i| i.flags & acc::PRIVATE == 0 || i.ce == ce.id)
}

/// Snapshot short names on the stack. An autoloader can inspect the
/// original argument's refcount or change the variable it came from.
fn lookup_name_arg<'a>(
    vm: &Vm,
    args: &CallArgs,
    index: usize,
    buffer: &'a mut [u8],
    lowercase: bool,
) -> Cow<'a, [u8]> {
    let value = arg(args, index);
    if let Zval::Str(name) = &value
        && let Some(bytes) = buffer.get_mut(..name.len())
    {
        bytes.copy_from_slice(name);
        if lowercase {
            bytes.make_ascii_lowercase();
        }
        return Cow::Borrowed(bytes);
    }
    let mut bytes = vm.zval_to_bytes_silent(&value);
    if lowercase {
        bytes.make_ascii_lowercase();
    }
    Cow::Owned(bytes)
}

fn class_exists_kind(
    vm: &mut Vm,
    args: &CallArgs,
    accepts: impl FnOnce(&ClassEntry) -> bool,
) -> Zval {
    let mut buffer = [0; 128];
    let name = lookup_name_arg(vm, args, 0, &mut buffer, false);
    let autoload = !has_arg(args, 1) || crate::vm::ops::truthy(&arg(args, 1));
    let ce = if autoload {
        vm.find_class(&name)
    } else {
        vm.find_class_noload(&name)
    };
    Zval::Bool(ce.as_deref().is_some_and(accepts))
}

fn class_exists(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    class_exists_kind(vm, a, |c| !c.is_interface() && !c.is_trait())
}
fn interface_exists(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    class_exists_kind(vm, a, ClassEntry::is_interface)
}
fn trait_exists(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    class_exists_kind(vm, a, ClassEntry::is_trait)
}
fn enum_exists(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    class_exists_kind(vm, a, ClassEntry::is_enum)
}

fn is_a_impl(vm: &mut Vm, args: &CallArgs, subclass_only: bool) -> Zval {
    let subject = arg(args, 0);
    let allow_string = || match args.deref_value(2) {
        None | Some(Zval::Undef) => subclass_only,
        Some(value) => crate::vm::ops::truthy(&value),
    };
    let resolved;
    let (ce, target) = match &subject {
        Zval::Obj(o) => {
            // The target lookup cannot autoload. Pass the string directly
            // to the case-insensitive lookup, which has its own buffer.
            let name = object_lookup_name(vm, args);
            let ce = o.ce();
            if name == ce.name && vm.linking.is_empty() {
                return Zval::Bool(!subclass_only);
            }
            (ce, vm.find_class_noload(&name))
        }
        Zval::Str(s) if allow_string() => {
            let mut buffer = [0; 128];
            let name = lookup_name_arg(vm, args, 1, &mut buffer, false);
            let Some(c) = vm.find_class(s) else {
                return Zval::Bool(false);
            };
            resolved = c;
            if name.as_ref() == resolved.name.as_bytes() && vm.linking.is_empty() {
                return Zval::Bool(!subclass_only);
            }
            (&resolved, vm.find_class_noload(&name))
        }
        _ => return Zval::Bool(false),
    };
    let Some(target) = target else {
        return Zval::Bool(false);
    };
    if subclass_only && ce.id == target.id {
        return Zval::Bool(false);
    }
    Zval::Bool(ce.instance_of(&target))
}

fn is_a(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    is_a_impl(vm, a, false)
}
fn is_subclass_of(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    is_a_impl(vm, a, true)
}

/// `get_declared_class_impl`: the declaring entry keeps `ce->name`; an alias
/// key (`IS_ALIAS_PTR`) is the lowercased name `register_class_alias_ex`
/// stored, so the same class entry is listed again under that spelling.
fn declared_name(key: &ZStr, ce: &ClassEntry) -> Zval {
    if ce.lcname.as_bytes() == key.as_bytes() {
        Zval::Str(ce.name.clone())
    } else {
        Zval::Str(key.clone())
    }
}

fn get_declared_classes(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    // internal classes in MINIT order, whether or not this request has loaded
    // them (`EG(class_table)` after MINIT)
    let mut names: Vec<Zval> = crate::builtins::class_registry::CLASSES
        .iter()
        .filter(|name| vm.extension_registry().symbol_available(name.as_bytes()))
        .map(|n| Zval::Str(ZStr::from(*n)))
        .collect();
    names.extend(
        vm.extension_registry()
            .class_names_by_kind(php_ast::ClassKind::Class)
            .map(Zval::from),
    );
    for n in &vm.class_order {
        let Some(c) = vm.classes.get(n) else {
            continue;
        };
        if c.is_interface() || c.is_trait() {
            continue;
        }
        names.push(declared_name(n, c));
    }
    Zval::arr(ZArray::from_list(names))
}

fn get_declared_interfaces(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let mut names: Vec<Zval> = crate::builtins::class_registry::INTERFACES
        .iter()
        .filter(|name| vm.extension_registry().symbol_available(name.as_bytes()))
        .map(|n| Zval::Str(ZStr::from(*n)))
        .collect();
    names.extend(
        vm.extension_registry()
            .class_names_by_kind(php_ast::ClassKind::Interface)
            .map(Zval::from),
    );
    names.extend(
        vm.class_order
            .iter()
            .filter_map(|n| vm.classes.get(n).map(|c| (n, c)))
            .filter(|(_, c)| c.is_interface())
            .map(|(n, c)| declared_name(n, c)),
    );
    Zval::arr(ZArray::from_list(names))
}

fn get_declared_traits(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let mut names: Vec<Zval> = vm
        .extension_registry()
        .class_names_by_kind(php_ast::ClassKind::Trait)
        .map(Zval::from)
        .collect();
    names.extend(
        vm.class_order
            .iter()
            .filter_map(|n| vm.classes.get(n).map(|c| (n, c)))
            .filter(|(_, c)| c.is_trait())
            .map(|(n, c)| declared_name(n, c))
            .collect::<Vec<_>>(),
    );
    Zval::arr(ZArray::from_list(names))
}

fn class_rel(vm: &mut Vm, args: &CallArgs, which: u8) -> Zval {
    let ce = match arg(args, 0) {
        Zval::Obj(o) => o.ce().clone(),
        Zval::Str(s) => {
            let autoload = !has_arg(args, 1) || crate::vm::ops::truthy(&arg(args, 1));
            let c = if autoload {
                vm.find_class(&s)
            } else {
                vm.find_class_noload(&s)
            };
            match c {
                Some(c) => c,
                None => {
                    let fname = match which {
                        0 => "class_implements",
                        1 => "class_parents",
                        _ => "class_uses",
                    };
                    vm.warn(format!(
                        "{fname}(): Class {} does not exist{}",
                        s.to_string_lossy(),
                        if autoload {
                            " and could not be loaded"
                        } else {
                            ""
                        }
                    ));
                    return Zval::Bool(false);
                }
            }
        }
        other => {
            let fname = match which {
                0 => "class_implements",
                1 => "class_parents",
                _ => "class_uses",
            };
            vm.type_error(format!(
                "{fname}(): Argument #1 ($object_or_class) must be of type object|string, {} given",
                other.value_name()
            ));
            return Zval::Null;
        }
    };
    let mut out = ZArray::new();
    match which {
        0 => {
            for i in &ce.interfaces {
                out.set(Key::Str(i.name.clone()), Zval::Str(i.name.clone()));
            }
        }
        1 => {
            let mut p = ce.parent.clone();
            while let Some(c) = p {
                out.set(Key::Str(c.name.clone()), Zval::Str(c.name.clone()));
                p = c.parent.clone();
            }
        }
        _ => {
            for t in &ce.traits {
                out.set(Key::Str(t.name.clone()), Zval::Str(t.name.clone()));
            }
        }
    }
    Zval::arr(out)
}

fn class_implements(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    class_rel(vm, a, 0)
}
fn class_parents(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    class_rel(vm, a, 1)
}
fn class_uses(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    class_rel(vm, a, 2)
}

fn spl_object_id(_vm: &mut Vm, a: &mut CallArgs) -> Zval {
    a.object_handle(0)
        .map_or(Zval::Null, |handle| Zval::Long(i64::from(handle)))
}

fn spl_object_hash(_vm: &mut Vm, a: &mut CallArgs) -> Zval {
    a.object_handle(0).map_or(Zval::Null, |handle| {
        Zval::str(format!("{handle:016x}0000000000000000"))
    })
}

/// One entry of `spl_autoload_functions` (`autoload_func_info`): the handler
/// is resolved when it is registered, at the scope of the registering user
/// code, so a later autoload calls the same function even if that scope is
/// gone (`is_callable_ex` uses the first parent user frame).
#[derive(Clone)]
pub struct Autoloader {
    pub func: crate::func::FuncRef,
    pub this: Option<ZObj>,
    pub called_scope: Option<Rc<ClassEntry>>,
    pub closure: Option<ZObj>,
    /// the `__call` trampoline's original method name
    pub magic_name: Option<ZStr>,
    /// what `spl_autoload_functions` reports
    pub display: Zval,
}

impl Autoloader {
    /// `autoload_func_info_equals`: two trampolines compare by name.
    fn equals(&self, other: &Autoloader) -> bool {
        let obj = match (&self.this, &other.this) {
            (Some(a), Some(b)) => a.handle() == b.handle(),
            (None, None) => true,
            _ => false,
        };
        let closure = match (&self.closure, &other.closure) {
            (Some(a), Some(b)) => a.handle() == b.handle(),
            (None, None) => true,
            _ => false,
        };
        if !obj
            || !closure
            || self.called_scope.as_ref().map(|c| c.id) != other.called_scope.as_ref().map(|c| c.id)
        {
            return false;
        }
        match (&self.magic_name, &other.magic_name) {
            (Some(a), Some(b)) => a == b,
            (None, None) => crate::func::FuncRef::ptr_eq(&self.func, &other.func),
            _ => false,
        }
    }
}

/// Resolve a callable into the handler to register. The `?callable` ZPP check
/// already ran at the registering scope, so this only picks the same target.
fn resolve_autoloader(vm: &mut Vm, cb: &Zval) -> Option<Autoloader> {
    let fi = vm.user_frame_idx()?;
    // "self"/"parent"/"static" resolve at the registering scope; the ZPP
    // check suppresses the deprecation, so this conversion reports it
    let call = match cb.deref() {
        Zval::Arr(a) => match (
            a.get_int(0).map(|v| v.deref()),
            a.get_int(1).map(|v| v.deref()),
        ) {
            (Some(Zval::Str(c)), Some(Zval::Str(m))) => {
                let ce = vm.callable_class_ex(&c, false)?;
                vm.static_call_for(fi, &ce, &m, None)?
            }
            _ => vm.callable_to_call(fi, cb, false)?,
        },
        _ => vm.callable_to_call(fi, cb, false)?,
    };
    let display = match cb.deref() {
        Zval::Obj(o) => Zval::Obj(o.clone()),
        _ => {
            let name = call
                .magic_name
                .clone()
                .unwrap_or_else(|| call.func.name.clone());
            match call.func.scope {
                Some(_) => {
                    let first = match (&call.this, &call.called_scope) {
                        (Some(o), _) => Zval::Obj(o.clone()),
                        (None, Some(c)) => Zval::Str(c.name.clone()),
                        _ => Zval::Str(
                            crate::class::class_by_id(call.func.scope.unwrap())
                                .name
                                .clone(),
                        ),
                    };
                    Zval::arr(ZArray::from_list(vec![first, Zval::Str(name)]))
                }
                None => Zval::Str(name),
            }
        }
    };
    Some(Autoloader {
        func: call.func,
        this: call.this,
        called_scope: call.called_scope,
        closure: call.closure,
        magic_name: call.magic_name,
        display,
    })
}

fn spl_autoload_register(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    if !has_arg(a, 0) || arg(a, 0).is_null() {
        // the default `spl_autoload` loader
        let Some(func) = vm.find_function(b"spl_autoload") else {
            return Zval::Bool(true);
        };
        let l = Autoloader {
            display: Zval::Str(func.name.clone()),
            func,
            this: None,
            called_scope: None,
            closure: None,
            magic_name: None,
        };
        if !vm.autoloaders.iter().any(|x| x.equals(&l)) {
            vm.autoloaders.push(l);
        }
        return Zval::Bool(true);
    }
    if has_arg(a, 1) && !crate::vm::ops::truthy(&arg(a, 1)) {
        vm.error(crate::vm::E::NOTICE,
            "spl_autoload_register(): Argument #2 ($do_throw) has been ignored, spl_autoload_register() will always throw");
    }
    // the `?callable` parameter check (ZPP) already validated it
    let cb = arg(a, 0);
    if matches!(cb.deref(), Zval::Str(s) if s.as_bytes().eq_ignore_ascii_case(b"spl_autoload_call"))
    {
        vm.arg_value_error(1, "must not be the spl_autoload_call() function");
        return Zval::Null;
    }
    let prepend = has_arg(a, 2) && crate::vm::ops::truthy(&arg(a, 2));
    let Some(l) = resolve_autoloader(vm, &cb) else {
        return Zval::Null;
    };
    // duplicates are ignored
    if !vm.autoloaders.iter().any(|x| x.equals(&l)) {
        if prepend {
            vm.autoloaders.insert(0, l);
        } else {
            vm.autoloaders.push(l);
        }
    }
    Zval::Bool(true)
}

fn spl_autoload_unregister(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let cb = arg(a, 0);
    if matches!(cb.deref(), Zval::Str(s) if s.as_bytes().eq_ignore_ascii_case(b"spl_autoload_call"))
    {
        vm.error(crate::vm::E::DEPRECATED,
            "spl_autoload_unregister(): Using spl_autoload_call() as a callback for spl_autoload_unregister() is deprecated, to remove all registered autoloaders, call spl_autoload_unregister() for all values returned from spl_autoload_functions()");
        vm.autoloaders.clear();
        return Zval::Bool(true);
    }
    let before = vm.autoloaders.len();
    let Some(want) = resolve_autoloader(vm, &cb) else {
        return Zval::Bool(false);
    };
    vm.autoloaders.retain(|x| !x.equals(&want));
    Zval::Bool(vm.autoloaders.len() != before)
}

fn spl_autoload_functions(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    Zval::arr(ZArray::from_list(
        vm.autoloaders.iter().map(|l| l.display.clone()).collect(),
    ))
}

fn spl_autoload_call(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let n = vm.zval_to_bytes_silent(&arg(a, 0));
    vm.find_class(&n);
    Zval::Null
}

/// `spl_autoload`: try `<lc_name><ext>` for each comma-separated extension
/// through include_path, stopping once the class exists.
fn spl_autoload(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(name) = vm.to_zstr(&arg(a, 0)) else {
        return Zval::Null;
    };
    let exts = match arg(a, 1) {
        Zval::Str(s) if has_arg(a, 1) => s,
        _ => vm
            .autoload_extensions
            .clone()
            .unwrap_or_else(|| ZStr::from(".inc,.php")),
    };
    let mut lc = name.as_bytes();
    if lc.first() == Some(&b'\\') {
        lc = &lc[1..];
    }
    let lc = lc.to_ascii_lowercase();
    let fi = vm
        .frames
        .iter()
        .rposition(|f| f.func.op_array().is_some())
        .unwrap_or(0);
    for ext in exts.as_bytes().split(|&c| c == b',') {
        let mut file = lc.clone();
        file.extend_from_slice(ext);
        if vm.autoload_file(fi, &file, &lc) || vm.exception.is_some() {
            break;
        }
    }
    Zval::Null
}

fn spl_autoload_extensions(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    if let Zval::Str(s) = arg(a, 0)
        && has_arg(a, 0)
    {
        vm.autoload_extensions = Some(s.clone());
    }
    Zval::Str(
        vm.autoload_extensions
            .clone()
            .unwrap_or_else(|| ZStr::from(".inc,.php")),
    )
}

fn spl_classes(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    const NAMES: &[&str] = &[
        "AppendIterator",
        "ArrayIterator",
        "ArrayObject",
        "BadFunctionCallException",
        "BadMethodCallException",
        "CachingIterator",
        "CallbackFilterIterator",
        "DirectoryIterator",
        "DomainException",
        "EmptyIterator",
        "FilesystemIterator",
        "FilterIterator",
        "GlobIterator",
        "InfiniteIterator",
        "InvalidArgumentException",
        "IteratorIterator",
        "LengthException",
        "LimitIterator",
        "LogicException",
        "MultipleIterator",
        "NoRewindIterator",
        "OuterIterator",
        "OutOfBoundsException",
        "OutOfRangeException",
        "OverflowException",
        "ParentIterator",
        "RangeException",
        "RecursiveArrayIterator",
        "RecursiveCachingIterator",
        "RecursiveCallbackFilterIterator",
        "RecursiveDirectoryIterator",
        "RecursiveFilterIterator",
        "RecursiveIterator",
        "RecursiveIteratorIterator",
        "RecursiveRegexIterator",
        "RecursiveTreeIterator",
        "RegexIterator",
        "RuntimeException",
        "SeekableIterator",
        "SplDoublyLinkedList",
        "SplFileInfo",
        "SplFileObject",
        "SplFixedArray",
        "SplHeap",
        "SplMinHeap",
        "SplMaxHeap",
        "SplObjectStorage",
        "SplObserver",
        "SplPriorityQueue",
        "SplQueue",
        "SplStack",
        "SplSubject",
        "SplTempFileObject",
        "UnderflowException",
        "UnexpectedValueException",
    ];
    let mut out = ZArray::new();
    for n in NAMES {
        let s = ZStr::from(*n);
        out.set(Key::Str(s.clone()), Zval::Str(s));
    }
    let _ = vm;
    Zval::arr(out)
}

fn iterator_to_array(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let preserve = !has_arg(a, 1) || crate::vm::ops::truthy(&arg(a, 1));
    match arg(a, 0) {
        Zval::Arr(arr) => {
            if preserve {
                Zval::Arr(arr)
            } else {
                Zval::arr(ZArray::from_owned_list(
                    arr.map_entries_owned(|_, value| value.clone()),
                ))
            }
        }
        Zval::Obj(o) => {
            let Some(it) = vm.get_iterator(&o) else {
                return Zval::Null;
            };
            drop(o);
            if let Some(out) = super::spl_array::collect_array(&it, preserve) {
                return Zval::arr(out);
            }
            let mut out = ZArray::new();
            let mut bad = false;
            vm.iterate_object_with_key(&it, |_| preserve, &mut |vm, k, v| {
                if preserve {
                    match k {
                        Zval::Long(_)
                        | Zval::Str(_)
                        | Zval::Null
                        | Zval::Bool(_)
                        | Zval::Double(_) => {
                            // symtable_update: the key goes through
                            // zval_get_long / the null-offset deprecation
                            match vm.dim_to_key(&k, crate::vm::execute::DimCtx::Write) {
                                Some(key) => {
                                    out.set(key, v);
                                }
                                None => {
                                    bad = true;
                                    return false;
                                }
                            }
                        }
                        other => {
                            vm.type_error(format!(
                                "Cannot access offset of type {} on array",
                                other.value_name()
                            ));
                            bad = true;
                            return false;
                        }
                    }
                } else {
                    out.push(v);
                }
                true
            });
            if bad || vm.exception.is_some() {
                return Zval::Null;
            }
            Zval::arr(out)
        }
        _ => Zval::Null,
    }
}

fn iterator_count(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    match arg(a, 0) {
        Zval::Arr(arr) => Zval::Long(arr.len() as i64),
        Zval::Obj(o) => {
            let mut n = 0;
            vm.iterate_object(&o, &mut |_, _, _| {
                n += 1;
                true
            });
            if vm.exception.is_some() {
                return Zval::Null;
            }
            Zval::Long(n)
        }
        _ => Zval::Null,
    }
}

fn iterator_apply(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Zval::Obj(o) = arg(a, 0) else {
        return Zval::Null;
    };
    let cb = arg(a, 1);
    let cargs: Vec<Zval> = match arg(a, 2) {
        Zval::Arr(x) => x.map_entries(|_, value| value.clone()),
        _ => Vec::new(),
    };
    let mut n = 0;
    vm.iterate_object(&o, &mut |vm, _, _| {
        n += 1;
        match vm.call_value(&cb, cargs.clone()) {
            Some(r) => crate::vm::ops::truthy(&r),
            None => false,
        }
    });
    Zval::Long(n)
}

/// `get_object_type`: the lower-case kind word for a class entry.
fn class_kind_name(ce: &crate::class::ClassEntry) -> &'static str {
    if ce.is_trait() {
        "trait"
    } else if ce.is_interface() {
        "interface"
    } else if ce.is_enum() {
        "enum"
    } else {
        "class"
    }
}

fn class_alias(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let orig = vm.zval_to_bytes_silent(&arg(a, 0));
    let alias = vm.zval_to_bytes_silent(&arg(a, 1));
    let autoload = !has_arg(a, 2) || crate::vm::ops::truthy(&arg(a, 2));
    let ce = if autoload {
        vm.find_class(&orig)
    } else {
        vm.find_class_noload(&orig)
    };
    let Some(ce) = ce else {
        vm.warn(format!(
            "Class \"{}\" not found",
            String::from_utf8_lossy(&orig)
        ));
        return Zval::Bool(false);
    };
    // `hash_add(CG(class_table), ...)` fails only for a name already
    // declared, so an internal class that has not been loaded yet is free
    // (API.c:3654)
    let lc = ZStr::new(alias.to_ascii_lowercase());
    // `assert_valid_class_name(lcname, "a class alias")`
    if crate::compile::RESERVED_CLASS_NAMES
        .iter()
        .any(|r| r.as_bytes() == lc.as_bytes())
    {
        let (f, l) = vm.current_location();
        vm.error_at(
            crate::vm::E::COMPILE_ERROR,
            &format!(
                "Cannot use \"{}\" as a class alias as it is reserved",
                String::from_utf8_lossy(&alias)
            ),
            f,
            l,
        );
        return Zval::Bool(false);
    }
    if lc.as_bytes() == b"_" {
        let (f, l) = vm.current_location();
        vm.error_at(
            crate::vm::E::DEPRECATED,
            "Using \"_\" as a class alias is deprecated since 8.4",
            f,
            l,
        );
    }
    if vm.classes.contains_key(&lc)
        || crate::builtins::classes::is_builtin_class(vm, &lc)
            && vm.find_class_noload(&lc).is_some()
    {
        // `class_redeclaration_error_ex(E_WARNING, alias_name, ce)`: the
        // class in the message is the one being aliased, not the entry that
        // already owns the name (builtin_functions.c class_alias).
        let alias_name = String::from_utf8_lossy(&alias);
        let msg = if ce.is_internal() {
            format!("Cannot redeclare {} {alias_name}", class_kind_name(&ce))
        } else {
            format!(
                "Cannot redeclare {} {alias_name} (previously declared in {}:{})",
                class_kind_name(&ce),
                ce.filename
                    .as_ref()
                    .map(|f| f.to_string_lossy())
                    .unwrap_or_default(),
                ce.line_start
            )
        };
        vm.warn(msg);
        return Zval::Bool(false);
    }
    vm.classes.insert(lc.clone(), ce);
    vm.class_order.push(lc);
    Zval::Bool(true)
}

fn get_object_vars_dummy(_vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    Zval::Null
}

/// Unmangle helper used by other modules.
pub fn prop_display_name(k: &[u8]) -> &[u8] {
    unmangle(k).1
}

pub fn obj_class(o: &ZObj) -> Rc<ClassEntry> {
    o.ce().clone()
}

/// `clone(object $object, array $withProperties = [])` (PHP 8.5).
fn clone_fn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Zval::Obj(o) = arg(args, 0) else {
        return Zval::Null;
    };
    // `Z_PARAM_ARRAY_HT`: omitted means `[]`; a present non-array is a TypeError.
    let with = if has_arg(args, 1) {
        match arg(args, 1).deref() {
            Zval::Arr(a) => a,
            v => {
                vm.arg_type_error(
                    2,
                    &format!(
                        "($withProperties) must be of type array, {} given",
                        v.type_name()
                    ),
                );
                return Zval::Null;
            }
        }
    } else {
        ArrayHandle::new(ZArray::new())
    };
    // `get_executed_scope` skips internal frames (array_map, this
    // function) and uses the user frame that created the call. A first-class
    // `clone(...)` made inside a method therefore still sees that method's
    // private `__clone`.
    let user = vm.user_frame_idx();
    let scope = user.and_then(|i| vm.frames[i].scope.clone());
    let strict = user.is_some_and(|i| vm.frames[i].oa.as_ref().is_some_and(|o| o.strict_types));
    let Some(n) = vm.clone_object_scoped(&o, scope.as_ref()) else {
        return Zval::Null;
    };
    if !with.is_empty() {
        // readonly properties are reinitializable once more
        super::classes::enter_clone(vm, &n);
        for (k, v) in with.iter() {
            let v = match &*v {
                Zval::Ref(r) if r.refcount() == 1 => r.get(),
                Zval::Ref(_) => {
                    vm.plain_error(
                        "Cannot assign by reference when cloning with updated properties",
                    );
                    break;
                }
                v => v.clone(),
            };
            let name = match &*k {
                Key::Int(i) => ZStr::from(i.to_string()),
                Key::Str(s) => s.clone(),
            };
            vm.write_property_scoped(&n, &name, v, scope.as_ref(), strict);
            if vm.exception.is_some() {
                break;
            }
        }
        super::classes::leave_clone(vm, &n);
        if vm.exception.is_some() {
            return Zval::Null;
        }
    }
    Zval::Obj(n)
}

pub static FUNCS: &[crate::builtins::signatures::Function] = &[
    crate::builtins::signatures::Function {
        name: "clone",
        module: "Core",
        handler: clone_fn,
        signature: None,
    },
    php_function!("Core", get_class(php_param!(object: object = php_constant_default!(UNKNOWN))) -> string),
    php_function!("Core", get_parent_class(
        php_param!(object_or_class: (string|object) = php_constant_default!(UNKNOWN))
    ) -> (false|string)),
    php_function!("Core", get_called_class() -> string),
    php_function!("Core", get_object_vars(php_param!(object: object)) -> array),
    php_function!("Core", get_mangled_object_vars(php_param!(object: object)) -> array),
    php_function!("Core", get_class_vars(php_param!(class: string)) -> array),
    php_function!("Core", get_class_methods(php_param!(object_or_class: (string|object))) -> array),
    php_function!("Core", method_exists(php_param!(object_or_class: none), php_param!(method: string)) -> bool),
    php_function!("Core", property_exists(php_param!(object_or_class: none), php_param!(property: string)) -> bool),
    php_function!("Core", class_exists(
        php_param!(class: string),
        php_param!(autoload: bool = php_default!(true))
    ) -> bool),
    php_function!("Core", interface_exists(
        php_param!(interface: string),
        php_param!(autoload: bool = php_default!(true))
    ) -> bool),
    php_function!("Core", trait_exists(
        php_param!("trait": string),
        php_param!(autoload: bool = php_default!(true))
    ) -> bool),
    php_function!("Core", enum_exists(
        php_param!("enum": string),
        php_param!(autoload: bool = php_default!(true))
    ) -> bool),
    php_function!("Core", is_a(
        php_param!(object_or_class: mixed),
        php_param!(class: string),
        php_param!(allow_string: bool = php_default!(false))
    ) -> bool),
    php_function!("Core", is_subclass_of(
        php_param!(object_or_class: mixed),
        php_param!(class: string),
        php_param!(allow_string: bool = php_default!(true))
    ) -> bool),
    php_function!("Core", get_declared_classes() -> array),
    php_function!("Core", get_declared_interfaces() -> array),
    php_function!("Core", get_declared_traits() -> array),
    php_function!("SPL", class_implements(
        php_param!(object_or_class: none),
        php_param!(autoload: bool = php_default!(true))
    ) -> (false|array)),
    php_function!("SPL", class_parents(
        php_param!(object_or_class: none),
        php_param!(autoload: bool = php_default!(true))
    ) -> (false|array)),
    php_function!("SPL", class_uses(
        php_param!(object_or_class: none),
        php_param!(autoload: bool = php_default!(true))
    ) -> (false|array)),
    php_function!("SPL", spl_object_id(php_param!(object: object)) -> int),
    php_function!("SPL", spl_object_hash(php_param!(object: object)) -> string),
    php_function!("SPL", spl_autoload_register(
        php_param!(callback: (null|callable) = php_default!(null)),
        php_param!(throw: bool = php_default!(true)),
        php_param!(prepend: bool = php_default!(false))
    ) -> bool),
    php_function!("SPL", spl_autoload_unregister(php_param!(callback: callable)) -> bool),
    php_function!("SPL", spl_autoload_functions() -> array),
    php_function!("SPL", spl_autoload_call(php_param!(class: string)) -> void),
    php_function!("SPL", spl_autoload(
        php_param!(class: string),
        php_param!(file_extensions: (null|string) = php_default!(null))
    ) -> void),
    php_function!("SPL", spl_autoload_extensions(
        php_param!(file_extensions: (null|string) = php_default!(null))
    ) -> string),
    php_function!("SPL", spl_classes() -> array),
    php_function!("SPL", iterator_to_array(
        php_param!(iterator: [crate::types::TypeDecl { mask: crate::types::mask::ARRAY, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Traversable"))] }]),
        php_param!(preserve_keys: bool = php_default!(true))
    ) -> array),
    php_function!("SPL", iterator_count(
        php_param!(iterator: [crate::types::TypeDecl { mask: crate::types::mask::ARRAY, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Traversable"))] }])
    ) -> int),
    php_function!("SPL", iterator_apply(
        php_param!(iterator: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Traversable"))] }]),
        php_param!(callback: callable),
        php_param!(args: (null|array) = php_default!(null))
    ) -> int),
    php_function!("Core", class_alias(
        php_param!(class: string),
        php_param!(alias: string),
        php_param!(autoload: bool = php_default!(true))
    ) -> bool),
];

#[allow(dead_code)]
fn _u() -> BuiltinFn {
    get_object_vars_dummy
}

impl crate::object::NativeData for WeakRefData {
    fn trace(&self, visit: &mut dyn FnMut(&crate::zval::Zval)) {
        let _ = visit; // The referent is weak.
    }
}

impl crate::object::NativeData for WeakMapData {
    fn trace(&self, visit: &mut dyn FnMut(&crate::zval::Zval)) {
        let _ = visit; // Ephemerons are handled by gc::{key_edges,map_edges}.
    }
}

impl crate::object::NativeData for WeakMapIterData {
    // weakrefs.c: weakmap iterator get_gc is NULL.
    fn gc_trace(&self, _: &mut dyn FnMut(&crate::zval::Zval)) {}

    fn trace(&self, visit: &mut dyn FnMut(&crate::zval::Zval)) {
        visit(&Zval::Obj(self.map.clone()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn active_map_check_requires_readable_empty_storage() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        let ce = vm.find_class(b"WeakMap").unwrap();
        let map = vm.instantiate_raw(&ce);
        let body = map_body(&map).unwrap();
        assert!(!has_active_maps());
        {
            let _borrow = body.borrow_mut();
            assert!(has_active_maps());
        }
        {
            let _borrow = map.extra.borrow_mut();
            assert!(has_active_maps());
        }
        let extra = map.extra.replace(Extra::None);
        assert!(has_active_maps());
        map.extra.replace(extra);
        assert!(!has_active_maps());
        assert_eq!(map.gc_idx.get(), 0);
        assert_eq!(map.refcount(), 1);
        drop(map);
        assert!(!has_active_maps());
        assert!(!has_registered_maps());
    }
}
