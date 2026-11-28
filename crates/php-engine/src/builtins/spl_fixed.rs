//! SPL SplFixedArray (`ext/spl/spl_fixedarray.c`).
//!
//! A fixed-size list: elements are separate from the object's properties, the
//! size can only change through `setSize()`, and every read/write bounds
//! checks against it. The object's declared/dynamic properties are visible
//! alongside the elements when the object is cast or dumped.

use crate::args::Arguments as CallArgs;
use crate::array::ArrayHandle;
use std::rc::Rc;

use super::{BuiltinClass, arg, has_arg, this_obj};
use crate::array::{Key, ZArray};
use crate::class::ClassEntry;
use crate::object::{Extra, ZObj};
use crate::value_buffer::ValueBuffer;
use crate::vm::Vm;
use crate::zval::Zval;

pub(crate) struct FixedData {
    /// `array->elements`; `len()` is `array->size` outside a resize, and the
    /// new size while one runs (its destructors see the target size)
    pub(crate) elems: ValueBuffer,
    /// `cached_resize >= 0`: a resize is running, remember the last request
    cached: Option<i64>,
}

impl FixedData {
    /// `spl_fixedarray_get_gc`.
    pub(crate) fn for_each_zval(&self, f: &mut dyn FnMut(&Zval)) {
        for v in &self.elems {
            f(v);
        }
    }
}

fn create(_vm: &mut Vm, _ce: &Rc<ClassEntry>) -> Extra {
    Extra::Native(Box::new(FixedData {
        elems: ValueBuffer::new(),
        cached: None,
    }))
}

pub(crate) fn is_fixed(o: &ZObj) -> bool {
    o.native::<FixedData, ()>(|_| ()).is_some()
}

pub(crate) fn with_fixed<R>(o: &ZObj, f: impl FnOnce(&mut FixedData) -> R) -> Option<R> {
    o.native::<FixedData, R>(f)
}

pub(crate) fn clone_data(o: &ZObj) -> Option<Extra> {
    let d = with_fixed(o, |d| FixedData {
        elems: d.elems.clone(),
        cached: None,
    })?;
    Some(Extra::Native(Box::new(d)))
}

fn this_fixed(vm: &Vm) -> Option<ZObj> {
    let o = this_obj(vm)?;
    is_fixed(&o).then_some(o)
}

/// `spl_fixedarray_resize`. The removed elements are destroyed after the new
/// size is in place, and a resize requested from one of their destructors is
/// applied once they have all run.
fn resize(vm: &mut Vm, o: &ZObj, mut size: i64) {
    let mut overflow = None;
    loop {
        let tail = with_fixed(o, |d| {
            if size as usize == d.elems.len() {
                // nothing to do; also a re-entrant no-op
                return None;
            }
            if d.cached.is_some() {
                // already resizing: remember the last request
                d.cached = Some(size);
                return None;
            }
            if size as usize > d.elems.len() {
                // `safe_femalloc(size, sizeof(zval), 0)` or `safe_ferealloc`:
                // the byte count overflows size_t (zend_alloc.c:2971)
                if size.unsigned_abs() > u64::MAX / std::mem::size_of::<Zval>() as u64 {
                    overflow = Some(size);
                    return None;
                }
                d.elems.resize(size as usize, Zval::Null);
                return None;
            }
            // shrinking: `spl_fixedarray_dtor_range` sets the size first and
            // destroys the tail ascending; a clear destroys it backwards
            d.cached = Some(size);
            Some(d.elems.split_off(size as usize))
        })
        .flatten();
        let Some(mut tail) = tail else {
            if let Some(n) = overflow.take() {
                // zend_mm_delayed_error_or_panic: a fatal at this call site
                vm.error(
                    crate::vm::E::ERROR,
                    format!("Possible integer overflow in memory allocation ({n} * 16 + 0)"),
                );
            }
            return;
        };
        // the removed elements' destructors run now: their `getSize()` sees
        // the new size and their `setSize()` calls land in `cached`
        if size == 0 {
            tail.reverse();
        }
        drop(tail);
        vm.run_dtors();
        match with_fixed(o, |d| d.cached.take()).flatten() {
            Some(cached) if cached != size => size = cached,
            _ => return,
        }
    }
}

/// `HAS_FIXEDARRAY_ARRAYACCESS_OVERRIDE`: a subclass declared the method.
pub(crate) fn overrides(o: &ZObj, name: &[u8]) -> bool {
    o.ce().methods.get(name).is_some_and(|f| {
        f.scope
            .is_some_and(|id| crate::class::class_by_id(id).lcname.as_bytes() != b"splfixedarray")
    })
}

/// `spl_offset_convert_to_ulong`: illegal offsets raise and yield 0.
fn to_index(vm: &mut Vm, v: &Zval) -> Option<u64> {
    let v = v.deref();
    match &v {
        Zval::Long(i) => Some(*i as u64),
        Zval::Bool(b) => Some(*b as u64),
        Zval::Double(f) => Some(vm.dval_to_lval_safe(*f) as u64),
        Zval::Str(s) => match crate::array::numeric_key(s.as_bytes()) {
            Some(i) => Some(i as u64),
            None => {
                vm.throw_error(
                    "TypeError",
                    "Cannot access offset of type string on SplFixedArray",
                );
                None
            }
        },
        Zval::Resource(r) => {
            vm.warn(format!(
                "Resource ID#{} used as offset, casting to integer ({})",
                r.id, r.id
            ));
            Some(r.id as u64)
        }
        other => {
            vm.throw_error(
                "TypeError",
                format!(
                    "Cannot access offset of type {} on SplFixedArray",
                    other.value_name()
                ),
            );
            None
        }
    }
}

/// `spl_fixedarray_object_read_dimension_helper`.
pub(crate) fn read_at(vm: &mut Vm, o: &ZObj, index: &Zval) -> Option<Zval> {
    let Some(i) = to_index(vm, index) else {
        return None;
    };
    let v = with_fixed(o, |d| {
        if i as usize >= d.elems.len() {
            None
        } else {
            Some(d.elems[i as usize].deref())
        }
    })
    .flatten();
    match v {
        Some(v) => Some(v),
        None => {
            vm.throw_error("OutOfBoundsException", "Index invalid or out of range");
            None
        }
    }
}

pub(crate) fn write_at(vm: &mut Vm, o: &ZObj, index: Option<&Zval>, value: Zval) {
    let Some(index) = index else {
        vm.plain_error("[] operator not supported for SplFixedArray");
        return;
    };
    let Some(i) = to_index(vm, index) else {
        return;
    };
    let ok = with_fixed(o, |d| {
        if i as usize >= d.elems.len() {
            return false;
        }
        d.elems[i as usize] = value.deref();
        true
    });
    if !ok.unwrap_or(false) {
        vm.throw_error("OutOfBoundsException", "Index invalid or out of range");
    }
}

pub(crate) fn unset_at(vm: &mut Vm, o: &ZObj, index: &Zval) {
    let Some(i) = to_index(vm, index) else {
        return;
    };
    let ok = with_fixed(o, |d| {
        if i as usize >= d.elems.len() {
            return false;
        }
        d.elems[i as usize] = Zval::Null;
        true
    });
    if !ok.unwrap_or(false) {
        vm.throw_error("OutOfBoundsException", "Index invalid or out of range");
    }
}

pub(crate) fn has_at(vm: &mut Vm, o: &ZObj, index: &Zval, empty: bool) -> bool {
    let Some(i) = to_index(vm, index) else {
        return false;
    };
    with_fixed(o, |d| match d.elems.get(i as usize) {
        Some(v) => {
            if empty {
                crate::vm::ops::truthy(v)
            } else {
                !v.deref().is_null()
            }
        }
        None => false,
    })
    .unwrap_or(false)
}

/// How many elements are the object itself. `spl_fixedarray_object_get_
/// properties_for` copies each element into a temporary table with
/// `Z_TRY_ADDREF_P`, so `debug_zval_dump` sees that many extra references.
pub(crate) fn self_element_count(o: &ZObj) -> usize {
    let p = o.as_ptr();
    with_fixed(o, |d| {
        d.elems
            .iter()
            .filter(|v| matches!(v.deref(), Zval::Obj(x) if x.as_ptr() == p))
            .count()
    })
    .unwrap_or(0)
}

/// `spl_fixedarray_it_valid` / `_get_current_data` / `_get_current_key`.
pub(crate) fn iter_at(o: &ZObj, pos: i64) -> Option<(Zval, Zval)> {
    with_fixed(o, |d| {
        if pos < 0 || pos as usize >= d.elems.len() {
            return None;
        }
        Some((Zval::Long(pos), d.elems[pos as usize].deref()))
    })
    .flatten()
}

/// `spl_fixedarray_object_get_properties_for`: the elements are not real
/// properties, so `get_object_vars` skips them and everything else sees them.
/// `for_debug` keeps the raw string keys (var_dump); the array cast goes
/// through `zend_proptable_to_symtable`, which folds numeric-string keys.
pub(crate) fn object_properties(o: &ZObj, for_debug: bool, object_vars: bool) -> ZArray {
    let mut a = if object_vars {
        ZArray::new()
    } else {
        let elems = with_fixed(o, |d| d.elems.clone()).unwrap_or_default();
        ZArray::from_owned_list(elems.into_values())
    };
    for (k, v) in own_props(o).iter() {
        let k = match &*k {
            Key::Str(s) if !for_debug => Key::from_zstr(s),
            k => k.clone(),
        };
        a.set(k, v.clone());
    }
    a
}

/// The object's declared and dynamic properties (`zend_std_get_properties`).
fn own_props(o: &ZObj) -> ZArray {
    let ce = o.ce().clone();
    let mut a = ZArray::new();
    let props = o.props.borrow();
    for info in &ce.slots {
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
    if let Some(d) = o.dyn_props.borrow().as_ref() {
        for (k, v) in d.iter() {
            a.set(k.clone(), v.clone());
        }
    }
    a
}

// ---- methods --------------------------------------------------------------------------------

fn construct(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_fixed(vm) else {
        return Zval::Null;
    };
    let size = match arg(args, 0) {
        Zval::Long(i) => i,
        _ => 0,
    };
    if size < 0 {
        vm.arg_value_error(1, "must be greater than or equal to 0");
        return Zval::Null;
    }
    // `!spl_fixedarray_empty() || spl_fixedarray_resize_in_progress()`: a
    // clear empties the array before its destructors run, so emptiness alone
    // would let a destructor re-initialise it mid-clear
    let skip = with_fixed(&o, |d| !d.elems.is_empty() || d.cached.is_some()).unwrap_or(true);
    if !skip {
        resize(vm, &o, size);
    }
    Zval::Null
}

fn count(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_fixed(vm) else {
        return Zval::Long(0);
    };
    Zval::Long(with_fixed(&o, |d| d.elems.len() as i64).unwrap_or(0))
}

fn to_array(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_fixed(vm) else {
        return Zval::Arr(ArrayHandle::new(ZArray::new()));
    };
    let elems = with_fixed(&o, |d| d.elems.clone()).unwrap_or_default();
    Zval::Arr(ArrayHandle::new(ZArray::from_owned_list(
        elems.into_values(),
    )))
}

fn from_array(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Zval::Arr(data) = arg(args, 0) else {
        return Zval::Null;
    };
    // `bool $preserveKeys = true`
    let preserve = !has_arg(args, 1) || crate::vm::ops::truthy(&arg(args, 1));
    let n = data.len();
    let mut elems = ValueBuffer::new();
    if n > 0 && preserve {
        if data.is_packed() {
            elems.resize(data.used(), Zval::Null);
        } else {
            let mut max: i64 = -1;
            for (k, _) in data.iter() {
                match &*k {
                    Key::Int(i) if *i >= 0 => max = max.max(*i),
                    _ => {
                        vm.throw_error(
                            "InvalidArgumentException",
                            "array must contain only positive integer keys",
                        );
                        return Zval::Null;
                    }
                }
            }
            let size = max + 1;
            if size <= 0 {
                vm.throw_error("InvalidArgumentException", "integer overflow detected");
                return Zval::Null;
            }
            elems.resize(size as usize, Zval::Null);
        }
        for (k, v) in data.iter() {
            if let Key::Int(i) = &*k {
                if *i >= 0 && (*i as usize) < elems.len() {
                    elems[*i as usize] = v.deref();
                }
            }
        }
    } else if n > 0 {
        elems = ValueBuffer::from_values(data.map_entries_owned(|_, v| v.deref()));
    }
    let Some(arr) = vm
        .find_class(b"splfixedarray")
        .map(|ce| vm.instantiate_raw(&ce))
    else {
        return Zval::Null;
    };
    with_fixed(&arr, |d| d.elems = elems);
    Zval::Obj(arr)
}

fn get_size(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    count(vm, _args)
}

fn set_size(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_fixed(vm) else {
        return Zval::Bool(true);
    };
    let size = match arg(args, 0) {
        Zval::Long(i) => i,
        _ => 0,
    };
    if size < 0 {
        vm.arg_value_error(1, "must be greater than or equal to 0");
        return Zval::Null;
    }
    resize(vm, &o, size);
    Zval::Bool(true)
}

fn offset_exists(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_fixed(vm) else {
        return Zval::Bool(false);
    };
    Zval::Bool(has_at(vm, &o, &arg(args, 0), false))
}

fn offset_get(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_fixed(vm) else {
        return Zval::Null;
    };
    read_at(vm, &o, &arg(args, 0)).unwrap_or(Zval::Null)
}

fn offset_set(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_fixed(vm) else {
        return Zval::Null;
    };
    let index = arg(args, 0);
    let index = (!index.is_null()).then_some(index);
    write_at(vm, &o, index.as_ref(), arg(args, 1));
    Zval::Null
}

fn offset_unset(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_fixed(vm) else {
        return Zval::Null;
    };
    unset_at(vm, &o, &arg(args, 0));
    Zval::Null
}

fn get_iterator(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    // `zend_create_internal_iterator_zval`: an ArrayIterator over toArray()
    let Some(o) = this_fixed(vm) else {
        return Zval::Null;
    };
    let elems = with_fixed(&o, |d| d.elems.clone()).unwrap_or_default();
    let Some(ce) = vm.find_class(b"arrayiterator") else {
        return Zval::Null;
    };
    let it = vm.instantiate_raw(&ce);
    super::spl_array::with_data(&it, |d| {
        d.storage = ArrayHandle::new(ZArray::from_owned_list(elems.into_values()))
    });
    Zval::Obj(it)
}

fn php_serialize(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_fixed(vm) else {
        return Zval::Arr(ArrayHandle::new(ZArray::new()));
    };
    let elems = with_fixed(&o, |d| d.elems.clone()).unwrap_or_default();
    let mut a = ZArray::from_owned_list(elems.into_values());
    // members are string keys only (`ZEND_HASH_FOREACH_STR_KEY_VAL_IND`)
    for (k, v) in own_props(&o).iter() {
        if let Key::Str(s) = &*k {
            a.set(Key::Str(s.clone()), v.clone());
        }
    }
    Zval::Arr(ArrayHandle::new(a))
}

fn php_unserialize(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_fixed(vm) else {
        return Zval::Null;
    };
    let Zval::Arr(data) = arg(args, 0) else {
        return Zval::Null;
    };
    // the guard is `array.size == 0`, not "initialised": `new SplFixedArray(0)`
    // still accepts the data
    if with_fixed(&o, |d| !d.elems.is_empty() || d.cached.is_some()).unwrap_or(true) {
        return Zval::Null;
    }
    let mut elems = ValueBuffer::new();
    let mut members = ZArray::new();
    for (k, v) in data.iter() {
        match &*k {
            Key::Int(_) => elems.push(v.deref()),
            Key::Str(s) => {
                members.set(Key::Str(s.clone()), v.clone());
            }
        }
    }
    with_fixed(&o, |d| d.elems = elems);
    super::spl_storage::load_members(vm, &o, &ArrayHandle::new(members));
    Zval::Null
}

fn wakeup(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_fixed(vm) else {
        return Zval::Null;
    };
    if with_fixed(&o, |d| !d.elems.is_empty() || d.cached.is_some()).unwrap_or(true) {
        return Zval::Null;
    }
    // spl_fixedarray_init followed by ZEND_HASH_FOREACH_VAL: migrate the
    // legacy property representation without duplicating the hash table.
    let props = o.props.borrow();
    let dynamic = o.dyn_props.borrow();
    let count =
        props.iter().filter(|v| !v.is_undef()).count() + dynamic.as_ref().map_or(0, |d| d.len());
    let mut elems = ValueBuffer::with_capacity(count);
    for value in props.iter().filter(|v| !v.is_undef()) {
        elems.push(value.clone());
    }
    if let Some(dynamic) = dynamic.as_ref() {
        dynamic.for_each_entry(|_, value| elems.push(value.clone()));
    }
    drop(dynamic);
    drop(props);
    with_fixed(&o, |d| d.elems = elems);
    o.dyn_props.borrow_mut().take();
    Zval::Null
}

const FIXED_METHODS: &[(&str, crate::func::BuiltinFn)] = &[
    ("__construct", construct),
    ("count", count),
    ("toarray", to_array),
    ("fromarray", from_array),
    ("getsize", get_size),
    ("setsize", set_size),
    ("offsetexists", offset_exists),
    ("offsetget", offset_get),
    ("offsetset", offset_set),
    ("offsetunset", offset_unset),
    ("getiterator", get_iterator),
    ("jsonserialize", to_array),
    ("__serialize", php_serialize),
    ("__unserialize", php_unserialize),
    ("__wakeup", wakeup),
];

pub static SPL_FIXED_ARRAY: BuiltinClass = BuiltinClass {
    name: "splfixedarray",
    methods: FIXED_METHODS,
    create: Some(create),
    no_new: false,
    no_clone: false,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

impl crate::object::NativeData for FixedData {
    fn trace(&self, visit: &mut dyn FnMut(&crate::zval::Zval)) {
        self.for_each_zval(visit);
    }
}
