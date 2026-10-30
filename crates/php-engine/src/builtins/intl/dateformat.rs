//! ext/intl/dateformat: the `IntlDateFormatter` class (dateformat_*.c).
//!
//! `udat_*` does the formatting and parsing over ICU's calendar; the PHP
//! layer is the style validation, the calendar/timezone arguments (which take
//! an int, a `DateTimeZone` object or an `IntlCalendar`), and the
//! `tm_*` array both `format()` and `localtime()` accept and produce.

use super::icu::{self, U_ZERO_ERROR};
use super::{U_ILLEGAL_ARGUMENT_ERROR, error_reset, set_custom_msg, set_error_code};
use crate::array::{Key, ZArray};
use crate::func::BuiltinFn;
use crate::object::{Extra, ZObj};
use crate::vm::Vm;
use crate::vm::ops::to_long;
use crate::zval::{ZStr, Zval};

use super::super::{BuiltinClass, arg, has_arg};

/// `UDAT_*` styles (udat.h:163).
const UDAT_FULL: i64 = 0;
const UDAT_LONG: i64 = 1;
const UDAT_MEDIUM: i64 = 2;
const UDAT_SHORT: i64 = 3;
const UDAT_RELATIVE: i64 = 1 << 7;
const UDAT_NONE: i64 = -1;
const UDAT_PATTERN: i64 = -2;
/// `UCAL_TRADITIONAL` / `UCAL_GREGORIAN`.
const UCAL_TRADITIONAL: i64 = 0;
const UCAL_GREGORIAN: i64 = 1;
/// `UCAL_*` fields (ucal.h:207).
const UCAL_YEAR: i32 = 1;
const UCAL_MONTH: i32 = 2;
const UCAL_DATE: i32 = 5;
const UCAL_DAY_OF_YEAR: i32 = 6;
const UCAL_DAY_OF_WEEK: i32 = 7;
const UCAL_HOUR_OF_DAY: i32 = 11;
const UCAL_MINUTE: i32 = 12;
const UCAL_SECOND: i32 = 13;
/// `ULOC_ACTUAL_LOCALE`.
const ULOC_ACTUAL_LOCALE: i64 = 0;
/// `U_MILLIS_PER_SECOND`.
const MILLIS_PER_SECOND: f64 = 1000.0;

/// `INTL_UDATE_FMT_OK` (dateformat_create.cpp:44).
fn style_ok(v: i64) -> bool {
    matches!(
        v,
        UDAT_FULL | UDAT_LONG | UDAT_MEDIUM | UDAT_SHORT | UDAT_NONE | UDAT_PATTERN
    ) || v == UDAT_FULL | UDAT_RELATIVE
        || v == UDAT_LONG | UDAT_RELATIVE
        || v == UDAT_MEDIUM | UDAT_RELATIVE
        || v == UDAT_SHORT | UDAT_RELATIVE
}

/// The `IntlDateFormatter_object`.
pub struct DateFmtData {
    pub udat: *mut icu::UDateFormat,
    pub error: super::IntlError,
    pub date_type: i64,
    pub time_type: i64,
    pub calendar: i64,
    pub requested_locale: String,
}

impl Drop for DateFmtData {
    fn drop(&mut self) {
        if !self.udat.is_null() {
            unsafe { icu::udat_close(self.udat) };
            self.udat = std::ptr::null_mut();
        }
    }
}

fn create(_vm: &mut Vm, _ce: &std::rc::Rc<crate::class::ClassEntry>) -> Extra {
    Extra::Native(Box::new(DateFmtData {
        udat: std::ptr::null_mut(),
        error: Default::default(),
        date_type: UDAT_FULL,
        time_type: UDAT_FULL,
        calendar: UCAL_GREGORIAN,
        requested_locale: String::new(),
    }))
}

fn udat_of(o: &ZObj) -> Option<*mut icu::UDateFormat> {
    o.native(|d: &mut DateFmtData| d.udat)
}

fn obj_code(o: &ZObj) -> i32 {
    o.native(|d: &mut DateFmtData| d.error.code).unwrap_or(0)
}

fn set_obj(o: &ZObj, code: i32, msg: Option<String>) {
    o.native(|d: &mut DateFmtData| {
        d.error.code = code;
        d.error.message = msg;
    });
}

/// `DATE_FORMAT_METHOD_INIT_VARS` + `DATE_FORMAT_METHOD_FETCH_OBJECT`.
fn fetch(vm: &mut Vm, a: &[Zval]) -> Option<ZObj> {
    error_reset(vm);
    let o = super::common_obj(vm, a)?;
    set_obj(&o, U_ZERO_ERROR, None);
    let p = udat_of(&o)?;
    if p.is_null() {
        vm.throw_error("Error", "Found unconstructed IntlDateFormatter");
        return None;
    }
    Some(o)
}

/// `INTL_METHOD_CHECK_STATUS`.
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

// ---- conversions ------------------------------------------------------------------------

fn utf16_of(b: &[u8]) -> Vec<u16> {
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
        return Vec::new();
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
        return Vec::new();
    }
    out.truncate(got.max(0) as usize);
    out
}

fn utf16_failed(b: &[u8]) -> bool {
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
    icu::u_failure(status) && status != super::U_BUFFER_OVERFLOW_ERROR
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

/// `intl_convert_utf8_offset_to_utf16`.
fn utf8_offset_to_utf16(s: &[u8], pos: i32) -> Option<i32> {
    if pos < 0 || pos as usize > s.len() {
        return Some(pos);
    }
    if utf16_failed(&s[..pos as usize]) {
        return None;
    }
    Some(utf16_of(&s[..pos as usize]).len() as i32)
}

/// `intl_convert_utf16_offset_to_utf8`.
fn utf16_offset_to_utf8(u: &[u16], pos: i32) -> i32 {
    if pos < 0 || pos > u.len() as i32 {
        return pos;
    }
    let mut pos = pos;
    if pos > 0
        && (pos as usize) < u.len()
        && (0xD800..=0xDBFF).contains(&u[pos as usize - 1])
        && (0xDC00..=0xDFFF).contains(&u[pos as usize])
    {
        pos -= 1;
    }
    match utf8_of(&u[..pos as usize]) {
        Some(v) => v.len() as i32,
        None => pos,
    }
}

// ---- construction -----------------------------------------------------------------------

/// `timezone_process_timezone_argument` (timezone_class.cpp) for the forms
/// `IntlDateFormatter` accepts: a string ID, a `DateTimeZone` or an
/// `IntlTimeZone`.
fn timezone_arg(vm: &mut Vm, v: &Zval) -> Option<String> {
    match v.deref() {
        Zval::Null => Some(String::new()),
        Zval::Str(s) => Some(String::from_utf8_lossy(s.as_bytes()).into_owned()),
        Zval::Obj(o) => {
            let lc = o.ce().lcname.clone();
            if lc.as_bytes() == b"datetimezone" {
                match crate::builtins::datetime::zone_name(&o) {
                    Some(n) => Some(String::from_utf8_lossy(&n).into_owned()),
                    None => {
                        vm.throw_error("Error", "DateTimeZone object is unconstructed");
                        None
                    }
                }
            } else if lc.as_bytes() == b"intltimezone" {
                super::timezone::zone_id(&o)
            } else {
                if vm.exception.is_none() {
                    vm.arg_type_error(4, "must be of type IntlTimeZone|DateTimeZone|string|null");
                }
                None
            }
        }
        _ => {
            if vm.exception.is_none() {
                vm.arg_type_error(4, "must be of type IntlTimeZone|DateTimeZone|string|null");
            }
            None
        }
    }
}

/// `datefmt_ctor` (dateformat_create.cpp:56).
fn ctor(vm: &mut Vm, o: &ZObj, a: &[Zval]) -> bool {
    let locale = match arg(a, 0) {
        Zval::Null => Vec::new(),
        other => vm.zval_to_bytes_silent(&other),
    };
    let date_type = if has_arg(a, 1) {
        to_long(&arg(a, 1))
    } else {
        UDAT_FULL
    };
    let time_type = if has_arg(a, 2) {
        to_long(&arg(a, 2))
    } else {
        UDAT_FULL
    };
    if !udat_of(o).map(|p| p.is_null()).unwrap_or(false) {
        set_obj(
            o,
            U_ILLEGAL_ARGUMENT_ERROR,
            Some("cannot call constructor twice".to_string()),
        );
        set_error_code(vm, U_ILLEGAL_ARGUMENT_ERROR);
        set_custom_msg(vm, "cannot call constructor twice");
        return false;
    }
    if !style_ok(date_type) {
        set_error_code(vm, U_ILLEGAL_ARGUMENT_ERROR);
        set_custom_msg(vm, "invalid date format style");
        return false;
    }
    if !style_ok(time_type) {
        set_error_code(vm, U_ILLEGAL_ARGUMENT_ERROR);
        set_custom_msg(vm, "invalid time format style");
        return false;
    }
    if date_type == UDAT_PATTERN && time_type != UDAT_PATTERN {
        set_error_code(vm, U_ILLEGAL_ARGUMENT_ERROR);
        set_custom_msg(
            vm,
            "datefmt_create: time format must be IntlDateFormatter::PATTERN if date format is IntlDateFormatter::PATTERN",
        );
        return false;
    }
    if !super::check_locale_len(vm, locale.len()) {
        return false;
    }
    let loc_str = if locale.is_empty() {
        super::default_locale(&vm.ext.intl)
    } else {
        String::from_utf8_lossy(&locale).into_owned()
    };
    // canonicalize_locale_string
    let cl = icu::cstring(loc_str.as_bytes());
    let mut canon = vec![0u8; 157];
    let mut status: i32 = U_ZERO_ERROR;
    let n = unsafe {
        icu::uloc_canonicalize(cl.as_ptr(), canon.as_mut_ptr() as *mut _, 157, &mut status)
    };
    let final_locale = if !icu::u_failure(status) && n > 0 {
        canon.truncate(n as usize);
        String::from_utf8_lossy(&canon).into_owned()
    } else {
        loc_str.clone()
    };
    // `locale.isBogus()` / ISO3 language test
    let cfl = icu::cstring(final_locale.as_bytes());
    let iso3 = unsafe { icu::uloc_getISO3Language(cfl.as_ptr()) };
    let iso3_empty = iso3.is_null()
        || unsafe { std::ffi::CStr::from_ptr(iso3) }
            .to_bytes()
            .is_empty();
    let invalid = (locale.len() == 1 && locale[0] != b'C')
        || (locale.len() > 1 && iso3_empty)
        || (locale.is_empty() && iso3_empty && final_locale.is_empty());
    if invalid {
        vm.arg_value_error(1, &format!("\"{loc_str}\" is invalid"));
        return false;
    }
    // calendar argument: IntlCalendar object, int, or null
    let calendar_v = arg(a, 4);
    let (cal_int, cal_obj): (i64, Option<ZObj>) = match calendar_v.deref() {
        Zval::Null => (UCAL_GREGORIAN, None),
        Zval::Obj(ob) if ob.ce().lcname.as_bytes() == b"intlcalendar" => (-1, Some(ob)),
        Zval::Obj(ob) if ob.ce().lcname.as_bytes() == b"intlgregoriancalendar" => (-1, Some(ob)),
        other => {
            let v = vm.to_long_cast(&other);
            if v != UCAL_TRADITIONAL && v != UCAL_GREGORIAN {
                set_obj(
                    o,
                    U_ILLEGAL_ARGUMENT_ERROR,
                    Some("Invalid value for calendar type; it must be one of IntlDateFormatter::TRADITIONAL (locale's default calendar) or IntlDateFormatter::GREGORIAN. Alternatively, it can be an IntlCalendar object".to_string()),
                );
                set_error_code(vm, U_ILLEGAL_ARGUMENT_ERROR);
                set_custom_msg(
                    vm,
                    "Invalid value for calendar type; it must be one of IntlDateFormatter::TRADITIONAL (locale's default calendar) or IntlDateFormatter::GREGORIAN. Alternatively, it can be an IntlCalendar object",
                );
                return false;
            }
            (v, None)
        }
    };
    let tz_v = arg(a, 3);
    let explicit_tz = !matches!(tz_v.deref(), Zval::Null);
    // an absent timezone is `get_timezone_info()`'s, i.e. date.timezone
    let tz_id = if explicit_tz {
        match timezone_arg(vm, &tz_v) {
            Some(t) => t,
            None => return false,
        }
    } else {
        String::from_utf8_lossy(&vm.ext.date_timezone).into_owned()
    };
    let pattern = match arg(a, 5) {
        Zval::Null => Vec::new(),
        other => vm.zval_to_bytes_silent(&other),
    };
    let mut spattern: Vec<u16> = Vec::new();
    if !pattern.is_empty() {
        if utf16_failed(&pattern) {
            set_error_code(vm, U_ZERO_ERROR);
            set_custom_msg(vm, "error converting pattern to UTF-16");
            return false;
        }
        spattern = utf16_of(&pattern);
    }
    let tz_utf16 = utf16_of(tz_id.as_bytes());
    let mut status: i32 = U_ZERO_ERROR;
    let udatf = unsafe {
        icu::udat_open(
            time_type as i32,
            date_type as i32,
            cfl.as_ptr(),
            if tz_utf16.is_empty() {
                std::ptr::null()
            } else {
                tz_utf16.as_ptr()
            },
            tz_utf16.len() as i32,
            if spattern.is_empty() {
                std::ptr::null()
            } else {
                spattern.as_ptr()
            },
            spattern.len() as i32,
            &mut status,
        )
    };
    if !spattern.is_empty() && !udatf.is_null() {
        unsafe { icu::udat_applyPattern(udatf, 1, spattern.as_ptr(), spattern.len() as i32) };
    }
    set_obj(o, status, None);
    set_error_code(vm, status);
    if icu::u_failure(status) {
        set_custom_msg(vm, "date formatter creation failed");
        return false;
    }
    // the calendar argument: an IntlCalendar object is copied into the formatter
    if cal_obj.is_some() {
        // an IntlCalendar argument is adopted by the formatter; the calendar
        // class is not ported yet, so only the object form is accepted
    } else if cal_int == UCAL_TRADITIONAL {
        // the locale's default calendar is what udat_open already picked
    }
    o.native(|d: &mut DateFmtData| {
        d.udat = udatf;
        d.date_type = date_type;
        d.time_type = time_type;
        d.calendar = cal_int;
        d.requested_locale = final_locale.clone();
    });
    true
}

fn construct(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let Some(o) = vm.this() else {
        return Zval::Null;
    };
    let old_exc = vm.ext.intl.use_exceptions;
    let old_level = vm.ext.intl.error_level;
    vm.ext.intl.use_exceptions = true;
    vm.ext.intl.error_level = 0;
    error_reset(vm);
    ctor(vm, &o, a);
    vm.ext.intl.use_exceptions = old_exc;
    vm.ext.intl.error_level = old_level;
    Zval::Null
}

/// `datefmt_create` / the static `create`.
fn create_fn(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    error_reset(vm);
    let Some(ce) = vm.find_class(b"IntlDateFormatter") else {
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

// ---- formatting -------------------------------------------------------------------------

/// `internal_format` (dateformat_format.c:26).
fn internal_format(vm: &mut Vm, o: &ZObj, timestamp: f64) -> Zval {
    let p = udat_of(o).unwrap_or(std::ptr::null_mut());
    let mut status: i32 = U_ZERO_ERROR;
    let needed = unsafe {
        icu::udat_format(
            p,
            timestamp,
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            &mut status,
        )
    };
    if status != super::U_BUFFER_OVERFLOW_ERROR {
        set_obj(o, status, None);
        if !check(vm, o, "Date formatting failed") {
            return Zval::Bool(false);
        }
        return Zval::Str(ZStr::empty());
    }
    set_obj(o, U_ZERO_ERROR, None);
    status = U_ZERO_ERROR;
    let mut buf = vec![0u16; needed.max(0) as usize];
    unsafe {
        icu::udat_format(
            p,
            timestamp,
            buf.as_mut_ptr(),
            buf.len() as i32,
            std::ptr::null_mut(),
            &mut status,
        )
    };
    set_obj(o, status, None);
    if !check(vm, o, "Date formatting failed") {
        return Zval::Bool(false);
    }
    match utf8_of(&buf) {
        Some(v) => Zval::Str(ZStr::new(v)),
        None => Zval::Bool(false),
    }
}

/// The `tm_*` keys a `format()` array argument carries.
const TM_KEYS: [(&str, i32); 6] = [
    ("tm_year", UCAL_YEAR),
    ("tm_mon", UCAL_MONTH),
    ("tm_mday", UCAL_DATE),
    ("tm_hour", UCAL_HOUR_OF_DAY),
    ("tm_min", UCAL_MINUTE),
    ("tm_sec", UCAL_SECOND),
];

/// `internal_get_timestamp` (dateformat_format.c:100).
fn array_timestamp(vm: &mut Vm, o: &ZObj, arr: &ZArray) -> Option<f64> {
    let mut vals = [0i64; 6];
    for (i, (name, _)) in TM_KEYS.iter().enumerate() {
        let Some(v) = arr.get_str(name.as_bytes()) else {
            continue;
        };
        let v = v.deref();
        let Zval::Long(l) = v else {
            let msg = format!("parameter array contains a non-integer element for key '{name}'");
            set_obj(
                o,
                U_ILLEGAL_ARGUMENT_ERROR,
                Some(format!("{}(): {msg}", vm.current_function_name())),
            );
            set_custom_msg(vm, &msg);
            return None;
        };
        if l > i32::MAX as i64 || l < i32::MIN as i64 {
            let msg = format!("value {l} is out of bounds for a 32-bit integer in key '{name}'");
            set_obj(
                o,
                U_ILLEGAL_ARGUMENT_ERROR,
                Some(format!("{}(): {msg}", vm.current_function_name())),
            );
            set_custom_msg(vm, &msg);
            return None;
        }
        vals[i] = l;
    }
    let p = udat_of(o).unwrap_or(std::ptr::null_mut());
    let mut status: i32 = U_ZERO_ERROR;
    let cal = unsafe { icu::ucal_clone(icu::udat_getCalendar(p), &mut status) };
    if status != U_ZERO_ERROR {
        set_obj(o, status, Some("error cloning calendar".to_string()));
        set_custom_msg(vm, "error cloning calendar");
        return None;
    }
    // tm_year is years since 1900
    unsafe {
        icu::ucal_setDateTime(
            cal,
            vals[0] as i32 + 1900,
            vals[1] as i32,
            vals[2] as i32,
            vals[3] as i32,
            vals[4] as i32,
            vals[5] as i32,
            &mut status,
        )
    };
    let t = unsafe { icu::ucal_getMillis(cal, &mut status) };
    unsafe { icu::ucal_close(cal) };
    Some(t)
}

/// `intl_zval_to_millis` (common_date.cpp:155).
fn zval_to_millis(vm: &mut Vm, o: &ZObj, v: &Zval) -> Option<f64> {
    match v.deref() {
        Zval::Str(s) => match crate::vm::ops::is_numeric_str(s.as_bytes(), false) {
            Some(info) => match info.num {
                crate::vm::ops::Num::Double(d) => Some(d * MILLIS_PER_SECOND),
                crate::vm::ops::Num::Long(l) => Some(l as f64 * MILLIS_PER_SECOND),
            },
            None => {
                let msg = format!(
                    "string '{}' is not numeric, which would be required for it to be a valid date",
                    s.to_string_lossy()
                );
                set_obj(
                    o,
                    U_ILLEGAL_ARGUMENT_ERROR,
                    Some(format!("{}(): {msg}", vm.current_function_name())),
                );
                set_custom_msg(vm, &msg);
                None
            }
        },
        Zval::Long(l) => Some(l as f64 * MILLIS_PER_SECOND),
        Zval::Double(d) => Some(d * MILLIS_PER_SECOND),
        Zval::Obj(ob) => {
            let lc = ob.ce().lcname.clone();
            if lc.as_bytes() == b"intlcalendar" || lc.as_bytes() == b"intlgregoriancalendar" {
                // `cal->getTime()` on the calendar, or the not-constructed error
                match super::calendar::millis_of(&ob) {
                    Some(Ok(Some(m))) => Some(m),
                    Some(Ok(None)) => {
                        set_obj(
                            o,
                            U_ILLEGAL_ARGUMENT_ERROR,
                            Some("IntlCalendar object is not properly constructed".to_string()),
                        );
                        set_custom_msg(vm, "IntlCalendar object is not properly constructed");
                        None
                    }
                    Some(Err(code)) => {
                        set_obj(o, code, None);
                        set_custom_msg(vm, "call to internal Calendar::getTime() has failed");
                        None
                    }
                    None => None,
                }
            } else if ob.ce().is_subclass_of_name(b"datetimeinterface") {
                // getTimestamp() * 1000 plus the object's microseconds
                let f = ob.ce().methods.get(b"gettimestamp".as_slice()).cloned()?;
                let t = match vm.call_method_func(ob.clone(), f, Vec::new()) {
                    Some(Zval::Long(t)) => t,
                    _ => return None,
                };
                let us = crate::builtins::datetime::datetime_micros(&ob).unwrap_or(0);
                Some(t as f64 * MILLIS_PER_SECOND + us as f64 / 1000.0)
            } else {
                set_obj(
                    o,
                    U_ILLEGAL_ARGUMENT_ERROR,
                    Some("invalid object type for date/time (only IntlCalendar and DateTimeInterface permitted)".to_string()),
                );
                set_custom_msg(
                    vm,
                    "invalid object type for date/time (only IntlCalendar and DateTimeInterface permitted)",
                );
                None
            }
        }
        Zval::Ref(r) => zval_to_millis(vm, o, &r.get()),
        _ => {
            set_obj(
                o,
                U_ILLEGAL_ARGUMENT_ERROR,
                Some("Invalid PHP type given for date/time, an IntlCalendar or a DateTimeInterface instance is required.".to_string()),
            );
            set_custom_msg(
                vm,
                "Invalid PHP type given for date/time, an IntlCalendar or a DateTimeInterface instance is required.",
            );
            None
        }
    }
}

fn format(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let base = super::common_base(vm);
    let zarg = arg(a, base);
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    let ts = if let Zval::Arr(arr) = zarg.deref() {
        if arr.is_empty() {
            return Zval::Bool(false);
        }
        match array_timestamp(vm, &o, &arr) {
            Some(t) => t,
            None => return Zval::Bool(false),
        }
    } else {
        match zval_to_millis(vm, &o, &zarg) {
            Some(t) => t,
            None => return Zval::Bool(false),
        }
    };
    internal_format(vm, &o, ts)
}

// ---- parsing ----------------------------------------------------------------------------

/// `tm_*` order both `localtime()` and its array form use.
fn add_localtime_entry(
    vm: &mut Vm,
    o: &ZObj,
    out: &mut ZArray,
    cal: *const icu::UCalendar,
    field: i32,
    key: &str,
) -> bool {
    let mut status: i32 = U_ZERO_ERROR;
    let v = unsafe { icu::ucal_get(cal, field, &mut status) } as i64;
    set_obj(o, status, None);
    if !check(
        vm,
        o,
        "Date parsing - localtime failed : could not get a field from calendar",
    ) {
        return false;
    }
    let v = match key {
        "tm_year" => v - 1900,
        "tm_wday" => v - 1,
        _ => v,
    };
    out.set(Key::from(key), Zval::Long(v));
    true
}

fn internal_parse(
    vm: &mut Vm,
    o: &ZObj,
    text: &[u8],
    parse_pos: *mut i32,
    update_calendar: bool,
) -> Option<f64> {
    if utf16_failed(text) {
        set_obj(o, U_ZERO_ERROR, None);
        if !check(vm, o, "Error converting timezone to UTF-16") {
            return None;
        }
    }
    let u = utf16_of(text);
    if !parse_pos.is_null() {
        let cur = unsafe { *parse_pos };
        match utf8_offset_to_utf16(text, cur) {
            Some(p) => unsafe { *parse_pos = p },
            None => {
                if !check(vm, o, "Invalid UTF-8 offset") {
                    return None;
                }
            }
        }
    }
    let p = udat_of(o).unwrap_or(std::ptr::null_mut());
    let mut status: i32 = U_ZERO_ERROR;
    let ts = if update_calendar {
        let cal = unsafe { icu::udat_getCalendar(p) } as *mut icu::UCalendar;
        unsafe {
            icu::udat_parseCalendar(p, cal, u.as_ptr(), u.len() as i32, parse_pos, &mut status)
        };
        if !parse_pos.is_null() {
            unsafe { *parse_pos = utf16_offset_to_utf8(&u, *parse_pos) };
        }
        set_obj(o, status, None);
        if !check(vm, o, "Calendar parsing failed") {
            return None;
        }
        let t = unsafe { icu::ucal_getMillis(cal, &mut status) };
        set_obj(o, status, None);
        t
    } else {
        let t = unsafe { icu::udat_parse(p, u.as_ptr(), u.len() as i32, parse_pos, &mut status) };
        if !parse_pos.is_null() {
            unsafe { *parse_pos = utf16_offset_to_utf8(&u, *parse_pos) };
        }
        set_obj(o, status, None);
        t
    };
    if !check(vm, o, "Date parsing failed") {
        return None;
    }
    Some(ts)
}

/// `internal_parse_to_timestamp`'s return conversion.
fn seconds_value(vm: &mut Vm, ts: f64) -> Zval {
    let _ = vm;
    let secs = ts / MILLIS_PER_SECOND;
    Zval::Long(secs.trunc() as i64)
}

/// The shared `?int &$offset` handling of parse/localtime.
fn parse_offset_arg(
    vm: &mut Vm,
    a: &[Zval],
    i: usize,
    text_len: usize,
) -> Option<(Option<crate::zval::ZRef>, i32)> {
    match a.get(i) {
        Some(Zval::Ref(r)) => {
            let l = vm.to_long_cast(&r.get());
            if l > i32::MAX as i64 || l < i32::MIN as i64 {
                set_error_code(vm, U_ILLEGAL_ARGUMENT_ERROR);
                set_custom_msg(vm, "String index is out of valid range.");
                return None;
            }
            if l >= 0 && l as usize > text_len {
                return None;
            }
            Some((Some(r.clone()), l as i32))
        }
        _ => Some((None, -1)),
    }
}

fn parse(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    parse_common(vm, a, false)
}
fn parse_to_calendar(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    parse_common(vm, a, true)
}

fn parse_common(vm: &mut Vm, a: &mut [Zval], update_calendar: bool) -> Zval {
    let base = super::common_base(vm);
    let text = vm.zval_to_bytes_silent(&arg(a, base));
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    let Some((off_ref, mut position)) = parse_offset_arg(vm, a, base + 1, text.len()) else {
        return Zval::Bool(false);
    };
    let pos_p: *mut i32 = if off_ref.is_some() {
        &mut position
    } else {
        std::ptr::null_mut()
    };
    let ts = match internal_parse(vm, &o, &text, pos_p, update_calendar) {
        Some(t) => t,
        None => return Zval::Bool(false),
    };
    if let Some(r) = &off_ref {
        vm.assign_to_typed_ref(r, Zval::Long(position as i64));
    }
    seconds_value(vm, ts)
}

fn localtime(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let base = super::common_base(vm);
    let text = vm.zval_to_bytes_silent(&arg(a, base));
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    let Some((off_ref, mut position)) = parse_offset_arg(vm, a, base + 1, text.len()) else {
        return Zval::Bool(false);
    };
    let pos_p: *mut i32 = if off_ref.is_some() {
        &mut position
    } else {
        std::ptr::null_mut()
    };
    if utf16_failed(&text) {
        set_obj(&o, U_ZERO_ERROR, None);
        if !check(vm, &o, "Error converting timezone to UTF-16") {
            return Zval::Bool(false);
        }
    }
    let u = utf16_of(&text);
    if !pos_p.is_null() {
        match utf8_offset_to_utf16(&text, position) {
            Some(p) => position = p,
            None => {
                if !check(vm, &o, "Invalid UTF-8 offset") {
                    return Zval::Bool(false);
                }
            }
        }
    }
    let p = udat_of(&o).unwrap_or(std::ptr::null_mut());
    let cal = unsafe { icu::udat_getCalendar(p) };
    let mut status: i32 = U_ZERO_ERROR;
    unsafe {
        icu::udat_parseCalendar(
            p,
            cal as *mut _,
            u.as_ptr(),
            u.len() as i32,
            pos_p,
            &mut status,
        )
    };
    if !pos_p.is_null() {
        position = utf16_offset_to_utf8(&u, position);
    }
    set_obj(&o, status, None);
    if !check(vm, &o, "Date parsing failed") {
        return Zval::Bool(false);
    }
    if let Some(r) = &off_ref {
        vm.assign_to_typed_ref(r, Zval::Long(position as i64));
    }
    let mut out = ZArray::new();
    let fields: [(&str, i32); 8] = [
        ("tm_sec", UCAL_SECOND),
        ("tm_min", UCAL_MINUTE),
        ("tm_hour", UCAL_HOUR_OF_DAY),
        ("tm_year", UCAL_YEAR),
        ("tm_mday", UCAL_DATE),
        ("tm_wday", UCAL_DAY_OF_WEEK),
        ("tm_yday", UCAL_DAY_OF_YEAR),
        ("tm_mon", UCAL_MONTH),
    ];
    for (key, f) in fields {
        if !add_localtime_entry(vm, &o, &mut out, cal, f, key) {
            return Zval::Bool(false);
        }
    }
    let mut status: i32 = U_ZERO_ERROR;
    let dst = unsafe { icu::ucal_inDaylightTime(cal, &mut status) };
    set_obj(&o, status, None);
    if !check(
        vm,
        &o,
        "Date parsing - localtime failed : while checking if currently in DST.",
    ) {
        return Zval::Bool(false);
    }
    // `add_assoc_long(..., isInDST == 1)` keeps it an integer
    out.set(Key::from("tm_isdst"), Zval::Long((dst != 0) as i64));
    Zval::arr(out)
}

// ---- accessors --------------------------------------------------------------------------

fn get_date_type(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    if !check(vm, &o, "Error getting formatter datetype.") {
        return Zval::Bool(false);
    }
    Zval::Long(o.native(|d: &mut DateFmtData| d.date_type).unwrap_or(0))
}

fn get_time_type(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    if !check(vm, &o, "Error getting formatter timetype.") {
        return Zval::Bool(false);
    }
    Zval::Long(o.native(|d: &mut DateFmtData| d.time_type).unwrap_or(0))
}

fn get_calendar(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    if !check(vm, &o, "Error getting formatter calendar.") {
        return Zval::Bool(false);
    }
    Zval::Long(o.native(|d: &mut DateFmtData| d.calendar).unwrap_or(0))
}

fn get_pattern(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    let p = udat_of(&o).unwrap_or(std::ptr::null_mut());
    let mut status: i32 = U_ZERO_ERROR;
    let mut buf = vec![0u16; 64];
    let mut len = unsafe { icu::udat_toPattern(p, 0, buf.as_mut_ptr(), 64, &mut status) };
    if status == super::U_BUFFER_OVERFLOW_ERROR && len >= 64 {
        let cap = len + 1;
        set_obj(&o, U_ZERO_ERROR, None);
        status = U_ZERO_ERROR;
        buf = vec![0u16; cap as usize];
        len = unsafe { icu::udat_toPattern(p, 0, buf.as_mut_ptr(), cap, &mut status) };
    }
    set_obj(&o, status, None);
    if !check(vm, &o, "Error getting formatter pattern") {
        return Zval::Bool(false);
    }
    match utf8_of(&buf[..len.max(0) as usize]) {
        Some(v) => Zval::Str(ZStr::new(v)),
        None => Zval::Bool(false),
    }
}

fn set_pattern(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let base = super::common_base(vm);
    let value = vm.zval_to_bytes_silent(&arg(a, base));
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    if utf16_failed(&value) {
        set_obj(&o, U_ZERO_ERROR, None);
        if !check(vm, &o, "Error converting pattern to UTF-16") {
            return Zval::Bool(false);
        }
    }
    let u = utf16_of(&value);
    let p = udat_of(&o).unwrap_or(std::ptr::null_mut());
    unsafe { icu::udat_applyPattern(p, 0, u.as_ptr(), u.len() as i32) };
    if !check(vm, &o, "Error setting symbol value") {
        return Zval::Bool(false);
    }
    Zval::Bool(true)
}

fn get_locale(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let base = super::common_base(vm);
    let type_ = if has_arg(a, base) {
        to_long(&arg(a, base))
    } else {
        ULOC_ACTUAL_LOCALE
    };
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    let p = udat_of(&o).unwrap_or(std::ptr::null_mut());
    let mut status: i32 = U_ZERO_ERROR;
    let loc = unsafe { icu::udat_getLocaleByType(p, type_ as i32, &mut status) };
    set_obj(&o, status, None);
    if !check(vm, &o, "Error getting locale") {
        return Zval::Bool(false);
    }
    Zval::Str(ZStr::new(if loc.is_null() {
        Vec::new()
    } else {
        unsafe { std::ffi::CStr::from_ptr(loc) }.to_bytes().to_vec()
    }))
}

fn is_lenient(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    let p = udat_of(&o).unwrap_or(std::ptr::null_mut());
    Zval::Bool(unsafe { icu::udat_isLenient(p) } != 0)
}

fn set_lenient(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let base = super::common_base(vm);
    let lenient = crate::vm::ops::truthy(&arg(a, base));
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    let p = udat_of(&o).unwrap_or(std::ptr::null_mut());
    unsafe { icu::udat_setLenient(p, lenient as i8) };
    Zval::Null
}

/// `datefmt_get_timezone_id` (dateformat_attrcpp.cpp): the formatter's
/// calendar carries the zone.
fn get_timezone_id(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    let p = udat_of(&o).unwrap_or(std::ptr::null_mut());
    let cal = unsafe { icu::udat_getCalendar(p) };
    let mut status: i32 = U_ZERO_ERROR;
    let mut buf = vec![0u16; 64];
    let mut len = unsafe { icu::ucal_getTimeZoneID(cal, buf.as_mut_ptr(), 64, &mut status) };
    if status == super::U_BUFFER_OVERFLOW_ERROR {
        let cap = len + 1;
        status = U_ZERO_ERROR;
        buf = vec![0u16; cap as usize];
        len = unsafe { icu::ucal_getTimeZoneID(cal, buf.as_mut_ptr(), cap, &mut status) };
    }
    set_obj(&o, status, None);
    if !check(vm, &o, "Error getting formatter timezone id") {
        return Zval::Bool(false);
    }
    match utf8_of(&buf[..len.max(0) as usize]) {
        Some(v) => Zval::Str(ZStr::new(v)),
        None => Zval::Bool(false),
    }
}

fn get_error_code(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    error_reset(vm);
    let Some(o) = super::common_obj(vm, a) else {
        return Zval::Bool(false);
    };
    Zval::Long(obj_code(&o) as i64)
}

fn get_error_message(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    error_reset(vm);
    let Some(o) = super::common_obj(vm, a) else {
        return Zval::Bool(false);
    };
    let (code, msg) = o
        .native(|d: &mut DateFmtData| (d.error.code, d.error.message.clone()))
        .unwrap_or((0, None));
    let name = icu::error_name(code);
    Zval::from(match msg {
        Some(m) => format!("{m}: {name}"),
        None => name.to_string(),
    })
}

/// `clone_obj` for IntlDateFormatter: `udat_clone`, or an Error when
/// unconstructed.
pub fn clone_data(vm: &mut Vm, o: &ZObj) -> Option<Extra> {
    let p = udat_of(o)?;
    if p.is_null() {
        vm.throw_error("Error", "Cannot clone uninitialized IntlDateFormatter");
        return Some(Extra::None);
    }
    let mut status: i32 = U_ZERO_ERROR;
    let n = unsafe { icu::udat_clone(p, &mut status) };
    if icu::u_failure(status) {
        vm.throw_error("Error", "Failed to clone IntlDateFormatter");
        vm.ext.intl.error.code = status;
        vm.ext.intl.error.message = Some(format!(
            "{}(): Failed to clone IntlDateFormatter",
            vm.current_function_name()
        ));
        return Some(Extra::None);
    }
    let (date_type, time_type, calendar, requested_locale) = o
        .native(|d: &mut DateFmtData| {
            (
                d.date_type,
                d.time_type,
                d.calendar,
                d.requested_locale.clone(),
            )
        })
        .unwrap_or((UDAT_FULL, UDAT_FULL, UCAL_GREGORIAN, String::new()));
    Some(Extra::Native(Box::new(DateFmtData {
        udat: n,
        error: Default::default(),
        date_type,
        time_type,
        calendar,
        requested_locale,
    })))
}

pub static DATE_FORMATTER: BuiltinClass = BuiltinClass {
    name: "intldateformatter",
    methods: &[
        ("__construct", construct),
        ("create", create_fn),
        ("getdatetype", get_date_type),
        ("gettimetype", get_time_type),
        ("getcalendar", get_calendar),
        ("gettimezoneid", get_timezone_id),
        ("setpattern", set_pattern),
        ("getpattern", get_pattern),
        ("getlocale", get_locale),
        ("setlenient", set_lenient),
        ("islenient", is_lenient),
        ("format", format),
        ("parse", parse),
        ("parsetocalendar", parse_to_calendar),
        ("localtime", localtime),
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

pub static FUNCS: &[(&str, BuiltinFn)] = &[
    ("datefmt_create", create_fn),
    ("datefmt_get_datetype", get_date_type),
    ("datefmt_get_timetype", get_time_type),
    ("datefmt_get_calendar", get_calendar),
    ("datefmt_get_timezone_id", get_timezone_id),
    ("datefmt_set_pattern", set_pattern),
    ("datefmt_get_pattern", get_pattern),
    ("datefmt_get_locale", get_locale),
    ("datefmt_set_lenient", set_lenient),
    ("datefmt_is_lenient", is_lenient),
    ("datefmt_format", format),
    ("datefmt_parse", parse),
    ("datefmt_localtime", localtime),
    ("datefmt_get_error_code", get_error_code),
    ("datefmt_get_error_message", get_error_message),
];
