//! `IntlIterator` (common_enum.cpp): the object several ext/intl calls return
//! instead of an array. The C implementation wraps a `StringEnumeration` in a
//! `zend_object_iterator`; here the materialized values are the state and the
//! five Iterator methods reproduce the same sequence.

use super::error_reset;
use crate::args::Arguments as CallArgs;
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
    /// `IntlPartsIterator`: the state is the wrapped break iterator, walked
    /// one part at a time instead of materialized (breakiterator_iterators.cpp)
    pub parts: Option<PartsData>,
}

/// `zoi_break_iter_parts` minus the engine's own bookkeeping.
pub struct PartsData {
    pub bi: Zval,
    pub key_type: i64,
    /// `zend_object_iterator.index`
    pub index: i64,
    /// `zoi_break_iter_parts.index_right`
    pub index_right: i64,
    /// `zoi_with_current.current`: `None` is Z_ISUNDEF
    pub current: Option<Vec<u8>>,
}

impl IterData {
    pub fn for_each_zval(&self, f: &mut dyn FnMut(&Zval)) {
        for v in self.items.iter().flatten() {
            f(v);
        }
        if let Some(r) = &self.self_ref {
            f(r);
        }
        if let Some(p) = &self.parts {
            f(&p.bi);
        }
    }
}

fn create(_vm: &mut Vm, _ce: &std::rc::Rc<crate::class::ClassEntry>) -> Extra {
    Extra::Native(Box::new(IterData {
        items: None,
        pos: 0,
        self_ref: None,
        parts: None,
    }))
}

/// `PARTS_ITERATOR_KEY_SEQUENTIAL` / `_LEFT` / `_RIGHT`.
const KEY_LEFT: i64 = 1;
const KEY_RIGHT: i64 = 2;

/// `_breakiterator_parts_move_forward`: advance the break iterator by one
/// part and slice the text between the two boundaries.
fn parts_move_forward(p: &mut PartsData) {
    p.current = None;
    let Zval::Obj(bi) = &p.bi else {
        return;
    };
    let cur = super::breakiter::nav_current(bi);
    if cur < 0 {
        return;
    }
    let next = super::breakiter::nav_next(bi);
    if next < 0 {
        return;
    }
    if p.key_type == KEY_LEFT {
        p.index = cur;
    } else if p.key_type == KEY_RIGHT {
        p.index = next;
        p.index_right = next;
    }
    let text = super::breakiter::text_of(bi).unwrap_or_default();
    let (a, b) = (cur as usize, next as usize);
    p.current = Some(if a <= b && b <= text.len() {
        text[a..b].to_vec()
    } else {
        Vec::new()
    });
}

/// `_breakiterator_parts_rewind`: first(), one part forward. The index is 0
/// because this is the value FE_FETCH's first `++index` leaves behind; the
/// next() after it only repositions on its second call.
fn parts_rewind(p: &mut PartsData) {
    if let Zval::Obj(bi) = &p.bi {
        super::breakiter::nav_first(bi);
    }
    parts_move_forward(p);
    p.index = 0;
}

/// `IntlIterator_from_BreakIterator_parts`.
pub fn parts(vm: &mut Vm, bi: ZObj, key_type: i64) -> Zval {
    let Some(ce) = vm.find_class(b"IntlPartsIterator") else {
        return Zval::Null;
    };
    let o = vm.instantiate_raw(&ce);
    let me = Zval::Obj(o.clone());
    let bi = Zval::Obj(bi);
    o.native(|d: &mut IterData| {
        d.parts = Some(PartsData {
            bi,
            key_type,
            index: 0,
            index_right: 0,
            current: None,
        });
        d.self_ref = Some(me);
    });
    Zval::Obj(o)
}

/// `IntlPartsIterator::getBreakIterator`.
fn parts_bi(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    o.native(|d: &mut IterData| d.parts.as_ref().map(|p| p.bi.clone()))
        .flatten()
        .unwrap_or(Zval::Null)
}

/// `IntlPartsIterator::getRuleStatus`: forwards to the wrapped iterator.
fn parts_rule_status(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    let Some(bi) = o
        .native(|d: &mut IterData| d.parts.as_ref().map(|p| p.bi.clone()))
        .flatten()
    else {
        return Zval::Null;
    };
    vm.call_method_by_name(&bi, b"getrulestatus", vec![])
        .unwrap_or(Zval::Null)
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
fn fetch(vm: &mut Vm, a: &CallArgs) -> Option<ZObj> {
    error_reset(vm);
    let o = super::common_obj(vm, a)?;
    if o.native(|d: &mut IterData| d.items.is_none() && d.parts.is_none())
        .unwrap_or(true)
    {
        vm.throw_error("Error", "Found unconstructed IntlIterator");
        return None;
    }
    Some(o)
}

fn current(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    o.native(|d: &mut IterData| match &d.parts {
        Some(p) => p
            .current
            .as_ref()
            .map(|c| Zval::Str(crate::zval::ZStr::new(c.clone())))
            .unwrap_or(Zval::Null),
        None => d
            .items
            .as_ref()
            .and_then(|v| v.get(d.pos))
            .cloned()
            .unwrap_or(Zval::Null),
    })
    .unwrap_or(Zval::Null)
}

fn key(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    Zval::Long(
        o.native(|d: &mut IterData| match &d.parts {
            // `_breakiterator_parts_get_current_key`: RIGHT loses the index
            // the engine resets, so it keeps its own copy
            Some(p) => {
                if p.key_type == KEY_RIGHT && p.index == 0 {
                    p.index_right
                } else {
                    p.index
                }
            }
            None => d.pos as i64,
        })
        .unwrap_or(0),
    )
}

fn next(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    if let Some(o) = fetch(vm, a) {
        o.native(|d: &mut IterData| match &mut d.parts {
            // `++iter->index > 0` in FE_FETCH: the first fetch only re-reads
            // what rewind() already positioned
            Some(p) => {
                p.index += 1;
                if p.index > 0 {
                    parts_move_forward(p);
                }
            }
            None => d.pos += 1,
        });
    }
    Zval::Null
}

fn rewind(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    if let Some(o) = fetch(vm, a) {
        o.native(|d: &mut IterData| match &mut d.parts {
            Some(p) => parts_rewind(p),
            None => d.pos = 0,
        });
    }
    Zval::Null
}

fn valid(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(o) = fetch(vm, a) else {
        return Zval::Bool(false);
    };
    Zval::Bool(
        o.native(|d: &mut IterData| match &d.parts {
            Some(p) => p.current.is_some(),
            None => d.items.as_ref().is_some_and(|v| d.pos < v.len()),
        })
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

pub static PARTS_ITER: BuiltinClass = BuiltinClass {
    name: "intlpartsiterator",
    methods: &[
        ("getbreakiterator", parts_bi),
        ("getrulestatus", parts_rule_status),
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
pub(crate) fn from_enumeration(vm: &mut Vm, e: *mut super::icu::UEnumeration) -> Zval {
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

impl crate::object::NativeData for IterData {
    fn trace(&self, visit: &mut dyn FnMut(&crate::zval::Zval)) {
        self.for_each_zval(visit);
    }
}
