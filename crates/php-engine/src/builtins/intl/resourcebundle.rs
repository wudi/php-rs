//! ext/intl/resourcebundle: `ResourceBundle` (resourcebundle_class.c,
//! resourcebundle.c, resourcebundle_iterator.c).
//!
//! ICU's `ures_*` API does the lookups. Each object keeps one reusable `child`
//! bundle for the element it last fetched; when that element is an array or a
//! table the child is handed over to a new ResourceBundle instead (the parent
//! then holds no child).

use crate::args::Arguments as CallArgs;
use std::rc::Rc;

use super::icu::{self, U_ZERO_ERROR};
use super::{error_reset, set_custom_msg, set_error_code};
use crate::builtins::BuiltinClass;
use crate::object::{Extra, ZObj};
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

use super::super::{arg, has_arg};

/// `UResType` (ures.h): only the types resourcebundle.c switches on.
const URES_STRING: i32 = 0;
const URES_BINARY: i32 = 1;
const URES_TABLE: i32 = 2;
const URES_INT: i32 = 7;
const URES_ARRAY: i32 = 8;
const URES_INT_VECTOR: i32 = 14;

/// `ULOC_ACTUAL_LOCALE`
const ULOC_ACTUAL_LOCALE: i32 = 0;

/// `MAXPATHLEN`, the cap php checks bundle names against.
const MAXPATHLEN: usize = libc::PATH_MAX as usize;

/// The `ResourceBundle_object`: the ICU bundle, the last fetched child, and
/// the object's own error.
pub struct RbData {
    pub me: *mut icu::UResourceBundle,
    pub child: *mut icu::UResourceBundle,
    pub error: super::IntlError,
}

impl Drop for RbData {
    fn drop(&mut self) {
        unsafe {
            if !self.child.is_null() {
                icu::ures_close(self.child);
                self.child = std::ptr::null_mut();
            }
            if !self.me.is_null() {
                icu::ures_close(self.me);
                self.me = std::ptr::null_mut();
            }
        }
    }
}

pub fn create(_vm: &mut Vm, _ce: &Rc<crate::class::ClassEntry>) -> Extra {
    Extra::Native(Box::new(RbData {
        me: std::ptr::null_mut(),
        child: std::ptr::null_mut(),
        error: Default::default(),
    }))
}

pub fn is_resourcebundle(o: &ZObj) -> bool {
    o.ce().is_subclass_of_name(b"resourcebundle")
}

fn obj_code(o: &ZObj) -> i32 {
    o.native(|d: &mut RbData| d.error.code).unwrap_or(0)
}

fn me_of(o: &ZObj) -> *mut icu::UResourceBundle {
    o.native(|d: &mut RbData| d.me)
        .unwrap_or(std::ptr::null_mut())
}

fn set_obj(o: &ZObj, code: i32, msg: Option<String>) {
    o.native(|d: &mut RbData| {
        d.error.code = code;
        d.error.message = msg;
    });
}

/// `INTL_METHOD_CHECK_STATUS`: the object's code decides, and the message goes
/// to both the object and the global error.
fn check(vm: &mut Vm, o: &ZObj, msg: &str) -> bool {
    let code = obj_code(o);
    set_error_code(vm, code);
    if icu::u_failure(code) {
        set_obj(
            o,
            code,
            Some(format!("{}(): {msg}", vm.current_function_name())),
        );
        set_custom_msg(vm, msg);
        return false;
    }
    true
}

/// `RESOURCEBUNDLE_METHOD_FETCH_OBJECT`: global reset, object error reset, then
/// the unconstructed check.
fn fetch(vm: &mut Vm, a: &CallArgs) -> Option<ZObj> {
    error_reset(vm);
    let o = super::common_obj(vm, a)?;
    set_obj(&o, U_ZERO_ERROR, None);
    if me_of(&o).is_null() {
        vm.throw_error("Error", "Found unconstructed ResourceBundle");
        return None;
    }
    Some(o)
}

// ---- value conversion ------------------------------------------------------------------

/// `intl_convert_utf16_to_utf8`: ICU's two-call conversion, `None` on failure.
fn from_utf16(u: &[u16]) -> Option<Vec<u8>> {
    let mut status: i32 = U_ZERO_ERROR;
    let mut len = 0i32;
    unsafe {
        icu::u_strToUTF8(
            std::ptr::null_mut(),
            0,
            &mut len,
            u.as_ptr(),
            u.len() as i32,
            &mut status,
        );
    }
    if status != super::U_BUFFER_OVERFLOW_ERROR && status != super::U_STRING_NOT_TERMINATED_WARNING
    {
        return None;
    }
    let mut out = vec![0u8; len as usize + 1];
    status = U_ZERO_ERROR;
    let mut got = 0i32;
    unsafe {
        icu::u_strToUTF8(
            out.as_mut_ptr().cast(),
            out.len() as i32,
            &mut got,
            u.as_ptr(),
            u.len() as i32,
            &mut status,
        );
    }
    if icu::u_failure(status) {
        return None;
    }
    out.truncate(got as usize);
    Some(out)
}

/// `resourcebundle_extract_value`: the child bundle as a PHP value. Arrays and
/// tables become a new ResourceBundle that takes the child over.
fn extract_value(vm: &mut Vm, o: &ZObj) -> Zval {
    let Some(child) = o.native(|d: &mut RbData| d.child) else {
        return Zval::Null;
    };
    if child.is_null() {
        return Zval::Null;
    }
    let ty = unsafe { icu::ures_getType(child) };
    match ty {
        URES_STRING => {
            let mut len = 0i32;
            let mut status: i32 = U_ZERO_ERROR;
            let p = unsafe { icu::ures_getString(child, &mut len, &mut status) };
            set_obj(o, status, None);
            if !check(vm, o, "Failed to retrieve string value") {
                return Zval::Bool(false);
            }
            let u = if p.is_null() {
                &[][..]
            } else {
                // SAFETY: ICU returns `len` UTF-16 units, valid for the call
                unsafe { std::slice::from_raw_parts(p, len as usize) }
            };
            match from_utf16(u) {
                Some(b) => Zval::Str(ZStr::new(b)),
                None => {
                    let code = icu::U_INVALID_CHAR_FOUND;
                    set_obj(o, code, None);
                    if !check(vm, o, "Error converting value to UTF-8") {
                        Zval::Bool(false)
                    } else {
                        Zval::Null
                    }
                }
            }
        }
        URES_BINARY => {
            let mut len = 0i32;
            let mut status: i32 = U_ZERO_ERROR;
            let p = unsafe { icu::ures_getBinary(child, &mut len, &mut status) };
            set_obj(o, status, None);
            if !check(vm, o, "Failed to retrieve binary value") {
                return Zval::Bool(false);
            }
            let b = if p.is_null() {
                &[][..]
            } else {
                // SAFETY: ICU returns `len` bytes, valid for the call
                unsafe { std::slice::from_raw_parts(p, len as usize) }
            };
            Zval::Str(ZStr::new(b.to_vec()))
        }
        URES_INT => {
            let mut status: i32 = U_ZERO_ERROR;
            let v = unsafe { icu::ures_getInt(child, &mut status) };
            set_obj(o, status, None);
            if !check(vm, o, "Failed to retrieve integer value") {
                return Zval::Bool(false);
            }
            Zval::Long(v as i64)
        }
        URES_INT_VECTOR => {
            let mut len = 0i32;
            let mut status: i32 = U_ZERO_ERROR;
            let p = unsafe { icu::ures_getIntVector(child, &mut len, &mut status) };
            set_obj(o, status, None);
            if !check(vm, o, "Failed to retrieve vector value") {
                return Zval::Bool(false);
            }
            let v = if p.is_null() {
                &[][..]
            } else {
                // SAFETY: ICU returns `len` int32s, valid for the call
                unsafe { std::slice::from_raw_parts(p, len as usize) }
            };
            Zval::arr(
                v.iter()
                    .map(|x| Zval::Long(*x as i64))
                    .collect::<crate::array::ZArray>(),
            )
        }
        URES_ARRAY | URES_TABLE => {
            let Some(ce) = vm.find_class(b"ResourceBundle") else {
                return Zval::Null;
            };
            let newrb = vm.instantiate_raw(&ce);
            newrb.native(|d: &mut RbData| d.me = child);
            o.native(|d: &mut RbData| d.child = std::ptr::null_mut());
            // intl_errors_reset(INTL_DATA_ERROR_P(source)): object and global
            set_obj(o, U_ZERO_ERROR, None);
            error_reset(vm);
            Zval::Obj(newrb)
        }
        _ => Zval::Null,
    }
}

// ---- element lookup --------------------------------------------------------------------

/// `resource_bundle_array_fetch`. `None` means the caller must return without
/// a value (an exception is pending); `Some` is the value to return.
fn array_fetch(
    vm: &mut Vm,
    o: &ZObj,
    offset: &Zval,
    fallback: bool,
    arg_num: usize,
) -> Option<Zval> {
    error_reset(vm);
    set_obj(o, U_ZERO_ERROR, None);

    let mut status: i32 = U_ZERO_ERROR;
    let (key, index) = match offset.deref() {
        Zval::Str(s) => {
            if s.is_empty() {
                if arg_num > 0 {
                    vm.arg_value_error(arg_num, "must not be empty");
                } else {
                    vm.value_error("Offset must not be empty");
                }
                return None;
            }
            (Some(icu::cstring(&s[..])), 0)
        }
        Zval::Long(l) => {
            if l < i32::MIN as i64 || l > i32::MAX as i64 {
                let msg = "Index must be between -2147483648 and 2147483647";
                if arg_num > 0 {
                    vm.arg_value_error(arg_num, msg);
                } else {
                    vm.value_error(msg);
                }
                return None;
            }
            (None, l as i32)
        }
        _ => return None,
    };
    let is_numeric = key.is_none();

    let me = me_of(o);
    if me.is_null() {
        return Some(Zval::Bool(false));
    }
    o.native(|d: &mut RbData| {
        let c = match &key {
            Some(k) => unsafe { icu::ures_getByKey(d.me, k.as_ptr(), d.child, &mut status) },
            None => unsafe { icu::ures_getByIndex(d.me, index, d.child, &mut status) },
        };
        d.child = c;
        d.error.code = status;
    });
    let key_str = match &key {
        Some(k) => String::from_utf8_lossy(icu::cstr_bytes(k.to_bytes())).into_owned(),
        None => String::new(),
    };

    set_error_code(vm, status);
    if icu::u_failure(status) {
        let msg = if is_numeric {
            format!("Cannot load resource element {index}")
        } else {
            format!("Cannot load resource element '{key_str}'")
        };
        set_obj(
            o,
            status,
            Some(format!("{}(): {msg}", vm.current_function_name())),
        );
        set_custom_msg(vm, &msg);
        return Some(Zval::Null);
    }

    if !fallback
        && (status == icu::U_USING_FALLBACK_WARNING || status == icu::U_USING_DEFAULT_WARNING)
    {
        let mut st: i32 = U_ZERO_ERROR;
        let loc = unsafe { icu::ures_getLocaleByType(me, ULOC_ACTUAL_LOCALE, &mut st) };
        let loc = if loc.is_null() {
            String::new()
        } else {
            String::from_utf8_lossy(unsafe { std::ffi::CStr::from_ptr(loc) }.to_bytes())
                .into_owned()
        };
        let msg = if is_numeric {
            format!("Cannot load element {index} without fallback from to {loc}")
        } else {
            format!("Cannot load element '{key_str}' without fallback from to {loc}")
        };
        set_obj(
            o,
            status,
            Some(format!("{}(): {msg}", vm.current_function_name())),
        );
        set_custom_msg(vm, &msg);
        return Some(Zval::Null);
    }

    Some(extract_value(vm, o))
}

/// `ResourceBundle::get` / `resourcebundle_get`: argument parsing, then the
/// shared fetch.
fn get(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let base = super::common_base(vm);
    let offset = arg(a, base);
    let fallback = !has_arg(a, base + 1) || crate::vm::ops::truthy(&arg(a, base + 1));
    let Some(o) = super::common_obj(vm, a) else {
        return Zval::Null;
    };
    match array_fetch(vm, &o, &offset, fallback, base + 1) {
        Some(v) => v,
        None => Zval::Null,
    }
}

/// `resourcebundle_array_get` for the `[]` operator.
pub fn dim_read(vm: &mut Vm, o: &ZObj, d: &Zval, _is: bool) -> Option<Zval> {
    if !is_resourcebundle(o) {
        return None;
    }
    match d.deref() {
        Zval::Long(_) | Zval::Str(_) => Some(array_fetch(vm, o, d, true, 0).unwrap_or(Zval::Undef)),
        v => {
            // zend_zval_type_name: an object reports its class, bool "bool"
            let ty = match v {
                Zval::Obj(ob) => ob.class_name().c_str(),
                other => other.type_name().to_string(),
            };
            vm.type_error(format!(
                "Cannot access offset of type {ty} on {}",
                o.class_name().c_str()
            ));
            Some(Zval::Undef)
        }
    }
}

/// `read_dimension(NULL, ...)`: `$r[] = ...` has no offset to work with.
pub fn dim_write_none(vm: &mut Vm, o: &ZObj) -> Option<Zval> {
    if !is_resourcebundle(o) {
        return None;
    }
    vm.throw_error("Error", "Cannot apply [] to ResourceBundle object");
    Some(Zval::Undef)
}

// ---- construction ----------------------------------------------------------------------

/// `resourcebundle_ctor`.
fn ctor(
    vm: &mut Vm,
    o: &ZObj,
    locale: Option<&[u8]>,
    bundle: Option<&[u8]>,
    fallback: bool,
) -> bool {
    error_reset(vm);
    if !me_of(o).is_null() {
        vm.throw_error("Error", "ResourceBundle object is already constructed");
        return false;
    }
    if let Some(l) = locale
        && !super::check_locale_len(vm, l.len())
    {
        return false;
    }
    let loc = match locale {
        Some(l) => String::from_utf8_lossy(l).into_owned(),
        None => super::default_locale(&*vm.ext.intl_mut()),
    };
    let loc_c = icu::cstring(loc.as_bytes());
    if bundle.is_some_and(|b| b.len() >= MAXPATHLEN) {
        vm.arg_value_error(2, "is too long");
        return false;
    }
    let bundle_c = bundle.map(icu::cstring);
    let bundle_p = match &bundle_c {
        Some(c) => c.as_ptr(),
        None => std::ptr::null(),
    };

    let mut status: i32 = U_ZERO_ERROR;
    let me = unsafe {
        if fallback {
            icu::ures_open(bundle_p, loc_c.as_ptr(), &mut status)
        } else {
            icu::ures_openDirect(bundle_p, loc_c.as_ptr(), &mut status)
        }
    };
    o.native(|d: &mut RbData| {
        d.me = me;
        d.error.code = status;
    });
    set_error_code(vm, status);
    if icu::u_failure(status) {
        let msg = "Cannot load libICU resource bundle";
        set_obj(
            o,
            status,
            Some(format!("{}(): {msg}", vm.current_function_name())),
        );
        set_custom_msg(vm, msg);
        return false;
    }

    if !fallback
        && (status == icu::U_USING_FALLBACK_WARNING || status == icu::U_USING_DEFAULT_WARNING)
    {
        set_error_code(vm, status);
        let mut st: i32 = U_ZERO_ERROR;
        let actual = unsafe { icu::ures_getLocaleByType(me, ULOC_ACTUAL_LOCALE, &mut st) };
        let actual = if actual.is_null() {
            String::new()
        } else {
            String::from_utf8_lossy(unsafe { std::ffi::CStr::from_ptr(actual) }.to_bytes())
                .into_owned()
        };
        let msg = format!(
            "Cannot load libICU resource '{}' without fallback from {loc} to {actual}",
            bundle
                .map(|b| String::from_utf8_lossy(b).into_owned())
                .unwrap_or_else(|| "(default data)".to_string())
        );
        set_obj(
            o,
            status,
            Some(format!("{}(): {msg}", vm.current_function_name())),
        );
        set_custom_msg(vm, &msg);
        return false;
    }
    true
}

/// The three constructor arguments, already coerced by native argument preparation.
fn ctor_args(vm: &Vm, a: &mut CallArgs, base: usize) -> (Option<Vec<u8>>, Option<Vec<u8>>, bool) {
    let sarg = |i: usize| match arg(a, base + i).deref() {
        Zval::Null | Zval::Undef => None,
        v => Some(vm.zval_to_bytes_silent(&v)),
    };
    let fallback = !has_arg(a, base + 2) || crate::vm::ops::truthy(&arg(a, base + 2));
    (sarg(0), sarg(1), fallback)
}

fn construct(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(o) = vm.this() else {
        return Zval::Null;
    };
    let (locale, bundle, fallback) = ctor_args(vm, a, 0);
    let old_exc = vm.ext.intl_mut().use_exceptions;
    let old_level = vm.ext.intl_mut().error_level;
    vm.ext.intl_mut().use_exceptions = true;
    vm.ext.intl_mut().error_level = 0;
    ctor(vm, &o, locale.as_deref(), bundle.as_deref(), fallback);
    vm.ext.intl_mut().use_exceptions = old_exc;
    vm.ext.intl_mut().error_level = old_level;
    Zval::Null
}

/// `resourcebundle_create` / `ResourceBundle::create`: a fresh object, or null.
fn create_fn(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let (locale, bundle, fallback) = ctor_args(vm, a, 0);
    let Some(ce) = vm.find_class(b"ResourceBundle") else {
        return Zval::Null;
    };
    let o = vm.instantiate_raw(&ce);
    if !ctor(vm, &o, locale.as_deref(), bundle.as_deref(), fallback) {
        return Zval::Null;
    }
    Zval::Obj(o)
}

// ---- the rest of the class surface -----------------------------------------------------

fn count(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    Zval::Long(unsafe { icu::ures_getSize(me_of(&o)) } as i64)
}

/// `resourcebundle_locales` / `ResourceBundle::getLocales`.
fn locales(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    error_reset(vm);
    let name = match arg(a, 0).deref() {
        Zval::Null | Zval::Undef => Vec::new(),
        v => vm.zval_to_bytes_silent(&v),
    };
    if name.len() >= MAXPATHLEN {
        vm.arg_value_error(1, "is too long");
        return Zval::Null;
    }
    let c = if name.is_empty() {
        None
    } else {
        Some(icu::cstring(&name))
    };
    let mut status: i32 = U_ZERO_ERROR;
    let e = unsafe {
        icu::ures_openAvailableLocales(
            c.as_ref().map(|c| c.as_ptr()).unwrap_or(std::ptr::null()),
            &mut status,
        )
    };
    if !super::check_status(vm, status, "Cannot fetch locales list") {
        return Zval::Bool(false);
    }
    unsafe { icu::uenum_reset(e, &mut status) };
    if !super::check_status(vm, status, "Cannot iterate locales list") {
        unsafe { icu::uenum_close(e) };
        return Zval::Bool(false);
    }
    let mut items = Vec::new();
    loop {
        let mut len = 0i32;
        let p = unsafe { icu::uenum_next(e, &mut len, &mut status) };
        if p.is_null() {
            break;
        }
        let s = if len > 0 {
            // SAFETY: uenum_next returned `len` bytes
            unsafe { std::slice::from_raw_parts(p.cast::<u8>(), len as usize) }.to_vec()
        } else {
            Vec::new()
        };
        items.push(Zval::from(s));
    }
    unsafe { icu::uenum_close(e) };
    Zval::arr(items.into_iter().collect())
}

fn get_error_code(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    error_reset(vm);
    let Some(o) = super::common_obj(vm, a) else {
        return Zval::Bool(false);
    };
    Zval::Long(obj_code(&o) as i64)
}

fn get_error_message(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    error_reset(vm);
    let Some(o) = super::common_obj(vm, a) else {
        return Zval::Bool(false);
    };
    let (code, msg) = o
        .native(|d: &mut RbData| (d.error.code, d.error.message.clone()))
        .unwrap_or((0, None));
    let name = icu::error_name(code);
    Zval::from(match msg {
        Some(m) => format!("{m}: {name}"),
        None => name.to_string(),
    })
}

// ---- foreach ---------------------------------------------------------------------------
//
// `resourcebundle_get_iterator` hands out one of Zend's `InternalIterator`
// objects; the cursor lives in that object, not in the bundle.

pub struct RbIterData {
    rb: Option<ZObj>,
    /// `iterator->i`
    i: i64,
    /// `iterator->length`
    len: i64,
    /// `iterator->is_table`: table keys are strings, array keys are indices
    is_table: bool,
    current: Option<Zval>,
    key: Option<Vec<u8>>,
    /// `zend_iterator_init` takes a store handle for the C-level wrapper
    _wrapper: crate::object::IterHandle,
}

impl RbIterData {
    pub fn for_each_zval(&self, f: &mut dyn FnMut(&Zval)) {
        if let Some(o) = &self.rb {
            f(&Zval::Obj(o.clone()));
        }
        if let Some(v) = &self.current {
            f(v);
        }
    }
}

/// Is this the `InternalIterator` a ResourceBundle handed out?
pub fn is_rb_iter(o: &ZObj) -> bool {
    match &*o.extra.borrow() {
        Extra::Native(b) => b.is::<RbIterData>(),
        _ => false,
    }
}

/// `resourcebundle_iterator_read`: fetch element `i` into the iterator's
/// current value. The key must be read before the value, which may take the
/// child bundle over.
fn iter_read(vm: &mut Vm, it: &ZObj) {
    let Some((rb, i, is_table)) = it
        .native(|d: &mut RbIterData| d.rb.clone().map(|rb| (rb, d.i, d.is_table)))
        .flatten()
    else {
        return;
    };
    let mut status: i32 = U_ZERO_ERROR;
    let child = rb
        .native(|d: &mut RbData| {
            let c = unsafe { icu::ures_getByIndex(d.me, i as i32, d.child, &mut status) };
            d.child = c;
            d.error.code = status;
            c
        })
        .unwrap_or(std::ptr::null_mut());
    if icu::u_failure(status) {
        it.native(|d: &mut RbIterData| d.current = Some(Zval::Null));
        return;
    }
    let key = if is_table && !child.is_null() {
        let k = unsafe { icu::ures_getKey(child) };
        if k.is_null() {
            None
        } else {
            Some(unsafe { std::ffi::CStr::from_ptr(k) }.to_bytes().to_vec())
        }
    } else {
        None
    };
    let v = extract_value(vm, &rb);
    it.native(|d: &mut RbIterData| {
        d.current = Some(v);
        d.key = key;
    });
}

fn iter_rewind(_vm: &mut Vm, o: &ZObj) {
    o.native(|d: &mut RbIterData| {
        d.i = 0;
        d.current = None;
        d.key = None;
    });
}

pub fn iter_valid(_vm: &mut Vm, o: &ZObj) -> bool {
    o.native(|d: &mut RbIterData| d.i < d.len).unwrap_or(false)
}

pub fn iter_current(vm: &mut Vm, o: &ZObj) -> Zval {
    if o.native(|d: &mut RbIterData| d.current.is_none())
        .unwrap_or(true)
    {
        iter_read(vm, o);
    }
    o.native(|d: &mut RbIterData| d.current.clone())
        .flatten()
        .unwrap_or(Zval::Null)
}

pub fn iter_key(vm: &mut Vm, o: &ZObj) -> Zval {
    if o.native(|d: &mut RbIterData| d.current.is_none())
        .unwrap_or(true)
    {
        iter_read(vm, o);
    }
    o.native(|d: &mut RbIterData| {
        if d.is_table {
            Zval::from(d.key.clone().unwrap_or_default())
        } else {
            Zval::Long(d.i)
        }
    })
    .unwrap_or(Zval::Null)
}

fn iter_next(_vm: &mut Vm, o: &ZObj) {
    o.native(|d: &mut RbIterData| {
        d.i += 1;
        d.current = None;
        d.key = None;
    });
}

/// Frame-free iterator methods, like `date_period_it_*`.
pub fn iter_call(vm: &mut Vm, o: &ZObj, name: &[u8]) -> Option<Zval> {
    Some(match name {
        b"rewind" => {
            iter_rewind(vm, o);
            Zval::Null
        }
        b"valid" => Zval::Bool(iter_valid(vm, o)),
        b"current" => iter_current(vm, o),
        b"key" => iter_key(vm, o),
        b"next" => {
            iter_next(vm, o);
            Zval::Null
        }
        _ => return None,
    })
}

/// `ResourceBundle::getIterator` / `resourcebundle_get_iterator`.
fn get_iterator(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some(rb) = vm.this() else {
        return Zval::Null;
    };
    let Some(ce) = vm.find_class(b"InternalIterator") else {
        return Zval::Null;
    };
    let me = me_of(&rb);
    let len = if me.is_null() {
        0
    } else {
        unsafe { icu::ures_getSize(me) }
    };
    let is_table = !me.is_null() && unsafe { icu::ures_getType(me) } == URES_TABLE;
    let data = RbIterData {
        rb: Some(rb),
        i: 0,
        len: len as i64,
        is_table,
        current: None,
        key: None,
        _wrapper: crate::object::IterHandle::take(),
    };
    if !ce.defaults_ready.get() {
        vm.init_class_defaults(&ce);
    }
    let props = ce.defaults.borrow().clone();
    Zval::Obj(ZObj::new(ce, props, Extra::Native(Box::new(data))))
}

pub static RESOURCE_BUNDLE: BuiltinClass = BuiltinClass {
    name: "resourcebundle",
    methods: &[
        ("__construct", construct),
        ("create", create_fn),
        ("get", get),
        ("count", count),
        ("getlocales", locales),
        ("geterrorcode", get_error_code),
        ("geterrormessage", get_error_message),
        ("getiterator", get_iterator),
    ],
    create: Some(create),
    no_new: false,
    // `clone_obj` is NULL: ResourceBundle cannot be cloned
    no_clone: true,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

pub static FUNCS: &[crate::builtins::signatures::Function] = &[
    php_function!("intl", "resourcebundle_create" => create_fn(
        php_param!(locale: (null|string)),
        php_param!(bundle: (null|string)),
        php_param!(fallback: bool = php_default!(true))
    ) -> [crate::types::TypeDecl { mask: 1, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"ResourceBundle"))] }]),
    php_function!("intl", "resourcebundle_get" => get(
        php_param!(bundle: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"ResourceBundle"))] }]),
        php_param!(index: (int|string)),
        php_param!(fallback: bool = php_default!(true))
    ) -> [crate::types::TypeDecl { mask: 105, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"ResourceBundle"))] }]),
    php_function!("intl", "resourcebundle_count" => count(
        php_param!(bundle: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"ResourceBundle"))] }])
    ) -> int),
    php_function!("intl", "resourcebundle_locales" => locales(php_param!(bundle: string)) -> (false|array)),
    php_function!("intl", "resourcebundle_get_error_code" => get_error_code(
        php_param!(bundle: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"ResourceBundle"))] }])
    ) -> int),
    php_function!("intl", "resourcebundle_get_error_message" => get_error_message(
        php_param!(bundle: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"ResourceBundle"))] }])
    ) -> string),
];

impl crate::object::NativeData for RbIterData {
    fn trace(&self, visit: &mut dyn FnMut(&crate::zval::Zval)) {
        self.for_each_zval(visit);
    }
}

// Owns native handles/scalars only; no collectable PHP references.
crate::native_leaf!(
    RbData,
    RbData {
        me: _,
        child: _,
        error: _
    }
);
