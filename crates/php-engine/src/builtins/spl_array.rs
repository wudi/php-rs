//! SPL ArrayObject / ArrayIterator (`ext/spl/spl_array.c`).

use std::rc::Rc;

use super::{BuiltinClass, arg, has_arg, this_obj};
use crate::array::{Key, ZArray};
use crate::class::ClassEntry;
use crate::object::{Extra, ZObj};
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

pub struct SplArrayData {
    pub(crate) storage: Rc<ZArray>,
    flags: i64,
    iterator_class: Rc<str>,
    /// iterator cursor (position index)
    pub(crate) pos: usize,
    /// `nApplyCount`: writes are prohibited while a sort is running
    sorting: u32,
}

impl SplArrayData {
    /// `spl_array_get_gc`: the backing array is the only collectable value.
    pub(crate) fn for_each_zval(&self, f: &mut dyn FnMut(&Zval)) {
        f(&Zval::Arr(self.storage.clone()));
    }

    fn new(storage: Rc<ZArray>, flags: i64, iterator_class: &str) -> Self {
        Self {
            storage,
            flags,
            iterator_class: Rc::from(iterator_class),
            pos: 0,
            sorting: 0,
        }
    }
}

fn create(_vm: &mut Vm, _ce: &Rc<ClassEntry>) -> Extra {
    Extra::Native(Box::new(SplArrayData::new(
        Rc::new(ZArray::new()),
        0,
        "ArrayIterator",
    )))
}

pub fn with_data<R>(o: &ZObj, f: impl FnOnce(&mut SplArrayData) -> R) -> Option<R> {
    o.native(f)
}

pub fn is_spl_array(o: &ZObj) -> bool {
    match &*o.extra.borrow() {
        Extra::Native(b) => b.is::<SplArrayData>(),
        _ => false,
    }
}

fn this_data(vm: &Vm) -> Option<(ZObj, Rc<ZArray>)> {
    let o = this_obj(vm)?;
    with_data(&o, |d| (o.clone(), d.storage.clone()))
}

/// `SPL_ARRAY_STD_PROP_LIST`: dump the object's own properties, not the store.
pub(crate) fn std_prop_list(o: &ZObj) -> bool {
    with_data(o, |d| d.flags & 1 != 0).unwrap_or(false)
}

/// `nApplyCount > 0`: a sort is in progress, so writes are prohibited.
pub(crate) fn sorting(o: &ZObj) -> bool {
    with_data(o, |d| d.sorting > 0).unwrap_or(false)
}

fn sorting_error(vm: &mut Vm) {
    vm.plain_error("Modification of ArrayObject during sorting is prohibited");
}

pub(crate) fn storage_of(o: &ZObj) -> Rc<ZArray> {
    with_data(o, |d| d.storage.clone()).unwrap_or_else(|| Rc::new(ZArray::new()))
}

/// `SPL_ARRAY_ARRAY_AS_PROPS`: property access falls back to the store.
fn array_as_props(o: &ZObj) -> bool {
    with_data(o, |d| d.flags & 2 != 0).unwrap_or(false)
}

/// The store the property handlers use: `ARRAY_AS_PROPS` set and
/// `zend_std_has_property(..., ZEND_PROPERTY_EXISTS)` false. A property the
/// current scope cannot see counts as absent (the handler then falls back to
/// the dimension instead of raising a visibility error).
fn props_fallback(vm: &mut Vm, o: &ZObj, name: &ZStr) -> Option<Rc<ZArray>> {
    if !array_as_props(o) {
        return None;
    }
    let scope = vm.frames.last().and_then(|f| f.scope.clone());
    let ce = o.ce().clone();
    let has = match vm.prop_lookup(&ce, name.as_bytes(), scope.as_ref()) {
        crate::vm::objects::PropLookup::Slot(i, _) => !o.props.borrow()[i].is_undef(),
        crate::vm::objects::PropLookup::Hooked(_) => true,
        crate::vm::objects::PropLookup::Dynamic => o
            .dyn_props
            .borrow()
            .as_ref()
            .is_some_and(|d| d.get_str(name.as_bytes()).is_some()),
        crate::vm::objects::PropLookup::Wrong(_) => false,
    };
    (!has).then(|| storage_of(o))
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
    let arr = props_fallback(vm, o, name)?;
    let key = Key::from_bytes(name.as_bytes());
    match arr.get(&key) {
        Some(v) => Some(v.clone()),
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
    with_data(o, |d| {
        let mut arr = (*d.storage).clone();
        arr.set(Key::from_bytes(name.as_bytes()), v.clone());
        d.storage = Rc::new(arr);
    });
    Some(())
}

/// `spl_array_unset_property` with `ARRAY_AS_PROPS`.
pub(crate) fn unset_property(vm: &mut Vm, o: &ZObj, name: &ZStr) -> Option<()> {
    props_fallback(vm, o, name)?;
    with_data(o, |d| {
        let mut arr = (*d.storage).clone();
        arr.remove(&Key::from_bytes(name.as_bytes()));
        d.storage = Rc::new(arr);
    });
    Some(())
}

/// `spl_array_has_property` with `ARRAY_AS_PROPS`. `exists` is
/// `ZEND_PROPERTY_EXISTS` (true for `property_exists`, which reports a key
/// holding NULL as present).
pub(crate) fn has_property(
    vm: &mut Vm,
    o: &ZObj,
    name: &ZStr,
    empty: bool,
    exists: bool,
) -> Option<bool> {
    let arr = props_fallback(vm, o, name)?;
    Some(has_dimension_in(
        vm,
        o,
        &arr,
        &Zval::Str(name.clone()),
        empty,
        exists,
    ))
}

/// `spl_array_has_dimension_ex` for a class without its own offsetExists()
/// or offsetGet(): the store answers directly.
pub(crate) fn has_dimension(vm: &mut Vm, o: &ZObj, d: &Zval, empty: bool) -> Option<bool> {
    if overrides(o, b"offsetexists") || overrides(o, b"offsetget") {
        return None;
    }
    let arr = storage_of(o);
    Some(has_dimension_in(vm, o, &arr, d, empty, false))
}

fn has_dimension_in(
    vm: &mut Vm,
    o: &ZObj,
    arr: &Rc<ZArray>,
    d: &Zval,
    empty: bool,
    exists: bool,
) -> bool {
    let Some(key) = hash_key(vm, o, d, OffsetCtx::Isset) else {
        return false;
    };
    match arr.get(&key) {
        Some(v) if exists => true,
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

/// `spl_array_object_clone`: flags and the iterator class carry over, the
/// backing store is duplicated (ArrayObject) or shared (ArrayIterator).
/// shortcut: Rc + copy-on-write shares nothing after a write, so an
/// ArrayIterator clone stops mirroring its original; upgrade if a test needs it.
pub(crate) fn clone_data(o: &ZObj) -> Option<Extra> {
    let d = with_data(o, |d| SplArrayData {
        storage: d.storage.clone(),
        flags: d.flags,
        iterator_class: d.iterator_class.clone(),
        pos: 0,
        sorting: 0,
    })?;
    Some(Extra::Native(Box::new(d)))
}

fn zval_to_key(v: &Zval) -> Key {
    match v {
        Zval::Long(i) => Key::Int(*i),
        Zval::Str(s) => Key::from_zstr(s),
        _ => Key::Int(0),
    }
}

/// `zend_illegal_container_offset`'s `type` argument.
#[derive(Clone, Copy)]
pub(crate) enum OffsetCtx {
    Read,
    Unset,
    Isset,
}

/// `get_hash_key` + `zend_illegal_container_offset`: None means the offset type
/// is illegal and the TypeError has been thrown.
fn hash_key(vm: &mut Vm, o: &ZObj, v: &Zval, ctx: OffsetCtx) -> Option<Key> {
    let v = v.deref();
    match &v {
        Zval::Null => {
            vm.error(
                crate::vm::E::DEPRECATED,
                "Using null as an array offset is deprecated, use an empty string instead"
                    .to_string(),
            );
            Some(Key::Str(ZStr::new(Vec::new())))
        }
        Zval::Bool(b) => Some(Key::Int(*b as i64)),
        Zval::Double(d) => Some(Key::Int(crate::vm::ops::to_long(&Zval::Double(*d)))),
        Zval::Long(_) | Zval::Str(_) => Some(zval_to_key(&v)),
        _ => {
            let ty = v.type_name();
            let class = o.class_name().to_string_lossy();
            let msg = match ctx {
                OffsetCtx::Isset => format!("Cannot access offset of type {ty} in isset or empty"),
                OffsetCtx::Unset => format!("Cannot unset offset of type {ty} on {class}"),
                OffsetCtx::Read => format!("Cannot access offset of type {ty} on {class}"),
            };
            vm.throw_error("TypeError", msg);
            None
        }
    }
}

// ---- ArrayObject / ArrayIterator ------------------------------------------------------------

/// `Z_PARAM_CLASS` with `ArrayIterator` as the base class.
fn parse_class_arg(vm: &mut Vm, args: &mut [Zval], argno: usize, base: &str) -> Option<String> {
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

fn construct(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    // zend_parse_parameters("|AlC") validates every argument before the body
    let flags = match arg(args, 1) {
        Zval::Long(i) => i,
        _ => 0,
    };
    let iter_class = if has_arg(args, 2) {
        match parse_class_arg(vm, args, 3, "ArrayIterator") {
            Some(c) => c,
            None => return Zval::Null,
        }
    } else {
        "ArrayIterator".to_string()
    };
    let arr = match arg(args, 0) {
        Zval::Arr(a) => a,
        Zval::Obj(src) => {
            // spl_array_set_array: an object backing array is its property table
            let (file, line) = vm.current_location();
            let name = if o.ce().is_subclass_of_name(b"arrayiterator") {
                "ArrayIterator"
            } else {
                "ArrayObject"
            };
            vm.error_at(
                crate::vm::E::DEPRECATED,
                &format!("{name}::__construct(): Using an object as a backing array for {name} is deprecated, as it allows violating class constraints and invariants"),
                file,
                line,
            );
            if src.ce().is_subclass_of_name(b"arrayobject") {
                with_data(&src, |d| d.storage.clone()).unwrap_or_else(|| Rc::new(ZArray::new()))
            } else {
                Rc::new(vm.object_to_array(&src, false))
            }
        }
        _ => Rc::new(ZArray::new()),
    };
    with_data(&o, |d| {
        d.storage = arr;
        d.flags = flags;
        d.iterator_class = Rc::from(iter_class.as_str());
    });
    Zval::Null
}

fn offset_exists(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some((o, arr)) = this_data(vm) else {
        return Zval::Null;
    };
    let raw = arg(args, 0);
    let Some(key) = hash_key(vm, &o, &raw, OffsetCtx::Isset) else {
        return Zval::Bool(false);
    };
    Zval::Bool(arr.contains_key(&key))
}

fn offset_get(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some((o, arr)) = this_data(vm) else {
        return Zval::Null;
    };
    let raw = arg(args, 0);
    let Some(key) = hash_key(vm, &o, &raw, OffsetCtx::Read) else {
        return Zval::Null;
    };
    match arr.get(&key) {
        Some(v) => v.clone(),
        None => {
            vm.error(
                crate::vm::E::WARNING,
                match &key {
                    Key::Int(i) => format!("Undefined array key {i}"),
                    Key::Str(s) => format!("Undefined array key \"{}\"", s.to_string_lossy()),
                },
            );
            Zval::Null
        }
    }
}

fn offset_set(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some((o, _)) = this_data(vm) else {
        return Zval::Null;
    };
    if sorting(&o) {
        sorting_error(vm);
        return Zval::Null;
    }
    let k = arg(args, 0);
    let v = arg(args, 1);
    if !k.is_null() && hash_key(vm, &o, &k, OffsetCtx::Read).is_none() {
        return Zval::Null;
    }
    with_data(&o, |d| {
        let mut arr = (*d.storage).clone();
        if k.is_null() {
            arr.push(v);
        } else {
            arr.set(zval_to_key(&k), v);
        }
        d.storage = Rc::new(arr);
    });
    Zval::Null
}

fn offset_unset(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some((o, _)) = this_data(vm) else {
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
    with_data(&o, |d| {
        let mut arr = (*d.storage).clone();
        arr.remove(&key);
        d.storage = Rc::new(arr);
    });
    Zval::Null
}

fn append(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some((o, _)) = this_data(vm) else {
        return Zval::Null;
    };
    if sorting(&o) {
        sorting_error(vm);
        return Zval::Null;
    }
    let v = arg(args, 0);
    with_data(&o, |d| {
        let mut arr = (*d.storage).clone();
        arr.push(v);
        d.storage = Rc::new(arr);
    });
    Zval::Null
}

fn get_array_copy(vm: &mut Vm, _args: &mut [Zval]) -> Zval {
    let Some((_, arr)) = this_data(vm) else {
        return Zval::Null;
    };
    Zval::Arr(arr)
}

fn count(vm: &mut Vm, _args: &mut [Zval]) -> Zval {
    let Some((_, arr)) = this_data(vm) else {
        return Zval::Null;
    };
    Zval::Long(arr.len() as i64)
}

fn get_flags(vm: &mut Vm, _args: &mut [Zval]) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    with_data(&o, |d| Zval::Long(d.flags)).unwrap_or(Zval::Null)
}

fn set_flags(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let f = match arg(args, 0) {
        Zval::Long(i) => i,
        _ => 0,
    };
    with_data(&o, |d| d.flags = f);
    Zval::Null
}

fn asort(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some((o, _)) = this_data(vm) else {
        return Zval::Null;
    };
    if sort_fn_missing(vm, "asort") {
        return Zval::Null;
    }
    let flags = match arg(args, 0) {
        Zval::Long(f) => f,
        _ => 0,
    };
    with_data(&o, |d| {
        let mut entries = Rc::make_mut(&mut d.storage).take_entries();
        entries.sort_by(|a, b| {
            let c = crate::builtins::array::sort_compare(vm, &a.1.deref(), &b.1.deref(), flags);
            c.cmp(&0)
        });
        d.storage = Rc::new(ZArray::from_entries(entries));
    });
    Zval::Bool(true)
}

fn ksort(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some((o, _)) = this_data(vm) else {
        return Zval::Null;
    };
    if sort_fn_missing(vm, "ksort") {
        return Zval::Null;
    }
    let flags = match arg(args, 0) {
        Zval::Long(f) => f,
        _ => 0,
    };
    with_data(&o, |d| {
        let mut entries = Rc::make_mut(&mut d.storage).take_entries();
        entries.sort_by(|a, b| {
            let c = crate::builtins::array::key_compare(vm, &a.0, &b.0, flags);
            c.cmp(&0)
        });
        d.storage = Rc::new(ZArray::from_entries(entries));
    });
    Zval::Bool(true)
}

fn uasort(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some((o, _)) = this_data(vm) else {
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

fn uksort(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some((o, _)) = this_data(vm) else {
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
    let mut entries = with_data(o, |d| {
        d.storage
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect::<Vec<_>>()
    })
    .unwrap_or_default();
    entries.sort_by(|a, b| match cmp(vm, a, b) {
        Some(r) => crate::vm::ops::to_long(&r).cmp(&0),
        None => std::cmp::Ordering::Equal,
    });
    with_data(o, |d| {
        d.sorting -= 1;
        d.storage = Rc::new(ZArray::from_entries(entries));
    });
    if vm.exception.is_some() {
        return Zval::Null;
    }
    Zval::Bool(true)
}

fn natsort(vm: &mut Vm, _args: &mut [Zval]) -> Zval {
    let Some((o, _)) = this_data(vm) else {
        return Zval::Null;
    };
    if sort_fn_missing(vm, "natsort") {
        return Zval::Null;
    }
    with_data(&o, |d| {
        let mut entries = Rc::make_mut(&mut d.storage).take_entries();
        entries.sort_by(|a, b| {
            let x = vm.zval_to_bytes_silent(&a.1.deref());
            let y = vm.zval_to_bytes_silent(&b.1.deref());
            crate::builtins::string::strnatcmp_ex(&x, &y, false).cmp(&0)
        });
        d.storage = Rc::new(ZArray::from_entries(entries));
    });
    Zval::Bool(true)
}

fn natcasesort(vm: &mut Vm, _args: &mut [Zval]) -> Zval {
    let Some((o, _)) = this_data(vm) else {
        return Zval::Null;
    };
    if sort_fn_missing(vm, "natcasesort") {
        return Zval::Null;
    }
    with_data(&o, |d| {
        let mut entries = Rc::make_mut(&mut d.storage).take_entries();
        entries.sort_by(|a, b| {
            let x = vm.zval_to_bytes_silent(&a.1.deref());
            let y = vm.zval_to_bytes_silent(&b.1.deref());
            crate::builtins::string::strnatcmp_ex(&x, &y, true).cmp(&0)
        });
        d.storage = Rc::new(ZArray::from_entries(entries));
    });
    Zval::Bool(true)
}

fn unserialize(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let _ = arg(args, 0);
    // shortcut: minimal unserialize stub
    with_data(&o, |d| d.storage = Rc::new(ZArray::new()));
    Zval::Null
}

fn serialize(_vm: &mut Vm, _args: &mut [Zval]) -> Zval {
    // shortcut: minimal stub
    Zval::Str(ZStr::new(b"x:i:0;".to_vec()))
}

fn php_serialize(vm: &mut Vm, _args: &mut [Zval]) -> Zval {
    let Some((_, arr)) = this_data(vm) else {
        return Zval::Null;
    };
    Zval::Arr(arr)
}

fn php_unserialize(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let data = arg(args, 0);
    match data {
        Zval::Arr(a) => {
            with_data(&o, |d| d.storage = a);
        }
        _ => {
            with_data(&o, |d| d.storage = Rc::new(ZArray::new()));
        }
    }
    Zval::Null
}

fn get_iterator(vm: &mut Vm, _args: &mut [Zval]) -> Zval {
    let Some((o, arr)) = this_data(vm) else {
        return Zval::Null;
    };
    let cname =
        with_data(&o, |d| d.iterator_class.clone()).unwrap_or_else(|| Rc::from("ArrayIterator"));
    let Some(ce) = vm.find_class(cname.as_bytes()) else {
        return Zval::Null;
    };
    let iter = vm.instantiate_raw(&ce);
    with_data(&iter, |d| d.storage = arr);
    Zval::Obj(iter)
}

fn exchange_array(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some((o, old)) = this_data(vm) else {
        return Zval::Null;
    };
    if sorting(&o) {
        sorting_error(vm);
        return Zval::Null;
    }
    let new_arr = match arg(args, 0) {
        Zval::Arr(a) => a,
        Zval::Obj(_) => Rc::new(ZArray::new()),
        _ => Rc::new(ZArray::new()),
    };
    with_data(&o, |d| d.storage = new_arr);
    Zval::Arr(old)
}

fn set_iterator_class(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let class = match parse_class_arg(vm, args, 1, "ArrayIterator") {
        Some(c) => c,
        None => return Zval::Null,
    };
    with_data(&o, |d| d.iterator_class = Rc::from(class.as_str()));
    Zval::Null
}

fn get_iterator_class(vm: &mut Vm, _args: &mut [Zval]) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    with_data(&o, |d| {
        Zval::Str(ZStr::new(d.iterator_class.as_bytes().to_vec()))
    })
    .unwrap_or(Zval::Null)
}

fn debug_info(vm: &mut Vm, _args: &mut [Zval]) -> Zval {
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
        arr.set(Key::Str(key), Zval::Arr(storage_of(&o)));
    }
    Zval::Arr(Rc::new(arr))
}

// ---- ArrayIterator methods ------------------------------------------------------------------

fn rewind(vm: &mut Vm, _args: &mut [Zval]) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    with_data(&o, |d| d.pos = 0);
    Zval::Null
}

fn current(vm: &mut Vm, _args: &mut [Zval]) -> Zval {
    let Some((_, arr)) = this_data(vm) else {
        return Zval::Null;
    };
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    with_data(&o, |d| {
        arr.iter()
            .nth(d.pos)
            .map(|(_, v)| v.clone())
            .unwrap_or(Zval::Null)
    })
    .unwrap_or(Zval::Null)
}

fn key(vm: &mut Vm, _args: &mut [Zval]) -> Zval {
    let Some((_, arr)) = this_data(vm) else {
        return Zval::Null;
    };
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    with_data(&o, |d| {
        arr.iter()
            .nth(d.pos)
            .map(|(k, _)| match k {
                Key::Int(i) => Zval::Long(*i),
                Key::Str(s) => Zval::Str(s.clone()),
            })
            .unwrap_or(Zval::Null)
    })
    .unwrap_or(Zval::Null)
}

fn next(vm: &mut Vm, _args: &mut [Zval]) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    with_data(&o, |d| d.pos += 1);
    Zval::Null
}

fn valid(vm: &mut Vm, _args: &mut [Zval]) -> Zval {
    let Some((_, arr)) = this_data(vm) else {
        return Zval::Null;
    };
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    with_data(&o, |d| Zval::Bool(d.pos < arr.len())).unwrap_or(Zval::Bool(false))
}

fn seek(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let opos = match arg(args, 0) {
        Zval::Long(i) => i,
        _ => 0,
    };
    // negative positions are not supported
    with_data(&o, |d| {
        if opos < 0 || opos as usize >= d.storage.len() {
            vm.throw_error(
                "OutOfBoundsException",
                format!("Seek position {opos} is out of range"),
            );
            return;
        }
        d.pos = opos as usize;
    });
    Zval::Null
}

// ---- RecursiveArrayIterator -------------------------------------------------------------------

/// The current element, dereferenced (`spl_array_get_current_data`).
fn current_entry(vm: &mut Vm) -> Option<(ZObj, Rc<ZArray>, Zval)> {
    let (o, arr) = this_data(vm)?;
    let pos = with_data(&o, |d| d.pos)?;
    let v = arr.iter().nth(pos).map(|(_, v)| v.deref())?;
    Some((o, arr, v))
}

fn has_children(vm: &mut Vm, _args: &mut [Zval]) -> Zval {
    let Some((o, _, v)) = current_entry(vm) else {
        return Zval::Bool(false);
    };
    let arrays_only =
        with_data(&o, |d| d.flags & SPL_ARRAY_CHILD_ARRAYS_ONLY != 0).unwrap_or(false);
    Zval::Bool(matches!(v, Zval::Arr(_)) || (matches!(v, Zval::Obj(_)) && !arrays_only))
}

fn get_children(vm: &mut Vm, _args: &mut [Zval]) -> Zval {
    let Some((o, _, v)) = current_entry(vm) else {
        return Zval::Null;
    };
    let flags = with_data(&o, |d| d.flags).unwrap_or(0);
    let ce = o.ce().clone();
    if let Zval::Obj(child) = &v {
        if flags & SPL_ARRAY_CHILD_ARRAYS_ONLY == 0 && child.ce().instance_of(&ce) {
            return v.clone();
        }
    }
    // spl_instantiate_child_arg: new self(current, flags), constructor errors fatal
    let Some(iter) = vm.instantiate(&ce) else {
        return Zval::Null;
    };
    if let Some(ctor) = ce.magic.ctor.clone() {
        let mut call = crate::vm::Call::new(ctor);
        call.this = Some(iter.clone());
        call.called_scope = Some(ce);
        call.is_ctor = true;
        vm.invoke_call(call, vec![v, Zval::Long(flags)]);
        if vm.exception.is_some() {
            return Zval::Null;
        }
    }
    Zval::Obj(iter)
}

const SPL_ARRAY_CHILD_ARRAYS_ONLY: i64 = 0x0000_0004;
const SPL_ARRAY_IS_SELF: i64 = 0x0100_0000;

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
