//! ext/intl/dateformat: the `IntlDatePatternGenerator` class
//! (datepatterngenerator_methods.cpp). `udatpg_*` maps a "skeleton" such as
//! `YYYYMMMdd` onto the locale's date/time pattern for those fields.

use crate::args::Arguments as CallArgs;
use std::rc::Rc;

use super::icu::{self, U_ZERO_ERROR};
use super::{error_reset, set_custom_msg, set_error_code};
use crate::builtins::{BuiltinClass, arg, has_arg};

use crate::object::{Extra, ZObj};
use crate::vm::Vm;
use crate::zval::Zval;

pub struct DtpgData {
    pub dtpg: *mut icu::UDateTimePatternGenerator,
    pub error: super::IntlError,
}

impl Drop for DtpgData {
    fn drop(&mut self) {
        if !self.dtpg.is_null() {
            unsafe { icu::udatpg_close(self.dtpg) };
            self.dtpg = std::ptr::null_mut();
        }
    }
}

fn create(_vm: &mut Vm, _ce: &Rc<crate::class::ClassEntry>) -> Extra {
    Extra::Native(Box::new(DtpgData {
        dtpg: std::ptr::null_mut(),
        error: Default::default(),
    }))
}

fn dtpg_of(o: &ZObj) -> Option<*mut icu::UDateTimePatternGenerator> {
    o.native(|d: &mut DtpgData| d.dtpg)
}

fn obj_code(o: &ZObj) -> i32 {
    o.native(|d: &mut DtpgData| d.error.code).unwrap_or(0)
}

fn set_obj(o: &ZObj, code: i32, msg: Option<String>) {
    o.native(|d: &mut DtpgData| {
        d.error.code = code;
        d.error.message = msg;
    });
}

/// `INTL_METHOD_CHECK_STATUS`.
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

/// `intl_stringFromChar` (intl_convertcpp.cpp:24): one `u_strFromUTF8WithSub`
/// with no substitution, into a buffer of `len + 1` units.
fn utf16_from_utf8(b: &[u8]) -> Result<Vec<u16>, i32> {
    if b.len() > i32::MAX as usize {
        return Err(icu::U_BUFFER_OVERFLOW_ERROR);
    }
    let cap = b.len() as i32 + 1;
    let mut out = vec![0u16; cap as usize];
    let mut got = 0i32;
    let mut status: i32 = U_ZERO_ERROR;
    unsafe {
        icu::u_strFromUTF8WithSub(
            out.as_mut_ptr(),
            cap,
            &mut got,
            b.as_ptr().cast(),
            b.len() as i32,
            -1, // U_SENTINEL: no substitution
            std::ptr::null_mut(),
            &mut status,
        );
    }
    if icu::u_failure(status) {
        return Err(status);
    }
    out.truncate(got.max(0) as usize);
    Ok(out)
}

fn utf8_of(s: &[u16]) -> Option<Vec<u8>> {
    let mut status: i32 = U_ZERO_ERROR;
    let mut len = 0i32;
    unsafe {
        icu::u_strToUTF8(
            std::ptr::null_mut(),
            0,
            &mut len,
            s.as_ptr(),
            s.len() as i32,
            &mut status,
        );
    }
    if status != super::U_BUFFER_OVERFLOW_ERROR && status != super::U_STRING_NOT_TERMINATED_WARNING
    {
        if !icu::u_failure(status) && len == 0 {
            return Some(Vec::new());
        }
        return None;
    }
    let mut out = vec![0u8; len as usize + 1];
    status = U_ZERO_ERROR;
    let mut got = 0i32;
    unsafe {
        icu::u_strToUTF8(
            out.as_mut_ptr().cast(),
            len + 1,
            &mut got,
            s.as_ptr(),
            s.len() as i32,
            &mut status,
        );
    }
    if icu::u_failure(status) {
        return None;
    }
    out.truncate(got.max(0) as usize);
    Some(out)
}

/// The two-call `udatpg_getSkeleton` / `udatpg_getBestPattern` shape.
fn pattern_call(mut f: impl FnMut(*mut u16, i32, *mut i32) -> i32) -> Result<Vec<u16>, i32> {
    let mut status: i32 = U_ZERO_ERROR;
    let need = f(std::ptr::null_mut(), 0, &mut status);
    if !icu::u_failure(status) {
        return Ok(Vec::new());
    }
    if status != super::U_BUFFER_OVERFLOW_ERROR {
        return Err(status);
    }
    let mut out = vec![0u16; need.max(0) as usize + 1];
    status = U_ZERO_ERROR;
    let got = f(out.as_mut_ptr(), out.len() as i32, &mut status);
    if icu::u_failure(status) {
        return Err(status);
    }
    out.truncate(got.max(0) as usize);
    Ok(out)
}

/// `dtpg_ctor`.
fn ctor(vm: &mut Vm, o: &ZObj, locale: Option<&[u8]>) -> bool {
    error_reset(vm);
    set_obj(o, U_ZERO_ERROR, None);
    if !dtpg_of(o).map(|p| p.is_null()).unwrap_or(true) {
        let code = super::U_ILLEGAL_ARGUMENT_ERROR;
        set_obj(
            o,
            code,
            Some(format!(
                "{}(): Cannot call constructor twice",
                vm.current_function_name()
            )),
        );
        set_error_code(vm, code);
        set_custom_msg(vm, "Cannot call constructor twice");
        return false;
    }
    if let Some(l) = locale
        && !super::check_locale_len(vm, l.len())
    {
        return false;
    }
    let loc = match locale {
        Some(l) if !l.is_empty() => String::from_utf8_lossy(l).into_owned(),
        _ => super::default_locale(&*vm.ext.intl_mut()),
    };
    let loc_c = icu::cstring(loc.as_bytes());
    if unsafe { icu::phprs_locale_is_bogus(loc_c.as_ptr()) } != 0 {
        let code = icu::U_ILLEGAL_ARGUMENT_ERROR;
        set_obj(o, code, Some("Invalid locale".to_string()));
        set_error_code(vm, code);
        set_custom_msg(vm, "Invalid locale");
        return false;
    }
    let mut status: i32 = U_ZERO_ERROR;
    let dtpg = unsafe { icu::udatpg_open(loc_c.as_ptr(), &mut status) };
    if icu::u_failure(status) {
        // intl_error_set(NULL, ...): the object keeps the code, the custom
        // message goes only to the global error.
        set_obj(o, status, None);
        set_error_code(vm, status);
        set_custom_msg(vm, "Error creating DateTimePatternGenerator");
        if !dtpg.is_null() {
            unsafe { icu::udatpg_close(dtpg) };
        }
        return false;
    }
    o.native(|d: &mut DtpgData| d.dtpg = dtpg);
    true
}

fn construct(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(o) = vm.this() else {
        return Zval::Null;
    };
    let locale = locale_arg(vm, a);
    let old_exc = vm.ext.intl_mut().use_exceptions;
    let old_level = vm.ext.intl_mut().error_level;
    vm.ext.intl_mut().use_exceptions = true;
    vm.ext.intl_mut().error_level = 0;
    ctor(vm, &o, locale.as_deref());
    vm.ext.intl_mut().use_exceptions = old_exc;
    vm.ext.intl_mut().error_level = old_level;
    Zval::Null
}

/// `Z_PARAM_STRING_OR_NULL`: `null` and a missing argument are both "no
/// locale", which the constructor reads as `intl_locale_get_default()`.
fn locale_arg(vm: &mut Vm, a: &CallArgs) -> Option<Vec<u8>> {
    if !has_arg(a, 0) {
        return None;
    }
    match arg(a, 0) {
        Zval::Null => None,
        other => Some(vm.zval_to_bytes_silent(&other)),
    }
}

fn create_fn(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    error_reset(vm);
    let Some(ce) = vm.find_class(b"IntlDatePatternGenerator") else {
        return Zval::Null;
    };
    let Some(o) = vm.instantiate(&ce) else {
        return Zval::Null;
    };
    let locale = locale_arg(vm, a);
    if !ctor(vm, &o, locale.as_deref()) {
        return Zval::Null;
    }
    Zval::Obj(o)
}

fn get_best_pattern(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    error_reset(vm);
    let Some(o) = super::common_obj(vm, a) else {
        return Zval::Bool(false);
    };
    set_obj(&o, U_ZERO_ERROR, None);
    let Some(p) = dtpg_of(&o) else {
        return Zval::Bool(false);
    };
    if p.is_null() {
        vm.throw_error("Error", "Found unconstructed IntlDatePatternGenerator");
        return Zval::Bool(false);
    }
    let base = super::common_base(vm);
    let raw = vm.zval_to_bytes_silent(&arg(a, base));

    let skeleton = match utf16_from_utf8(&raw) {
        Ok(s) => s,
        Err(status) => {
            set_obj(&o, status, None);
            if !check(vm, &o, "Skeleton is not a valid UTF-8 string") {
                return Zval::Bool(false);
            }
            Vec::new()
        }
    };
    let cleaned = match pattern_call(|out, cap, status| unsafe {
        icu::udatpg_getSkeleton(
            p,
            skeleton.as_ptr(),
            skeleton.len() as i32,
            out,
            cap,
            status,
        )
    }) {
        Ok(s) => s,
        Err(status) => {
            set_obj(&o, status, None);
            if !check(vm, &o, "Error getting cleaned skeleton") {
                return Zval::Bool(false);
            }
            Vec::new()
        }
    };
    let pattern = match pattern_call(|out, cap, status| unsafe {
        icu::udatpg_getBestPattern(p, cleaned.as_ptr(), cleaned.len() as i32, out, cap, status)
    }) {
        Ok(s) => s,
        Err(status) => {
            set_obj(&o, status, None);
            if !check(vm, &o, "Error retrieving pattern") {
                return Zval::Bool(false);
            }
            Vec::new()
        }
    };
    match utf8_of(&pattern) {
        Some(v) => Zval::from(v),
        None => {
            set_obj(&o, icu::U_INVALID_CHAR_FOUND, None);
            if check(vm, &o, "Error converting result to UTF-8") {
                Zval::from(Vec::new())
            } else {
                Zval::Bool(false)
            }
        }
    }
}

/// `IntlDatePatternGenerator_object_clone`.
pub fn clone_data(vm: &mut Vm, o: &ZObj) -> Option<Extra> {
    let p = dtpg_of(o)?;
    if p.is_null() {
        vm.throw_error(
            "Error",
            "Cannot clone uninitialized IntlDatePatternGenerator",
        );
        return Some(Extra::None);
    }
    let mut status: i32 = U_ZERO_ERROR;
    let n = unsafe { icu::udatpg_clone(p, &mut status) };
    if icu::u_failure(status) || n.is_null() {
        vm.throw_error("Error", "Failed to clone IntlDatePatternGenerator");
        return Some(Extra::None);
    }
    Some(Extra::Native(Box::new(DtpgData {
        dtpg: n,
        error: Default::default(),
    })))
}

pub static DATE_PATTERN_GENERATOR: BuiltinClass = BuiltinClass {
    name: "intldatepatterngenerator",
    methods: &[
        ("__construct", construct),
        ("create", create_fn),
        ("getbestpattern", get_best_pattern),
    ],
    create: Some(create),
    no_new: false,
    no_clone: false,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

// Owns native handles/scalars only; no collectable PHP references.
crate::native_leaf!(DtpgData, DtpgData { dtpg: _, error: _ });
