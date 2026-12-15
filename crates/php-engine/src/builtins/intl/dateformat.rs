//! ext/intl/dateformat: the `IntlDateFormatter` class (dateformat_*.c).
//!
//! `udat_*` does the formatting and parsing over ICU's calendar; the PHP
//! layer is the style validation, the calendar/timezone arguments (which take
//! an int, a `DateTimeZone` object or an `IntlCalendar`), and the
//! `tm_*` array both `format()` and `localtime()` accept and produce.

use super::icu::{self, U_ZERO_ERROR};
use super::{U_ILLEGAL_ARGUMENT_ERROR, error_reset, set_custom_msg, set_error_code};
use crate::args::Arguments as CallArgs;
use crate::array::{Key, ZArray};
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

/// `valid_styles` (dateformat_format_object.cpp:42): `INTL_UDATE_FMT_OK`
/// without `UDAT_PATTERN`.
fn object_style_ok(v: i64) -> bool {
    style_ok(v) && v != UDAT_PATTERN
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
fn fetch(vm: &mut Vm, a: &CallArgs) -> Option<ZObj> {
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
    if icu::u_failure(code) {
        set_error_code(vm, code);
        let full = format!("{}(): {msg}", vm.current_function_name());
        set_obj(o, code, Some(full));
        set_custom_msg(vm, msg);
        return false;
    }
    true
}

/// `intl_errors_set(err, ...)`: the object's error and the global one.
fn errors_set(vm: &mut Vm, o: &ZObj, code: i32, msg: &str) {
    set_obj(
        o,
        code,
        Some(format!("{}(): {msg}", vm.current_function_name())),
    );
    set_error_code(vm, code);
    set_custom_msg(vm, msg);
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

/// `intl_convert_utf8_offset_to_utf16`: `Err(status)` leaves the caller's
/// error code set, which `INTL_METHOD_CHECK_STATUS` turns into the failure.
fn utf8_offset_to_utf16(s: &[u8], pos: i32) -> Result<i32, i32> {
    if pos < 0 || pos as usize > s.len() {
        return Ok(pos);
    }
    let mut status: i32 = U_ZERO_ERROR;
    let mut len = 0i32;
    unsafe {
        icu::u_strFromUTF8(
            std::ptr::null_mut(),
            0,
            &mut len,
            s.as_ptr() as *const _,
            pos,
            &mut status,
        );
    }
    if status != super::U_BUFFER_OVERFLOW_ERROR && icu::u_failure(status) {
        return Err(status);
    }
    Ok(len)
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

/// `timezone_process_timezone_argument` (timezone_class.cpp:123) for the forms
/// `IntlDateFormatter` accepts: a string ID, a `DateTimeZone` or an
/// `IntlTimeZone`. `dfo` receives the errors a `DateTimeZone`-derived id
/// raises; a bad plain string id throws `IntlException` (that helper always
/// throws, whatever `intl.use_exceptions` says).
fn timezone_arg(vm: &mut Vm, v: &Zval, dfo: &ZObj, argno: usize) -> Option<String> {
    let throw_exc = |vm: &mut Vm, msg: &str| {
        let full = format!("{}(): {msg}", vm.current_function_name());
        vm.throw_error("IntlException", &full);
    };
    let id: Vec<u8> = match v.deref() {
        Zval::Null => vm.ext.date_timezone.clone(),
        Zval::Str(s) => s.as_bytes().to_vec(),
        Zval::Obj(o) => {
            let ce = o.ce();
            if ce.is_subclass_of_name(b"intltimezone") {
                if !super::timezone::is_constructed(&o) {
                    throw_exc(vm, "passed IntlTimeZone is not properly constructed");
                    return None;
                }
                super::timezone::zone_id(&o)?.into_bytes()
            } else if ce.is_subclass_of_name(b"datetimezone") {
                match crate::builtins::datetime::zone_parts(&o) {
                    Some((kind, name, offset)) => {
                        if kind == super::calendar::TIMELIB_ZONETYPE_OFFSET {
                            super::calendar::offset_zone_id(vm, offset, Some(dfo))?
                        } else {
                            name
                        }
                    }
                    // an unconstructed DateTimeZone has a NULL name in C
                    None => b"(null)".to_vec(),
                }
            } else {
                throw_exc(
                    vm,
                    &format!(
                        "Object of class {} could not be converted to string",
                        String::from_utf8_lossy(ce.name.as_bytes())
                    ),
                );
                return None;
            }
        }
        other => {
            vm.arg_type_error(
                argno,
                &format!(
                    "must be of type object|string|null, {} given",
                    other.value_name()
                ),
            );
            return None;
        }
    };
    // intl_stringFromChar: objects were converted by their own path above
    if !matches!(v.deref(), Zval::Obj(_)) && utf16_failed(&id) {
        throw_exc(vm, "Time zone identifier given is not a valid UTF-8 string");
        return None;
    }
    if !super::calendar::zone_known(&super::timezone::utf16_of(&id)) {
        let id = String::from_utf8_lossy(&id).into_owned();
        // `timezone_convert_datetimezone` reports ext/date's own ids
        if matches!(v.deref(), Zval::Obj(_)) {
            errors_set(
                vm,
                dfo,
                U_ILLEGAL_ARGUMENT_ERROR,
                &format!("time zone id '{id}' extracted from ext/date DateTimeZone not recognized"),
            );
        } else {
            throw_exc(vm, &format!("No such time zone: \"{id}\""));
        }
        return None;
    }
    Some(String::from_utf8_lossy(&id).into_owned())
}

/// `datefmt_ctor` (dateformat_create.cpp:56).
fn ctor(vm: &mut Vm, o: &ZObj, a: &CallArgs) -> bool {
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
        super::default_locale(&*vm.ext.intl_mut())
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
        Zval::Obj(ob) if ob.ce().is_subclass_of_name(b"intlcalendar") => (-1, Some(ob)),
        Zval::Obj(_) | Zval::Arr(_) => {
            vm.arg_type_error(
                5,
                &format!(
                    "must be of type IntlCalendar|int|null, {} given",
                    calendar_v.deref().value_name()
                ),
            );
            return false;
        }
        other => {
            let v = vm.to_long_cast(&other);
            if v != UCAL_TRADITIONAL && v != UCAL_GREGORIAN {
                errors_set(
                    vm,
                    o,
                    U_ILLEGAL_ARGUMENT_ERROR,
                    "Invalid value for calendar type; it must be one of IntlDateFormatter::TRADITIONAL (locale's default calendar) or IntlDateFormatter::GREGORIAN. Alternatively, it can be an IntlCalendar object",
                );
                return false;
            }
            (v, None)
        }
    };
    let tz_v = arg(a, 3);
    let explicit_tz = !matches!(tz_v.deref(), Zval::Null);
    // a calendar object brings its own zone through `setCalendar`; otherwise
    // the zone is `get_timezone_info()`'s, i.e. date.timezone
    let tz_id: Option<String> = if explicit_tz {
        match timezone_arg(vm, &tz_v, o, 4) {
            Some(t) => Some(t),
            None => return false,
        }
    } else if cal_obj.is_some() {
        None
    } else {
        Some(String::from_utf8_lossy(&vm.ext.date_timezone).into_owned())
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
    let tz_utf16 = tz_id.as_deref().map(|t| utf16_of(t.as_bytes()));
    let mut status: i32 = U_ZERO_ERROR;
    let udatf = unsafe {
        icu::udat_open(
            time_type as i32,
            date_type as i32,
            cfl.as_ptr(),
            tz_utf16.as_ref().map_or(std::ptr::null(), |t| t.as_ptr()),
            tz_utf16.as_ref().map_or(0, |t| t.len() as i32),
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
    // `datefmt_process_calendar_arg` + `setCalendar` then `adoptTimeZone`
    let (cal, owned) = match &cal_obj {
        Some(ob) => match super::calendar::cal_of(ob) {
            Some(c) if !c.is_null() => (c, false),
            _ => {
                errors_set(
                    vm,
                    o,
                    U_ILLEGAL_ARGUMENT_ERROR,
                    "Found unconstructed IntlCalendar object",
                );
                unsafe { icu::udat_close(udatf) };
                return false;
            }
        },
        None => {
            let mut st: i32 = U_ZERO_ERROR;
            let c = unsafe {
                icu::ucal_open(
                    std::ptr::null(),
                    0,
                    cfl.as_ptr(),
                    if cal_int == UCAL_TRADITIONAL { 0 } else { 1 },
                    &mut st,
                )
            };
            if c.is_null() || icu::u_failure(st) {
                errors_set(
                    vm,
                    o,
                    U_ILLEGAL_ARGUMENT_ERROR,
                    "Failure instantiating calendar",
                );
                unsafe { icu::udat_close(udatf) };
                return false;
            }
            (c, true)
        }
    };
    unsafe { icu::udat_setCalendar(udatf, cal) };
    if owned {
        unsafe { icu::ucal_close(cal) };
    }
    if let Some(utf16) = &tz_utf16 {
        unsafe { icu::phprs_udat_set_time_zone(udatf, utf16.as_ptr(), utf16.len() as i32) };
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

/// `datefmt_create` / the static `create`.
fn create_fn(vm: &mut Vm, a: &mut CallArgs) -> Zval {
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
            errors_set(vm, o, U_ILLEGAL_ARGUMENT_ERROR, &msg);
            return None;
        };
        if l > i32::MAX as i64 || l < i32::MIN as i64 {
            let msg = format!("value {l} is out of bounds for a 32-bit integer in key '{name}'");
            errors_set(vm, o, U_ILLEGAL_ARGUMENT_ERROR, &msg);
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

/// Why `millis_from_zval` failed. `Silent` means a nested call threw and
/// already set its own error, as `intl_datetime_decompose` returning FAILURE.
pub(crate) enum MillisErr {
    Silent,
    Set(i32, String),
}

/// `intl_zval_to_millis` (common_date.cpp:155), without the error reporting:
/// msgformat's kDate path replaces the message with its own before surfacing it.
pub(crate) fn millis_from_zval(vm: &mut Vm, v: &Zval) -> Result<f64, MillisErr> {
    match v.deref() {
        Zval::Str(s) => match crate::vm::ops::is_numeric_str(s.as_bytes(), false) {
            Some(info) => Ok(match info.num {
                crate::vm::ops::Num::Double(d) => d * MILLIS_PER_SECOND,
                crate::vm::ops::Num::Long(l) => l as f64 * MILLIS_PER_SECOND,
            }),
            None => Err(MillisErr::Set(
                U_ILLEGAL_ARGUMENT_ERROR,
                format!(
                    "string '{}' is not numeric, which would be required for it to be a valid date",
                    s.to_string_lossy()
                ),
            )),
        },
        Zval::Long(l) => Ok(l as f64 * MILLIS_PER_SECOND),
        Zval::Double(d) => Ok(d * MILLIS_PER_SECOND),
        Zval::Obj(ob) => {
            let lc = ob.ce().lcname.clone();
            if lc.as_bytes() == b"intlcalendar" || lc.as_bytes() == b"intlgregoriancalendar" {
                // `cal->getTime()` on the calendar, or the not-constructed error
                match super::calendar::millis_of(&ob) {
                    Some(Ok(Some(m))) => Ok(m),
                    Some(Ok(None)) => Err(MillisErr::Set(
                        U_ILLEGAL_ARGUMENT_ERROR,
                        "IntlCalendar object is not properly constructed".to_string(),
                    )),
                    Some(Err(code)) => Err(MillisErr::Set(
                        code,
                        "call to internal Calendar::getTime() has failed".to_string(),
                    )),
                    None => Err(MillisErr::Silent),
                }
            } else if ob.ce().is_subclass_of_name(b"datetimeinterface") {
                // getTimestamp() * 1000 plus the object's microseconds
                let Some(f) = ob.ce().methods.get(b"gettimestamp".as_slice()).cloned() else {
                    return Err(MillisErr::Silent);
                };
                let t = match vm.call_method_func(ob.clone(), f, Vec::new()) {
                    Some(Zval::Long(t)) => t,
                    _ => return Err(MillisErr::Silent),
                };
                if crate::builtins::datetime::datetime_zone_parts(&ob).is_none() {
                    return Err(MillisErr::Set(
                        U_ILLEGAL_ARGUMENT_ERROR,
                        format!(
                            "the {} object is not properly initialized",
                            ob.ce().name.to_string_lossy()
                        ),
                    ));
                }
                let us = crate::builtins::datetime::datetime_micros(&ob).unwrap_or(0);
                Ok(t as f64 * MILLIS_PER_SECOND + us as f64 / 1000.0)
            } else {
                Err(MillisErr::Set(
                    U_ILLEGAL_ARGUMENT_ERROR,
                    "invalid object type for date/time (only IntlCalendar and DateTimeInterface permitted)"
                        .to_string(),
                ))
            }
        }
        Zval::Ref(r) => millis_from_zval(vm, &r.get()),
        _ => Err(MillisErr::Set(
            U_ILLEGAL_ARGUMENT_ERROR,
            "Invalid PHP type given for date/time, an IntlCalendar or a DateTimeInterface instance is required."
                .to_string(),
        )),
    }
}

fn zval_to_millis(vm: &mut Vm, o: &ZObj, v: &Zval) -> Option<f64> {
    match millis_from_zval(vm, v) {
        Ok(m) => Some(m),
        Err(MillisErr::Set(code, msg)) => {
            errors_set(vm, o, code, &msg);
            None
        }
        Err(MillisErr::Silent) => None,
    }
}

fn format(vm: &mut Vm, a: &mut CallArgs) -> Zval {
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
            Ok(p) => unsafe { *parse_pos = p },
            Err(code) => {
                set_obj(o, code, None);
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

/// `zval_try_get_long`: `None` where Zend sets `failed`.
fn try_long(vm: &mut Vm, v: &Zval) -> Option<i64> {
    match v {
        Zval::Str(s) if crate::vm::ops::is_numeric_str(s.as_bytes(), true).is_none() => None,
        Zval::Arr(_) | Zval::Resource(_) | Zval::Obj(_) => None,
        _ => Some(vm.to_long_cast(v)),
    }
}

/// The shared `?int &$offset` handling of parse/localtime. parseToCalendar
/// reads it with `zval_try_get_long`, so a bad type is a TypeError there.
fn parse_offset_arg(
    vm: &mut Vm,
    a: &CallArgs,
    i: usize,
    text_len: usize,
    strict: bool,
) -> Option<(Option<crate::zval::ZRef>, i32)> {
    match a.get(i).as_deref() {
        Some(Zval::Ref(r)) => {
            let val = r.get();
            let l = if strict {
                match try_long(vm, &val) {
                    Some(l) => l,
                    None => {
                        vm.arg_type_error(
                            i + 1,
                            &format!("must be of type int, {} given", val.value_name()),
                        );
                        return None;
                    }
                }
            } else {
                vm.to_long_cast(&val)
            };
            if l > i32::MAX as i64 || l < i32::MIN as i64 {
                set_error_code(vm, U_ILLEGAL_ARGUMENT_ERROR);
                set_custom_msg(vm, "String index is out of valid range.");
                return None;
            }
            if !(strict && l == -1) && (l < 0 || l as usize > text_len) {
                return None;
            }
            Some((Some(r.clone()), l as i32))
        }
        _ => Some((None, -1)),
    }
}

fn parse(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    parse_common(vm, a, false)
}
fn parse_to_calendar(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    parse_common(vm, a, true)
}

fn parse_common(vm: &mut Vm, a: &mut CallArgs, update_calendar: bool) -> Zval {
    let base = super::common_base(vm);
    let text = vm.zval_to_bytes_silent(&arg(a, base));
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    let Some((off_ref, mut position)) =
        parse_offset_arg(vm, a, base + 1, text.len(), update_calendar)
    else {
        return Zval::Bool(false);
    };
    let pos_p: *mut i32 = if off_ref.is_some() {
        &mut position
    } else {
        std::ptr::null_mut()
    };
    let ts = internal_parse(vm, &o, &text, pos_p, update_calendar);
    if let Some(r) = &off_ref {
        vm.assign_to_typed_ref(r, Zval::Long(position as i64));
    }
    ts.map_or(Zval::Bool(false), |ts| seconds_value(vm, ts))
}

fn localtime(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let base = super::common_base(vm);
    let text = vm.zval_to_bytes_silent(&arg(a, base));
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    let Some((off_ref, mut position)) = parse_offset_arg(vm, a, base + 1, text.len(), false) else {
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
            Ok(p) => position = p,
            Err(code) => {
                set_obj(&o, code, None);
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
    let parsed = check(vm, &o, "Date parsing failed");
    if let Some(r) = &off_ref {
        vm.assign_to_typed_ref(r, Zval::Long(position as i64));
    }
    if !parsed {
        return Zval::Bool(false);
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

fn get_date_type(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    if !check(vm, &o, "Error getting formatter datetype.") {
        return Zval::Bool(false);
    }
    Zval::Long(o.native(|d: &mut DateFmtData| d.date_type).unwrap_or(0))
}

fn get_time_type(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    if !check(vm, &o, "Error getting formatter timetype.") {
        return Zval::Bool(false);
    }
    Zval::Long(o.native(|d: &mut DateFmtData| d.time_type).unwrap_or(0))
}

fn get_calendar(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    if !check(vm, &o, "Error getting formatter calendar.") {
        return Zval::Bool(false);
    }
    let calendar = o.native(|d: &mut DateFmtData| d.calendar).unwrap_or(0);
    if calendar == -1 {
        // an IntlCalendar was provided to the constructor
        return Zval::Bool(false);
    }
    Zval::Long(calendar)
}

/// `datefmt_set_calendar` (dateformat_attrcpp.cpp:182).
fn set_calendar(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let base = super::common_base(vm);
    let cv = arg(a, base);
    let (cal_type, cal_obj): (i64, Option<ZObj>) = match cv.deref() {
        Zval::Null => (UCAL_GREGORIAN, None),
        Zval::Obj(ob) if ob.ce().is_subclass_of_name(b"intlcalendar") => (-1, Some(ob)),
        Zval::Obj(_) | Zval::Arr(_) => {
            vm.arg_type_error(
                base + 1,
                &format!(
                    "must be of type IntlCalendar|int|null, {} given",
                    cv.deref().value_name()
                ),
            );
            return Zval::Null;
        }
        other => (vm.to_long_cast(&other), None),
    };
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    if cal_type != -1 && cal_type != UCAL_TRADITIONAL && cal_type != UCAL_GREGORIAN {
        errors_set(
            vm,
            &o,
            U_ILLEGAL_ARGUMENT_ERROR,
            "Invalid value for calendar type; it must be one of IntlDateFormatter::TRADITIONAL (locale's default calendar) or IntlDateFormatter::GREGORIAN. Alternatively, it can be an IntlCalendar object",
        );
        return Zval::Bool(false);
    }
    let p = udat_of(&o).unwrap_or(std::ptr::null_mut());
    let loc = o
        .native(|d: &mut DateFmtData| d.requested_locale.clone())
        .unwrap_or_default();
    let cloc = icu::cstring(loc.as_bytes());
    let mut status: i32 = U_ZERO_ERROR;
    let newcal = match &cal_obj {
        Some(ob) => match super::calendar::cal_of(ob) {
            Some(c) if !c.is_null() => unsafe { icu::ucal_clone(c, &mut status) },
            _ => {
                errors_set(
                    vm,
                    &o,
                    U_ILLEGAL_ARGUMENT_ERROR,
                    "Found unconstructed IntlCalendar object",
                );
                return Zval::Bool(false);
            }
        },
        None => unsafe {
            icu::ucal_open(
                std::ptr::null(),
                0,
                cloc.as_ptr(),
                if cal_type == UCAL_TRADITIONAL { 0 } else { 1 },
                &mut status,
            )
        },
    };
    if newcal.is_null() || icu::u_failure(status) {
        if !newcal.is_null() {
            unsafe { icu::ucal_close(newcal) };
        }
        errors_set(
            vm,
            &o,
            U_ILLEGAL_ARGUMENT_ERROR,
            "Failure instantiating calendar",
        );
        return Zval::Bool(false);
    }
    if cal_obj.is_none() {
        // a calendar type keeps the formatter's timezone
        let mut idbuf = vec![0u16; 128];
        status = U_ZERO_ERROR;
        let mut n = unsafe {
            icu::ucal_getTimeZoneID(
                icu::udat_getCalendar(p),
                idbuf.as_mut_ptr(),
                128,
                &mut status,
            )
        };
        if status == super::U_BUFFER_OVERFLOW_ERROR {
            idbuf = vec![0u16; n as usize + 1];
            status = U_ZERO_ERROR;
            n = unsafe {
                icu::ucal_getTimeZoneID(
                    icu::udat_getCalendar(p),
                    idbuf.as_mut_ptr(),
                    idbuf.len() as i32,
                    &mut status,
                )
            };
        }
        status = U_ZERO_ERROR;
        unsafe { icu::ucal_setTimeZone(newcal, idbuf.as_ptr(), n, &mut status) };
    }
    unsafe { icu::udat_setCalendar(p, newcal) };
    unsafe { icu::ucal_close(newcal) };
    o.native(|d: &mut DateFmtData| d.calendar = cal_type);
    Zval::Bool(true)
}

/// `datefmt_get_calendar_object` (dateformat_attrcpp.cpp:154).
fn get_calendar_object(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    let p = udat_of(&o).unwrap_or(std::ptr::null_mut());
    let mut status: i32 = U_ZERO_ERROR;
    let cal = unsafe { icu::ucal_clone(icu::udat_getCalendar(p), &mut status) };
    if cal.is_null() {
        return Zval::Null;
    }
    match super::calendar::from_cal(vm, cal) {
        Some(v) => v,
        None => Zval::Bool(false),
    }
}

fn get_pattern(vm: &mut Vm, a: &mut CallArgs) -> Zval {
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

fn set_pattern(vm: &mut Vm, a: &mut CallArgs) -> Zval {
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
    Zval::Bool(check(vm, &o, "Error setting symbol value"))
}

fn get_locale(vm: &mut Vm, a: &mut CallArgs) -> Zval {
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

fn is_lenient(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    let p = udat_of(&o).unwrap_or(std::ptr::null_mut());
    Zval::Bool(unsafe { icu::udat_isLenient(p) } != 0)
}

fn set_lenient(vm: &mut Vm, a: &mut CallArgs) -> Zval {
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
fn get_timezone_id(vm: &mut Vm, a: &mut CallArgs) -> Zval {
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

/// The formatter's own zone: `datefmt_get_timezone` (dateformat_attrcpp.cpp:59)
/// clones it, and `IntlTimeZone::createTimeZone(id)` is the same zone.
fn get_timezone(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    let p = udat_of(&o).unwrap_or(std::ptr::null_mut());
    let cal = unsafe { icu::udat_getCalendar(p) };
    let mut status: i32 = U_ZERO_ERROR;
    let mut buf = vec![0u16; 128];
    let mut len = unsafe { icu::ucal_getTimeZoneID(cal, buf.as_mut_ptr(), 128, &mut status) };
    if status == super::U_BUFFER_OVERFLOW_ERROR {
        buf = vec![0u16; len as usize + 1];
        status = U_ZERO_ERROR;
        len = unsafe {
            icu::ucal_getTimeZoneID(cal, buf.as_mut_ptr(), buf.len() as i32, &mut status)
        };
    }
    set_obj(&o, status, None);
    if !check(vm, &o, "Error getting formatter timezone") {
        return Zval::Bool(false);
    }
    let id = utf8_of(&buf[..len.max(0) as usize]).unwrap_or_default();
    super::timezone::make(vm, &id, false).unwrap_or(Zval::Bool(false))
}

/// `datefmt_set_timezone` / `IntlDateFormatter::setTimeZone`.
fn set_time_zone(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let base = super::common_base(vm);
    let tz_v = arg(a, base);
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    // the argument is processed after the object is fetched: a bad zone throws
    let Some(id) = timezone_arg(vm, &tz_v, &o, base + 1) else {
        return Zval::Bool(false);
    };
    let p = udat_of(&o).unwrap_or(std::ptr::null_mut());
    let u = utf16_of(id.as_bytes());
    unsafe { icu::phprs_udat_set_time_zone(p, u.as_ptr(), u.len() as i32) };
    set_obj(&o, U_ZERO_ERROR, None);
    Zval::Bool(check(vm, &o, "Error setting formatter timezone"))
}

/// `udat_format` into UTF-8 (the two-call pattern of `internal_format`).
fn format_millis(udat: *mut icu::UDateFormat, millis: f64) -> Option<Vec<u8>> {
    let mut status: i32 = U_ZERO_ERROR;
    let needed = unsafe {
        icu::udat_format(
            udat,
            millis,
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            &mut status,
        )
    };
    if status != super::U_BUFFER_OVERFLOW_ERROR {
        return None;
    }
    let mut buf = vec![0u16; needed.max(0) as usize];
    status = U_ZERO_ERROR;
    unsafe {
        icu::udat_format(
            udat,
            millis,
            buf.as_mut_ptr(),
            buf.len() as i32,
            std::ptr::null_mut(),
            &mut status,
        )
    };
    if icu::u_failure(status) {
        return None;
    }
    utf8_of(&buf)
}

/// `datefmt_format_object` (dateformat_format_object.cpp:66).
fn format_object(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    error_reset(vm);
    let obj_v = arg(a, 0);
    let Zval::Obj(ob) = obj_v.deref() else {
        vm.arg_type_error(1, "must be of type object");
        return Zval::Null;
    };
    let locale = match arg(a, 2).deref() {
        Zval::Null => super::default_locale(&*vm.ext.intl_mut()),
        other => String::from_utf8_lossy(&vm.zval_to_bytes_silent(&other)).into_owned(),
    };
    let bad = |vm: &mut Vm, code: i32, msg: &str| {
        set_error_code(vm, code);
        set_custom_msg(vm, msg);
        Zval::Bool(false)
    };
    // `DateFormat::kDefault` is `UDAT_DEFAULT` == `UDAT_MEDIUM`
    let mut date_style = UDAT_MEDIUM;
    let mut time_style = UDAT_MEDIUM;
    let mut pattern: Option<Vec<u8>> = None;
    match arg(a, 1).deref() {
        Zval::Null => {}
        Zval::Arr(arr) => {
            if arr.len() != 2 {
                return bad(
                    vm,
                    U_ILLEGAL_ARGUMENT_ERROR,
                    "bad format; if array, it must have two elements",
                );
            }
            for (i, (_, v)) in arr.iter().enumerate() {
                let Zval::Long(l) = v.deref() else {
                    return bad(
                        vm,
                        U_ILLEGAL_ARGUMENT_ERROR,
                        if i == 0 {
                            "bad format; the date format (first element of the array) is not valid"
                        } else {
                            "bad format; the time format (second element of the array) is not valid"
                        },
                    );
                };
                if !object_style_ok(l) {
                    return bad(
                        vm,
                        U_ILLEGAL_ARGUMENT_ERROR,
                        if i == 0 {
                            "bad format; the date format (first element of the array) is not valid"
                        } else {
                            "bad format; the time format (second element of the array) is not valid"
                        },
                    );
                }
                if i == 0 {
                    date_style = l;
                } else {
                    time_style = l;
                }
            }
        }
        Zval::Long(l) => {
            if !object_style_ok(l) {
                return bad(
                    vm,
                    U_ILLEGAL_ARGUMENT_ERROR,
                    "the date/time format type is invalid",
                );
            }
            date_style = l;
            time_style = l;
        }
        other => {
            let s = vm.zval_to_bytes_silent(&other);
            if s.is_empty() {
                return bad(vm, U_ILLEGAL_ARGUMENT_ERROR, "the format is empty");
            }
            pattern = Some(s);
        }
    }
    // there's no support for relative time in ICU yet
    if time_style != UDAT_NONE {
        time_style &= !UDAT_RELATIVE;
    }
    if !locale.is_empty() {
        let cl = icu::cstring(locale.as_bytes());
        if unsafe { icu::phprs_locale_is_bogus(cl.as_ptr()) } != 0 {
            return bad(vm, U_ILLEGAL_ARGUMENT_ERROR, "invalid locale");
        }
    }
    // the object: an IntlCalendar or a DateTimeInterface
    let ce = ob.ce();
    let (millis, tz_id, cal): (f64, String, *mut icu::UCalendar) =
        if ce.is_subclass_of_name(b"intlcalendar") {
            let Some(cal) = super::calendar::cal_of(&ob) else {
                return bad(
                    vm,
                    U_ILLEGAL_ARGUMENT_ERROR,
                    "bad IntlCalendar instance: not initialized properly",
                );
            };
            if cal.is_null() {
                return bad(
                    vm,
                    U_ILLEGAL_ARGUMENT_ERROR,
                    "bad IntlCalendar instance: not initialized properly",
                );
            }
            let millis = match super::calendar::millis_of(&ob) {
                Some(Ok(Some(m))) => m,
                Some(Ok(None)) => {
                    return bad(
                        vm,
                        U_ILLEGAL_ARGUMENT_ERROR,
                        "bad IntlCalendar instance: not initialized properly",
                    );
                }
                Some(Err(code)) => {
                    return bad(vm, code, "error obtaining instant from IntlCalendar");
                }
                None => return Zval::Bool(false),
            };
            let mut status: i32 = U_ZERO_ERROR;
            let mut buf = vec![0u16; 128];
            let mut n = unsafe { icu::ucal_getTimeZoneID(cal, buf.as_mut_ptr(), 128, &mut status) };
            if status == super::U_BUFFER_OVERFLOW_ERROR {
                buf = vec![0u16; n as usize + 1];
                status = U_ZERO_ERROR;
                n = unsafe {
                    icu::ucal_getTimeZoneID(cal, buf.as_mut_ptr(), buf.len() as i32, &mut status)
                };
            }
            let tz = utf8_of(&buf[..n.max(0) as usize]).unwrap_or_default();
            let mut st: i32 = U_ZERO_ERROR;
            (millis, String::from_utf8_lossy(&tz).into_owned(), unsafe {
                icu::ucal_clone(cal, &mut st)
            })
        } else if ce.is_subclass_of_name(b"datetimeinterface") {
            let Some(m) = zval_to_millis(vm, &ob, &obj_v) else {
                return Zval::Bool(false);
            };
            let Some((is_localtime, kind, name, offset)) =
                crate::builtins::datetime::datetime_zone_parts(&ob)
            else {
                let msg = format!(
                    "the {} object is not properly initialized",
                    ce.name.to_string_lossy()
                );
                return bad(vm, U_ILLEGAL_ARGUMENT_ERROR, &msg);
            };
            let tz = if !is_localtime {
                b"GMT".to_vec()
            } else if kind == super::calendar::TIMELIB_ZONETYPE_OFFSET {
                match super::calendar::offset_zone_id(vm, offset, None) {
                    Some(v) => v,
                    None => return Zval::Bool(false),
                }
            } else {
                name
            };
            if !super::calendar::zone_known(&super::timezone::utf16_of(&tz)) {
                let msg = format!(
                    "time zone id '{}' extracted from ext/date DateTimeZone not recognized",
                    String::from_utf8_lossy(&tz)
                );
                return bad(vm, U_ILLEGAL_ARGUMENT_ERROR, &msg);
            }
            let mut st: i32 = U_ZERO_ERROR;
            let cl = icu::cstring(locale.as_bytes());
            (m, String::from_utf8_lossy(&tz).into_owned(), unsafe {
                icu::ucal_open(std::ptr::null(), 0, cl.as_ptr(), 1, &mut st)
            })
        } else {
            return bad(
                vm,
                U_ILLEGAL_ARGUMENT_ERROR,
                "the passed object must be an instance of either IntlCalendar or DateTimeInterface",
            );
        };
    if cal.is_null() {
        return bad(vm, U_ZERO_ERROR, "could not create GregorianCalendar");
    }
    let cl = icu::cstring(locale.as_bytes());
    let mut status: i32 = U_ZERO_ERROR;
    let udatf = match &pattern {
        Some(p) => {
            let spattern = utf16_of(p);
            let u = unsafe {
                icu::udat_open(
                    time_style as i32,
                    date_style as i32,
                    cl.as_ptr(),
                    std::ptr::null(),
                    0,
                    spattern.as_ptr(),
                    spattern.len() as i32,
                    &mut status,
                )
            };
            // udat_open keeps the style's pattern; apply the given one (as the
            // IntlDateFormatter constructor does)
            if !u.is_null() && !spattern.is_empty() {
                unsafe { icu::udat_applyPattern(u, 1, spattern.as_ptr(), spattern.len() as i32) };
            }
            u
        }
        None => unsafe {
            icu::udat_open(
                time_style as i32,
                date_style as i32,
                cl.as_ptr(),
                std::ptr::null(),
                0,
                std::ptr::null(),
                0,
                &mut status,
            )
        },
    };
    if udatf.is_null() || icu::u_failure(status) {
        unsafe { icu::ucal_close(cal) };
        return bad(vm, U_ZERO_ERROR, "could not create DateFormat");
    }
    // must be in this order (or have the calendar adopt the timezone)
    unsafe { icu::udat_setCalendar(udatf, cal) };
    unsafe { icu::ucal_close(cal) };
    let tzu = utf16_of(tz_id.as_bytes());
    unsafe { icu::phprs_udat_set_time_zone(udatf, tzu.as_ptr(), tzu.len() as i32) };
    let out = format_millis(udatf, millis);
    unsafe { icu::udat_close(udatf) };
    match out {
        Some(v) => Zval::Str(ZStr::new(v)),
        None => bad(vm, U_ZERO_ERROR, "error converting result to UTF-8"),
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
        vm.ext.intl_mut().error.code = status;
        vm.ext.intl_mut().error.message = Some(format!(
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
        ("setcalendar", set_calendar),
        ("getcalendarobject", get_calendar_object),
        ("gettimezoneid", get_timezone_id),
        ("gettimezone", get_timezone),
        ("settimezone", set_time_zone),
        ("setpattern", set_pattern),
        ("getpattern", get_pattern),
        ("getlocale", get_locale),
        ("setlenient", set_lenient),
        ("islenient", is_lenient),
        ("format", format),
        ("formatobject", format_object),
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

pub static FUNCS: &[crate::builtins::signatures::Function] = &[
    php_function!("intl", "datefmt_create" => create_fn(
        php_param!(locale: (null|string)),
        php_param!(dateType: int = ("IntlDateFormatter::FULL", crate::constexpr::CExpr::ClassConst { class: crate::constexpr::CClass::Named { name: crate::zval::ZStr::from_slice(b"IntlDateFormatter"), attr: crate::constexpr::NameAttr::NotFq }, src: crate::zval::ZStr::from_slice(b"IntlDateFormatter"), line: 3, name: Box::new(crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"FULL")))) })),
        php_param!(timeType: int = ("IntlDateFormatter::FULL", crate::constexpr::CExpr::ClassConst { class: crate::constexpr::CClass::Named { name: crate::zval::ZStr::from_slice(b"IntlDateFormatter"), attr: crate::constexpr::NameAttr::NotFq }, src: crate::zval::ZStr::from_slice(b"IntlDateFormatter"), line: 4, name: Box::new(crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"FULL")))) })),
        php_param!(timezone: none = php_default!(null)),
        php_param!(calendar: [crate::types::TypeDecl { mask: 9, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlCalendar"))] }] = php_default!(null)),
        php_param!(pattern: (null|string) = php_default!(null))
    ) -> [crate::types::TypeDecl { mask: 1, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlDateFormatter"))] }]; line_end: 8),
    php_function!("intl", "datefmt_get_datetype" => get_date_type(
        php_param!(formatter: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlDateFormatter"))] }])
    ) -> (false|int)),
    php_function!("intl", "datefmt_get_timetype" => get_time_type(
        php_param!(formatter: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlDateFormatter"))] }])
    ) -> (false|int)),
    php_function!("intl", "datefmt_get_calendar" => get_calendar(
        php_param!(formatter: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlDateFormatter"))] }])
    ) -> (false|int)),
    php_function!("intl", "datefmt_set_calendar" => set_calendar(
        php_param!(formatter: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlDateFormatter"))] }]),
        php_param!(calendar: [crate::types::TypeDecl { mask: 9, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlCalendar"))] }])
    ) -> bool),
    php_function!("intl", "datefmt_get_calendar_object" => get_calendar_object(
        php_param!(formatter: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlDateFormatter"))] }])
    ) -> [crate::types::TypeDecl { mask: 3, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlCalendar"))] }]),
    php_function!("intl", "datefmt_get_timezone_id" => get_timezone_id(
        php_param!(formatter: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlDateFormatter"))] }])
    ) -> (false|string)),
    php_function!("intl", "datefmt_get_timezone" => get_timezone(
        php_param!(formatter: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlDateFormatter"))] }])
    ) -> [crate::types::TypeDecl { mask: 2, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlTimeZone"))] }]),
    php_function!("intl", "datefmt_set_timezone" => set_time_zone(
        php_param!(formatter: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlDateFormatter"))] }]),
        php_param!(timezone: none)
    ) -> bool),
    php_function!("intl", "datefmt_set_pattern" => set_pattern(
        php_param!(formatter: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlDateFormatter"))] }]),
        php_param!(pattern: string)
    ) -> bool),
    php_function!("intl", "datefmt_get_pattern" => get_pattern(
        php_param!(formatter: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlDateFormatter"))] }])
    ) -> (false|string)),
    php_function!("intl", "datefmt_get_locale" => get_locale(
        php_param!(formatter: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlDateFormatter"))] }]),
        php_param!("type": int = php_constant_default!(ULOC_ACTUAL_LOCALE))
    ) -> (false|string)),
    php_function!("intl", "datefmt_set_lenient" => set_lenient(
        php_param!(formatter: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlDateFormatter"))] }]),
        php_param!(lenient: bool)
    ) -> void),
    php_function!("intl", "datefmt_is_lenient" => is_lenient(
        php_param!(formatter: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlDateFormatter"))] }])
    ) -> bool),
    php_function!("intl", "datefmt_format" => format(
        php_param!(formatter: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlDateFormatter"))] }]),
        php_param!(datetime: none)
    ) -> (false|string)),
    php_function!("intl", "datefmt_format_object" => format_object(
        php_param!(datetime: none),
        php_param!(format: none = php_default!(null)),
        php_param!(locale: (null|string) = php_default!(null))
    ) -> (false|string)),
    php_function!("intl", "datefmt_parse" => parse(
        php_param!(formatter: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlDateFormatter"))] }]),
        php_param!(string: string),
        php_param!(&offset: none = php_default!(null))
    ) -> (false|int|float)),
    php_function!("intl", "datefmt_localtime" => localtime(
        php_param!(formatter: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlDateFormatter"))] }]),
        php_param!(string: string),
        php_param!(&offset: none = php_default!(null))
    ) -> (false|array)),
    php_function!("intl", "datefmt_get_error_code" => get_error_code(
        php_param!(formatter: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlDateFormatter"))] }])
    ) -> int),
    php_function!("intl", "datefmt_get_error_message" => get_error_message(
        php_param!(formatter: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlDateFormatter"))] }])
    ) -> string),
];

// Owns native handles/scalars only; no collectable PHP references.
crate::native_leaf!(
    DateFmtData,
    DateFmtData {
        udat: _,
        error: _,
        date_type: _,
        time_type: _,
        calendar: _,
        requested_locale: _
    }
);
