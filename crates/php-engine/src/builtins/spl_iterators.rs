//! SPL delegating iterators (`ext/spl/spl_iterators.c`).
//!
//! `DitData` mirrors PHP's `spl_dual_it_object`; `RiiData` mirrors
//! `spl_recursive_it_object` (RecursiveIteratorIterator / RecursiveTreeIterator).
//! Both forward their work to the wrapped inner iterator by name.

use crate::args::Arguments as CallArgs;
use crate::array::ArrayHandle;
use std::rc::Rc;

use super::pcre::Pce;
use super::{BuiltinClass, arg, has_arg, this_obj};
use crate::array::{Key, ZArray};
use crate::class::{ClassEntry, class_by_id};
use crate::object::{Extra, IterHandle, ZObj, oflags};
use crate::vm::Vm;
use crate::vm::ops::{to_long, truthy};
use crate::zval::{ZStr, Zval};

const CIT_CALL_TOSTRING: i64 = 0x0001;
const CIT_TOSTRING_USE_KEY: i64 = 0x0002;
const CIT_TOSTRING_USE_CURRENT: i64 = 0x0004;
const CIT_TOSTRING_USE_INNER: i64 = 0x0008;
const CIT_CATCH_GET_CHILD: i64 = 0x0010;
const CIT_FULL_CACHE: i64 = 0x0100;
const CIT_PUBLIC: i64 = 0xffff;
const CIT_VALID: i64 = 0x10000;
const CIT_STRING_FLAGS: i64 =
    CIT_CALL_TOSTRING | CIT_TOSTRING_USE_KEY | CIT_TOSTRING_USE_CURRENT | CIT_TOSTRING_USE_INNER;

const REGIT_USE_KEY: i64 = 0x1;
const REGIT_INVERTED: i64 = 0x2;
const REGIT_MODE_GET_MATCH: i64 = 1;
const REGIT_MODE_ALL_MATCHES: i64 = 2;
const REGIT_MODE_SPLIT: i64 = 3;
const REGIT_MODE_REPLACE: i64 = 4;
const REGIT_MODE_MAX: i64 = 5;

const RIT_SELF_FIRST: i64 = 1;
const RIT_CHILD_FIRST: i64 = 2;

const RTIT_BYPASS_CURRENT: i64 = 4;
const RTIT_BYPASS_KEY: i64 = 8;

// `dual_it_type`
const DIT_UNKNOWN: i32 = -1;
const DIT_DEFAULT: i32 = 0;
const DIT_LIMIT: i32 = 1;
const DIT_CACHING: i32 = 2;
const DIT_RECURSIVE_CACHING: i32 = 3;
const DIT_ITERATOR_ITERATOR: i32 = 4;
const DIT_NOREWIND: i32 = 5;
const DIT_INFINITE: i32 = 6;
const DIT_APPEND: i32 = 7;
const DIT_REGEX: i32 = 8;
const DIT_RECURSIVE_REGEX: i32 = 9;
const DIT_CALLBACK_FILTER: i32 = 10;
const DIT_RECURSIVE_CALLBACK_FILTER: i32 = 11;

// `RecursiveIteratorState`
const RS_NEXT: u8 = 0;
const RS_TEST: u8 = 1;
const RS_SELF: u8 = 2;
const RS_CHILD: u8 = 3;
const RS_START: u8 = 4;

const CTOR_NOT_CALLED: &str =
    "The object is in an invalid state as the parent constructor was not called";

const CIT_FLAGS_MSG: &str = "must contain only one of CachingIterator::CALL_TOSTRING, \
     CachingIterator::TOSTRING_USE_KEY, CachingIterator::TOSTRING_USE_CURRENT, \
     or CachingIterator::TOSTRING_USE_INNER";

const REGEX_MODE_MSG: &str = "must be RegexIterator::MATCH, RegexIterator::GET_MATCH, \
     RegexIterator::ALL_MATCHES, RegexIterator::SPLIT, or RegexIterator::REPLACE";

// ---- dual iterator state --------------------------------------------------------------------

pub(crate) struct DitData {
    /// `inner.zobject`; Undef before the constructor runs
    inner: Zval,
    /// `inner.ce` when the method table differs from the object's class
    inner_ce: Option<Rc<ClassEntry>>,
    current_data: Zval,
    current_key: Zval,
    /// `user_iterator.value`: the inner `current()` result, kept until
    /// the inner iterator is rewound or moved forward
    inner_current: Zval,
    pos: i64,
    dit_type: i32,
    limit_offset: i64,
    limit_count: i64,
    caching_flags: i64,
    zstr: Option<ZStr>,
    zchildren: Zval,
    zcache: ArrayHandle,
    /// AppendIterator's internal ArrayIterator
    zarrayit: Option<ZObj>,
    /// AppendIterator's cursor into `zarrayit`
    append_pos: usize,
    /// `inner.iterator` / `u.append.iterator`: the C-level wrapper each
    /// `get_iterator()` call takes a handle for (`iterator_init`)
    inner_h: Option<IterHandle>,
    append_h: Option<IterHandle>,
    regex: Option<ZStr>,
    regex_mode: i64,
    regex_flags: i64,
    regex_preg_flags: i64,
    regex_pce: Option<Rc<Pce>>,
    callback: Option<Zval>,
}

impl Drop for DitData {
    fn drop(&mut self) {
        // `spl_dual_it_free_storage` releases the wrapper before the inner
        // object, so the store's free list is in that order
        self.inner_h = None;
        self.append_h = None;
    }
}

impl DitData {
    fn new() -> DitData {
        DitData {
            inner: Zval::Undef,
            inner_ce: None,
            current_data: Zval::Undef,
            current_key: Zval::Undef,
            inner_current: Zval::Undef,
            pos: 0,
            dit_type: DIT_UNKNOWN,
            limit_offset: 0,
            limit_count: -1,
            caching_flags: 0,
            zstr: None,
            zchildren: Zval::Undef,
            zcache: ArrayHandle::new(ZArray::new()),
            zarrayit: None,
            append_pos: 0,
            inner_h: None,
            append_h: None,
            regex: None,
            regex_mode: 0,
            regex_flags: 0,
            regex_preg_flags: 0,
            regex_pce: None,
            callback: None,
        }
    }

    /// `spl_dual_it_get_gc`.
    pub(crate) fn for_each_zval(&self, f: &mut dyn FnMut(&Zval)) {
        for v in [&self.inner, &self.current_data, &self.current_key] {
            if !v.is_undef() {
                f(v);
            }
        }
        if let Some(o) = &self.zarrayit {
            f(&Zval::Obj(o.clone()));
        }
        if self.dit_type == DIT_CACHING || self.dit_type == DIT_RECURSIVE_CACHING {
            if !self.zchildren.is_undef() {
                f(&self.zchildren);
            }
            f(&Zval::Arr(self.zcache.clone()));
        }
        if let Some(c) = &self.callback {
            f(c);
        }
    }
}

fn create_dit(_vm: &mut Vm, _ce: &Rc<ClassEntry>) -> Extra {
    Extra::Native(Box::new(DitData::new()))
}

pub(crate) fn is_dit(o: &ZObj) -> bool {
    o.native::<DitData, ()>(|_| ()).is_some()
}

fn with_dit<R>(o: &ZObj, f: impl FnOnce(&mut DitData) -> R) -> Option<R> {
    o.native::<DitData, R>(f)
}

/// `SPL_FETCH_AND_CHECK_DUAL_IT`.
fn checked_dit(vm: &mut Vm) -> Option<ZObj> {
    let o = this_obj(vm)?;
    match with_dit(&o, |d| d.dit_type) {
        Some(DIT_UNKNOWN) | None => {
            vm.plain_error(CTOR_NOT_CALLED);
            None
        }
        Some(_) => Some(o),
    }
}

/// The inner object and the class its methods are looked up in.
fn inner_of(d: &DitData) -> Option<(ZObj, Rc<ClassEntry>)> {
    let Zval::Obj(o) = &d.inner else { return None };
    let ce = d.inner_ce.clone().unwrap_or_else(|| o.ce().clone());
    Some((o.clone(), ce))
}

fn call_inner(vm: &mut Vm, o: &ZObj, ce: &Rc<ClassEntry>, name: &[u8]) -> Option<Zval> {
    call_inner_args(vm, o, ce, name, Vec::new())
}

fn call_inner_args(
    vm: &mut Vm,
    o: &ZObj,
    ce: &Rc<ClassEntry>,
    name: &[u8],
    args: Vec<Zval>,
) -> Option<Zval> {
    let f = ce.methods.get(name).cloned()?;
    vm.call_method_func(o.clone(), f, args)
}

/// `inner.method()` with the name resolved on the inner object's own class
/// (the `DitData` inner is only re-classed for IteratorIterator's downcast).
fn call_own(vm: &mut Vm, o: &ZObj, name: &[u8]) -> Option<Zval> {
    vm.call_method_by_name(&Zval::Obj(o.clone()), name, Vec::new())
}

// ---- helpers --------------------------------------------------------------------------------

/// `spl_dual_it_free`.
fn dit_free(d: &mut DitData) {
    // the inner wrapper's invalidate_current() also drops the cached value
    d.inner_current = Zval::Undef;
    d.current_data = Zval::Undef;
    d.current_key = Zval::Undef;
    d.zstr = None;
    d.zchildren = Zval::Undef;
}

/// The inner iterator uses `user_it_get_iterator` once any of the five
/// Iterator methods is a user function; that wrapper caches `current()`.
fn user_iterator(ce: &ClassEntry) -> bool {
    [&b"rewind"[..], b"valid", b"key", b"current", b"next"]
        .iter()
        .any(|m| ce.methods.get(*m).is_some_and(|f| f.is_user()))
}

/// `user_it_get_current_data`: a user iterator's value is fetched once
/// per position (`iter->value`), so repeated current() calls do not run the
/// method again.
fn inner_current(vm: &mut Vm, d: &mut DitData) -> Option<Zval> {
    let (o, ce) = inner_of(d)?;
    if !user_iterator(&ce) {
        return call_inner(vm, &o, &ce, b"current");
    }
    if d.inner_current.is_undef() {
        let v = call_inner(vm, &o, &ce, b"current")?;
        d.inner_current = v;
    }
    Some(d.inner_current.clone())
}

/// `user_it_move_forward` / `user_it_rewind`: both drop the cached
/// value before running the method.
fn inner_move(vm: &mut Vm, d: &mut DitData, name: &[u8]) {
    d.inner_current = Zval::Undef;
    if let Some((o, ce)) = inner_of(d) {
        call_inner(vm, &o, &ce, name);
    }
}

/// `spl_dual_it_rewind`.
fn dit_rewind(vm: &mut Vm, d: &mut DitData) {
    dit_free(d);
    d.pos = 0;
    inner_move(vm, d, b"rewind");
}

fn dit_valid(vm: &mut Vm, d: &DitData) -> bool {
    match inner_of(d) {
        Some((o, ce)) => call_inner(vm, &o, &ce, b"valid").is_some_and(|v| truthy(&v)),
        None => false,
    }
}

/// `spl_dual_it_fetch`.
fn dit_fetch(vm: &mut Vm, d: &mut DitData, check_more: bool) -> bool {
    dit_free(d);
    if check_more && !dit_valid(vm, d) {
        return false;
    }
    let Some((o, ce)) = inner_of(d) else {
        return false;
    };
    if let Some(v) = inner_current(vm, d) {
        d.current_data = v.deref();
    }
    match call_inner(vm, &o, &ce, b"key") {
        Some(k) => d.current_key = k.deref(),
        None => d.current_key = Zval::Long(d.pos),
    }
    // an exception raised by either call leaves the key unset
    if vm.exception.is_some() {
        d.current_key = Zval::Undef;
        return false;
    }
    true
}

/// `spl_dual_it_next`.
fn dit_next(vm: &mut Vm, d: &mut DitData, do_free: bool) {
    if do_free {
        dit_free(d);
    } else if d.inner.is_undef() {
        vm.plain_error("The inner constructor wasn't initialized with an iterator instance");
        return;
    }
    inner_move(vm, d, b"next");
    d.pos += 1;
}

/// `spl_get_iterator_from_aggregate`.
fn iterator_from_aggregate(vm: &mut Vm, o: &ZObj, ce: &Rc<ClassEntry>) -> Option<ZObj> {
    let r = call_inner(vm, o, ce, b"getiterator")?;
    if vm.exception.is_some() {
        return None;
    }
    if let Zval::Obj(it) = &r
        && it.ce().is_subclass_of_name(b"traversable")
    {
        return Some(it.clone());
    }
    vm.throw_error(
        "LogicException",
        format!(
            "{}::getIterator() must return an object that implements Traversable",
            ce.name.to_string_lossy()
        ),
    );
    None
}

fn cit_check_flags(flags: i64) -> bool {
    [
        CIT_CALL_TOSTRING,
        CIT_TOSTRING_USE_KEY,
        CIT_TOSTRING_USE_CURRENT,
        CIT_TOSTRING_USE_INNER,
    ]
    .iter()
    .filter(|f| flags & **f != 0)
    .count()
        <= 1
}

fn sym_key(v: &Zval) -> Key {
    match v {
        Zval::Long(i) => Key::Int(*i),
        Zval::Str(s) => Key::from_zstr(s),
        v => Key::from_bytes(&vm_str(v)),
    }
}

/// A zval as bytes without user code (`zval_get_string` on non-objects).
fn vm_str(v: &Zval) -> Vec<u8> {
    match v {
        Zval::Str(s) => s.to_vec(),
        Zval::Long(i) => i.to_string().into_bytes(),
        Zval::Bool(true) => b"1".to_vec(),
        Zval::Double(d) => crate::vm::fmt::format_double_prec(*d, 14).into_bytes(),
        _ => Vec::new(),
    }
}

// ---- spl_dual_it_construct ------------------------------------------------------------------

fn dit_construct(vm: &mut Vm, args: &mut CallArgs, dit_type: i32) {
    let Some(this) = this_obj(vm) else { return };
    let base = vm.current_function_name();
    let base = base.split("::").next().unwrap_or("").to_string();
    if with_dit(&this, |d| d.dit_type) != Some(DIT_UNKNOWN) {
        vm.throw_error(
            "BadMethodCallException",
            format!("{base}::getIterator() must be called exactly once per instance"),
        );
        return;
    }
    let arg0 = arg(args, 0);
    let mut inner_ce: Option<Rc<ClassEntry>> = None;
    match dit_type {
        DIT_LIMIT => {
            let offset = if has_arg(args, 1) {
                to_long(&arg(args, 1))
            } else {
                0
            };
            let count = if has_arg(args, 2) {
                to_long(&arg(args, 2))
            } else {
                -1
            };
            if offset < 0 {
                vm.arg_value_error(2, "must be greater than or equal to 0");
                return;
            }
            if count < -1 {
                vm.arg_value_error(3, "must be greater than or equal to -1");
                return;
            }
            with_dit(&this, |d| {
                d.limit_offset = offset;
                d.limit_count = count;
            });
        }
        DIT_CACHING | DIT_RECURSIVE_CACHING => {
            let flags = if has_arg(args, 1) {
                to_long(&arg(args, 1))
            } else {
                CIT_CALL_TOSTRING
            };
            if !cit_check_flags(flags) {
                vm.arg_value_error(2, CIT_FLAGS_MSG);
                return;
            }
            with_dit(&this, |d| {
                d.caching_flags |= flags & CIT_PUBLIC;
                d.zcache = ArrayHandle::new(ZArray::new());
            });
        }
        DIT_REGEX | DIT_RECURSIVE_REGEX => {
            let mode = if has_arg(args, 2) {
                to_long(&arg(args, 2))
            } else {
                0
            };
            if !(0..REGIT_MODE_MAX).contains(&mode) {
                vm.arg_value_error(3, REGEX_MODE_MSG);
                return;
            }
            let flags = if has_arg(args, 3) {
                to_long(&arg(args, 3))
            } else {
                0
            };
            let preg_flags = if has_arg(args, 4) {
                to_long(&arg(args, 4))
            } else {
                0
            };
            let regex = match &arg(args, 1) {
                Zval::Str(s) => s.clone(),
                v => vm.to_zstr(v).unwrap_or_default(),
            };
            // pcre warnings during compilation become InvalidArgumentException
            let saved = vm.error_throw.replace(b"InvalidArgumentException");
            let pce = super::pcre::get_compiled(vm, &regex);
            vm.error_throw = saved;
            let Some(pce) = pce else { return };
            with_dit(&this, |d| {
                d.regex = Some(regex);
                d.regex_mode = mode;
                d.regex_flags = flags;
                d.regex_preg_flags = preg_flags;
                d.regex_pce = Some(pce);
            });
        }
        DIT_CALLBACK_FILTER | DIT_RECURSIVE_CALLBACK_FILTER => {
            with_dit(&this, |d| d.callback = Some(arg(args, 1)));
        }
        DIT_ITERATOR_ITERATOR => {
            if let Zval::Obj(o) = &arg0
                && !o.ce().is_subclass_of_name(b"iterator")
                && let Some(name) = args.get(1).filter(|v| !v.is_null())
            {
                let n = vm.to_zstr(&name).unwrap_or_default();
                let ok = vm
                    .find_class(&n)
                    .filter(|t| o.ce().instance_of(t) && t.is_subclass_of_name(b"traversable"));
                match ok {
                    Some(t) => inner_ce = Some(t),
                    None => {
                        vm.throw_error(
                            "LogicException",
                            "Class to downcast to not found or not base class or does not implement Traversable",
                        );
                        return;
                    }
                }
            }
        }
        _ => {}
    }
    let Zval::Obj(inner) = &arg0 else { return };
    let inner = inner.clone();
    if !generator_open(vm, &inner) {
        return;
    }
    let mut target = inner.clone();
    if !inner.ce().is_subclass_of_name(b"iterator") {
        let agg_ce = inner_ce.clone().unwrap_or_else(|| inner.ce().clone());
        if agg_ce.is_subclass_of_name(b"iteratoraggregate") {
            match iterator_from_aggregate(vm, &inner, &agg_ce) {
                Some(it) => target = it,
                None => return,
            }
            inner_ce = None;
        }
    }
    let h = IterHandle::take();
    with_dit(&this, |d| {
        d.dit_type = dit_type;
        d.inner = Zval::Obj(target);
        d.inner_ce = inner_ce;
        d.inner_h = Some(h);
    });
}

/// `ce->get_iterator()` runs at construct time; for a generator that has
/// already finished (`execute_data` freed) it throws instead.
fn generator_open(vm: &mut Vm, inner: &ZObj) -> bool {
    use crate::vm::generator::GenState;
    if Vm::is_generator(inner) && Vm::gen_state(inner) == GenState::Finished {
        vm.throw_error("Exception", "Cannot traverse an already closed generator");
        return false;
    }
    true
}

// ---- IteratorIterator -----------------------------------------------------------------------

fn construct_iterator_iterator(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    dit_construct(vm, args, DIT_ITERATOR_ITERATOR);
    Zval::Null
}

fn construct_filter(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    dit_construct(vm, args, DIT_DEFAULT);
    Zval::Null
}

fn construct_callback_filter(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    dit_construct(vm, args, DIT_CALLBACK_FILTER);
    Zval::Null
}

fn construct_recursive_callback_filter(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    dit_construct(vm, args, DIT_RECURSIVE_CALLBACK_FILTER);
    Zval::Null
}

fn construct_limit(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    dit_construct(vm, args, DIT_LIMIT);
    Zval::Null
}

fn construct_caching(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    dit_construct(vm, args, DIT_CACHING);
    Zval::Null
}

fn construct_recursive_caching(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    dit_construct(vm, args, DIT_RECURSIVE_CACHING);
    Zval::Null
}

fn construct_norewind(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    dit_construct(vm, args, DIT_NOREWIND);
    Zval::Null
}

fn construct_infinite(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    dit_construct(vm, args, DIT_INFINITE);
    Zval::Null
}

fn construct_regex(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    dit_construct(vm, args, DIT_REGEX);
    Zval::Null
}

fn construct_recursive_regex(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    dit_construct(vm, args, DIT_RECURSIVE_REGEX);
    Zval::Null
}

fn get_inner_iterator(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = checked_dit(vm) else {
        return Zval::Null;
    };
    with_dit(&o, |d| d.inner.clone()).unwrap_or(Zval::Null)
}

fn ii_rewind(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = checked_dit(vm) else {
        return Zval::Null;
    };
    with_dit(&o, |d| {
        dit_rewind(vm, d);
        dit_fetch(vm, d, true);
    });
    Zval::Null
}

fn ii_valid(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = checked_dit(vm) else {
        return Zval::Null;
    };
    Zval::Bool(with_dit(&o, |d| !d.current_data.is_undef()).unwrap_or(false))
}

fn ii_key(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = checked_dit(vm) else {
        return Zval::Null;
    };
    // an unfetched key is NULL, not UNDEF (RETURN_NULL in the C method)
    with_dit(&o, |d| d.current_key.clone())
        .filter(|v| !v.is_undef())
        .unwrap_or(Zval::Null)
}

fn ii_current(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = checked_dit(vm) else {
        return Zval::Null;
    };
    with_dit(&o, |d| d.current_data.clone())
        .filter(|v| !v.is_undef())
        .unwrap_or(Zval::Null)
}

fn ii_next(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = checked_dit(vm) else {
        return Zval::Null;
    };
    with_dit(&o, |d| {
        dit_next(vm, d, true);
        dit_fetch(vm, d, true);
    });
    Zval::Null
}

// ---- FilterIterator -------------------------------------------------------------------------

/// `spl_filter_it_fetch`.
fn filter_fetch(vm: &mut Vm, this: &ZObj) {
    loop {
        let more = with_dit(this, |d| dit_fetch(vm, d, true)).unwrap_or(false);
        if !more {
            break;
        }
        let r = vm.call_method_by_name(&Zval::Obj(this.clone()), b"accept", vec![]);
        if vm.exception.is_some() {
            return;
        }
        if r.is_some_and(|v| truthy(&v)) {
            return;
        }
        with_dit(this, |d| inner_move(vm, d, b"next"));
        if vm.exception.is_some() {
            return;
        }
    }
    with_dit(this, dit_free);
}

fn filter_rewind(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = checked_dit(vm) else {
        return Zval::Null;
    };
    with_dit(&o, |d| dit_rewind(vm, d));
    filter_fetch(vm, &o);
    Zval::Null
}

fn filter_next(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = checked_dit(vm) else {
        return Zval::Null;
    };
    with_dit(&o, |d| dit_next(vm, d, true));
    filter_fetch(vm, &o);
    Zval::Null
}

fn has_children_inner(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = checked_dit(vm) else {
        return Zval::Null;
    };
    with_dit(&o, |d| match inner_of(d) {
        Some((i, ce)) => call_inner(vm, &i, &ce, b"haschildren"),
        None => None,
    })
    .flatten()
    .unwrap_or(Zval::Null)
}

/// `object_init_with_constructor($this_class, args)`: the recursive variants
/// build their children with the same class.
fn make_child(vm: &mut Vm, ce: &Rc<ClassEntry>, args: Vec<Zval>) -> Zval {
    let Some(n) = vm.instantiate(ce) else {
        return Zval::Null;
    };
    vm.call_method_by_name(&Zval::Obj(n.clone()), b"__construct", args);
    if vm.exception.is_some() {
        return Zval::Null;
    }
    Zval::Obj(n)
}

fn get_children_inner(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = checked_dit(vm) else {
        return Zval::Null;
    };
    let r = with_dit(&o, |d| match inner_of(d) {
        Some((i, ce)) => call_inner(vm, &i, &ce, b"getchildren"),
        None => None,
    })
    .flatten();
    let Some(children) = r else { return Zval::Null };
    if vm.exception.is_some() {
        return Zval::Null;
    }
    let ce = o.ce().clone();
    make_child(vm, &ce, vec![children])
}

fn recursive_callback_get_children(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = checked_dit(vm) else {
        return Zval::Null;
    };
    let (r, cb) = with_dit(&o, |d| {
        (
            match inner_of(d) {
                Some((i, ce)) => call_inner(vm, &i, &ce, b"getchildren"),
                None => None,
            },
            d.callback.clone(),
        )
    })
    .unwrap();
    let Some(children) = r else { return Zval::Null };
    if vm.exception.is_some() {
        return Zval::Null;
    }
    let ce = o.ce().clone();
    make_child(vm, &ce, vec![children, cb.unwrap_or(Zval::Null)])
}

fn callback_accept(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = checked_dit(vm) else {
        return Zval::Null;
    };
    let (data, key, inner, cb) = with_dit(&o, |d| {
        (
            d.current_data.clone(),
            d.current_key.clone(),
            d.inner.clone(),
            d.callback.clone(),
        )
    })
    .unwrap();
    if data.is_undef() || key.is_undef() {
        return Zval::Bool(false);
    }
    let Some(cb) = cb else {
        return Zval::Bool(false);
    };
    match vm.call_value(&cb, vec![data, key, inner]) {
        Some(v) => v.deref(),
        None => Zval::Bool(false),
    }
}

// ---- ParentIterator -------------------------------------------------------------------------

fn parent_accept(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    has_children_inner(vm, args)
}

// ---- LimitIterator --------------------------------------------------------------------------

fn limit_relative_pos(d: &DitData) -> i64 {
    d.pos - d.limit_offset
}

/// `spl_limit_it_valid`.
fn limit_valid(vm: &mut Vm, d: &DitData) -> bool {
    (d.limit_count == -1 || limit_relative_pos(d) < d.limit_count) && dit_valid(vm, d)
}

/// `spl_limit_it_seek`.
fn limit_seek(vm: &mut Vm, d: &mut DitData, pos: i64) {
    dit_free(d);
    if pos < d.limit_offset {
        vm.throw_error(
            "OutOfBoundsException",
            format!(
                "Cannot seek to {pos} which is below the offset {}",
                d.limit_offset
            ),
        );
        return;
    }
    if d.limit_count != -1 && pos - d.limit_offset >= d.limit_count {
        vm.throw_error(
            "OutOfBoundsException",
            format!(
                "Cannot seek to {pos} which is behind offset {} plus count {}",
                d.limit_offset, d.limit_count
            ),
        );
        return;
    }
    let seekable = inner_of(d).is_some_and(|(_, ce)| ce.is_subclass_of_name(b"seekableiterator"));
    if pos != d.pos && seekable {
        let Some((o, ce)) = inner_of(d) else { return };
        dit_free(d);
        call_inner_args(vm, &o, &ce, b"seek", vec![Zval::Long(pos)]);
        if vm.exception.is_none() {
            d.pos = pos;
            if limit_valid(vm, d) {
                dit_fetch(vm, d, false);
            }
        }
    } else {
        if pos < d.pos {
            dit_rewind(vm, d);
        }
        while pos > d.pos && dit_valid(vm, d) {
            dit_next(vm, d, true);
        }
        if dit_valid(vm, d) {
            dit_fetch(vm, d, true);
        }
    }
}

fn limit_rewind(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = checked_dit(vm) else {
        return Zval::Null;
    };
    with_dit(&o, |d| {
        let off = d.limit_offset;
        dit_rewind(vm, d);
        limit_seek(vm, d, off);
    });
    Zval::Null
}

fn limit_valid_m(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = checked_dit(vm) else {
        return Zval::Null;
    };
    Zval::Bool(
        with_dit(&o, |d| {
            (d.limit_count == -1 || limit_relative_pos(d) < d.limit_count)
                && !d.current_data.is_undef()
        })
        .unwrap_or(false),
    )
}

fn limit_next(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = checked_dit(vm) else {
        return Zval::Null;
    };
    with_dit(&o, |d| {
        dit_next(vm, d, true);
        if d.limit_count == -1 || limit_relative_pos(d) < d.limit_count {
            dit_fetch(vm, d, true);
        }
    });
    Zval::Null
}

fn limit_seek_m(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let pos = to_long(&arg(args, 0));
    let Some(o) = checked_dit(vm) else {
        return Zval::Null;
    };
    with_dit(&o, |d| {
        limit_seek(vm, d, pos);
        Zval::Long(d.pos)
    })
    .unwrap_or(Zval::Null)
}

fn limit_get_position(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = checked_dit(vm) else {
        return Zval::Null;
    };
    Zval::Long(with_dit(&o, |d| d.pos).unwrap_or(0))
}

// ---- CachingIterator ------------------------------------------------------------------------

fn iterator_interrupted(vm: &Vm) -> bool {
    vm.exception.is_some() || vm.exiting || vm.bailout
}

/// `spl_can_catch_exception`: preserve request and fiber exits.
fn can_catch_child_exception(vm: &Vm, flags: i64) -> bool {
    flags & CIT_CATCH_GET_CHILD != 0
        && !vm.exiting
        && !vm.bailout
        && vm
            .exception
            .as_ref()
            .is_some_and(|ex| ex.flags() & oflags::EXIT_EXCEPTION == 0)
}

/// `spl_caching_it_next`.
fn caching_next(vm: &mut Vm, this: &ZObj) {
    let more = with_dit(this, |d| dit_fetch(vm, d, true)).unwrap_or(false);
    if !more {
        with_dit(this, |d| d.caching_flags &= !CIT_VALID);
        return;
    }
    let (key, data, flags) = with_dit(this, |d| {
        d.caching_flags |= CIT_VALID;
        (
            d.current_key.clone(),
            d.current_data.clone(),
            d.caching_flags,
        )
    })
    .unwrap();
    if flags & CIT_FULL_CACHE != 0 {
        let k = sym_key(&key);
        with_dit(this, |d| {
            let mut arr = (*d.zcache).clone();
            arr.set(k, data.deref());
            d.zcache = ArrayHandle::new(arr);
        });
    }
    let dit_type = with_dit(this, |d| d.dit_type).unwrap_or(DIT_UNKNOWN);
    if dit_type == DIT_RECURSIVE_CACHING {
        let inner = with_dit(this, |d| inner_of(d)).flatten();
        if let Some((io, ice)) = inner {
            let has = call_inner(vm, &io, &ice, b"haschildren");
            if iterator_interrupted(vm) {
                if can_catch_child_exception(vm, flags) {
                    vm.exception = None;
                } else {
                    return;
                }
            } else if has.is_some_and(|v| truthy(&v)) {
                let children = call_inner(vm, &io, &ice, b"getchildren");
                if iterator_interrupted(vm) {
                    if can_catch_child_exception(vm, flags) {
                        vm.exception = None;
                    } else {
                        return;
                    }
                } else if let Some(children) = children {
                    let Some(ce) = vm.find_class(b"RecursiveCachingIterator") else {
                        return;
                    };
                    let n = make_child(vm, &ce, vec![children, Zval::Long(flags & CIT_PUBLIC)]);
                    if iterator_interrupted(vm) {
                        if can_catch_child_exception(vm, flags) {
                            vm.exception = None;
                        } else {
                            return;
                        }
                    } else if let Zval::Obj(n) = n {
                        with_dit(this, |d| d.zchildren = Zval::Obj(n));
                    }
                }
            }
        }
    }
    if flags & (CIT_TOSTRING_USE_INNER | CIT_CALL_TOSTRING) != 0 {
        let src = if flags & CIT_TOSTRING_USE_INNER != 0 {
            with_dit(this, |d| d.inner.clone()).unwrap_or(Zval::Null)
        } else {
            with_dit(this, |d| d.current_data.clone()).unwrap_or(Zval::Null)
        };
        let s = vm.to_zstr(&src);
        with_dit(this, |d| d.zstr = s);
    }
    with_dit(this, |d| dit_next(vm, d, false));
}

fn caching_rewind(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = checked_dit(vm) else {
        return Zval::Null;
    };
    with_dit(&o, |d| {
        dit_rewind(vm, d);
        d.zcache = ArrayHandle::new(ZArray::new());
    });
    caching_next(vm, &o);
    Zval::Null
}

fn caching_valid_m(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = checked_dit(vm) else {
        return Zval::Null;
    };
    Zval::Bool(with_dit(&o, |d| d.caching_flags & CIT_VALID != 0).unwrap_or(false))
}

fn caching_next_m(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = checked_dit(vm) else {
        return Zval::Null;
    };
    caching_next(vm, &o);
    Zval::Null
}

fn caching_has_next(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = checked_dit(vm) else {
        return Zval::Null;
    };
    Zval::Bool(with_dit(&o, |d| dit_valid(vm, d)).unwrap_or(false))
}

/// The "does not use a full cache" BadMethodCallException.
fn cit_cache_error(vm: &mut Vm, this: &ZObj) -> bool {
    if with_dit(this, |d| d.caching_flags).unwrap_or(0) & CIT_FULL_CACHE == 0 {
        vm.throw_error(
            "BadMethodCallException",
            format!(
                "{} does not use a full cache (see CachingIterator::__construct)",
                this.class_name().c_str()
            ),
        );
        return true;
    }
    false
}

fn caching_to_string(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = checked_dit(vm) else {
        return Zval::Null;
    };
    let flags = with_dit(&o, |d| d.caching_flags).unwrap_or(0);
    if flags & CIT_STRING_FLAGS == 0 {
        vm.throw_error(
            "BadMethodCallException",
            format!(
                "{} does not fetch string value (see CachingIterator::__construct)",
                o.class_name().c_str()
            ),
        );
        return Zval::Null;
    }
    if flags & CIT_TOSTRING_USE_KEY != 0 {
        let k = with_dit(&o, |d| d.current_key.clone()).unwrap_or(Zval::Null);
        return vm.to_zstr(&k).map(Zval::Str).unwrap_or(Zval::Null);
    }
    if flags & CIT_TOSTRING_USE_CURRENT != 0 {
        let k = with_dit(&o, |d| d.current_data.clone()).unwrap_or(Zval::Null);
        return vm.to_zstr(&k).map(Zval::Str).unwrap_or(Zval::Null);
    }
    Zval::Str(
        with_dit(&o, |d| d.zstr.clone())
            .flatten()
            .unwrap_or_else(ZStr::empty),
    )
}

fn caching_offset_set(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let key = sym_key(&arg(args, 0));
    let val = arg(args, 1);
    let Some(o) = checked_dit(vm) else {
        return Zval::Null;
    };
    if cit_cache_error(vm, &o) {
        return Zval::Null;
    }
    with_dit(&o, |d| {
        let mut arr = (*d.zcache).clone();
        arr.set(key, val);
        d.zcache = ArrayHandle::new(arr);
    });
    Zval::Null
}

fn caching_offset_get(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let key = sym_key(&arg(args, 0));
    let Some(o) = checked_dit(vm) else {
        return Zval::Null;
    };
    if cit_cache_error(vm, &o) {
        return Zval::Null;
    }
    let v = with_dit(&o, |d| d.zcache.query(&key, Zval::clone)).flatten();
    match v {
        Some(v) => v.deref(),
        None => {
            let name = match &key {
                Key::Int(i) => i.to_string(),
                Key::Str(s) => s.to_string_lossy(),
            };
            vm.warn(format!("Undefined array key \"{name}\""));
            Zval::Null
        }
    }
}

fn caching_offset_unset(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let key = sym_key(&arg(args, 0));
    let Some(o) = checked_dit(vm) else {
        return Zval::Null;
    };
    if cit_cache_error(vm, &o) {
        return Zval::Null;
    }
    with_dit(&o, |d| {
        let mut arr = (*d.zcache).clone();
        arr.remove(&key);
        d.zcache = ArrayHandle::new(arr);
    });
    Zval::Null
}

fn caching_offset_exists(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let key = sym_key(&arg(args, 0));
    let Some(o) = checked_dit(vm) else {
        return Zval::Null;
    };
    if cit_cache_error(vm, &o) {
        return Zval::Null;
    }
    Zval::Bool(with_dit(&o, |d| d.zcache.contains_key(&key)).unwrap_or(false))
}

fn caching_get_cache(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = checked_dit(vm) else {
        return Zval::Null;
    };
    if cit_cache_error(vm, &o) {
        return Zval::Null;
    }
    Zval::Arr(with_dit(&o, |d| d.zcache.clone()).unwrap())
}

fn caching_get_flags(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = checked_dit(vm) else {
        return Zval::Null;
    };
    Zval::Long(with_dit(&o, |d| d.caching_flags).unwrap_or(0))
}

fn caching_set_flags(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let flags = to_long(&arg(args, 0));
    let Some(o) = checked_dit(vm) else {
        return Zval::Null;
    };
    if !cit_check_flags(flags) {
        vm.arg_value_error(1, CIT_FLAGS_MSG);
        return Zval::Null;
    }
    let cur = with_dit(&o, |d| d.caching_flags).unwrap_or(0);
    if cur & CIT_CALL_TOSTRING != 0 && flags & CIT_CALL_TOSTRING == 0 {
        vm.throw_error(
            "InvalidArgumentException",
            "Unsetting flag CALL_TO_STRING is not possible",
        );
        return Zval::Null;
    }
    if cur & CIT_TOSTRING_USE_INNER != 0 && flags & CIT_TOSTRING_USE_INNER == 0 {
        vm.throw_error(
            "InvalidArgumentException",
            "Unsetting flag TOSTRING_USE_INNER is not possible",
        );
        return Zval::Null;
    }
    with_dit(&o, |d| {
        if flags & CIT_FULL_CACHE != 0 && d.caching_flags & CIT_FULL_CACHE == 0 {
            d.zcache = ArrayHandle::new(ZArray::new());
        }
        d.caching_flags = (d.caching_flags & !CIT_PUBLIC) | (flags & CIT_PUBLIC);
    });
    Zval::Null
}

fn caching_count(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = checked_dit(vm) else {
        return Zval::Null;
    };
    if cit_cache_error(vm, &o) {
        return Zval::Null;
    }
    Zval::Long(with_dit(&o, |d| d.zcache.len() as i64).unwrap_or(0))
}

fn recursive_caching_has_children(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = checked_dit(vm) else {
        return Zval::Null;
    };
    Zval::Bool(with_dit(&o, |d| !d.zchildren.is_undef()).unwrap_or(false))
}

fn recursive_caching_get_children(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = checked_dit(vm) else {
        return Zval::Null;
    };
    // zchildren is UNDEF until a child is fetched; RETURN_NULL in C
    with_dit(&o, |d| d.zchildren.clone())
        .filter(|v| !v.is_undef())
        .unwrap_or(Zval::Null)
}

// ---- NoRewindIterator / InfiniteIterator ----------------------------------------------------

fn norewind_rewind(_vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    Zval::Null
}

fn norewind_valid(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = checked_dit(vm) else {
        return Zval::Null;
    };
    Zval::Bool(with_dit(&o, |d| dit_valid(vm, d)).unwrap_or(false))
}

fn norewind_key(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = checked_dit(vm) else {
        return Zval::Null;
    };
    with_dit(&o, |d| match inner_of(d) {
        Some((i, ce)) => call_inner(vm, &i, &ce, b"key"),
        None => None,
    })
    .flatten()
    .unwrap_or(Zval::Null)
}

fn norewind_current(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = checked_dit(vm) else {
        return Zval::Null;
    };
    with_dit(&o, |d| inner_current(vm, d))
        .flatten()
        .map(|v| v.deref())
        .unwrap_or(Zval::Null)
}

fn norewind_next(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = checked_dit(vm) else {
        return Zval::Null;
    };
    with_dit(&o, |d| inner_move(vm, d, b"next"));
    Zval::Null
}

fn infinite_next(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = checked_dit(vm) else {
        return Zval::Null;
    };
    with_dit(&o, |d| {
        dit_next(vm, d, true);
        if dit_valid(vm, d) {
            dit_fetch(vm, d, false);
        } else {
            dit_rewind(vm, d);
            if dit_valid(vm, d) {
                dit_fetch(vm, d, false);
            }
        }
    });
    Zval::Null
}

// ---- AppendIterator -------------------------------------------------------------------------

fn append_storage(d: &DitData) -> ArrayHandle {
    d.zarrayit
        .as_ref()
        .map(super::spl_array::store_array)
        .unwrap_or_else(|| ArrayHandle::new(ZArray::new()))
}

fn append_push(d: &DitData, v: Zval) {
    let Some(o) = &d.zarrayit else { return };
    super::spl_array::store_push(o, v);
}

/// `spl_append_it_next_iterator`.
fn append_next_iterator(vm: &mut Vm, d: &mut DitData) -> bool {
    dit_free(d);
    // `iterator_dtor(inner.iterator)` before the next `get_iterator()`
    d.inner = Zval::Undef;
    d.inner_ce = None;
    d.inner_h = None;
    let arr = append_storage(d);
    match arr.query_nth_value(d.append_pos, Zval::clone) {
        Some(it) => {
            // `inner.ce->get_iterator()` runs here
            if let Zval::Obj(o) = &it
                && !generator_open(vm, o)
            {
                return false;
            }
            d.inner = it;
            d.inner_h = Some(IterHandle::take());
            dit_rewind(vm, d);
            true
        }
        None => false,
    }
}

/// `spl_append_it_fetch`.
fn append_fetch(vm: &mut Vm, d: &mut DitData) {
    while !dit_valid(vm, d) {
        d.append_pos += 1;
        if !append_next_iterator(vm, d) {
            return;
        }
    }
    dit_fetch(vm, d, false);
}

fn construct_append(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(this) = this_obj(vm) else {
        return Zval::Null;
    };
    let base = vm.current_function_name();
    let base = base.split("::").next().unwrap_or("").to_string();
    if with_dit(&this, |d| d.dit_type) != Some(DIT_UNKNOWN) {
        vm.throw_error(
            "BadMethodCallException",
            format!("{base}::getIterator() must be called exactly once per instance"),
        );
        return Zval::Null;
    }
    let Some(ce) = vm.find_class(b"ArrayIterator") else {
        return Zval::Null;
    };
    let Some(it) = vm.instantiate(&ce) else {
        return Zval::Null;
    };
    vm.call_method_by_name(&Zval::Obj(it.clone()), b"__construct", vec![]);
    let h = IterHandle::take();
    with_dit(&this, |d| {
        d.dit_type = DIT_APPEND;
        d.zarrayit = Some(it);
        d.append_h = Some(h);
    });
    Zval::Null
}

fn append_append(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let it = arg(args, 0);
    let Some(o) = checked_dit(vm) else {
        return Zval::Null;
    };
    let (append_valid, inner_valid) = with_dit(&o, |d| {
        (d.append_pos < append_storage(d).len(), dit_valid(vm, d))
    })
    .unwrap();
    with_dit(&o, |d| append_push(d, it.clone()));
    if append_valid && !inner_valid {
        with_dit(&o, |d| d.append_pos += 1);
    }
    let resume = with_dit(&o, |d| d.inner.is_undef() || !dit_valid(vm, d)).unwrap();
    if resume {
        let append_valid = with_dit(&o, |d| d.append_pos < append_storage(d).len()).unwrap();
        if !append_valid {
            with_dit(&o, |d| d.append_pos = 0);
        }
        loop {
            let done = with_dit(&o, |d| {
                if !append_next_iterator(vm, d) {
                    return false;
                }
                match (d.inner.as_obj(), it.as_obj()) {
                    (Some(a), Some(b)) => ZObj::ptr_eq(a, b),
                    _ => false,
                }
            })
            .unwrap();
            if done || vm.exception.is_some() {
                break;
            }
        }
        with_dit(&o, |d| append_fetch(vm, d));
    }
    Zval::Null
}

fn append_current_m(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = checked_dit(vm) else {
        return Zval::Null;
    };
    with_dit(&o, |d| {
        dit_fetch(vm, d, true);
        d.current_data.clone()
    })
    .unwrap_or(Zval::Null)
}

fn append_rewind_m(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = checked_dit(vm) else {
        return Zval::Null;
    };
    with_dit(&o, |d| {
        d.append_pos = 0;
        if append_next_iterator(vm, d) {
            append_fetch(vm, d);
        }
    });
    Zval::Null
}

fn append_valid(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = checked_dit(vm) else {
        return Zval::Null;
    };
    Zval::Bool(with_dit(&o, |d| !d.current_data.is_undef()).unwrap_or(false))
}

fn append_next_m(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = checked_dit(vm) else {
        return Zval::Null;
    };
    with_dit(&o, |d| {
        if dit_valid(vm, d) {
            dit_next(vm, d, true);
        }
        append_fetch(vm, d);
    });
    Zval::Null
}

fn append_get_iterator_index(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = checked_dit(vm) else {
        return Zval::Null;
    };
    let (arr, pos) = with_dit(&o, |d| (append_storage(d), d.append_pos)).unwrap();
    if arr.used() == arr.len() {
        return arr
            .query_entry_at(pos, |key, _| key.to_zval())
            .unwrap_or(Zval::Null);
    }
    arr.keys().nth(pos).map_or(Zval::Null, |key| key.to_zval())
}

fn append_get_array_iterator(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = checked_dit(vm) else {
        return Zval::Null;
    };
    with_dit(&o, |d| {
        d.zarrayit.clone().map(Zval::Obj).unwrap_or(Zval::Null)
    })
    .unwrap()
}

// ---- RegexIterator --------------------------------------------------------------------------

fn regex_get_regex(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = checked_dit(vm) else {
        return Zval::Null;
    };
    Zval::Str(
        with_dit(&o, |d| d.regex.clone())
            .flatten()
            .unwrap_or_else(ZStr::empty),
    )
}

fn regex_get_mode(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = checked_dit(vm) else {
        return Zval::Null;
    };
    Zval::Long(with_dit(&o, |d| d.regex_mode).unwrap_or(0))
}

fn regex_set_mode(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let mode = to_long(&arg(args, 0));
    if !(0..REGIT_MODE_MAX).contains(&mode) {
        vm.arg_value_error(1, REGEX_MODE_MSG);
        return Zval::Null;
    }
    let Some(o) = checked_dit(vm) else {
        return Zval::Null;
    };
    with_dit(&o, |d| d.regex_mode = mode);
    Zval::Null
}

fn regex_get_flags(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = checked_dit(vm) else {
        return Zval::Null;
    };
    Zval::Long(with_dit(&o, |d| d.regex_flags).unwrap_or(0))
}

fn regex_set_flags(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let flags = to_long(&arg(args, 0));
    let Some(o) = checked_dit(vm) else {
        return Zval::Null;
    };
    with_dit(&o, |d| d.regex_flags = flags);
    Zval::Null
}

fn regex_get_preg_flags(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = checked_dit(vm) else {
        return Zval::Null;
    };
    Zval::Long(with_dit(&o, |d| d.regex_preg_flags).unwrap_or(0))
}

fn regex_set_preg_flags(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let flags = to_long(&arg(args, 0));
    let Some(o) = checked_dit(vm) else {
        return Zval::Null;
    };
    with_dit(&o, |d| d.regex_preg_flags = flags);
    Zval::Null
}

fn regex_accept(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = checked_dit(vm) else {
        return Zval::Null;
    };
    let (data, key, flags, mode, preg_flags, pce) = with_dit(&o, |d| {
        (
            d.current_data.clone(),
            d.current_key.clone(),
            d.regex_flags,
            d.regex_mode,
            d.regex_preg_flags,
            d.regex_pce.clone(),
        )
    })
    .unwrap();
    if data.is_undef() {
        return Zval::Bool(false);
    }
    let subject = if flags & REGIT_USE_KEY != 0 {
        match vm.to_zstr(&key) {
            Some(s) => s,
            None => return Zval::Null,
        }
    } else {
        if matches!(data, Zval::Arr(_)) {
            return Zval::Bool(false);
        }
        match vm.to_zstr(&data) {
            Some(s) => s,
            None => return Zval::Null,
        }
    };
    if vm.exception.is_some() {
        return Zval::Null;
    }
    let Some(pce) = pce else {
        return Zval::Bool(false);
    };
    let mut ret = match mode {
        REGIT_MODE_GET_MATCH | REGIT_MODE_ALL_MATCHES => {
            let (n, out) = super::pcre::regex_matches(
                vm,
                &pce,
                &subject,
                mode == REGIT_MODE_ALL_MATCHES,
                preg_flags,
            );
            with_dit(&o, |d| d.current_data = out.deref());
            Zval::Bool(n > 0)
        }
        REGIT_MODE_SPLIT => {
            let out = super::pcre::regex_split(vm, &pce, &subject, preg_flags);
            let n = match &out {
                Zval::Arr(a) => a.len() as i64,
                _ => 0,
            };
            with_dit(&o, |d| d.current_data = out.deref());
            Zval::Bool(n > 1)
        }
        REGIT_MODE_REPLACE => {
            let repl = vm.read_property(&o, &ZStr::from("replacement"), None, true);
            let repl_str = vm.to_zstr(&repl).unwrap_or_default();
            match super::pcre::regex_replace(vm, &pce, &subject, &repl_str) {
                Some((r, count)) => {
                    if flags & REGIT_USE_KEY != 0 {
                        with_dit(&o, |d| d.current_key = Zval::Str(r));
                    } else {
                        with_dit(&o, |d| d.current_data = Zval::Str(r));
                    }
                    Zval::Bool(count > 0)
                }
                None => Zval::Bool(false),
            }
        }
        _ => Zval::Bool(super::pcre::regex_is_match(vm, &pce, &subject)),
    };
    if flags & REGIT_INVERTED != 0 {
        ret = Zval::Bool(!matches!(ret, Zval::Bool(true)));
    }
    ret
}

fn recursive_regex_accept(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = checked_dit(vm) else {
        return Zval::Null;
    };
    let data = with_dit(&o, |d| d.current_data.clone()).unwrap_or(Zval::Undef);
    match data {
        Zval::Undef => Zval::Bool(false),
        Zval::Arr(a) => Zval::Bool(!a.is_empty()),
        _ => match vm
            .find_class(b"RegexIterator")
            .and_then(|re| re.methods.get(b"accept".as_slice()).cloned())
        {
            Some(f) => vm
                .call_method_func(o.clone(), f, vec![])
                .unwrap_or(Zval::Null),
            None => Zval::Null,
        },
    }
}

fn recursive_regex_get_children(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = checked_dit(vm) else {
        return Zval::Null;
    };
    let (r, regex, mode, flags, preg_flags) = with_dit(&o, |d| {
        (
            match inner_of(d) {
                Some((i, ce)) => call_inner(vm, &i, &ce, b"getchildren"),
                None => None,
            },
            d.regex.clone().unwrap_or_else(ZStr::empty),
            d.regex_mode,
            d.regex_flags,
            d.regex_preg_flags,
        )
    })
    .unwrap();
    let Some(children) = r else { return Zval::Null };
    if vm.exception.is_some() {
        return Zval::Null;
    }
    let ce = o.ce().clone();
    make_child(
        vm,
        &ce,
        vec![
            children,
            Zval::Str(regex),
            Zval::Long(mode),
            Zval::Long(flags),
            Zval::Long(preg_flags),
        ],
    )
}

// ---- EmptyIterator --------------------------------------------------------------------------

fn empty_noop(_vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    Zval::Null
}
fn empty_valid(_vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    Zval::Bool(false)
}
fn empty_key(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    vm.throw_error(
        "BadMethodCallException",
        "Accessing the key of an EmptyIterator",
    );
    Zval::Null
}
fn empty_current(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    vm.throw_error(
        "BadMethodCallException",
        "Accessing the value of an EmptyIterator",
    );
    Zval::Null
}

// ---- RecursiveIteratorIterator --------------------------------------------------------------

struct SubIterator {
    /// the sub iterator's object; Undef once popped
    zobject: Zval,
    /// `iterators[level].iterator`: the wrapper's handle, dropped on the pop
    h: Option<IterHandle>,
    state: u8,
}

pub(crate) struct RiiData {
    iterators: Option<Vec<SubIterator>>,
    level: i32,
    mode: i64,
    flags: i64,
    max_depth: i32,
    in_iteration: bool,
    /// the object's own class, for the user hooks
    ce: Option<Rc<ClassEntry>>,
    prefix: [ZStr; 6],
    postfix: ZStr,
    tree: bool,
}

impl RiiData {
    fn new(tree: bool) -> RiiData {
        RiiData {
            iterators: None,
            level: 0,
            mode: 0,
            flags: 0,
            max_depth: -1,
            in_iteration: false,
            ce: None,
            prefix: if tree {
                [
                    ZStr::empty(),
                    ZStr::from("| "),
                    ZStr::from("  "),
                    ZStr::from("|-"),
                    ZStr::from("\\-"),
                    ZStr::empty(),
                ]
            } else {
                std::array::from_fn(|_| ZStr::empty())
            },
            postfix: ZStr::empty(),
            tree,
        }
    }

    /// `spl_RecursiveIteratorIterator_get_gc`.
    pub(crate) fn for_each_zval(&self, f: &mut dyn FnMut(&Zval)) {
        if let Some(its) = &self.iterators {
            for it in its {
                if !it.zobject.is_undef() {
                    f(&it.zobject);
                }
            }
        }
    }

    /// True when the object's class overrides the base class's hook.
    fn hook(&self, name: &[u8]) -> bool {
        let Some(ce) = &self.ce else { return false };
        match ce.methods.get(name) {
            Some(f) => !f.scope.is_some_and(|id| {
                let ce = class_by_id(id);
                let lc = ce.lcname.as_bytes();
                lc == b"recursiveiteratoriterator" || lc == b"recursivetreeiterator"
            }),
            None => false,
        }
    }
}

fn create_rii(_vm: &mut Vm, _ce: &Rc<ClassEntry>) -> Extra {
    Extra::Native(Box::new(RiiData::new(false)))
}

fn create_tree(_vm: &mut Vm, _ce: &Rc<ClassEntry>) -> Extra {
    Extra::Native(Box::new(RiiData::new(true)))
}

pub(crate) fn is_rii(o: &ZObj) -> bool {
    o.native::<RiiData, ()>(|_| ()).is_some()
}

fn with_rii<R>(o: &ZObj, f: impl FnOnce(&mut RiiData) -> R) -> Option<R> {
    o.native::<RiiData, R>(f)
}

pub(crate) fn rii_uninit(o: &ZObj) -> bool {
    with_rii(o, |r| r.iterators.is_none()).unwrap_or(true)
}

/// `spl_recursive_it_get_method` rejects every call on an uninitialized object
/// before the standard lookup, so even existing methods fail.
pub(crate) fn precheck(vm: &mut Vm, o: &ZObj) -> bool {
    if with_rii(o, |r| r.iterators.is_none()) == Some(true) {
        vm.plain_error(format!(
            "The {} instance wasn't initialized properly",
            o.class_name().c_str()
        ));
        return true;
    }
    false
}

/// `spl_recursive_it_get_iterator`: foreach checks happen before any method runs.
/// Returns true when it raised the error.
pub(crate) fn fe_precheck(vm: &mut Vm, o: &ZObj, by_ref: bool) -> bool {
    if !is_rii(o) {
        return false;
    }
    if by_ref {
        vm.plain_error("An iterator cannot be used with foreach by reference");
    } else if rii_uninit(o) {
        // observed php 8.5: the tree class reports the dual-it message here
        if with_rii(o, |r| r.tree).unwrap_or(false) {
            vm.plain_error(CTOR_NOT_CALLED);
        } else {
            vm.plain_error("Object is not initialized");
        }
    } else {
        return false;
    }
    true
}

/// `spl_dual_it_get_method` / `spl_recursive_it_get_method`: unknown methods are
/// looked up on the inner iterator's class, bypassing visibility. Returns the
/// object to bind as `$this`, the function, and whether it is `__call`.
pub(crate) fn forward(o: &ZObj, name: &[u8]) -> Option<(ZObj, crate::func::FuncRef, bool)> {
    forward_impl(o, name, false)
}

pub(super) fn forward_lowercase(
    o: &ZObj,
    name: &[u8],
) -> Option<(ZObj, crate::func::FuncRef, bool)> {
    forward_impl(o, name, true)
}

fn forward_impl(
    o: &ZObj,
    name: &[u8],
    lowercase: bool,
) -> Option<(ZObj, crate::func::FuncRef, bool)> {
    let inner = match with_dit(o, |d| d.inner.as_obj().cloned()) {
        Some(inner) => inner?,
        None => with_rii(o, |r| sub_at(r, r.level))??,
    };
    let lower;
    let name = if !lowercase && name.iter().any(u8::is_ascii_uppercase) {
        lower = name.to_ascii_lowercase();
        lower.as_slice()
    } else {
        name
    };
    if let Some(f) = inner.ce().methods.get(name).cloned() {
        return Some((inner, f, false));
    }
    if is_dit(&inner) || is_rii(&inner) {
        return forward_lowercase(&inner, name);
    }
    inner.ce().magic.call.clone().map(|f| (inner, f, true))
}

/// Every method on an uninitialized RecursiveIteratorIterator throws
/// `spl_recursive_it_get_method`'s Error, before the method body runs.
fn checked_rii(vm: &mut Vm) -> Option<ZObj> {
    let o = this_obj(vm)?;
    if rii_uninit(&o) {
        vm.plain_error(format!(
            "The {} instance wasn't initialized properly",
            o.class_name().c_str()
        ));
        return None;
    }
    Some(o)
}

/// `SPL_FETCH_SUB_ELEMENT`.
fn sub_ready(vm: &mut Vm, o: &ZObj) -> bool {
    if rii_uninit(o) {
        vm.plain_error(CTOR_NOT_CALLED);
        return false;
    }
    true
}

fn sub_at(r: &RiiData, level: i32) -> Option<ZObj> {
    let it = r.iterators.as_ref()?.get(level as usize)?;
    it.zobject.as_obj().cloned()
}

/// Call a method on the current sub iterator. The `RiiData` borrow is released
/// first: user code may re-enter this iterator from `valid()`/`next()`.
fn call_sub(vm: &mut Vm, o: &ZObj, name: &[u8]) -> Option<Zval> {
    let it = with_rii(o, |r| sub_at(r, r.level))??;
    call_own(vm, &it, name)
}

fn call_hook(vm: &mut Vm, o: &ZObj, name: &[u8]) -> Option<Zval> {
    let ce = with_rii(o, |r| r.ce.clone()).flatten()?;
    let f = ce.methods.get(name)?.clone();
    vm.call_method_func(o.clone(), f, Vec::new())
}

fn set_state(o: &ZObj, state: u8) {
    with_rii(o, |r| {
        if let Some(its) = r.iterators.as_mut()
            && let Some(it) = its.get_mut(r.level as usize)
        {
            it.state = state;
        }
    });
}

fn cur_state(o: &ZObj) -> Option<u8> {
    with_rii(o, |r| {
        r.iterators
            .as_ref()
            .and_then(|i| i.get(r.level as usize))
            .map(|i| i.state)
    })
    .flatten()
}

fn cur_level(o: &ZObj) -> i32 {
    with_rii(o, |r| r.level).unwrap_or(0)
}

fn catch_child(vm: &Vm, o: &ZObj) -> bool {
    can_catch_child_exception(vm, with_rii(o, |r| r.flags).unwrap_or(0))
}

/// `spl_recursive_it_valid_ex`.
fn rii_valid(vm: &mut Vm, o: &ZObj) -> bool {
    if rii_uninit(o) {
        return false;
    }
    let mut level = cur_level(o);
    while level >= 0 {
        let v = with_rii(o, |r| sub_at(r, level))
            .flatten()
            .and_then(|i| call_own(vm, &i, b"valid"))
            .is_some_and(|v| truthy(&v));
        if v {
            return true;
        }
        level -= 1;
    }
    let (end_iter, in_iter) = with_rii(o, |r| (r.hook(b"enditeration"), r.in_iteration)).unwrap();
    if end_iter && in_iter {
        call_hook(vm, o, b"enditeration");
    }
    with_rii(o, |r| r.in_iteration = false);
    false
}

/// `spl_recursive_it_move_forward_ex`.
fn rii_move_forward(vm: &mut Vm, o: &ZObj) {
    if !sub_ready(vm, o) {
        return;
    }
    'outer: while !iterator_interrupted(vm) {
        let Some(state) = cur_state(o) else { return };
        match state {
            RS_NEXT | RS_START | RS_TEST => {
                if state == RS_NEXT {
                    if let Some(io) = with_rii(o, |r| sub_at(r, r.level)).flatten() {
                        call_own(vm, &io, b"next");
                    }
                    if iterator_interrupted(vm) {
                        if !catch_child(vm, o) {
                            return;
                        }
                        vm.exception = None;
                    }
                }
                if state != RS_TEST {
                    let (v, reentered) = {
                        let before = with_rii(o, |r| (r.level, sub_at(r, r.level))).unwrap();
                        let v = before
                            .1
                            .as_ref()
                            .and_then(|i| call_own(vm, i, b"valid"))
                            .is_some_and(|v| truthy(&v));
                        // spl_recursive_it_move_forward_ex: valid() re-entered
                        // this iterator and moved it, so its state is no
                        // longer ours
                        let after = with_rii(o, |r| (r.level, sub_at(r, r.level))).unwrap();
                        let reentered = before.0 != after.0
                            || match (&before.1, &after.1) {
                                (Some(a), Some(b)) => !ZObj::ptr_eq(a, b),
                                (None, None) => false,
                                _ => true,
                            };
                        // C holds no reference of its own: the pop below must
                        // be able to free the sub object
                        (v, reentered)
                    };
                    if reentered {
                        return;
                    }
                    if v {
                        set_state(o, RS_TEST);
                    } else {
                        // no more elements: end this level
                        if cur_level(o) == 0 {
                            return;
                        }
                        let ending = with_rii(o, |r| (r.level, sub_at(r, r.level))).unwrap();
                        let end_children = with_rii(o, |r| r.hook(b"endchildren")).unwrap();
                        if end_children {
                            call_hook(vm, o, b"endchildren");
                            if iterator_interrupted(vm) {
                                if !catch_child(vm, o) {
                                    return;
                                }
                                vm.exception = None;
                            }
                        }
                        // `endchildren` may have re-entered rewind(), which
                        // pops the levels itself: C only pops when the current
                        // sub iterator is still the one that ran out
                        let same = {
                            let now = with_rii(o, |r| (r.level, sub_at(r, r.level))).unwrap();
                            let same = now.0 == ending.0
                                && match (&now.1, &ending.1) {
                                    (Some(a), Some(b)) => ZObj::ptr_eq(a, b),
                                    _ => false,
                                };
                            // release both borrowed objects before the pop: C
                            // frees the sub object, then its wrapper
                            drop(now);
                            drop(ending);
                            same
                        };
                        let popped = with_rii(o, |r| {
                            if !same || r.level <= 0 {
                                return None;
                            }
                            let it = r.iterators.as_mut()?.pop()?;
                            r.level -= 1;
                            Some(it)
                        })
                        .flatten();
                        // C releases the sub object (running its destructor, so
                        // its handle is freed) before the wrapper's handle
                        if let Some(it) = popped {
                            drop(it.zobject);
                            vm.run_dtors();
                            drop(it.h);
                        }
                        continue 'outer;
                    }
                }
                let has = if with_rii(o, |r| r.hook(b"callhaschildren")).unwrap() {
                    call_hook(vm, o, b"callhaschildren")
                } else {
                    call_sub(vm, o, b"haschildren")
                };
                if iterator_interrupted(vm) {
                    if !catch_child(vm, o) {
                        set_state(o, RS_NEXT);
                        return;
                    }
                    vm.exception = None;
                }
                if has.is_some_and(|h| truthy(&h)) {
                    let (max_depth, mode) = with_rii(o, |r| (r.max_depth, r.mode)).unwrap();
                    if max_depth == -1 || max_depth > cur_level(o) {
                        set_state(
                            o,
                            if mode == RIT_SELF_FIRST {
                                RS_SELF
                            } else {
                                RS_CHILD
                            },
                        );
                        continue 'outer;
                    }
                    if mode == 0 {
                        // RIT_LEAVES_ONLY: not a leaf, so skip it
                        set_state(o, RS_NEXT);
                        continue 'outer;
                    }
                }
                if with_rii(o, |r| r.hook(b"nextelement")).unwrap() {
                    call_hook(vm, o, b"nextelement");
                }
                set_state(o, RS_NEXT);
                if iterator_interrupted(vm) {
                    if !catch_child(vm, o) {
                        return;
                    }
                    vm.exception = None;
                }
                return;
            }
            RS_SELF => {
                let (next_el, mode) = with_rii(o, |r| (r.hook(b"nextelement"), r.mode)).unwrap();
                if next_el && (mode == RIT_SELF_FIRST || mode == RIT_CHILD_FIRST) {
                    call_hook(vm, o, b"nextelement");
                }
                set_state(
                    o,
                    if mode == RIT_SELF_FIRST {
                        RS_CHILD
                    } else {
                        RS_NEXT
                    },
                );
                return;
            }
            _ => {
                // RS_CHILD
                let child = if with_rii(o, |r| r.hook(b"callgetchildren")).unwrap() {
                    call_hook(vm, o, b"callgetchildren")
                } else {
                    call_sub(vm, o, b"getchildren")
                };
                if iterator_interrupted(vm) {
                    if !catch_child(vm, o) {
                        return;
                    }
                    vm.exception = None;
                    set_state(o, RS_NEXT);
                    continue 'outer;
                }
                let ok = matches!(&child, Some(Zval::Obj(c)) if c.ce().is_subclass_of_name(b"recursiveiterator"));
                if !ok {
                    vm.throw_error(
                        "UnexpectedValueException",
                        "Objects returned by RecursiveIterator::getChildren() must implement RecursiveIterator",
                    );
                    return;
                }
                let Some(Zval::Obj(child)) = child else {
                    return;
                };
                let mode = with_rii(o, |r| r.mode).unwrap();
                set_state(
                    o,
                    if mode == RIT_CHILD_FIRST {
                        RS_SELF
                    } else {
                        RS_NEXT
                    },
                );
                with_rii(o, |r| {
                    if let Some(its) = r.iterators.as_mut() {
                        its.push(SubIterator {
                            zobject: Zval::Obj(child.clone()),
                            h: Some(IterHandle::take()),
                            state: RS_START,
                        });
                        r.level += 1;
                    }
                });
                call_own(vm, &child, b"rewind");
                if with_rii(o, |r| r.hook(b"beginchildren")).unwrap() {
                    call_hook(vm, o, b"beginchildren");
                    if iterator_interrupted(vm) {
                        if !catch_child(vm, o) {
                            return;
                        }
                        vm.exception = None;
                    }
                }
            }
        }
    }
}

/// `spl_recursive_it_rewind_ex`.
fn rii_rewind_ex(vm: &mut Vm, o: &ZObj) {
    if !sub_ready(vm, o) {
        return;
    }
    while cur_level(o) > 0 {
        let end_children = with_rii(o, |r| r.hook(b"endchildren")).unwrap_or(false);
        with_rii(o, |r| {
            if let Some(its) = r.iterators.as_mut() {
                if let Some(it) = its.get_mut(r.level as usize) {
                    it.zobject = Zval::Undef;
                }
                its.truncate(r.level as usize);
            }
            r.level -= 1;
        });
        if !iterator_interrupted(vm) && end_children {
            call_hook(vm, o, b"endchildren");
        }
    }
    set_state(o, RS_START);
    if let Some(io) = with_rii(o, |r| sub_at(r, 0)).unwrap() {
        call_own(vm, &io, b"rewind");
    }
    let (begin, in_iter) = with_rii(o, |r| (r.hook(b"beginiteration"), r.in_iteration)).unwrap();
    if !iterator_interrupted(vm) && begin && !in_iter {
        call_hook(vm, o, b"beginiteration");
    }
    with_rii(o, |r| r.in_iteration = true);
    rii_move_forward(vm, o);
}

fn rii_construct(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(this) = this_obj(vm) else {
        return Zval::Null;
    };
    let tree = with_rii(&this, |r| r.tree).unwrap_or(false);
    let mut target = arg(args, 0);
    let (mode, flags) = if tree {
        let flags = if has_arg(args, 1) {
            to_long(&arg(args, 1))
        } else {
            RTIT_BYPASS_KEY
        };
        let cit_flags = if has_arg(args, 2) {
            to_long(&arg(args, 2))
        } else {
            CIT_CATCH_GET_CHILD
        };
        let mode = if has_arg(args, 3) {
            to_long(&arg(args, 3))
        } else {
            RIT_SELF_FIRST
        };
        if let Zval::Obj(o) = &target
            && o.ce().is_subclass_of_name(b"iteratoraggregate")
        {
            let ce = o.ce().clone();
            match iterator_from_aggregate(vm, o, &ce) {
                Some(n) => target = Zval::Obj(n),
                None => return Zval::Null,
            }
        }
        let Some(ce) = vm.find_class(b"RecursiveCachingIterator") else {
            return Zval::Null;
        };
        let n = make_child(vm, &ce, vec![target, Zval::Long(cit_flags)]);
        if vm.exception.is_some() {
            return Zval::Null;
        }
        target = n;
        (mode, flags)
    } else {
        let mode = if has_arg(args, 1) {
            to_long(&arg(args, 1))
        } else {
            0
        };
        let flags = if has_arg(args, 2) {
            to_long(&arg(args, 2))
        } else {
            0
        };
        if let Zval::Obj(o) = &target
            && o.ce().is_subclass_of_name(b"iteratoraggregate")
        {
            let ce = o.ce().clone();
            match iterator_from_aggregate(vm, o, &ce) {
                Some(n) => target = Zval::Obj(n),
                None => return Zval::Null,
            }
        }
        (mode, flags)
    };
    let target = target.deref();
    if !matches!(&target, Zval::Obj(o) if o.ce().is_subclass_of_name(b"recursiveiterator")) {
        vm.throw_error(
            "InvalidArgumentException",
            "An instance of RecursiveIterator or IteratorAggregate creating it is required",
        );
        return Zval::Null;
    }
    with_rii(&this, |r| {
        r.iterators = Some(vec![SubIterator {
            zobject: target.clone(),
            h: Some(IterHandle::take()),
            state: RS_START,
        }]);
        r.level = 0;
        r.mode = mode;
        r.flags = flags;
        r.max_depth = -1;
        r.in_iteration = false;
        r.ce = Some(this.ce().clone());
    });
    Zval::Null
}

fn rii_rewind(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = checked_rii(vm) else {
        return Zval::Null;
    };
    rii_rewind_ex(vm, &o);
    Zval::Null
}

fn rii_valid_m(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = checked_rii(vm) else {
        return Zval::Null;
    };
    Zval::Bool(rii_valid(vm, &o))
}

/// `php_sxe_iterator_current_data`/`_key` hand back NULL when the element's
/// cached node is unset, where `SimpleXMLElement::current()` would throw. A
/// subclass that overrides the Iterator methods is wrapped as a user iterator
/// instead, and those overrides do run.
#[cfg(feature = "ext-libxml")]
fn sub_sxe_idle(o: &ZObj) -> bool {
    with_rii(o, |r| sub_at(r, r.level))
        .flatten()
        .is_some_and(|it| {
            crate::builtins::simplexml::is_sxe(&it)
                && !user_iterator(it.ce())
                && crate::builtins::simplexml::iter_view(&it).is_none()
        })
}

#[cfg(not(feature = "ext-libxml"))]
fn sub_sxe_idle(_o: &ZObj) -> bool {
    false
}

fn rii_key_at(vm: &mut Vm, o: &ZObj) -> Zval {
    if !sub_ready(vm, o) || sub_sxe_idle(o) {
        return Zval::Null;
    }
    call_sub(vm, o, b"key")
        .map(|v| v.deref())
        .unwrap_or(Zval::Null)
}

fn rii_current_at(vm: &mut Vm, o: &ZObj) -> Zval {
    if !sub_ready(vm, o) || sub_sxe_idle(o) {
        return Zval::Null;
    }
    call_sub(vm, o, b"current")
        .map(|v| v.deref())
        .unwrap_or(Zval::Null)
}

fn rii_key(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = checked_rii(vm) else {
        return Zval::Null;
    };
    rii_key_at(vm, &o)
}

fn rii_current(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = checked_rii(vm) else {
        return Zval::Null;
    };
    rii_current_at(vm, &o)
}

fn rii_next(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = checked_rii(vm) else {
        return Zval::Null;
    };
    rii_move_forward(vm, &o);
    Zval::Null
}

/// `implement_iterator`: a RecursiveIteratorIterator subclass that
/// declares none of the Iterator methods keeps the C-level iterator, whose
/// calls from foreach are frameless. Any declaration switches the class to
/// `user_it_get_iterator`, which calls the methods through the table
/// (adding an `[internal function]` frame for the inherited internal ones).
fn rii_native(o: &ZObj) -> bool {
    let ce = o.ce();
    ce.lcname.as_bytes() == b"recursiveiteratoriterator"
        || !["rewind", "valid", "key", "current", "next"]
            .iter()
            .any(|m| {
                ce.methods
                    .get(m.as_bytes())
                    .is_some_and(|f| f.scope == Some(ce.id))
            })
}

/// `Iterator` method call issued by foreach. The C-level RecursiveIteratorIterator
/// iterator runs its own implementation without a call frame.
pub(crate) fn fe_call(vm: &mut Vm, o: &ZObj, name: &[u8]) -> Option<Zval> {
    if is_rii(o) && rii_native(o) {
        return match name {
            b"rewind" => {
                rii_rewind_ex(vm, o);
                Some(Zval::Null)
            }
            b"valid" => Some(Zval::Bool(rii_valid(vm, o))),
            b"current" => Some(rii_current_at(vm, o)),
            b"key" => Some(rii_key_at(vm, o)),
            _ => {
                rii_move_forward(vm, o);
                Some(Zval::Null)
            }
        };
    }
    vm.call_method_by_name(&Zval::Obj(o.clone()), name, Vec::new())
}

fn rii_get_depth(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = checked_rii(vm) else {
        return Zval::Null;
    };
    Zval::Long(cur_level(&o) as i64)
}

fn rii_get_sub_iterator(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    if !is_rii(&o) {
        return Zval::Null;
    }
    let level = match args.first().map(|v| v.deref()) {
        None | Some(Zval::Null) | Some(Zval::Undef) => cur_level(&o),
        Some(v) => {
            let l = to_long(&v);
            if l < 0 || l > cur_level(&o) as i64 {
                return Zval::Null;
            }
            l as i32
        }
    };
    if rii_uninit(&o) {
        vm.plain_error(CTOR_NOT_CALLED);
        return Zval::Null;
    }
    with_rii(&o, |r| {
        r.iterators
            .as_ref()
            .and_then(|i| i.get(level as usize))
            .map(|i| i.zobject.clone())
            .unwrap_or(Zval::Null)
    })
    .unwrap_or(Zval::Null)
}

fn rii_get_inner_iterator(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = checked_rii(vm) else {
        return Zval::Null;
    };
    if !sub_ready(vm, &o) {
        return Zval::Null;
    }
    with_rii(&o, |r| {
        sub_at(r, r.level).map(Zval::Obj).unwrap_or(Zval::Null)
    })
    .unwrap_or(Zval::Null)
}

fn rii_set_max_depth(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let d = if has_arg(args, 0) {
        to_long(&arg(args, 0))
    } else {
        -1
    };
    if d < -1 {
        vm.arg_value_error(1, "must be greater than or equal to -1");
        return Zval::Null;
    }
    let d = d.min(i32::MAX as i64) as i32;
    if let Some(o) = this_obj(vm)
        && is_rii(&o)
    {
        with_rii(&o, |r| r.max_depth = d);
    }
    Zval::Null
}

fn rii_get_max_depth(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = checked_rii(vm) else {
        return Zval::Null;
    };
    match with_rii(&o, |r| r.max_depth).unwrap_or(-1) {
        -1 => Zval::Bool(false),
        d => Zval::Long(d as i64),
    }
}

fn rii_call_has_children(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    if !is_rii(&o) || rii_uninit(&o) {
        return Zval::Bool(false);
    }
    if !sub_ready(vm, &o) {
        return Zval::Null;
    }
    if with_rii(&o, |r| sub_at(r, r.level).is_none()).unwrap_or(true) {
        return Zval::Bool(false);
    }
    call_sub(vm, &o, b"haschildren").unwrap_or(Zval::Bool(false))
}

fn rii_call_get_children(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = checked_rii(vm) else {
        return Zval::Null;
    };
    if !sub_ready(vm, &o) {
        return Zval::Null;
    }
    if with_rii(&o, |r| sub_at(r, r.level).is_none()).unwrap_or(true) {
        return Zval::Null;
    }
    call_sub(vm, &o, b"getchildren").unwrap_or(Zval::Null)
}

// ---- RecursiveTreeIterator ------------------------------------------------------------------

fn tree_has_next(vm: &mut Vm, level: i32, o: &ZObj) -> Option<bool> {
    let io = with_rii(o, |r| sub_at(r, level)).unwrap()?;
    call_own(vm, &io, b"hasnext").map(|v| truthy(&v))
}

/// `spl_recursive_tree_iterator_get_prefix`.
fn tree_prefix(vm: &mut Vm, o: &ZObj) -> ZStr {
    let (prefix, level) = with_rii(o, |r| (r.prefix.clone(), r.level)).unwrap();
    let mut out: Vec<u8> = Vec::new();
    out.extend_from_slice(&prefix[0]);
    for l in 0..level {
        if let Some(next) = tree_has_next(vm, l, o) {
            out.extend_from_slice(if next { &prefix[1] } else { &prefix[2] });
        }
    }
    if let Some(next) = tree_has_next(vm, level, o) {
        out.extend_from_slice(if next { &prefix[3] } else { &prefix[4] });
    }
    out.extend_from_slice(&prefix[5]);
    ZStr::new(out)
}

/// `spl_recursive_tree_iterator_get_entry`.
fn tree_entry(vm: &mut Vm, o: &ZObj) -> Option<ZStr> {
    let data = call_sub(vm, o, b"current")?;
    let data = data.deref();
    if matches!(data, Zval::Arr(_)) {
        return Some(ZStr::from("Array"));
    }
    vm.to_zstr(&data)
}

fn tree_current(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    if !is_rii(&o) || rii_uninit(&o) {
        vm.plain_error(CTOR_NOT_CALLED);
        return Zval::Null;
    }
    let flags = with_rii(&o, |r| r.flags).unwrap_or(0);
    if flags & RTIT_BYPASS_CURRENT != 0 {
        if !sub_ready(vm, &o) {
            return Zval::Null;
        }
        return call_sub(vm, &o, b"current")
            .map(|v| v.deref())
            .unwrap_or(Zval::Null);
    }
    let Some(entry) = tree_entry(vm, &o) else {
        return Zval::Null;
    };
    let mut s = tree_prefix(vm, &o).as_bytes().to_vec();
    s.extend_from_slice(&entry);
    s.extend_from_slice(&tree_postfix(&o));
    Zval::Str(ZStr::new(s))
}

fn tree_postfix(o: &ZObj) -> ZStr {
    with_rii(o, |r| r.postfix.clone()).unwrap_or_else(ZStr::empty)
}

fn tree_key(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = checked_rii(vm) else {
        return Zval::Null;
    };
    if !sub_ready(vm, &o) {
        return Zval::Null;
    }
    let key = call_sub(vm, &o, b"key").unwrap_or(Zval::Null);
    let flags = with_rii(&o, |r| r.flags).unwrap_or(0);
    if flags & RTIT_BYPASS_KEY != 0 {
        return key.deref();
    }
    let Some(key_str) = vm.to_zstr(&key) else {
        return Zval::Null;
    };
    let mut s = tree_prefix(vm, &o).as_bytes().to_vec();
    s.extend_from_slice(&key_str);
    s.extend_from_slice(&tree_postfix(&o));
    Zval::Str(ZStr::new(s))
}

fn tree_get_prefix(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    if !is_rii(&o) || rii_uninit(&o) {
        vm.plain_error(CTOR_NOT_CALLED);
        return Zval::Null;
    }
    Zval::Str(tree_prefix(vm, &o))
}

fn tree_set_postfix(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let v = match &arg(args, 0) {
        Zval::Str(s) => s.clone(),
        x => vm.to_zstr(x).unwrap_or_default(),
    };
    if let Some(o) = this_obj(vm)
        && is_rii(&o)
    {
        with_rii(&o, |r| r.postfix = v);
    }
    Zval::Null
}

fn tree_get_postfix(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    if !is_rii(&o) || rii_uninit(&o) {
        vm.plain_error(CTOR_NOT_CALLED);
        return Zval::Null;
    }
    Zval::Str(tree_postfix(&o))
}

fn tree_set_prefix_part(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let part = to_long(&arg(args, 0));
    let v = match &arg(args, 1) {
        Zval::Str(s) => s.clone(),
        x => vm.to_zstr(x).unwrap_or_default(),
    };
    if !(0..=5).contains(&part) {
        vm.arg_value_error(1, "must be a RecursiveTreeIterator::PREFIX_* constant");
        return Zval::Null;
    }
    if let Some(o) = this_obj(vm)
        && is_rii(&o)
    {
        with_rii(&o, |r| r.prefix[part as usize] = v);
    }
    Zval::Null
}

fn tree_get_entry(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    if !is_rii(&o) || rii_uninit(&o) {
        vm.plain_error(CTOR_NOT_CALLED);
        return Zval::Null;
    }
    Zval::Str(tree_entry(vm, &o).unwrap_or_else(ZStr::empty))
}

fn noop(_vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    Zval::Null
}

// ---- registry -------------------------------------------------------------------------------

type H = fn(&mut Vm, &mut CallArgs) -> Zval;

const II_METHODS: &[(&str, H)] = &[
    ("__construct", construct_iterator_iterator),
    ("getinneriterator", get_inner_iterator),
    ("rewind", ii_rewind),
    ("valid", ii_valid),
    ("key", ii_key),
    ("current", ii_current),
    ("next", ii_next),
];

const FILTER_METHODS: &[(&str, H)] = &[
    ("__construct", construct_filter),
    ("rewind", filter_rewind),
    ("next", filter_next),
];

const RECURSIVE_FILTER_METHODS: &[(&str, H)] = &[
    ("__construct", construct_filter),
    ("haschildren", has_children_inner),
    ("getchildren", get_children_inner),
];

const CALLBACK_FILTER_METHODS: &[(&str, H)] = &[
    ("__construct", construct_callback_filter),
    ("accept", callback_accept),
];

const RECURSIVE_CALLBACK_FILTER_METHODS: &[(&str, H)] = &[
    ("__construct", construct_recursive_callback_filter),
    ("haschildren", has_children_inner),
    ("getchildren", recursive_callback_get_children),
];

const PARENT_METHODS: &[(&str, H)] =
    &[("__construct", construct_filter), ("accept", parent_accept)];

const LIMIT_METHODS: &[(&str, H)] = &[
    ("__construct", construct_limit),
    ("rewind", limit_rewind),
    ("valid", limit_valid_m),
    ("next", limit_next),
    ("seek", limit_seek_m),
    ("getposition", limit_get_position),
];

const CACHING_METHODS: &[(&str, H)] = &[
    ("__construct", construct_caching),
    ("rewind", caching_rewind),
    ("valid", caching_valid_m),
    ("next", caching_next_m),
    ("hasnext", caching_has_next),
    ("__tostring", caching_to_string),
    ("getflags", caching_get_flags),
    ("setflags", caching_set_flags),
    ("offsetget", caching_offset_get),
    ("offsetset", caching_offset_set),
    ("offsetunset", caching_offset_unset),
    ("offsetexists", caching_offset_exists),
    ("getcache", caching_get_cache),
    ("count", caching_count),
];

const RECURSIVE_CACHING_METHODS: &[(&str, H)] = &[
    ("__construct", construct_recursive_caching),
    ("haschildren", recursive_caching_has_children),
    ("getchildren", recursive_caching_get_children),
];

const NOREWIND_METHODS: &[(&str, H)] = &[
    ("__construct", construct_norewind),
    ("rewind", norewind_rewind),
    ("valid", norewind_valid),
    ("key", norewind_key),
    ("current", norewind_current),
    ("next", norewind_next),
];

const INFINITE_METHODS: &[(&str, H)] =
    &[("__construct", construct_infinite), ("next", infinite_next)];

const APPEND_METHODS: &[(&str, H)] = &[
    ("__construct", construct_append),
    ("append", append_append),
    ("rewind", append_rewind_m),
    ("valid", append_valid),
    ("current", append_current_m),
    ("next", append_next_m),
    ("getiteratorindex", append_get_iterator_index),
    ("getarrayiterator", append_get_array_iterator),
];

const REGEX_METHODS: &[(&str, H)] = &[
    ("__construct", construct_regex),
    ("accept", regex_accept),
    ("getmode", regex_get_mode),
    ("setmode", regex_set_mode),
    ("getflags", regex_get_flags),
    ("setflags", regex_set_flags),
    ("getregex", regex_get_regex),
    ("getpregflags", regex_get_preg_flags),
    ("setpregflags", regex_set_preg_flags),
];

const RECURSIVE_REGEX_METHODS: &[(&str, H)] = &[
    ("__construct", construct_recursive_regex),
    ("accept", recursive_regex_accept),
    ("haschildren", has_children_inner),
    ("getchildren", recursive_regex_get_children),
];

const EMPTY_METHODS: &[(&str, H)] = &[
    ("rewind", empty_noop),
    ("next", empty_noop),
    ("valid", empty_valid),
    ("key", empty_key),
    ("current", empty_current),
];

const RII_METHODS: &[(&str, H)] = &[
    ("__construct", rii_construct),
    ("rewind", rii_rewind),
    ("valid", rii_valid_m),
    ("key", rii_key),
    ("current", rii_current),
    ("next", rii_next),
    ("getdepth", rii_get_depth),
    ("getsubiterator", rii_get_sub_iterator),
    ("getinneriterator", rii_get_inner_iterator),
    ("beginiteration", noop),
    ("enditeration", noop),
    ("callhaschildren", rii_call_has_children),
    ("callgetchildren", rii_call_get_children),
    ("beginchildren", noop),
    ("endchildren", noop),
    ("nextelement", noop),
    ("setmaxdepth", rii_set_max_depth),
    ("getmaxdepth", rii_get_max_depth),
];

const TREE_METHODS: &[(&str, H)] = &[
    ("__construct", rii_construct),
    ("key", tree_key),
    ("current", tree_current),
    ("getprefix", tree_get_prefix),
    ("setpostfix", tree_set_postfix),
    ("setprefixpart", tree_set_prefix_part),
    ("getentry", tree_get_entry),
    ("getpostfix", tree_get_postfix),
];

macro_rules! dit_class {
    ($name:ident, $lc:literal, $methods:expr) => {
        pub static $name: BuiltinClass = BuiltinClass {
            name: $lc,
            methods: $methods,
            create: Some(create_dit),
            no_new: false,
            no_clone: true,
            inherit_to_implementors: false,
            on_inherit: None,
            ctor_error: None,
        };
    };
}

dit_class!(ITERATOR_ITERATOR, "iteratoriterator", II_METHODS);
dit_class!(FILTER_ITERATOR, "filteriterator", FILTER_METHODS);
dit_class!(
    RECURSIVE_FILTER_ITERATOR,
    "recursivefilteriterator",
    RECURSIVE_FILTER_METHODS
);
dit_class!(
    CALLBACK_FILTER_ITERATOR,
    "callbackfilteriterator",
    CALLBACK_FILTER_METHODS
);
dit_class!(
    RECURSIVE_CALLBACK_FILTER_ITERATOR,
    "recursivecallbackfilteriterator",
    RECURSIVE_CALLBACK_FILTER_METHODS
);
dit_class!(PARENT_ITERATOR, "parentiterator", PARENT_METHODS);
dit_class!(LIMIT_ITERATOR, "limititerator", LIMIT_METHODS);
dit_class!(CACHING_ITERATOR, "cachingiterator", CACHING_METHODS);
dit_class!(
    RECURSIVE_CACHING_ITERATOR,
    "recursivecachingiterator",
    RECURSIVE_CACHING_METHODS
);
dit_class!(NOREWIND_ITERATOR, "norewinditerator", NOREWIND_METHODS);
dit_class!(INFINITE_ITERATOR, "infiniteiterator", INFINITE_METHODS);
dit_class!(APPEND_ITERATOR, "appenditerator", APPEND_METHODS);
dit_class!(REGEX_ITERATOR, "regexiterator", REGEX_METHODS);
dit_class!(
    RECURSIVE_REGEX_ITERATOR,
    "recursiveregexiterator",
    RECURSIVE_REGEX_METHODS
);
// EmptyIterator has no clone handler in C, so it stays cloneable
pub static EMPTY_ITERATOR: BuiltinClass = BuiltinClass {
    name: "emptyiterator",
    methods: EMPTY_METHODS,
    create: Some(create_dit),
    no_new: false,
    no_clone: false,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

pub static RECURSIVE_ITERATOR_ITERATOR: BuiltinClass = BuiltinClass {
    name: "recursiveiteratoriterator",
    methods: RII_METHODS,
    create: Some(create_rii),
    no_new: false,
    no_clone: true,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

pub static RECURSIVE_TREE_ITERATOR: BuiltinClass = BuiltinClass {
    name: "recursivetreeiterator",
    methods: TREE_METHODS,
    create: Some(create_tree),
    no_new: false,
    no_clone: true,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

impl crate::object::NativeData for DitData {
    fn trace(&self, visit: &mut dyn FnMut(&crate::zval::Zval)) {
        self.for_each_zval(visit);
    }
}

impl crate::object::NativeData for RiiData {
    fn trace(&self, visit: &mut dyn FnMut(&crate::zval::Zval)) {
        self.for_each_zval(visit);
    }
}
