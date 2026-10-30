//! `IntlIterator` (common_enum.cpp): the object several ext/intl calls return
//! instead of an array. The C implementation wraps a `StringEnumeration` in a
//! `zend_object_iterator`; here the materialized values are the state and the
//! five Iterator methods reproduce the same sequence.

use super::error_reset;
use crate::builtins::BuiltinClass;
use crate::object::{Extra, ZObj};
use crate::vm::Vm;
use crate::zval::Zval;

pub struct IterData {
    /// `NULL` until a factory installs the underlying enumeration.
    pub items: Option<Vec<Zval>>,
    pub pos: usize,
    /// `zoi_with_current.wrapping_obj`: the iterator holds its own object,
    /// which is the reference cycle `gc_collect_cycles()` collects.
    pub self_ref: Option<Zval>,
}

impl IterData {
    pub fn for_each_zval(&self, f: &mut dyn FnMut(&Zval)) {
        for v in self.items.iter().flatten() {
            f(v);
        }
        if let Some(r) = &self.self_ref {
            f(r);
        }
    }
}

fn create(_vm: &mut Vm, _ce: &std::rc::Rc<crate::class::ClassEntry>) -> Extra {
    Extra::Native(Box::new(IterData {
        items: None,
        pos: 0,
        self_ref: None,
    }))
}

/// `IntlIterator_from_StringEnumeration`: wrap the values an enumeration
/// produced. The keys are the iterator's own index.
pub fn make(vm: &mut Vm, items: Vec<Zval>) -> Option<Zval> {
    let ce = vm.find_class(b"IntlIterator")?;
    let o = vm.instantiate_raw(&ce);
    let me = Zval::Obj(o.clone());
    o.native(|d: &mut IterData| {
        d.items = Some(items);
        d.self_ref = Some(me);
    });
    Some(Zval::Obj(o))
}

/// `INTLITERATOR_METHOD_FETCH_OBJECT`.
fn fetch(vm: &mut Vm, a: &[Zval]) -> Option<ZObj> {
    error_reset(vm);
    let o = super::common_obj(vm, a)?;
    if o.native(|d: &mut IterData| d.items.is_none())
        .unwrap_or(true)
    {
        vm.throw_error("Error", "Found unconstructed IntlIterator");
        return None;
    }
    Some(o)
}

fn current(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    o.native(|d: &mut IterData| {
        d.items
            .as_ref()
            .and_then(|v| v.get(d.pos))
            .cloned()
            .unwrap_or(Zval::Null)
    })
    .unwrap_or(Zval::Null)
}

fn key(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    Zval::Long(o.native(|d: &mut IterData| d.pos as i64).unwrap_or(0))
}

fn next(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    if let Some(o) = fetch(vm, a) {
        o.native(|d: &mut IterData| d.pos += 1);
    }
    Zval::Null
}

fn rewind(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    if let Some(o) = fetch(vm, a) {
        o.native(|d: &mut IterData| d.pos = 0);
    }
    Zval::Null
}

fn valid(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let Some(o) = fetch(vm, a) else {
        return Zval::Bool(false);
    };
    Zval::Bool(
        o.native(|d: &mut IterData| d.items.as_ref().is_some_and(|v| d.pos < v.len()))
            .unwrap_or(false),
    )
}

pub static INT_ITER: BuiltinClass = BuiltinClass {
    name: "intliterator",
    methods: &[
        ("current", current),
        ("key", key),
        ("next", next),
        ("rewind", rewind),
        ("valid", valid),
    ],
    create: Some(create),
    no_new: false,
    no_clone: true,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

/// `IntlTimeZone::createEnumeration()` and friends: materialize the ICU
/// string enumeration into the iterator.
pub fn from_enumeration(vm: &mut Vm, e: *mut super::icu::UEnumeration) -> Zval {
    let mut items = Vec::new();
    if !e.is_null() {
        let mut status: i32 = super::U_ZERO_ERROR;
        loop {
            let mut len = 0i32;
            let p = unsafe { super::icu::uenum_next(e, &mut len, &mut status) };
            if p.is_null() {
                break;
            }
            // SAFETY: a non-null `uenum_next` result is NUL-terminated
            let s = unsafe { std::ffi::CStr::from_ptr(p) }.to_bytes().to_vec();
            items.push(Zval::from(s));
        }
        unsafe { super::icu::uenum_close(e) };
    }
    match make(vm, items) {
        Some(v) => v,
        None => Zval::Bool(false),
    }
}
