//! ext/intl/msgformat: `MessageFormatter` (msgformat_class.cpp).
//!
//! ICU's `umsg_*` C API is variadic for format/parse, which Rust cannot call,
//! and php-src itself goes through the C++ `MessageFormat` (plus the
//! `MessageFormatAdapter` friend backdoor) to derive per-argument types from
//! the pattern. The shim carries that part; this module is the zval conversion
//! and the error protocol of msgformat_format.cpp / msgformat_parse.cpp.

use crate::args::Arguments as CallArgs;
use std::ffi::CStr;
use std::os::raw::{c_char, c_void};

use super::icu::{self, U_ZERO_ERROR};
use super::{error_reset, error_set, set_custom_msg, set_error_code};
use crate::array::{Key, ZArray};
use crate::object::{Extra, ZObj};
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

use super::super::{BuiltinClass, arg};

/// `Formattable::Type` values, in ICU's declaration order (fmtable.h:220).
const K_DATE: i32 = 0;
const K_DOUBLE: i32 = 1;
const K_LONG: i32 = 2;
const K_STRING: i32 = 3;
const K_INT64: i32 = 5;
const K_OBJECT: i32 = 6;

/// `phprs_msgarg` (shim/intl_shim.cpp): one argument for
/// `MessageFormat::format()`. kind: 0 string, 1 double, 2 long, 3 int64, 4 date.
#[repr(C)]
pub struct MsgArg {
    pub name: *const u16,
    pub name_len: i32,
    pub kind: i32,
    pub dbl: f64,
    pub i64_: i64,
    pub str_: *const u16,
    pub str_len: i32,
}

/// `msgformat_data` (msgformat_data.h): the ICU formatter, its last error, the
/// pattern text `getPattern()` returns, the cached arg-type table and whether
/// the date.timezone has already been adopted by the subformats.
pub struct MsgFmtData {
    pub mf: *mut icu::UMessageFormat,
    pub error: super::IntlError,
    pub orig_format: Option<Vec<u8>>,
    pub types: *mut c_void,
    pub tz_set: bool,
}

impl Default for MsgFmtData {
    fn default() -> Self {
        MsgFmtData {
            mf: std::ptr::null_mut(),
            error: Default::default(),
            orig_format: None,
            types: std::ptr::null_mut(),
            tz_set: false,
        }
    }
}

impl Drop for MsgFmtData {
    fn drop(&mut self) {
        if !self.mf.is_null() {
            unsafe { icu::umsg_close(self.mf) };
            self.mf = std::ptr::null_mut();
        }
        if !self.types.is_null() {
            unsafe { icu::phprs_msgfmt_types_free(self.types) };
            self.types = std::ptr::null_mut();
        }
    }
}

fn create(_vm: &mut Vm, _ce: &std::rc::Rc<crate::class::ClassEntry>) -> Extra {
    Extra::Native(Box::new(MsgFmtData::default()))
}

fn mf_of(o: &ZObj) -> Option<*mut icu::UMessageFormat> {
    o.native(|d: &mut MsgFmtData| d.mf)
}

fn obj_code(o: &ZObj) -> i32 {
    o.native(|d: &mut MsgFmtData| d.error.code).unwrap_or(0)
}

fn set_obj(o: &ZObj, code: i32, msg: Option<String>) {
    o.native(|d: &mut MsgFmtData| {
        d.error.code = code;
        d.error.message = msg;
    });
}

/// `intl_error_set_custom_msg(obj, msg)`: only the object's message is set.
fn obj_msg(vm: &Vm, o: &ZObj, msg: &str) {
    let full = format!("{}(): {msg}", vm.current_function_name());
    o.native(|d: &mut MsgFmtData| d.error.message = Some(full));
}

/// `intl_errors_set_custom_msg(obj, msg)`: the object's message and, through
/// `set_custom_msg`, the global one (which may raise IntlException).
fn errors_custom_msg(vm: &mut Vm, o: &ZObj, msg: &str) {
    obj_msg(vm, o, msg);
    set_custom_msg(vm, msg);
}

/// `intl_errors_set(obj, code, msg)`.
fn errors_set(vm: &mut Vm, o: &ZObj, code: i32, msg: &str) {
    set_obj(o, code, None);
    obj_msg(vm, o, msg);
    set_error_code(vm, code);
    set_custom_msg(vm, msg);
}

/// `INTL_METHOD_CHECK_STATUS`.
fn check(vm: &mut Vm, o: &ZObj, msg: &str) -> bool {
    let code = obj_code(o);
    set_error_code(vm, code);
    if icu::u_failure(code) {
        errors_custom_msg(vm, o, msg);
        return false;
    }
    true
}

/// The messages of these helpers quote the offending bytes verbatim
/// (msgformat_helpers.cpp spprintf's the raw zend_string), so they cannot go
/// through the `&str`-typed helpers above.
fn errors_set_bytes(vm: &mut Vm, o: &ZObj, code: i32, msg: &[u8]) {
    let name = vm.current_function_name();
    let mut prefixed = Vec::with_capacity(name.len() + 3 + msg.len());
    prefixed.extend_from_slice(name.as_bytes());
    prefixed.extend_from_slice(b"(): ");
    prefixed.extend_from_slice(msg);
    let stored = String::from_utf8_lossy(&prefixed).into_owned();
    o.native(|d: &mut MsgFmtData| {
        d.error.code = code;
        d.error.message = Some(stored);
    });
    set_error_code(vm, code);
    if vm.ext.intl_mut().use_exceptions && vm.exception.is_none() {
        vm.throw_error_bytes("IntlException", &prefixed);
    }
    vm.ext.intl_mut().error.message = Some(String::from_utf8_lossy(&prefixed).into_owned());
}

/// `MSG_FORMAT_METHOD_FETCH_OBJECT`.
fn fetch(vm: &mut Vm, a: &CallArgs) -> Option<ZObj> {
    error_reset(vm);
    let o = super::common_obj(vm, a)?;
    set_obj(&o, U_ZERO_ERROR, None);
    let mf = mf_of(&o)?;
    if mf.is_null() {
        vm.throw_error("Error", "Found unconstructed MessageFormatter");
        return None;
    }
    Some(o)
}

// ---- conversions --------------------------------------------------------------------------

fn utf16_res(b: &[u8]) -> Result<Vec<u16>, i32> {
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
            return Ok(Vec::new());
        }
        return Err(status);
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
        return Err(status);
    }
    out.truncate(got.max(0) as usize);
    Ok(out)
}

fn utf8_res(s: &[u16]) -> Result<Vec<u8>, i32> {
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
            return Ok(Vec::new());
        }
        return Err(status);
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
        return Err(status);
    }
    out.truncate(got.max(0) as usize);
    Ok(out)
}

/// `intl_parse_error_to_string` (intl_error.c:222); transliterator shares it.
pub(crate) fn parse_error_string(pe: &icu::UParseError) -> String {
    fn context(buf: &[u16], which: &str) -> String {
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        match utf8_res(&buf[..len]) {
            Ok(v) => String::from_utf8_lossy(&v).into_owned(),
            Err(_) => format!("(could not convert parser error {which}-context to UTF-8)"),
        }
    }
    let mut ret = String::from("parse error ");
    let mut any = false;
    if pe.line > 0 {
        ret.push_str(&format!("on line {}", pe.line));
        any = true;
    }
    if pe.offset >= 0 {
        ret.push_str(if any { ", " } else { "at " });
        ret.push_str(&format!("offset {}", pe.offset));
        any = true;
    }
    let pre = context(&pe.pre_context, "pre");
    if !pre.is_empty() {
        if any {
            ret.push_str(", ");
        }
        ret.push_str("after \"");
        ret.push_str(&pre);
        ret.push('"');
        any = true;
    }
    let post = context(&pe.post_context, "post");
    if !post.is_empty() {
        if any {
            ret.push_str(", ");
        }
        ret.push_str("before or at \"");
        ret.push_str(&post);
        ret.push('"');
        any = true;
    }
    if !any {
        ret = "no pattern error".to_string();
    }
    ret
}

// ---- construction -------------------------------------------------------------------------

/// `msgfmt_ctor` (msgformat.cpp:30).
fn ctor(vm: &mut Vm, o: &ZObj, a: &CallArgs) -> bool {
    let locale = vm.zval_to_bytes_silent(&arg(a, 0));
    let pattern = vm.zval_to_bytes_silent(&arg(a, 1));
    if !super::check_locale_len(vm, locale.len()) {
        return false;
    }
    if mf_of(o).is_none() {
        return false;
    }
    // `if (orig_format) msgformat_data_free(&mf_data);`
    let spattern = match utf16_res(&pattern) {
        Ok(u) => u,
        Err(code) => {
            set_obj(o, code, None);
            ctor_check(vm, o, "error converting pattern to UTF-16");
            return false;
        }
    };
    let loc = if locale.is_empty() {
        super::default_locale(&*vm.ext.intl_mut())
    } else {
        String::from_utf8_lossy(&locale).into_owned()
    };
    let c = icu::cstring(loc.as_bytes());
    let mut pe = icu::UParseError::default();
    let mut status: i32 = U_ZERO_ERROR;
    let mf = unsafe {
        icu::umsg_open(
            if spattern.is_empty() {
                std::ptr::null()
            } else {
                spattern.as_ptr()
            },
            spattern.len() as i32,
            c.as_ptr(),
            &mut pe,
            &mut status,
        )
    };
    if icu::u_failure(status) {
        if !mf.is_null() {
            unsafe { icu::umsg_close(mf) };
        }
        set_obj(o, status, None);
        if status == icu::U_PATTERN_SYNTAX_ERROR {
            let msg = format!("pattern syntax error ({})", parse_error_string(&pe));
            set_error_code(vm, status);
            errors_custom_msg(vm, o, &msg);
            return false;
        }
        ctor_check(vm, o, "message formatter creation failed");
        return false;
    }
    o.native(|d: &mut MsgFmtData| {
        if !d.mf.is_null() {
            unsafe { icu::umsg_close(d.mf) };
        }
        if !d.types.is_null() {
            unsafe { icu::phprs_msgfmt_types_free(d.types) };
            d.types = std::ptr::null_mut();
        }
        d.mf = mf;
        d.orig_format = Some(pattern.clone());
        d.tz_set = false;
        d.error = Default::default();
        d.error.code = status;
    });
    ctor_check(vm, o, "message formatter creation failed");
    true
}

/// `INTL_CTOR_CHECK_STATUS`.
fn ctor_check(vm: &mut Vm, o: &ZObj, msg: &str) {
    let code = obj_code(o);
    set_error_code(vm, code);
    if icu::u_failure(code) {
        errors_custom_msg(vm, o, msg);
    }
}

fn construct(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(o) = vm.this() else {
        return Zval::Null;
    };
    let old_exc = vm.ext.intl_mut().use_exceptions;
    let old_level = vm.ext.intl_mut().error_level;
    vm.ext.intl_mut().use_exceptions = true;
    vm.ext.intl_mut().error_level = 0;
    error_reset(vm);
    ctor(vm, &o, a);
    vm.ext.intl_mut().use_exceptions = old_exc;
    vm.ext.intl_mut().error_level = old_level;
    Zval::Null
}

/// `msgfmt_create` / the static `create`.
fn create_fn(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    error_reset(vm);
    let Some(ce) = vm.find_class(b"MessageFormatter") else {
        return Zval::Null;
    };
    let Some(o) = vm.instantiate(&ce) else {
        return Zval::Null;
    };
    if !ctor(vm, &o, a) {
        return Zval::Null;
    }
    Zval::Obj(o)
}

/// `msgfmt_open` for `formatMessage()`/`parseMessage()`: a stack formatter in
/// php-src, so nothing here is visible to the script.
fn temp_formatter(
    vm: &mut Vm,
    loc: &str,
    spattern: &[u16],
    with_parse_error: bool,
) -> Option<(ZObj, icu::UParseError)> {
    let ce = vm.find_class(b"MessageFormatter")?;
    let o = vm.instantiate(&ce)?;
    let c = icu::cstring(loc.as_bytes());
    let mut pe = icu::UParseError::default();
    if !loc.is_empty() && unsafe { icu::phprs_locale_is_bogus(c.as_ptr()) } != 0 {
        o.native(|d: &mut MsgFmtData| {
            d.error.code = super::U_ILLEGAL_ARGUMENT_ERROR;
        });
        return Some((o, pe));
    }
    let mut status: i32 = U_ZERO_ERROR;
    let mf = unsafe {
        icu::umsg_open(
            if spattern.is_empty() {
                std::ptr::null()
            } else {
                spattern.as_ptr()
            },
            spattern.len() as i32,
            c.as_ptr(),
            if with_parse_error {
                &mut pe
            } else {
                std::ptr::null_mut()
            },
            &mut status,
        )
    };
    o.native(|d: &mut MsgFmtData| {
        d.mf = mf;
        d.error.code = status;
    });
    Some((o, pe))
}

// ---- arg types and timezone ---------------------------------------------------------------

fn ensure_types(vm: &mut Vm, o: &ZObj) -> Option<*mut c_void> {
    let cached = o
        .native(|d: &mut MsgFmtData| d.types)
        .unwrap_or(std::ptr::null_mut());
    if !cached.is_null() {
        return Some(cached);
    }
    let mf = mf_of(o)?;
    let mut errbuf = [0 as c_char; 192];
    let mut status: i32 = U_ZERO_ERROR;
    let t = unsafe {
        icu::phprs_msgfmt_types(
            mf as *mut c_void,
            errbuf.as_mut_ptr(),
            errbuf.len() as i32,
            &mut status,
        )
    };
    if t.is_null() {
        let msg = unsafe { CStr::from_ptr(errbuf.as_ptr()) }
            .to_string_lossy()
            .into_owned();
        errors_set(vm, o, status, &msg);
        return None;
    }
    o.native(|d: &mut MsgFmtData| d.types = t);
    Some(t)
}

/// `umsg_set_timezone`: date.timezone goes onto every cached DateFormat
/// subformat, once per formatter.
fn ensure_tz(vm: &mut Vm, o: &ZObj) -> bool {
    if o.native(|d: &mut MsgFmtData| d.tz_set).unwrap_or(false) {
        return true;
    }
    let mf = mf_of(o).unwrap_or(std::ptr::null_mut());
    if mf.is_null() {
        return false;
    }
    let tz = vm.ext.date_timezone.clone();
    let tzu = utf16_res(&tz).unwrap_or_default();
    let mut status: i32 = U_ZERO_ERROR;
    unsafe {
        icu::phprs_msgfmt_set_timezone(
            mf as *mut c_void,
            tzu.as_ptr(),
            tzu.len() as i32,
            &mut status,
        )
    };
    if icu::u_failure(status) {
        if status == icu::U_ILLEGAL_ARGUMENT_ERROR {
            let fname = vm.current_function_name();
            let tz_str = String::from_utf8_lossy(&tz);
            let msg = format!("{fname}(): No such time zone: \"{tz_str}\"");
            errors_set(vm, o, status, &msg);
            vm.throw_error("IntlException", msg);
            return false;
        }
        errors_set(vm, o, status, "Out of memory retrieving subformats");
        return false;
    }
    o.native(|d: &mut MsgFmtData| d.tz_set = true);
    true
}

/// The `kString` conversion, shared by the typed and the fallback paths.
fn string_arg(vm: &mut Vm, o: &ZObj, v: &Zval) -> Result<Vec<u16>, ()> {
    let Some(s) = vm.to_zstr(v) else {
        return Err(());
    };
    match utf16_res(s.as_bytes()) {
        Ok(u) => Ok(u),
        Err(code) => {
            let mut msg = b"Invalid UTF-8 data in string argument: '".to_vec();
            msg.extend_from_slice(s.as_bytes());
            msg.push(b'\'');
            errors_set_bytes(vm, o, code, &msg);
            Err(())
        }
    }
}

enum Built {
    Str(usize),
    Double(f64),
    Long(i32),
    Int64(i64),
    Date(f64),
}

// ---- format -------------------------------------------------------------------------------

/// `umsg_format_helper` + `msgfmt_do_format`.
fn do_format(vm: &mut Vm, o: &ZObj, values: &ZArray) -> Zval {
    let Some(_) = ensure_types(vm, o) else {
        return Zval::Bool(false);
    };
    if !ensure_tz(vm, o) {
        return Zval::Bool(false);
    }
    let mf = mf_of(o).unwrap_or(std::ptr::null_mut());
    if mf.is_null() {
        return Zval::Bool(false);
    }
    let mut names: Vec<Vec<u16>> = Vec::new();
    let mut strs: Vec<Vec<u16>> = Vec::new();
    let mut built: Vec<Built> = Vec::new();
    'args: for (k, v) in values.iter() {
        let v = v.deref();
        let (name, key_bytes): (Vec<u16>, Vec<u8>) = match &*k {
            Key::Int(i) => {
                if *i < 0 || *i > i32::MAX as i64 {
                    errors_set(
                        vm,
                        o,
                        super::U_ILLEGAL_ARGUMENT_ERROR,
                        "Found negative or too large array key",
                    );
                    break 'args;
                }
                let s = (*i as i32).to_string();
                (s.encode_utf16().collect(), s.into_bytes())
            }
            Key::Str(s) => {
                let raw = s.as_bytes().to_vec();
                match utf16_res(&raw) {
                    Ok(u) => (u, raw),
                    Err(code) => {
                        let mut msg = b"Invalid UTF-8 data in argument key: '".to_vec();
                        msg.extend_from_slice(&raw);
                        msg.push(b'\'');
                        errors_set_bytes(vm, o, code, &msg);
                        break 'args;
                    }
                }
            }
        };
        // Re-fetch cached argument types on every iteration in case a previous
        // argument's __toString() called setPattern() and freed the old table.
        let Some(types) = ensure_types(vm, o) else {
            break 'args;
        };
        let t = match &*k {
            Key::Int(i) => unsafe { icu::phprs_msgfmt_type_index(types, *i as i32) },
            Key::Str(_) => unsafe {
                icu::phprs_msgfmt_type_name(types, name.as_ptr(), name.len() as i32)
            },
        };
        let t = if t < 0 { K_OBJECT } else { t };
        let b = match t {
            K_STRING => match string_arg(vm, o, &v) {
                Ok(u) => {
                    let idx = strs.len();
                    strs.push(u);
                    Built::Str(idx)
                }
                Err(()) => break 'args,
            },
            K_DOUBLE => Built::Double(vm.to_double_cast(&v)),
            K_LONG => {
                let l: i32 = match v {
                    Zval::Double(d) => {
                        if d > i32::MAX as f64 || d < i32::MIN as f64 {
                            errors_set(
                                vm,
                                o,
                                super::U_ILLEGAL_ARGUMENT_ERROR,
                                "Found PHP float with absolute value too large for 32 bit integer argument",
                            );
                            break 'args;
                        }
                        d as i32
                    }
                    Zval::Long(l) => {
                        if l > i32::MAX as i64 || l < i32::MIN as i64 {
                            errors_set(
                                vm,
                                o,
                                super::U_ILLEGAL_ARGUMENT_ERROR,
                                "Found PHP integer with absolute value too large for 32 bit integer argument",
                            );
                            break 'args;
                        }
                        l as i32
                    }
                    other => vm.to_long_cast(&other) as i32,
                };
                Built::Long(l)
            }
            K_INT64 => {
                let n: i64 = match v {
                    Zval::Double(d) => {
                        // (double)U_INT64_MAX / (double)U_INT64_MIN, as php
                        // compares them; both round to +-2^63
                        if !d.is_nan()
                            && !(-9223372036854775808.0f64..=9223372036854775807.0f64).contains(&d)
                        {
                            errors_set(
                                vm,
                                o,
                                super::U_ILLEGAL_ARGUMENT_ERROR,
                                "Found PHP float with absolute value too large for 64 bit integer argument",
                            );
                            break 'args;
                        }
                        d as i64
                    }
                    Zval::Long(l) => l,
                    other => vm.to_long_cast(&other),
                };
                Built::Int64(n)
            }
            K_DATE => match super::dateformat::millis_from_zval(vm, &v) {
                Ok(m) => Built::Date(m),
                Err(super::dateformat::MillisErr::Set(code, _)) => {
                    let mut msg = b"The argument for key '".to_vec();
                    msg.extend_from_slice(&key_bytes);
                    msg.extend_from_slice(b"' cannot be used as a date or time");
                    errors_set_bytes(vm, o, code, &msg);
                    break 'args;
                }
                Err(super::dateformat::MillisErr::Silent) => return Zval::Bool(false),
            },
            K_OBJECT => match v {
                Zval::Double(d) => Built::Double(d),
                Zval::Long(l) => Built::Int64(l),
                Zval::Null | Zval::Bool(false) => Built::Int64(0),
                Zval::Bool(true) => Built::Int64(1),
                Zval::Str(_) | Zval::Obj(_) => match string_arg(vm, o, &v) {
                    Ok(u) => {
                        let idx = strs.len();
                        strs.push(u);
                        Built::Str(idx)
                    }
                    Err(()) => break 'args,
                },
                _ => {
                    let mut msg =
                        b"No strategy to convert the value given for the argument with key '"
                            .to_vec();
                    msg.extend_from_slice(&key_bytes);
                    msg.extend_from_slice(b"' is available");
                    errors_set_bytes(vm, o, super::U_ILLEGAL_ARGUMENT_ERROR, &msg);
                    break 'args;
                }
            },
            _ => {
                errors_set(
                    vm,
                    o,
                    super::U_ILLEGAL_ARGUMENT_ERROR,
                    "Found unsupported argument type",
                );
                break 'args;
            }
        };
        if vm.exception.is_some() {
            return Zval::Bool(false);
        }
        names.push(name);
        built.push(b);
    }
    if vm.exception.is_some() || icu::u_failure(obj_code(o)) {
        return Zval::Bool(false);
    }
    // Re-fetch the formatter handle after argument conversion in case
    // __toString() called setPattern() and replaced the underlying handle.
    let Some(mf) = mf_of(o) else {
        return Zval::Bool(false);
    };
    let ins: Vec<MsgArg> = built
        .iter()
        .enumerate()
        .map(|(i, b)| {
            let (kind, dbl, i64_, str_, str_len): (i32, f64, i64, *const u16, i32) = match b {
                Built::Str(idx) => (0, 0.0, 0, strs[*idx].as_ptr(), strs[*idx].len() as i32),
                Built::Double(d) => (1, *d, 0, std::ptr::null(), 0),
                Built::Long(l) => (2, 0.0, *l as i64, std::ptr::null(), 0),
                Built::Int64(n) => (3, 0.0, *n, std::ptr::null(), 0),
                Built::Date(m) => (4, *m, 0, std::ptr::null(), 0),
            };
            MsgArg {
                name: names[i].as_ptr(),
                name_len: names[i].len() as i32,
                kind,
                dbl,
                i64_,
                str_,
                str_len,
            }
        })
        .collect();
    let mut status: i32 = U_ZERO_ERROR;
    let need = unsafe {
        icu::phprs_msgfmt_format(
            mf as *mut c_void,
            ins.as_ptr(),
            ins.len() as i32,
            std::ptr::null_mut(),
            0,
            &mut status,
        )
    };
    if icu::u_failure(status) && status != super::U_BUFFER_OVERFLOW_ERROR {
        errors_set(
            vm,
            o,
            status,
            "Call to ICU MessageFormat::format() has failed",
        );
        return Zval::Bool(false);
    }
    status = U_ZERO_ERROR;
    let mut buf = vec![0u16; need.max(0) as usize + 1];
    let n = unsafe {
        icu::phprs_msgfmt_format(
            mf as *mut c_void,
            ins.as_ptr(),
            ins.len() as i32,
            buf.as_mut_ptr(),
            buf.len() as i32,
            &mut status,
        )
    };
    if icu::u_failure(status) {
        errors_set(
            vm,
            o,
            status,
            "Call to ICU MessageFormat::format() has failed",
        );
        return Zval::Bool(false);
    }
    match utf8_res(&buf[..n.max(0) as usize]) {
        Ok(v) => Zval::Str(ZStr::new(v)),
        Err(code) => {
            errors_set(vm, o, code, "Error converting value to UTF-8");
            Zval::Bool(false)
        }
    }
}

fn format(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let base = super::common_base(vm);
    let values = match arg(a, base) {
        Zval::Arr(x) => x,
        _ => return Zval::Null,
    };
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    do_format(vm, &o, &values)
}

fn format_message(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    error_reset(vm);
    let locale = vm.zval_to_bytes_silent(&arg(a, 0));
    let pattern = vm.zval_to_bytes_silent(&arg(a, 1));
    let values = match arg(a, 2) {
        Zval::Arr(x) => x,
        _ => return Zval::Null,
    };
    if !super::check_locale_len(vm, locale.len()) {
        return Zval::Null;
    }
    let spattern = match utf16_res(&pattern) {
        Ok(u) => u,
        Err(_) => {
            error_set(
                vm,
                super::U_ILLEGAL_ARGUMENT_ERROR,
                "error converting pattern to UTF-16",
            );
            return Zval::Bool(false);
        }
    };
    let loc = if locale.is_empty() {
        super::default_locale(&*vm.ext.intl_mut())
    } else {
        String::from_utf8_lossy(&locale).into_owned()
    };
    let Some((o, pe)) = temp_formatter(vm, &loc, &spattern, true) else {
        return Zval::Null;
    };
    let status = obj_code(&o);
    if icu::u_failure(status) {
        if status == icu::U_PATTERN_SYNTAX_ERROR {
            let msg = format!("pattern syntax error ({})", parse_error_string(&pe));
            set_error_code(vm, status);
            set_custom_msg(vm, &msg);
        } else {
            set_error_code(vm, status);
            set_custom_msg(vm, "Creating message formatter failed");
        }
        return Zval::Bool(false);
    }
    do_format(vm, &o, &values)
}

// ---- parse --------------------------------------------------------------------------------

fn do_parse(vm: &mut Vm, o: &ZObj, src: &[u8]) -> Zval {
    let mf = mf_of(o).unwrap_or(std::ptr::null_mut());
    if mf.is_null() {
        return Zval::Bool(false);
    }
    let src16 = match utf16_res(src) {
        Ok(u) => u,
        Err(code) => {
            set_obj(o, code, None);
            check(vm, o, "Converting parse string failed");
            return Zval::Bool(false);
        }
    };
    let mut status: i32 = U_ZERO_ERROR;
    let mut count = 0i32;
    let h = unsafe {
        icu::phprs_msgfmt_parse(
            mf as *mut c_void,
            src16.as_ptr(),
            src16.len() as i32,
            &mut count,
            &mut status,
        )
    };
    if h.is_null() || icu::u_failure(status) {
        unsafe { icu::phprs_msgfmt_parse_free(h) };
        set_obj(o, status, None);
        check(vm, o, "Parsing failed");
        return Zval::Bool(false);
    }
    let mut out = ZArray::new();
    for i in 0..count {
        let kind = unsafe { icu::phprs_msgfmt_val_kind(h, i) };
        let v = match kind {
            // a kDate Formattable holds milliseconds; parse() returns seconds
            0 => Zval::Double(unsafe { icu::phprs_msgfmt_val_double(h, i) } / 1000.0),
            1 => Zval::Double(unsafe { icu::phprs_msgfmt_val_double(h, i) }),
            2 => Zval::Long(unsafe { icu::phprs_msgfmt_val_i64(h, i) }),
            3 => {
                let n = unsafe { icu::phprs_msgfmt_val_i64(h, i) };
                // php: `aInt64 < -ZEND_LONG_MAX`, i.e. only INT64_MIN
                if n == i64::MIN {
                    Zval::Double(n as f64)
                } else {
                    Zval::Long(n)
                }
            }
            4 => {
                let need = unsafe { icu::phprs_msgfmt_val_str(h, i, std::ptr::null_mut(), 0) };
                let mut buf = vec![0u16; need.max(0) as usize + 1];
                let n =
                    unsafe { icu::phprs_msgfmt_val_str(h, i, buf.as_mut_ptr(), buf.len() as i32) };
                match utf8_res(&buf[..n.max(0) as usize]) {
                    Ok(b) => Zval::Str(ZStr::new(b)),
                    Err(code) => {
                        unsafe { icu::phprs_msgfmt_parse_free(h) };
                        set_obj(o, code, None);
                        check(vm, o, "Parsing failed");
                        return Zval::Bool(false);
                    }
                }
            }
            _ => {
                unsafe { icu::phprs_msgfmt_parse_free(h) };
                set_obj(o, super::U_ILLEGAL_ARGUMENT_ERROR, None);
                check(vm, o, "Parsing failed");
                return Zval::Bool(false);
            }
        };
        out.push(v);
    }
    unsafe { icu::phprs_msgfmt_parse_free(h) };
    Zval::arr(out)
}

fn parse(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let base = super::common_base(vm);
    let src = vm.zval_to_bytes_silent(&arg(a, base));
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    do_parse(vm, &o, &src)
}

fn parse_message(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    error_reset(vm);
    let locale = vm.zval_to_bytes_silent(&arg(a, 0));
    let pattern = vm.zval_to_bytes_silent(&arg(a, 1));
    let message = vm.zval_to_bytes_silent(&arg(a, 2));
    if !super::check_locale_len(vm, locale.len()) {
        return Zval::Null;
    }
    let spattern = match utf16_res(&pattern) {
        Ok(u) => u,
        Err(_) => {
            error_set(
                vm,
                super::U_ILLEGAL_ARGUMENT_ERROR,
                "error converting pattern to UTF-16",
            );
            return Zval::Bool(false);
        }
    };
    let loc = if locale.is_empty() {
        super::default_locale(&*vm.ext.intl_mut())
    } else {
        String::from_utf8_lossy(&locale).into_owned()
    };
    let Some((o, _)) = temp_formatter(vm, &loc, &spattern, false) else {
        return Zval::Null;
    };
    if icu::u_failure(obj_code(&o)) {
        check(vm, &o, "Creating message formatter failed");
        return Zval::Bool(false);
    }
    do_parse(vm, &o, &message)
}

// ---- attributes and errors ----------------------------------------------------------------

fn set_pattern(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let base = super::common_base(vm);
    let pattern = vm.zval_to_bytes_silent(&arg(a, base));
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    let mf = mf_of(&o).unwrap_or(std::ptr::null_mut());
    if mf.is_null() {
        return Zval::Bool(false);
    }
    let spattern = match utf16_res(&pattern) {
        Ok(u) => u,
        Err(code) => {
            set_obj(&o, code, None);
            check(vm, &o, "Error converting pattern to UTF-16");
            return Zval::Bool(false);
        }
    };
    let mut pe = icu::UParseError::default();
    let mut status: i32 = U_ZERO_ERROR;
    // Clone the formatter and apply the pattern on the clone so an invalid
    // pattern preserves the previous working formatter and pattern.
    let new_mf = unsafe { icu::umsg_clone(mf, &mut status) };
    if icu::u_success(status) && !new_mf.is_null() {
        unsafe {
            icu::umsg_applyPattern(
                new_mf,
                if spattern.is_empty() {
                    std::ptr::null()
                } else {
                    spattern.as_ptr()
                },
                spattern.len() as i32,
                &mut pe,
                &mut status,
            )
        };
    }
    set_obj(&o, status, None);
    if icu::u_failure(status) {
        if !new_mf.is_null() {
            unsafe { icu::umsg_close(new_mf) };
        }
        set_error_code(vm, status);
        let msg = format!(
            "Error setting symbol value at line {}, offset {}",
            pe.line, pe.offset
        );
        errors_custom_msg(vm, &o, &msg);
        return Zval::Bool(false);
    }
    o.native(|d: &mut MsgFmtData| {
        if !d.mf.is_null() {
            unsafe { icu::umsg_close(d.mf) };
        }
        d.mf = new_mf;
        d.orig_format = Some(pattern.clone());
        if !d.types.is_null() {
            unsafe { icu::phprs_msgfmt_types_free(d.types) };
            d.types = std::ptr::null_mut();
        }
        d.tz_set = false;
    });
    Zval::Bool(true)
}

fn get_pattern(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    match o
        .native(|d: &mut MsgFmtData| d.orig_format.clone())
        .flatten()
    {
        Some(p) => Zval::Str(ZStr::new(p)),
        None => Zval::Bool(false),
    }
}

fn get_locale(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    let mf = mf_of(&o).unwrap_or(std::ptr::null_mut());
    if mf.is_null() {
        return Zval::Null;
    }
    let p = unsafe { icu::umsg_getLocale(mf) };
    if p.is_null() {
        return Zval::from("");
    }
    Zval::from(unsafe { CStr::from_ptr(p) }.to_bytes().to_vec())
}

fn get_error_code(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(o) = super::common_obj(vm, a) else {
        return Zval::Bool(false);
    };
    match o.native(|d: &mut MsgFmtData| d.error.code) {
        Some(c) => Zval::Long(c as i64),
        None => Zval::Bool(false),
    }
}

fn get_error_message(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(o) = super::common_obj(vm, a) else {
        return Zval::Bool(false);
    };
    let (code, msg) = o
        .native(|d: &mut MsgFmtData| (d.error.code, d.error.message.clone()))
        .unwrap_or((0, None));
    let name = icu::error_name(code);
    Zval::from(match msg {
        Some(m) => format!("{m}: {name}"),
        None => name.to_string(),
    })
}

/// `MessageFormatter_object_clone` (msgformat_class.cpp:58).
pub fn clone_data(vm: &mut Vm, o: &ZObj) -> Option<Extra> {
    let mf = mf_of(o)?;
    if mf.is_null() {
        vm.throw_error("Error", "Cannot clone uninitialized MessageFormatter");
        return Some(Extra::None);
    }
    let mut status: i32 = U_ZERO_ERROR;
    let n = unsafe { icu::umsg_clone(mf, &mut status) };
    if icu::u_failure(status) {
        vm.throw_error("Error", "Failed to clone MessageFormatter");
        return Some(Extra::None);
    }
    let (orig_format, tz_set) = o
        .native(|d: &mut MsgFmtData| (d.orig_format.clone(), d.tz_set))
        .unwrap_or((None, false));
    Some(Extra::Native(Box::new(MsgFmtData {
        mf: n,
        error: Default::default(),
        orig_format,
        types: std::ptr::null_mut(),
        tz_set,
    })))
}

pub static MESSAGE_FORMATTER: BuiltinClass = BuiltinClass {
    name: "messageformatter",
    methods: &[
        ("__construct", construct),
        ("create", create_fn),
        ("format", format),
        ("formatmessage", format_message),
        ("parse", parse),
        ("parsemessage", parse_message),
        ("setpattern", set_pattern),
        ("getpattern", get_pattern),
        ("getlocale", get_locale),
        ("geterrorcode", get_error_code),
        ("geterrormessage", get_error_message),
    ],
    create: Some(create),
    no_new: false,
    no_clone: false,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

pub static FUNCS: &[crate::builtins::signatures::Function] = &[
    php_function!("intl", "msgfmt_create" => create_fn(
        php_param!(locale: string),
        php_param!(pattern: string)
    ) -> [crate::types::TypeDecl { mask: 1, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"MessageFormatter"))] }]),
    php_function!("intl", "msgfmt_format" => format(
        php_param!(formatter: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"MessageFormatter"))] }]),
        php_param!(values: array)
    ) -> (false|string)),
    php_function!("intl", "msgfmt_format_message" => format_message(
        php_param!(locale: string),
        php_param!(pattern: string),
        php_param!(values: array)
    ) -> (false|string)),
    php_function!("intl", "msgfmt_parse" => parse(
        php_param!(formatter: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"MessageFormatter"))] }]),
        php_param!(string: string)
    ) -> (false|array)),
    php_function!("intl", "msgfmt_parse_message" => parse_message(
        php_param!(locale: string),
        php_param!(pattern: string),
        php_param!(message: string)
    ) -> (false|array)),
    php_function!("intl", "msgfmt_set_pattern" => set_pattern(
        php_param!(formatter: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"MessageFormatter"))] }]),
        php_param!(pattern: string)
    ) -> bool),
    php_function!("intl", "msgfmt_get_pattern" => get_pattern(
        php_param!(formatter: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"MessageFormatter"))] }])
    ) -> (false|string)),
    php_function!("intl", "msgfmt_get_locale" => get_locale(
        php_param!(formatter: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"MessageFormatter"))] }])
    ) -> string),
    php_function!("intl", "msgfmt_get_error_code" => get_error_code(
        php_param!(formatter: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"MessageFormatter"))] }])
    ) -> int),
    php_function!("intl", "msgfmt_get_error_message" => get_error_message(
        php_param!(formatter: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"MessageFormatter"))] }])
    ) -> string),
];

// Owns native handles/scalars only; no collectable PHP references.
crate::native_leaf!(
    MsgFmtData,
    MsgFmtData {
        mf: _,
        error: _,
        orig_format: _,
        types: _,
        tz_set: _
    }
);
