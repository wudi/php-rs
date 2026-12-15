//! ext/intl/listformatter: the final `IntlListFormatter` class
//! (listformatter_class.c). `ulistfmt_*` does the formatting; this is the
//! constructor's validation and the UTF-8 result conversion.

use super::icu::{self, U_ZERO_ERROR};
use super::{error_reset, set_custom_msg, set_error_code};
use crate::args::Arguments as CallArgs;
use crate::object::{Extra, ZObj};
use crate::vm::Vm;
use crate::vm::ops::to_long;
use crate::zval::{ZStr, Zval};

use super::super::{BuiltinClass, arg, has_arg};

/// `ULISTFMT_TYPE_*`.
const TYPE_AND: i64 = 0;
const TYPE_OR: i64 = 1;
const TYPE_UNITS: i64 = 2;
/// `ULISTFMT_WIDTH_*`.
const WIDTH_WIDE: i64 = 0;
const WIDTH_SHORT: i64 = 1;
const WIDTH_NARROW: i64 = 2;

pub struct ListFmtData {
    pub lf: *mut icu::UListFormatter,
    pub error: super::IntlError,
}

impl Drop for ListFmtData {
    fn drop(&mut self) {
        if !self.lf.is_null() {
            unsafe { icu::ulistfmt_close(self.lf) };
            self.lf = std::ptr::null_mut();
        }
    }
}

fn create(_vm: &mut Vm, _ce: &std::rc::Rc<crate::class::ClassEntry>) -> Extra {
    Extra::Native(Box::new(ListFmtData {
        lf: std::ptr::null_mut(),
        error: Default::default(),
    }))
}

fn lf_of(o: &ZObj) -> Option<*mut icu::UListFormatter> {
    o.native(|d: &mut ListFmtData| d.lf)
}

fn obj_code(o: &ZObj) -> i32 {
    o.native(|d: &mut ListFmtData| d.error.code).unwrap_or(0)
}

fn set_obj(o: &ZObj, code: i32, msg: Option<String>) {
    o.native(|d: &mut ListFmtData| {
        d.error.code = code;
        d.error.message = msg;
    });
}

fn fetch(vm: &mut Vm, a: &CallArgs) -> Option<ZObj> {
    error_reset(vm);
    let o = super::common_obj(vm, a)?;
    set_obj(&o, U_ZERO_ERROR, None);
    let p = lf_of(&o)?;
    if p.is_null() {
        vm.throw_error("Error", "Found unconstructed IntlListFormatter");
        return None;
    }
    Some(o)
}

fn check(vm: &mut Vm, o: &ZObj, msg: &str) -> bool {
    let code = obj_code(o);
    set_error_code(vm, code);
    if icu::u_failure(code) {
        let full = format!("{}(): {msg}", vm.current_function_name());
        set_obj(o, code, Some(full));
        set_custom_msg(vm, msg);
        return false;
    }
    true
}

fn utf16_of(b: &[u8]) -> Option<Vec<u16>> {
    let mut status: i32 = U_ZERO_ERROR;
    let mut len = 0i32;
    unsafe {
        icu::u_strFromUTF8(
            std::ptr::null_mut(),
            0,
            &mut len,
            b.as_ptr() as *const _,
            b.len() as i32,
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
    let mut out = vec![0u16; len as usize + 1];
    status = U_ZERO_ERROR;
    let mut got = 0i32;
    unsafe {
        icu::u_strFromUTF8(
            out.as_mut_ptr(),
            out.len() as i32,
            &mut got,
            b.as_ptr() as *const _,
            b.len() as i32,
            &mut status,
        );
    }
    if icu::u_failure(status) {
        return None;
    }
    out.truncate(got.max(0) as usize);
    Some(out)
}

/// The `UErrorCode` a failed UTF-8 -> UTF-16 conversion leaves behind.
fn utf16_err_code(b: &[u8]) -> i32 {
    let mut status: i32 = U_ZERO_ERROR;
    let mut len = 0i32;
    unsafe {
        icu::u_strFromUTF8(
            std::ptr::null_mut(),
            0,
            &mut len,
            b.as_ptr() as *const _,
            b.len() as i32,
            &mut status,
        );
    }
    status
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
            out.as_mut_ptr() as *mut _,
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

fn construct(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(o) = vm.this() else {
        return Zval::Null;
    };
    let mut locale = vm.zval_to_bytes_silent(&arg(a, 0));
    let type_ = if has_arg(a, 1) {
        to_long(&arg(a, 1))
    } else {
        TYPE_AND
    };
    let width = if has_arg(a, 2) {
        to_long(&arg(a, 2))
    } else {
        WIDTH_WIDE
    };
    error_reset(vm);
    set_obj(&o, U_ZERO_ERROR, None);
    if !lf_of(&o).map(|p| p.is_null()).unwrap_or(false) {
        vm.throw_error("Error", "IntlListFormatter object is already constructed");
        return Zval::Null;
    }
    if locale.is_empty() {
        locale = super::default_locale(&*vm.ext.intl_mut()).into_bytes();
    }
    if locale.len() > super::INTL_MAX_LOCALE_LEN {
        vm.arg_value_error(
            1,
            &format!(
                "must be less than or equal to {} characters",
                super::INTL_MAX_LOCALE_LEN
            ),
        );
        return Zval::Null;
    }
    let c = icu::cstring(&locale);
    let iso3 = unsafe { icu::uloc_getISO3Language(c.as_ptr()) };
    let iso3_empty = iso3.is_null()
        || unsafe { std::ffi::CStr::from_ptr(iso3) }
            .to_bytes()
            .is_empty();
    if iso3_empty {
        vm.arg_value_error(
            1,
            &format!(
                "\"{}\" is invalid",
                String::from_utf8_lossy(icu::cstr_bytes(&locale))
            ),
        );
        return Zval::Null;
    }
    if ![TYPE_AND, TYPE_OR, TYPE_UNITS].contains(&type_) {
        vm.arg_value_error(
            2,
            "must be one of IntlListFormatter::TYPE_AND, IntlListFormatter::TYPE_OR, or IntlListFormatter::TYPE_UNITS",
        );
        return Zval::Null;
    }
    if ![WIDTH_WIDE, WIDTH_SHORT, WIDTH_NARROW].contains(&width) {
        vm.arg_value_error(
            3,
            "must be one of IntlListFormatter::WIDTH_WIDE, IntlListFormatter::WIDTH_SHORT, or IntlListFormatter::WIDTH_NARROW",
        );
        return Zval::Null;
    }
    let mut status: i32 = U_ZERO_ERROR;
    let lf =
        unsafe { icu::ulistfmt_openForType(c.as_ptr(), type_ as i32, width as i32, &mut status) };
    if icu::u_failure(status) {
        set_error_code(vm, status);
        set_custom_msg(vm, "Constructor failed");
        vm.throw_error("IntlException", "Constructor failed");
        return Zval::Null;
    }
    o.native(|d: &mut ListFmtData| d.lf = lf);
    Zval::Null
}

fn format(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let base = super::common_base(vm);
    let arr = match arg(a, base) {
        Zval::Arr(x) => x,
        _ => return Zval::Null,
    };
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    if arr.is_empty() {
        return Zval::Str(ZStr::empty());
    }
    let mut items: Vec<Vec<u16>> = Vec::with_capacity(arr.len());
    for entry in arr.entry_cursors() {
        let Some(value) = entry.query(|_, v| v.deref()) else {
            continue;
        };
        let s = vm.to_zstr(&value).unwrap_or_default();
        drop(value);
        match utf16_of(s.as_bytes()) {
            Some(u) => items.push(u),
            None => {
                // the failed conversion's code, not U_ILLEGAL_ARGUMENT_ERROR
                let code = utf16_err_code(s.as_bytes());
                set_obj(
                    &o,
                    code,
                    Some(format!(
                        "{}(): Failed to convert string to UTF-16",
                        vm.current_function_name()
                    )),
                );
                set_error_code(vm, code);
                set_custom_msg(vm, "Failed to convert string to UTF-16");
                return Zval::Bool(false);
            }
        }
    }
    let ptrs: Vec<*const u16> = items.iter().map(|u| u.as_ptr()).collect();
    let lens: Vec<i32> = items.iter().map(|u| u.len() as i32).collect();
    let p = lf_of(&o).unwrap_or(std::ptr::null_mut());
    let mut status: i32 = U_ZERO_ERROR;
    let need = unsafe {
        icu::ulistfmt_format(
            p,
            ptrs.as_ptr(),
            lens.as_ptr(),
            items.len() as i32,
            std::ptr::null_mut(),
            0,
            &mut status,
        )
    };
    if icu::u_failure(status) && status != super::U_BUFFER_OVERFLOW_ERROR {
        set_obj(&o, status, Some("Failed to format list".to_string()));
        if !check(vm, &o, "Failed to format list") {
            return Zval::Bool(false);
        }
    }
    status = U_ZERO_ERROR;
    let mut buf = vec![0u16; need.max(0) as usize + 1];
    let n = unsafe {
        icu::ulistfmt_format(
            p,
            ptrs.as_ptr(),
            lens.as_ptr(),
            items.len() as i32,
            buf.as_mut_ptr(),
            need,
            &mut status,
        )
    };
    if icu::u_failure(status) {
        set_obj(&o, status, Some("Failed to format list".to_string()));
        if !check(vm, &o, "Failed to format list") {
            return Zval::Bool(false);
        }
    }
    match utf8_of(&buf[..n.max(0) as usize]) {
        Some(v) => Zval::Str(ZStr::new(v)),
        None => Zval::Bool(false),
    }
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
        .native(|d: &mut ListFmtData| (d.error.code, d.error.message.clone()))
        .unwrap_or((0, None));
    let name = icu::error_name(code);
    Zval::from(match msg {
        Some(m) => format!("{m}: {name}"),
        None => name.to_string(),
    })
}

pub static LIST_FORMATTER: BuiltinClass = BuiltinClass {
    name: "intllistformatter",
    methods: &[
        ("__construct", construct),
        ("format", format),
        ("geterrorcode", get_error_code),
        ("geterrormessage", get_error_message),
    ],
    create: Some(create),
    no_new: false,
    // the class is final and its handlers have no clone_obj
    no_clone: true,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

// Owns native handles/scalars only; no collectable PHP references.
crate::native_leaf!(ListFmtData, ListFmtData { lf: _, error: _ });
