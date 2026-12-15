//! ext/intl/calendar: `IntlCalendar` and `IntlGregorianCalendar`
//! (calendar_methods.cpp, gregoriancalendar_methods.cpp, calendar_class.cpp).
//!
//! ICU's C surface reaches calendars through `ucal_*`; every method here is
//! PHP's argument validation plus the error bookkeeping `intl_data.h`'s
//! `CALENDAR_METHOD_*` macros prescribe: the global error is reset first, the
//! object's own error is reset by FETCH, and a failed ICU call is reported
//! through the object (`<fn>(): <msg>`) and the global error.

use super::icu::{self, U_ZERO_ERROR};
use super::timezone::{utf8_of, utf16_of};
use super::{U_ILLEGAL_ARGUMENT_ERROR, error_reset, set_custom_msg, set_error_code};
use crate::args::Arguments as CallArgs;
use crate::array::{Key, ZArray};
use crate::builtins::{BuiltinClass, arg, has_arg};
use crate::object::{Extra, ZObj};
use crate::types::{TypeDecl, mask};
use crate::vm::Vm;
use crate::vm::errors::E;
use crate::vm::ops::{to_double, to_long};
use crate::zval::{ZStr, Zval};

/// `UCAL_FIELD_COUNT`: the one-past-the-end field number.
const FIELD_COUNT: i64 = 24;
/// `UCalendarDateFields` values used by name below.
const FIELD_YEAR: i32 = 1;
const FIELD_MONTH: i32 = 2;
const FIELD_DATE: i32 = 5;
const FIELD_HOUR_OF_DAY: i32 = 11;
const FIELD_MINUTE: i32 = 12;
const FIELD_SECOND: i32 = 13;
const FIELD_ZONE_OFFSET: i32 = 15;
/// `UCalendarLimitType` in ucal.h's order (MAXIMUM second, not second-last).
const LIMIT_MINIMUM: i32 = 0;
const LIMIT_MAXIMUM: i32 = 1;
const LIMIT_GREATEST_MINIMUM: i32 = 2;
const LIMIT_LEAST_MAXIMUM: i32 = 3;
const LIMIT_ACTUAL_MINIMUM: i32 = 4;
const LIMIT_ACTUAL_MAXIMUM: i32 = 5;
/// `UCalendarAttribute`.
const ATTR_LENIENT: i32 = 0;
const ATTR_FIRST_DAY_OF_WEEK: i32 = 1;
const ATTR_MINIMAL_DAYS_IN_FIRST_WEEK: i32 = 2;
const ATTR_REPEATED_WALL_TIME: i32 = 3;
const ATTR_SKIPPED_WALL_TIME: i32 = 4;
const WALLTIME_LAST: i64 = 0;
const WALLTIME_FIRST: i64 = 1;
const WALLTIME_NEXT_VALID: i64 = 2;
/// `UCAL_SUNDAY` … `UCAL_SATURDAY`.
const DOW_MIN: i64 = 1;
const DOW_MAX: i64 = 7;
/// `ULOC_ACTUAL_LOCALE` / `ULOC_VALID_LOCALE`.
const LOCALE_ACTUAL: i64 = 0;
const LOCALE_VALID: i64 = 1;
/// `UCAL_DEFAULT` (the locale's default calendar type, a GregorianCalendar in
/// practice) and `UCAL_GREGORIAN`.
const UCAL_DEFAULT: i32 = 0;
const UCAL_GREGORIAN: i32 = 1;

/// The `Calendar_object`: one ICU calendar plus its own `intl_error`.
pub struct CalData {
    pub cal: *mut icu::UCalendar,
    pub error: super::IntlError,
}

impl Drop for CalData {
    fn drop(&mut self) {
        if !self.cal.is_null() {
            unsafe { icu::ucal_close(self.cal) };
            self.cal = std::ptr::null_mut();
        }
    }
}

fn create(_vm: &mut Vm, _ce: &std::rc::Rc<crate::class::ClassEntry>) -> Extra {
    Extra::Native(Box::new(CalData {
        cal: std::ptr::null_mut(),
        error: Default::default(),
    }))
}

/// `co->ucal`; `None` when `o` is not a calendar object.
pub(crate) fn cal_of(o: &ZObj) -> Option<*mut icu::UCalendar> {
    o.native(|d: &mut CalData| d.cal)
}

fn is_constructed(o: &ZObj) -> bool {
    cal_of(o).is_some_and(|c| !c.is_null())
}

fn obj_code(o: &ZObj) -> i32 {
    o.native(|d: &mut CalData| d.error.code).unwrap_or(0)
}

fn set_obj(o: &ZObj, code: i32, msg: Option<String>) {
    o.native(|d: &mut CalData| {
        d.error.code = code;
        d.error.message = msg;
    });
}

/// `CALENDAR_METHOD_INIT_VARS` + `CALENDAR_METHOD_FETCH_OBJECT`.
fn fetch(vm: &mut Vm, a: &CallArgs) -> Option<ZObj> {
    error_reset(vm);
    let o = super::common_obj(vm, a)?;
    set_obj(&o, U_ZERO_ERROR, None);
    if !is_constructed(&o) {
        vm.throw_error("Error", "Found unconstructed IntlCalendar");
        return None;
    }
    Some(o)
}

/// `INTL_METHOD_CHECK_STATUS(co, msg)`.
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

/// `intl_errors_set(err, code, msg)`: the object's error and the global one.
fn errors_set(vm: &mut Vm, o: Option<&ZObj>, code: i32, msg: &str) {
    if let Some(o) = o {
        let full = format!("{}(): {msg}", vm.current_function_name());
        set_obj(o, code, Some(full));
    }
    super::error_set(vm, code, msg);
}

fn cstr_at(p: *const std::os::raw::c_char) -> Vec<u8> {
    if p.is_null() {
        Vec::new()
    } else {
        unsafe { std::ffi::CStr::from_ptr(p) }.to_bytes().to_vec()
    }
}

fn num_args(vm: &Vm) -> usize {
    vm.frames.last().map(|f| f.num_args as usize).unwrap_or(0)
}

/// `ZEND_VALUE_ERROR_INVALID_FIELD`.
fn field_ok(vm: &mut Vm, field: i64, argno: usize) -> bool {
    if !(0..FIELD_COUNT).contains(&field) {
        vm.arg_value_error(argno, "must be a valid field");
        return false;
    }
    true
}

/// `ZEND_VALUE_ERROR_OUT_OF_BOUND_VALUE`.
fn int32_arg(vm: &mut Vm, v: i64, argno: usize) -> Option<i32> {
    if !(i32::MIN as i64..=i32::MAX as i64).contains(&v) {
        vm.arg_value_error(argno, "must be between -2147483648 and 2147483647");
        return None;
    }
    Some(v as i32)
}

/// `ZEND_VALUE_ERROR_INVALID_DAY_OF_WEEK`.
fn dow_ok(vm: &mut Vm, v: i64, argno: usize) -> Option<i32> {
    if !(DOW_MIN..=DOW_MAX).contains(&v) {
        vm.arg_value_error(argno, "must be a valid day of the week");
        return None;
    }
    Some(v as i32)
}

/// `calendar_object_create`: an ICU calendar's C++ class picks the PHP class
/// (`GregorianCalendar` unless the locale's default calendar differs).
pub(crate) fn from_cal(vm: &mut Vm, cal: *mut icu::UCalendar) -> Option<Zval> {
    let mut status: i32 = U_ZERO_ERROR;
    let mut ty = Vec::new();
    if !cal.is_null() {
        let p = unsafe { icu::ucal_getType(cal, &mut status) };
        if !icu::u_failure(status) {
            ty = cstr_at(p);
        }
    }
    let name: &[u8] = if ty == b"gregorian" {
        b"IntlGregorianCalendar"
    } else {
        b"IntlCalendar"
    };
    let ce = vm.find_class(name)?;
    let o = vm.instantiate_raw(&ce);
    o.native(|d: &mut CalData| d.cal = cal);
    Some(Zval::Obj(o))
}

fn new_greg(vm: &mut Vm) -> Option<ZObj> {
    let ce = vm.find_class(b"IntlGregorianCalendar")?;
    Some(vm.instantiate_raw(&ce))
}

fn cal_type(cal: *mut icu::UCalendar) -> Vec<u8> {
    let mut status: i32 = U_ZERO_ERROR;
    let p = unsafe { icu::ucal_getType(cal, &mut status) };
    if icu::u_failure(status) {
        return Vec::new();
    }
    cstr_at(p)
}

/// `ucal_getTimeZoneID` into a fresh buffer.
fn tz_id(cal: *mut icu::UCalendar) -> Vec<u8> {
    let mut status: i32 = U_ZERO_ERROR;
    let mut buf = vec![0u16; 128];
    let mut n =
        unsafe { icu::ucal_getTimeZoneID(cal, buf.as_mut_ptr(), buf.len() as i32, &mut status) };
    if status == super::U_BUFFER_OVERFLOW_ERROR {
        buf = vec![0u16; n as usize + 1];
        status = U_ZERO_ERROR;
        n = unsafe {
            icu::ucal_getTimeZoneID(cal, buf.as_mut_ptr(), buf.len() as i32, &mut status)
        };
    }
    if icu::u_failure(status) || n < 0 {
        return Vec::new();
    }
    utf8_of(&buf[..n as usize]).unwrap_or_default()
}

fn take_millis(cal: *mut icu::UCalendar) -> Result<f64, i32> {
    let mut status: i32 = U_ZERO_ERROR;
    let v = unsafe { icu::ucal_getMillis(cal, &mut status) };
    if icu::u_failure(status) {
        Err(status)
    } else {
        Ok(v)
    }
}

/// `intl_zval_to_millis`'s IntlCalendar branch (common_date.cpp:192).
pub fn millis_of(o: &ZObj) -> Option<Result<Option<f64>, i32>> {
    let cal = cal_of(o)?;
    if cal.is_null() {
        return Some(Ok(None));
    }
    Some(take_millis(cal).map(Some))
}

// ---- time zone argument handling (common_date.cpp / timezone_class.cpp) -------------------

/// The canonical-id call is the C surface's `TimeZone::createTimeZone(id) ==
/// TimeZone::getUnknown()` test: it fails exactly for the ids ICU has no zone
/// for (checked against the reference: "WEST", "utc", "GMT+99:00" fail;
/// "Etc/Unknown", "PST", "US/Pacific" succeed).
pub(crate) fn zone_known(id: &[u16]) -> bool {
    if id.contains(&0) {
        return false;
    }
    let mut status: i32 = U_ZERO_ERROR;
    let mut buf = vec![0u16; 256];
    let mut sys: i8 = 0;
    unsafe {
        icu::ucal_getCanonicalTimeZoneID(
            id.as_ptr(),
            id.len() as i32,
            buf.as_mut_ptr(),
            buf.len() as i32,
            &mut sys,
            &mut status,
        )
    };
    !icu::u_failure(status)
}

/// `timelib`'s `TIMELIB_ZONETYPE_OFFSET`, as `TzRef::kind` reports it.
pub(crate) const TIMELIB_ZONETYPE_OFFSET: i32 = 1;

/// `timezone_convert_datetimezone`: the id a `DateTimeZone` object stands for.
fn datetimezone_id(vm: &mut Vm, ob: &ZObj, outside: Option<&ZObj>) -> Option<Vec<u8>> {
    let Some((kind, name, offset)) = crate::builtins::datetime::zone_parts(ob) else {
        return Some(Vec::new());
    };
    if kind == TIMELIB_ZONETYPE_OFFSET {
        offset_zone_id(vm, offset, outside)
    } else {
        Some(name)
    }
}

/// The `TIMELIB_ZONETYPE_OFFSET` branch: `GMT%+03d:%02d`.
pub(crate) fn offset_zone_id(vm: &mut Vm, offset: i64, outside: Option<&ZObj>) -> Option<Vec<u8>> {
    let offset_mins = (offset / 60) as i32;
    if offset_mins <= -24 * 60 || offset_mins >= 24 * 60 {
        errors_set(
            vm,
            outside,
            U_ILLEGAL_ARGUMENT_ERROR,
            "object has an time zone offset that's too large",
        );
        return None;
    }
    let hours = offset_mins / 60;
    let mut minutes = offset_mins - hours * 60;
    if minutes < 0 {
        minutes = -minutes;
    }
    Some(format!("GMT{hours:+03}:{minutes:02}").into_bytes())
}

/// `timezone_process_timezone_argument`: the zone id an argument names.
fn process_tz(vm: &mut Vm, v: &Zval, outside: Option<&ZObj>) -> Option<Vec<u8>> {
    let (id, from_date) = match v.deref() {
        Zval::Null => (vm.ext.date_timezone.clone(), false),
        Zval::Str(s) => (s.to_vec(), false),
        Zval::Obj(ob) => {
            if ob.ce().is_subclass_of_name(b"intltimezone") {
                if !super::timezone::is_constructed(&ob) {
                    let name = vm.current_function_name();
                    vm.throw_error(
                        "IntlException",
                        format!("{name}(): passed IntlTimeZone is not properly constructed"),
                    );
                    return None;
                }
                let id = super::timezone::zone_id(&ob).unwrap_or_default();
                (id.into_bytes(), false)
            } else if ob.ce().is_subclass_of_name(b"datetimezone") {
                (datetimezone_id(vm, &ob, outside)?, true)
            } else {
                {
                    let s = vm.object_to_string(&ob)?;
                    (s.to_vec(), false)
                }
            }
        }
        _ => (Vec::new(), false),
    };
    let u = utf16_of(&id);
    if from_date {
        if !zone_known(&u) {
            errors_set(
                vm,
                outside,
                U_ILLEGAL_ARGUMENT_ERROR,
                &format!(
                    "time zone id '{}' extracted from ext/date DateTimeZone not recognized",
                    String::from_utf8_lossy(&id)
                ),
            );
            return None;
        }
        return Some(id);
    }
    // `intl_stringFromChar` rejects malformed UTF-8
    if std::str::from_utf8(&id).is_err() {
        let name = vm.current_function_name();
        vm.throw_error(
            "IntlException",
            format!("{name}(): Time zone identifier given is not a valid UTF-8 string"),
        );
        return None;
    }
    if !zone_known(&u) {
        let name = vm.current_function_name();
        vm.throw_error(
            "IntlException",
            format!(
                "{name}(): No such time zone: \"{}\"",
                String::from_utf8_lossy(icu::cstr_bytes(&id))
            ),
        );
        return None;
    }
    Some(id)
}

// ---- factories ---------------------------------------------------------------------------

fn construct(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    vm.throw_error(
        "IntlException",
        "An object of this type cannot be created with the new operator",
    );
    Zval::Null
}

fn create_instance(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    error_reset(vm);
    let Some(id) = process_tz(vm, &arg(a, 0), None) else {
        return Zval::Null;
    };
    let locale = if has_arg(a, 1) && !arg(a, 1).is_null() {
        vm.zval_to_bytes_silent(&arg(a, 1))
    } else {
        super::default_locale(&*vm.ext.intl_mut()).into_bytes()
    };
    open_cal(
        vm,
        &id,
        &locale,
        UCAL_DEFAULT,
        "Error creating ICU Calendar object",
    )
}

/// `Calendar::createInstance` for an id + locale, with `msg` as the failure
/// message.
fn open_cal(vm: &mut Vm, id: &[u8], locale: &[u8], kind: i32, msg: &str) -> Zval {
    let u = utf16_of(id);
    let loc = icu::cstring(locale);
    let mut status: i32 = U_ZERO_ERROR;
    let cal =
        unsafe { icu::ucal_open(u.as_ptr(), u.len() as i32, loc.as_ptr(), kind, &mut status) };
    if cal.is_null() || icu::u_failure(status) {
        if !cal.is_null() {
            unsafe { icu::ucal_close(cal) };
        }
        super::error_set(
            vm,
            if cal.is_null() && !icu::u_failure(status) {
                U_ILLEGAL_ARGUMENT_ERROR
            } else {
                status
            },
            msg,
        );
        return Zval::Null;
    }
    match from_cal(vm, cal) {
        Some(v) => v,
        None => {
            unsafe { icu::ucal_close(cal) };
            Zval::Null
        }
    }
}

fn get_now(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    error_reset(vm);
    Zval::Double(unsafe { icu::ucal_getNow() })
}

fn get_available_locales(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    error_reset(vm);
    let mut out = ZArray::new();
    let n = unsafe { icu::ucal_countAvailable() };
    for i in 0..n {
        out.push(Zval::Str(ZStr::new(cstr_at(unsafe {
            icu::ucal_getAvailable(i)
        }))));
    }
    Zval::arr(out)
}

fn get_keyword_values_for_locale(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    error_reset(vm);
    let key = icu::cstring(&vm.zval_to_bytes_silent(&arg(a, 0)));
    let locale = icu::cstring(&vm.zval_to_bytes_silent(&arg(a, 1)));
    let common = crate::vm::ops::truthy(&arg(a, 2));
    let mut status: i32 = U_ZERO_ERROR;
    let e = unsafe {
        icu::phprs_calendar_keywords(key.as_ptr(), locale.as_ptr(), common as i8, &mut status)
    };
    if e.is_null() {
        super::error_set(vm, status, "error calling underlying method");
        return Zval::Bool(false);
    }
    super::iterator::from_enumeration(vm, e)
}

/// `intlcal_from_date_time`.
fn from_date_time(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    error_reset(vm);
    let date = match arg(a, 0).deref() {
        Zval::Obj(o) => o.clone(),
        Zval::Str(s) => {
            let Some(ce) = vm.find_class(b"DateTime") else {
                return Zval::Null;
            };
            let Some(o) = vm.instantiate(&ce) else {
                return Zval::Null;
            };
            let Some(c) = o.ce().magic.ctor.clone() else {
                return Zval::Null;
            };
            let s = s.clone();
            if vm
                .call_method_func(o.clone(), c, vec![Zval::Str(s)])
                .is_none()
            {
                return Zval::Null;
            }
            o
        }
        _ => return Zval::Null,
    };
    if !is_date_constructed(&date) {
        super::error_set(
            vm,
            U_ILLEGAL_ARGUMENT_ERROR,
            "DateTime object is unconstructed",
        );
        return Zval::Null;
    }
    let Some(f) = date.ce().methods.get(b"gettimestamp".as_slice()).cloned() else {
        return Zval::Null;
    };
    let Some(Zval::Long(ts)) = vm.call_method_func(date.clone(), f, Vec::new()) else {
        if vm.exception.is_none() {
            super::error_set(
                vm,
                U_ILLEGAL_ARGUMENT_ERROR,
                "bad DateTime; call to DateTime::getTimestamp() failed",
            );
        }
        return Zval::Null;
    };
    // `timezone_convert_datetimezone` in the `is_datetime` form
    let id = match crate::builtins::datetime::datetime_zone_parts(&date) {
        None => {
            super::error_set(
                vm,
                U_ILLEGAL_ARGUMENT_ERROR,
                "DateTime object is unconstructed",
            );
            return Zval::Null;
        }
        Some((false, _, _, _)) => b"GMT".to_vec(),
        Some((true, TIMELIB_ZONETYPE_OFFSET, _, offset)) => {
            match offset_zone_id(vm, offset, None) {
                Some(id) => id,
                None => return Zval::Null,
            }
        }
        Some((true, _, name, _)) => name,
    };
    // the zone id from ext/date must be one ICU knows
    let u = utf16_of(&id);
    if !zone_known(&u) {
        super::error_set(
            vm,
            U_ILLEGAL_ARGUMENT_ERROR,
            &format!(
                "time zone id '{}' extracted from ext/date DateTimeZone not recognized",
                String::from_utf8_lossy(&id)
            ),
        );
        return Zval::Null;
    }
    let locale = if has_arg(a, 1) && !arg(a, 1).is_null() {
        vm.zval_to_bytes_silent(&arg(a, 1))
    } else {
        super::default_locale(&*vm.ext.intl_mut()).into_bytes()
    };
    let v = open_cal(
        vm,
        &id,
        &locale,
        UCAL_DEFAULT,
        "error creating ICU Calendar object",
    );
    let Zval::Obj(o) = &v else {
        return Zval::Null;
    };
    let cal = cal_of(o).unwrap_or(std::ptr::null_mut());
    let mut status: i32 = U_ZERO_ERROR;
    unsafe { icu::ucal_setMillis(cal, ts as f64 * 1000.0, &mut status) };
    if icu::u_failure(status) {
        super::error_set(vm, status, "error creating ICU Calendar::setTime()");
        return Zval::Null;
    }
    v
}

fn is_date_constructed(o: &ZObj) -> bool {
    crate::builtins::datetime::datetime_micros(o).is_some()
}

/// `intlcal_to_date_time`.
fn to_date_time(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    let cal = cal_of(&o).unwrap_or(std::ptr::null_mut());
    let date = match take_millis(cal) {
        Ok(m) => m / 1000.0,
        Err(code) => {
            set_obj(&o, code, None);
            if !check(vm, &o, "Call to ICU method has failed") {
                return Zval::Bool(false);
            }
            return Zval::Bool(false);
        }
    };
    if date > i64::MAX as f64 || date < i64::MIN as f64 {
        errors_set(
            vm,
            Some(&o),
            U_ILLEGAL_ARGUMENT_ERROR,
            "The calendar date is out of the range for a 64-bit integer",
        );
        return Zval::Bool(false);
    }
    let ts = date as i64;
    let id = tz_id(cal);
    let tz = if id.starts_with(b"GMT") {
        // the DateTimeZone constructor does not take offset zones
        let Some(ce) = vm.find_class(b"DateTimeZone") else {
            return Zval::Bool(false);
        };
        let Some(z) = vm.instantiate(&ce) else {
            return Zval::Bool(false);
        };
        let mut status: i32 = U_ZERO_ERROR;
        let raw = unsafe { icu::ucal_get(cal, FIELD_ZONE_OFFSET, &mut status) };
        let off = if icu::u_failure(status) {
            0
        } else {
            raw as i64 / 1000
        };
        z.native(|d: &mut crate::builtins::datetime::TzData| {
            d.zone = Some(crate::builtins::datetime::TzRef {
                kind: 1, // TIMELIB_ZONETYPE_OFFSET
                tzi: std::ptr::null_mut(),
                offset: off,
                dst: 0,
                abbr: Vec::new(),
            });
        });
        z
    } else {
        let Some(ce) = vm.find_class(b"DateTimeZone") else {
            return Zval::Bool(false);
        };
        let Some(z) = vm.instantiate(&ce) else {
            return Zval::Bool(false);
        };
        let Some(c) = z.ce().magic.ctor.clone() else {
            return Zval::Bool(false);
        };
        if vm
            .call_method_func(z.clone(), c, vec![Zval::from(id)])
            .is_none()
        {
            vm.throw_error("IntlException", "DateTimeZone constructor threw exception");
            return Zval::Bool(false);
        }
        z
    };
    let Some(ce) = vm.find_class(b"DateTime") else {
        return Zval::Bool(false);
    };
    let Some(dt) = vm.instantiate(&ce) else {
        return Zval::Bool(false);
    };
    let Some(c) = dt.ce().magic.ctor.clone() else {
        return Zval::Bool(false);
    };
    let arg0 = Zval::from(format!("@{ts}"));
    let tzv = Zval::Obj(tz.clone());
    if vm
        .call_method_func(dt.clone(), c, vec![arg0, tzv.clone()])
        .is_none()
    {
        return Zval::Bool(false);
    }
    let Some(f) = dt.ce().methods.get(b"settimezone".as_slice()).cloned() else {
        return Zval::Bool(false);
    };
    match vm.call_method_func(dt.clone(), f, vec![tzv]) {
        Some(Zval::Bool(false)) | None => {
            if vm.exception.is_none() {
                errors_set(
                    vm,
                    Some(&o),
                    U_ILLEGAL_ARGUMENT_ERROR,
                    "call to DateTime::setTimeZone has failed",
                );
            }
            Zval::Bool(false)
        }
        _ => Zval::Obj(dt),
    }
}

// ---- field getters ------------------------------------------------------------------------

/// `_php_intlcal_field_uec_ret_in32t_method`: `Calendar::*` taking a status.
fn field_status_get(
    vm: &mut Vm,
    a: &mut CallArgs,
    msg: &str,
    f: impl FnOnce(*mut icu::UCalendar, i32, &mut i32) -> i32,
) -> Zval {
    let base = super::common_base(vm);
    let field = to_long(&arg(a, base));
    if !field_ok(vm, field, base + 1) {
        return Zval::Null;
    }
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    let cal = cal_of(&o).unwrap_or(std::ptr::null_mut());
    let mut status: i32 = U_ZERO_ERROR;
    let r = f(cal, field as i32, &mut status);
    set_obj(&o, status, None);
    if !check(vm, &o, msg) {
        return Zval::Bool(false);
    }
    Zval::Long(r as i64)
}

fn get(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    field_status_get(vm, a, "Call to ICU method has failed", |c, f, s| unsafe {
        icu::ucal_get(c, f, s)
    })
}

fn get_limit(vm: &mut Vm, a: &mut CallArgs, kind: i32) -> Zval {
    field_status_get(
        vm,
        a,
        "Call to ICU method has failed",
        move |c, f, s| unsafe { icu::ucal_getLimit(c, f, kind, s) },
    )
}

fn get_actual_maximum(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    get_limit(vm, a, LIMIT_ACTUAL_MAXIMUM)
}
fn get_actual_minimum(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    get_limit(vm, a, LIMIT_ACTUAL_MINIMUM)
}
fn get_greatest_minimum(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    get_limit(vm, a, LIMIT_GREATEST_MINIMUM)
}
fn get_least_maximum(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    get_limit(vm, a, LIMIT_LEAST_MAXIMUM)
}
fn get_maximum(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    get_limit(vm, a, LIMIT_MAXIMUM)
}
fn get_minimum(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    get_limit(vm, a, LIMIT_MINIMUM)
}

fn field_difference(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let base = super::common_base(vm);
    let when = to_double(&arg(a, base));
    let field = to_long(&arg(a, base + 1));
    if !field_ok(vm, field, base + 2) {
        return Zval::Null;
    }
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    let cal = cal_of(&o).unwrap_or(std::ptr::null_mut());
    let mut status: i32 = U_ZERO_ERROR;
    let r = unsafe { icu::ucal_getFieldDifference(cal, when, field as i32, &mut status) };
    set_obj(&o, status, None);
    if !check(vm, &o, "Call to ICU method has failed") {
        return Zval::Bool(false);
    }
    Zval::Long(r as i64)
}

fn get_day_of_week_type(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let base = super::common_base(vm);
    let dow = to_long(&arg(a, base));
    let Some(dow) = dow_ok(vm, dow, base + 1) else {
        return Zval::Null;
    };
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    let cal = cal_of(&o).unwrap_or(std::ptr::null_mut());
    let mut status: i32 = U_ZERO_ERROR;
    let r = unsafe { icu::ucal_getDayOfWeekType(cal, dow, &mut status) };
    set_obj(&o, status, None);
    if !check(vm, &o, "Call to ICU method has failed") {
        return Zval::Bool(false);
    }
    Zval::Long(r as i64)
}

fn get_weekend_transition(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let base = super::common_base(vm);
    let dow = to_long(&arg(a, base));
    let Some(dow) = dow_ok(vm, dow, base + 1) else {
        return Zval::Null;
    };
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    let cal = cal_of(&o).unwrap_or(std::ptr::null_mut());
    let mut status: i32 = U_ZERO_ERROR;
    let r = unsafe { icu::ucal_getWeekendTransition(cal, dow, &mut status) };
    set_obj(&o, status, None);
    if !check(vm, &o, "Error calling ICU method") {
        return Zval::Bool(false);
    }
    Zval::Long(r as i64)
}

fn get_first_day_of_week(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    let cal = cal_of(&o).unwrap_or(std::ptr::null_mut());
    let r = unsafe { icu::ucal_getAttribute(cal, ATTR_FIRST_DAY_OF_WEEK) };
    if !check(vm, &o, "Call to ICU method has failed") {
        return Zval::Bool(false);
    }
    Zval::Long(r as i64)
}

fn get_minimal_days_in_first_week(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    let cal = cal_of(&o).unwrap_or(std::ptr::null_mut());
    let r = unsafe { icu::ucal_getAttribute(cal, ATTR_MINIMAL_DAYS_IN_FIRST_WEEK) };
    if !check(vm, &o, "Call to ICU method has failed") {
        return Zval::Bool(false);
    }
    Zval::Long(r as i64)
}

fn get_repeated_wall_time_option(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    let cal = cal_of(&o).unwrap_or(std::ptr::null_mut());
    Zval::Long(unsafe { icu::ucal_getAttribute(cal, ATTR_REPEATED_WALL_TIME) } as i64)
}

fn get_skipped_wall_time_option(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    let cal = cal_of(&o).unwrap_or(std::ptr::null_mut());
    Zval::Long(unsafe { icu::ucal_getAttribute(cal, ATTR_SKIPPED_WALL_TIME) } as i64)
}

fn get_locale(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let base = super::common_base(vm);
    let ty = to_long(&arg(a, base));
    if ty != LOCALE_ACTUAL && ty != LOCALE_VALID {
        vm.arg_value_error(
            base + 1,
            "must be either Locale::ACTUAL_LOCALE or Locale::VALID_LOCALE",
        );
        return Zval::Null;
    }
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    let cal = cal_of(&o).unwrap_or(std::ptr::null_mut());
    let mut status: i32 = U_ZERO_ERROR;
    let p = unsafe { icu::ucal_getLocaleByType(cal, ty as i32, &mut status) };
    set_obj(&o, status, None);
    if !check(vm, &o, "Call to ICU method has failed") {
        return Zval::Bool(false);
    }
    Zval::Str(ZStr::new(cstr_at(p)))
}

fn get_time(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    let cal = cal_of(&o).unwrap_or(std::ptr::null_mut());
    let mut status: i32 = U_ZERO_ERROR;
    let t = unsafe { icu::ucal_getMillis(cal, &mut status) };
    set_obj(&o, status, None);
    if !check(vm, &o, "error calling ICU Calendar::getTime") {
        return Zval::Bool(false);
    }
    Zval::Double(t)
}

fn set_time(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let base = super::common_base(vm);
    let t = to_double(&arg(a, base));
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    if !t.is_finite() {
        set_obj(&o, icu::U_ILLEGAL_ARGUMENT_ERROR, None);
        return Zval::Bool(check(vm, &o, "Call to underlying method failed"));
    }
    let cal = cal_of(&o).unwrap_or(std::ptr::null_mut());
    let mut status: i32 = U_ZERO_ERROR;
    unsafe { icu::ucal_setMillis(cal, t, &mut status) };
    set_obj(&o, status, None);
    Zval::Bool(check(vm, &o, "Call to underlying method failed"))
}

fn get_time_zone(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    let cal = cal_of(&o).unwrap_or(std::ptr::null_mut());
    let id = tz_id(cal);
    match super::timezone::make(vm, &id, true) {
        Some(v) => v,
        None => {
            errors_set(
                vm,
                Some(&o),
                U_ILLEGAL_ARGUMENT_ERROR,
                "could not clone TimeZone",
            );
            Zval::Bool(false)
        }
    }
}

fn get_type(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    let cal = cal_of(&o).unwrap_or(std::ptr::null_mut());
    Zval::Str(ZStr::new(cal_type(cal)))
}

fn in_daylight_time(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    let cal = cal_of(&o).unwrap_or(std::ptr::null_mut());
    let mut status: i32 = U_ZERO_ERROR;
    let r = unsafe { icu::ucal_inDaylightTime(cal, &mut status) };
    set_obj(&o, status, None);
    if !check(vm, &o, "Error calling ICU method") {
        return Zval::Bool(false);
    }
    Zval::Bool(r != 0)
}

fn is_lenient(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    let cal = cal_of(&o).unwrap_or(std::ptr::null_mut());
    Zval::Bool(unsafe { icu::ucal_getAttribute(cal, ATTR_LENIENT) } != 0)
}

fn is_set(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let base = super::common_base(vm);
    let field = to_long(&arg(a, base));
    if !field_ok(vm, field, base + 1) {
        return Zval::Null;
    }
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    let cal = cal_of(&o).unwrap_or(std::ptr::null_mut());
    Zval::Bool(unsafe { icu::ucal_isSet(cal, field as i32) } != 0)
}

fn is_weekend(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let base = super::common_base(vm);
    let has_date = has_arg(a, base) && !arg(a, base).is_null();
    let date = if has_date {
        to_double(&arg(a, base))
    } else {
        0.0
    };
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    let cal = cal_of(&o).unwrap_or(std::ptr::null_mut());
    if !has_date {
        // `Calendar::isWeekend()`: the calendar's own time, no error path
        let mut status: i32 = U_ZERO_ERROR;
        let now = unsafe { icu::ucal_getMillis(cal, &mut status) };
        return Zval::Bool(unsafe { icu::ucal_isWeekend(cal, now, &mut status) } != 0);
    }
    let mut status: i32 = U_ZERO_ERROR;
    let r = unsafe { icu::ucal_isWeekend(cal, date, &mut status) };
    set_obj(&o, status, None);
    if !check(vm, &o, "Error calling ICU method") {
        return Zval::Bool(false);
    }
    Zval::Bool(r != 0)
}

fn other_cal(vm: &mut Vm, a: &CallArgs, base: usize) -> Option<ZObj> {
    match a.get(base).as_deref() {
        Some(Zval::Obj(o)) => Some(o.clone()),
        _ => {
            let _ = vm;
            None
        }
    }
}

/// The `is uninitialized` check before equals/before/after/isEquivalentTo.
fn other_constructed(vm: &mut Vm, other: &ZObj, base: usize) -> bool {
    if !is_constructed(other) {
        vm.arg_error("Error", base + 1, "is uninitialized");
        return false;
    }
    true
}

fn equals(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let base = super::common_base(vm);
    let Some(other) = other_cal(vm, a, base) else {
        return Zval::Null;
    };
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    if !other_constructed(vm, &other, base) {
        return Zval::Null;
    }
    let c1 = cal_of(&o).unwrap_or(std::ptr::null_mut());
    let c2 = cal_of(&other).unwrap_or(std::ptr::null_mut());
    let mut status: i32 = U_ZERO_ERROR;
    let m1 = unsafe { icu::ucal_getMillis(c1, &mut status) };
    let m2 = unsafe { icu::ucal_getMillis(c2, &mut status) };
    // `Calendar::equals` is millis equality: different calendar systems and
    // time zones still compare equal at the same instant (verified against
    // the reference: gregorian vs japanese vs buddhist all equal)
    let eq = !icu::u_failure(status) && m1 == m2;
    set_obj(&o, status, None);
    if !check(vm, &o, "error calling ICU Calendar::equals") {
        return Zval::Bool(false);
    }
    Zval::Bool(eq)
}

/// `_php_intlcal_before_after`.
fn before_after(vm: &mut Vm, a: &mut CallArgs, before: bool) -> Zval {
    let base = super::common_base(vm);
    let Some(other) = other_cal(vm, a, base) else {
        return Zval::Null;
    };
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    if !other_constructed(vm, &other, base) {
        return Zval::Null;
    }
    let c1 = cal_of(&o).unwrap_or(std::ptr::null_mut());
    let c2 = cal_of(&other).unwrap_or(std::ptr::null_mut());
    let mut status: i32 = U_ZERO_ERROR;
    let m1 = unsafe { icu::ucal_getMillis(c1, &mut status) };
    let m2 = unsafe { icu::ucal_getMillis(c2, &mut status) };
    let r = if before { m1 < m2 } else { m1 > m2 };
    set_obj(&o, status, None);
    if !check(vm, &o, "Error calling ICU method") {
        return Zval::Bool(false);
    }
    Zval::Bool(r)
}

fn before(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    before_after(vm, a, true)
}

fn after(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    before_after(vm, a, false)
}

fn is_equivalent_to(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let base = super::common_base(vm);
    let Some(other) = other_cal(vm, a, base) else {
        return Zval::Null;
    };
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    if !other_constructed(vm, &other, base) {
        return Zval::Null;
    }
    let c1 = cal_of(&o).unwrap_or(std::ptr::null_mut());
    let c2 = cal_of(&other).unwrap_or(std::ptr::null_mut());
    Zval::Bool(unsafe { icu::ucal_equivalentTo(c1, c2) } != 0)
}

// ---- mutators ------------------------------------------------------------------------------

fn add(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let base = super::common_base(vm);
    let field = to_long(&arg(a, base));
    let amount = to_long(&arg(a, base + 1));
    if !field_ok(vm, field, base + 1) {
        return Zval::Null;
    }
    let Some(amount) = int32_arg(vm, amount, base + 2) else {
        return Zval::Null;
    };
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    let cal = cal_of(&o).unwrap_or(std::ptr::null_mut());
    let mut status: i32 = U_ZERO_ERROR;
    unsafe { icu::ucal_add(cal, field as i32, amount, &mut status) };
    set_obj(&o, status, None);
    Zval::Bool(check(vm, &o, "Call to underlying method failed"))
}

fn roll(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let base = super::common_base(vm);
    let field = to_long(&arg(a, base));
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    if !field_ok(vm, field, base + 1) {
        return Zval::Null;
    }
    let value = match arg(a, base + 1).deref() {
        Zval::Bool(b) => {
            let name = vm.current_function_name();
            vm.docref_message(
                E::DEPRECATED,
                &name,
                b"Passing bool is deprecated, use 1 or -1 instead",
            );
            if b { 1 } else { -1 }
        }
        v => match int32_arg(vm, to_long(&v), base + 2) {
            Some(x) => x,
            None => return Zval::Null,
        },
    };
    let cal = cal_of(&o).unwrap_or(std::ptr::null_mut());
    let mut status: i32 = U_ZERO_ERROR;
    unsafe { icu::ucal_roll(cal, field as i32, value, &mut status) };
    set_obj(&o, status, None);
    Zval::Bool(check(vm, &o, "Error calling ICU Calendar::roll"))
}

fn clear(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let base = super::common_base(vm);
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    let cal = cal_of(&o).unwrap_or(std::ptr::null_mut());
    if !has_arg(a, base) || arg(a, base).is_null() {
        unsafe { icu::ucal_clear(cal) };
    } else {
        let field = to_long(&arg(a, base));
        if !field_ok(vm, field, base + 1) {
            return Zval::Null;
        }
        unsafe { icu::ucal_clearField(cal, field as i32) };
    }
    Zval::Bool(true)
}

fn set(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let base = super::common_base(vm);
    let n = num_args(vm).saturating_sub(base);
    let mut vals = [0i32; 6];
    for (i, slot) in vals.iter_mut().enumerate().take(n.min(6)) {
        let v = to_long(&arg(a, base + i));
        match int32_arg(vm, v, base + i + 1) {
            Some(x) => *slot = x,
            None => return Zval::Null,
        }
    }
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    let cal = cal_of(&o).unwrap_or(std::ptr::null_mut());
    match n {
        2 => {
            if !field_ok(vm, vals[0] as i64, base + 1) {
                return Zval::Null;
            }
            unsafe { icu::ucal_set(cal, vals[0], vals[1]) };
        }
        3 => set_fields(cal, &vals[..3]),
        4 => {
            vm.throw_error(
                "ArgumentCountError",
                "IntlCalendar::set() has no variant with exactly 4 parameters",
            );
            return Zval::Null;
        }
        5 => set_fields(cal, &vals[..5]),
        _ => set_fields(cal, &vals[..6]),
    }
    Zval::Bool(true)
}

/// `Calendar::set(y, m, d[, h, min[, s]])`: the same fields one at a time.
fn set_fields(cal: *mut icu::UCalendar, vals: &[i32]) {
    const FIELDS: [i32; 6] = [
        FIELD_YEAR,
        FIELD_MONTH,
        FIELD_DATE,
        FIELD_HOUR_OF_DAY,
        FIELD_MINUTE,
        FIELD_SECOND,
    ];
    for (f, v) in FIELDS.iter().zip(vals) {
        unsafe { icu::ucal_set(cal, *f, *v) };
    }
}

fn set_date(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let base = super::common_base(vm);
    let mut vals = [0i32; 3];
    for (i, slot) in vals.iter_mut().enumerate() {
        match int32_arg(vm, to_long(&arg(a, base + i)), base + i + 1) {
            Some(x) => *slot = x,
            None => return Zval::Null,
        }
    }
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    let cal = cal_of(&o).unwrap_or(std::ptr::null_mut());
    set_fields(cal, &vals);
    Zval::Null
}

fn set_date_time(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let base = super::common_base(vm);
    let mut vals = [0i32; 5];
    for (i, slot) in vals.iter_mut().enumerate() {
        match int32_arg(vm, to_long(&arg(a, base + i)), base + i + 1) {
            Some(x) => *slot = x,
            None => return Zval::Null,
        }
    }
    let second = if has_arg(a, base + 5) {
        match arg(a, base + 5).deref() {
            Zval::Null => None,
            v => match int32_arg(vm, to_long(&v), base + 6) {
                Some(x) => Some(x),
                None => return Zval::Null,
            },
        }
    } else {
        None
    };
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    let cal = cal_of(&o).unwrap_or(std::ptr::null_mut());
    match second {
        None => set_fields(cal, &vals),
        Some(s) => {
            let mut all = [0i32; 6];
            all[..5].copy_from_slice(&vals);
            all[5] = s;
            set_fields(cal, &all);
        }
    }
    Zval::Null
}

fn set_time_zone(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let base = super::common_base(vm);
    let tzarg = arg(a, base);
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    if tzarg.is_null() {
        return Zval::Bool(true);
    }
    let Some(id) = process_tz(vm, &tzarg, Some(&o)) else {
        return Zval::Bool(false);
    };
    let u = utf16_of(&id);
    let cal = cal_of(&o).unwrap_or(std::ptr::null_mut());
    let mut status: i32 = U_ZERO_ERROR;
    unsafe { icu::ucal_setTimeZone(cal, u.as_ptr(), u.len() as i32, &mut status) };
    Zval::Bool(true)
}

fn set_first_day_of_week(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let base = super::common_base(vm);
    let dow = to_long(&arg(a, base));
    let Some(dow) = dow_ok(vm, dow, base + 1) else {
        return Zval::Null;
    };
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    let cal = cal_of(&o).unwrap_or(std::ptr::null_mut());
    unsafe { icu::ucal_setAttribute(cal, ATTR_FIRST_DAY_OF_WEEK, dow) };
    Zval::Bool(true)
}

fn set_lenient(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let base = super::common_base(vm);
    let b = crate::vm::ops::truthy(&arg(a, base));
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    let cal = cal_of(&o).unwrap_or(std::ptr::null_mut());
    unsafe { icu::ucal_setAttribute(cal, ATTR_LENIENT, b as i32) };
    Zval::Bool(true)
}

fn set_minimal_days_in_first_week(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let base = super::common_base(vm);
    let days = to_long(&arg(a, base));
    if !(1..=7).contains(&days) {
        vm.arg_value_error(base + 1, "must be between 1 and 7");
        return Zval::Null;
    }
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    let cal = cal_of(&o).unwrap_or(std::ptr::null_mut());
    unsafe { icu::ucal_setAttribute(cal, ATTR_MINIMAL_DAYS_IN_FIRST_WEEK, days as i32) };
    Zval::Bool(true)
}

fn set_repeated_wall_time_option(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let base = super::common_base(vm);
    let option = to_long(&arg(a, base));
    if option != WALLTIME_FIRST && option != WALLTIME_LAST {
        vm.arg_value_error(
            base + 1,
            "must be either IntlCalendar::WALLTIME_FIRST or IntlCalendar::WALLTIME_LAST",
        );
        return Zval::Null;
    }
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    let cal = cal_of(&o).unwrap_or(std::ptr::null_mut());
    unsafe { icu::ucal_setAttribute(cal, ATTR_REPEATED_WALL_TIME, option as i32) };
    Zval::Bool(true)
}

fn set_skipped_wall_time_option(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let base = super::common_base(vm);
    let option = to_long(&arg(a, base));
    if option != WALLTIME_FIRST && option != WALLTIME_LAST && option != WALLTIME_NEXT_VALID {
        vm.arg_value_error(
            base + 1,
            "must be one of IntlCalendar::WALLTIME_FIRST, IntlCalendar::WALLTIME_LAST, or IntlCalendar::WALLTIME_NEXT_VALID",
        );
        return Zval::Null;
    }
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    let cal = cal_of(&o).unwrap_or(std::ptr::null_mut());
    unsafe { icu::ucal_setAttribute(cal, ATTR_SKIPPED_WALL_TIME, option as i32) };
    Zval::Bool(true)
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
        .native(|d: &mut CalData| (d.error.code, d.error.message.clone()))
        .unwrap_or((0, None));
    let name = icu::error_name(code);
    Zval::from(match msg {
        Some(m) => format!("{m}: {name}"),
        None => name.to_string(),
    })
}

// ---- IntlGregorianCalendar -----------------------------------------------------------------

/// `set_gregorian_calendar_time_zone`: adopt PHP's default time zone.
fn adopt_php_time_zone(vm: &mut Vm, cal: *mut icu::UCalendar) -> bool {
    let name = vm.ext.date_timezone.clone();
    if std::str::from_utf8(&name).is_err() {
        super::error_set(
            vm,
            U_ILLEGAL_ARGUMENT_ERROR,
            "Could not create UTF-8 string from PHP's default timezone name (see date_default_timezone_get())",
        );
        return false;
    }
    let u = utf16_of(&name);
    let mut status: i32 = U_ZERO_ERROR;
    unsafe { icu::ucal_setTimeZone(cal, u.as_ptr(), u.len() as i32, &mut status) };
    true
}

/// `_php_intlgregcal_constructor_body`: returns false on a failed construction.
fn greg_body(vm: &mut Vm, a: &mut CallArgs, o: &ZObj) -> bool {
    // the >2-argument deprecation ran before ZPP (builtins::pre_zpp_deprecation)
    let n = num_args(vm);
    if n > 6 {
        vm.throw_error("ArgumentCountError", "Too many arguments");
        return false;
    }
    let mut variant = n;
    while variant > 0 && arg(a, variant - 1).is_null() {
        variant -= 1;
    }
    if variant == 4 {
        vm.throw_error(
            "ArgumentCountError",
            "No variant with 4 arguments (excluding trailing NULLs)",
        );
        return false;
    }
    if variant <= 2 {
        // `Z_PARAM_OBJ_OR_STR_OR_NULL` then `Z_PARAM_STRING_OR_NULL`
        let Some(tzarg) = coerce_manual(vm, a, 0, mask::OBJECT | mask::STRING | mask::NULL) else {
            return false;
        };
        if coerce_manual(vm, a, 1, mask::STRING | mask::NULL).is_none() {
            return false;
        }
        if is_constructed(o) {
            vm.throw_error(
                "Error",
                "IntlGregorianCalendar object is already constructed",
            );
            return false;
        }
        let Some(id) = process_tz(vm, &tzarg, None) else {
            if vm.exception.is_none() {
                vm.throw_error("IntlException", "Constructor failed");
            }
            return false;
        };
        let locale = if has_arg(a, 1) && !arg(a, 1).is_null() {
            vm.zval_to_bytes_silent(&arg(a, 1))
        } else {
            super::default_locale(&*vm.ext.intl_mut()).into_bytes()
        };
        let u = utf16_of(&id);
        let loc = icu::cstring(&locale);
        let mut status: i32 = U_ZERO_ERROR;
        let cal = unsafe {
            icu::ucal_open(
                u.as_ptr(),
                u.len() as i32,
                loc.as_ptr(),
                UCAL_GREGORIAN,
                &mut status,
            )
        };
        if cal.is_null() || icu::u_failure(status) {
            if !cal.is_null() {
                unsafe { icu::ucal_close(cal) };
            }
            super::error_set(
                vm,
                if cal.is_null() && !icu::u_failure(status) {
                    U_ILLEGAL_ARGUMENT_ERROR
                } else {
                    status
                },
                "error creating ICU GregorianCalendar from time zone and locale",
            );
            return false;
        }
        o.native(|d: &mut CalData| d.cal = cal);
        return true;
    }
    // from date/time: 3, 5 or 6 arguments, all ints
    let mut vals = [0i32; 6];
    for (i, slot) in vals.iter_mut().enumerate().take(variant) {
        let Some(v) = coerce_manual_long(vm, a, i) else {
            return false;
        };
        match int32_arg(vm, v, i + 1) {
            Some(x) => *slot = x,
            None => return false,
        }
    }
    if is_constructed(o) {
        vm.throw_error(
            "Error",
            "IntlGregorianCalendar object is already constructed",
        );
        return false;
    }
    let mut status: i32 = U_ZERO_ERROR;
    let cal = unsafe {
        icu::ucal_open(
            std::ptr::null(),
            0,
            std::ptr::null(),
            UCAL_GREGORIAN,
            &mut status,
        )
    };
    if cal.is_null() {
        super::error_set(vm, status, "Error creating ICU GregorianCalendar from date");
        return false;
    }
    // `GregorianCalendar(y, m, d, ...)` starts from cleared fields
    unsafe { icu::ucal_clear(cal) };
    set_fields(cal, &vals[..variant]);
    if !adopt_php_time_zone(vm, cal) {
        unsafe { icu::ucal_close(cal) };
        return false;
    }
    o.native(|d: &mut CalData| d.cal = cal);
    true
}

/// Apply the Gregorian constructor's `Z_PARAM_*` checks to its untyped
/// parameters.
fn coerce_manual(vm: &mut Vm, a: &CallArgs, i: usize, m: u32) -> Option<Zval> {
    let v = arg(a, i);
    let func = vm.frames.last()?.func.clone();
    let strict = vm.frame_strict(vm.frames.len() - 1);
    vm.coerce_arg(&v, &TypeDecl::simple(m), strict, true, &func, i + 1, None)
}

/// `zend_parse_parameters("lll|lll")`.
fn coerce_manual_long(vm: &mut Vm, a: &CallArgs, i: usize) -> Option<i64> {
    let v = coerce_manual(vm, a, i, mask::LONG)?;
    Some(to_long(&v))
}

fn gregorian_construct(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(o) = vm.this() else {
        return Zval::Null;
    };
    // the constructor always reports through exceptions (gregoriancalendar_methods.cpp:217)
    let old_use = vm.ext.intl_mut().use_exceptions;
    let old_level = vm.ext.intl_mut().error_level;
    vm.ext.intl_mut().use_exceptions = true;
    vm.ext.intl_mut().error_level = 0;
    let ok = greg_body(vm, a, &o);
    vm.ext.intl_mut().use_exceptions = old_use;
    vm.ext.intl_mut().error_level = old_level;
    if ok { Zval::Bool(true) } else { Zval::Null }
}

fn greg_create_instance(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(o) = new_greg(vm) else {
        return Zval::Null;
    };
    if greg_body(vm, a, &o) {
        Zval::Obj(o)
    } else {
        Zval::Null
    }
}

/// `IntlGregorianCalendar::createFromDate` / `createFromDateTime`: the same
/// body minus the argument-variant handling.
fn greg_from(vm: &mut Vm, a: &mut CallArgs, nvals: usize, second: bool) -> Zval {
    error_reset(vm);
    let mut vals = [0i32; 6];
    for (i, slot) in vals.iter_mut().enumerate().take(nvals) {
        let v = to_long(&arg(a, i));
        match int32_arg(vm, v, i + 1) {
            Some(x) => *slot = x,
            None => return Zval::Null,
        }
    }
    let extra = if second && has_arg(a, 5) && !arg(a, 5).is_null() {
        match int32_arg(vm, to_long(&arg(a, 5)), 6) {
            Some(x) => Some(x),
            None => return Zval::Null,
        }
    } else {
        None
    };
    let mut status: i32 = U_ZERO_ERROR;
    let cal = unsafe {
        icu::ucal_open(
            std::ptr::null(),
            0,
            std::ptr::null(),
            UCAL_GREGORIAN,
            &mut status,
        )
    };
    if cal.is_null() {
        super::error_set(vm, status, "Error creating ICU GregorianCalendar from date");
        return Zval::Null;
    }
    let mut all = vals;
    if let Some(s) = extra {
        all[5] = s;
    }
    let count = if extra.is_some() { 6 } else { nvals };
    // `GregorianCalendar(y, m, d, ...)` starts from cleared fields
    unsafe { icu::ucal_clear(cal) };
    set_fields(cal, &all[..count]);
    if !adopt_php_time_zone(vm, cal) {
        unsafe { icu::ucal_close(cal) };
        return Zval::Null;
    }
    match from_cal(vm, cal) {
        Some(v) => v,
        None => {
            unsafe { icu::ucal_close(cal) };
            Zval::Null
        }
    }
}

fn create_from_date(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    greg_from(vm, a, 3, false)
}

fn create_from_date_time(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    greg_from(vm, a, 5, true)
}

fn greg_cal_of(vm: &mut Vm, a: &CallArgs) -> Option<(*mut icu::UCalendar, ZObj)> {
    let o = fetch(vm, a)?;
    let cal = cal_of(&o).unwrap_or(std::ptr::null_mut());
    Some((cal, o))
}

fn set_gregorian_change(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let base = super::common_base(vm);
    let date = to_double(&arg(a, base));
    let Some((cal, o)) = greg_cal_of(vm, a) else {
        return Zval::Null;
    };
    let mut status: i32 = U_ZERO_ERROR;
    unsafe { icu::ucal_setGregorianChange(cal, date, &mut status) };
    set_obj(&o, status, None);
    Zval::Bool(check(vm, &o, "error calling ICU method"))
}

fn get_gregorian_change(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some((cal, _o)) = greg_cal_of(vm, a) else {
        return Zval::Null;
    };
    let mut status: i32 = U_ZERO_ERROR;
    Zval::Double(unsafe { icu::ucal_getGregorianChange(cal, &mut status) })
}

fn is_leap_year(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let base = super::common_base(vm);
    let year = to_long(&arg(a, base));
    if int32_arg(vm, year, base + 1).is_none() {
        return Zval::Null;
    }
    let Some(_) = greg_cal_of(vm, a) else {
        return Zval::Null;
    };
    let leap = if year < 1582 {
        year % 4 == 0
    } else {
        year % 4 == 0 && (year % 100 != 0 || year % 400 == 0)
    };
    Zval::Bool(leap)
}

/// `Calendar_clone_obj`.
pub fn clone_data(vm: &mut Vm, o: &ZObj) -> Option<Extra> {
    let cal = cal_of(o)?;
    if cal.is_null() {
        vm.throw_error("Error", "Cannot clone uninitialized IntlCalendar");
        return Some(Extra::None);
    }
    let mut status: i32 = U_ZERO_ERROR;
    let n = unsafe { icu::ucal_clone(cal, &mut status) };
    if n.is_null() || icu::u_failure(status) {
        vm.throw_error("Error", "Failed to clone IntlCalendar");
        return Some(Extra::None);
    }
    Some(Extra::Native(Box::new(CalData {
        cal: n,
        error: Default::default(),
    })))
}

// ---- get_debug_info ------------------------------------------------------------------------

/// (field, name) in `Calendar_get_debug_info`'s order.
const DEBUG_FIELDS: [(i32, &str); 23] = [
    (0, "era"),
    (1, "year"),
    (2, "month"),
    (3, "week of year"),
    (4, "week of month"),
    (6, "day of year"),
    (5, "day of month"),
    (7, "day of week"),
    (8, "day of week in month"),
    (9, "AM/PM"),
    (10, "hour"),
    (11, "hour of day"),
    (12, "minute"),
    (13, "second"),
    (14, "millisecond"),
    (15, "zone offset"),
    (16, "DST offset"),
    (17, "year for week of year"),
    (18, "localized day of week"),
    (19, "extended year"),
    (20, "julian day"),
    (21, "milliseconds in day"),
    (22, "is leap month"),
];

pub fn debug_info(o: &ZObj) -> ZArray {
    let mut out = ZArray::new();
    let cal = cal_of(o).unwrap_or(std::ptr::null_mut());
    let valid = !cal.is_null();
    out.set(Key::from("valid"), Zval::Bool(valid));
    if !valid {
        return out;
    }
    out.set(Key::from("type"), Zval::Str(ZStr::new(cal_type(cal))));
    out.set(
        Key::from("timeZone"),
        Zval::arr(super::timezone::debug_of(cal)),
    );
    let mut status: i32 = U_ZERO_ERROR;
    let p = unsafe { icu::ucal_getLocaleByType(cal, LOCALE_VALID as i32, &mut status) };
    let locale = if icu::u_failure(status) {
        icu::error_name(status).as_bytes().to_vec()
    } else {
        cstr_at(p)
    };
    out.set(Key::from("locale"), Zval::Str(ZStr::new(locale)));
    let mut fields = ZArray::new();
    for (field, name) in DEBUG_FIELDS {
        let mut s: i32 = U_ZERO_ERROR;
        let r = unsafe { icu::ucal_get(cal, field, &mut s) };
        if icu::u_success(s) {
            fields.set(Key::from(name), Zval::Long(r as i64));
        } else {
            fields.set(
                Key::from(name),
                Zval::Str(ZStr::new(icu::error_name(s).as_bytes().to_vec())),
            );
        }
    }
    out.set(Key::from("fields"), Zval::arr(fields));
    out
}

// ---- registration ---------------------------------------------------------------------------

pub static CALENDAR: BuiltinClass = BuiltinClass {
    name: "intlcalendar",
    methods: &[
        ("__construct", construct),
        ("createinstance", create_instance),
        ("equals", equals),
        ("fielddifference", field_difference),
        ("add", add),
        ("after", after),
        ("before", before),
        ("clear", clear),
        ("fromdatetime", from_date_time),
        ("get", get),
        ("getactualmaximum", get_actual_maximum),
        ("getactualminimum", get_actual_minimum),
        ("getavailablelocales", get_available_locales),
        ("getdayofweektype", get_day_of_week_type),
        ("geterrorcode", get_error_code),
        ("geterrormessage", get_error_message),
        ("getfirstdayofweek", get_first_day_of_week),
        ("getgreatestminimum", get_greatest_minimum),
        ("getkeywordvaluesforlocale", get_keyword_values_for_locale),
        ("getleastmaximum", get_least_maximum),
        ("getlocale", get_locale),
        ("getmaximum", get_maximum),
        ("getminimaldaysinfirstweek", get_minimal_days_in_first_week),
        ("setminimaldaysinfirstweek", set_minimal_days_in_first_week),
        ("getminimum", get_minimum),
        ("getnow", get_now),
        ("getrepeatedwalltimeoption", get_repeated_wall_time_option),
        ("getskippedwalltimeoption", get_skipped_wall_time_option),
        ("gettime", get_time),
        ("gettimezone", get_time_zone),
        ("gettype", get_type),
        ("getweekendtransition", get_weekend_transition),
        ("indaylighttime", in_daylight_time),
        ("isequivalentto", is_equivalent_to),
        ("islenient", is_lenient),
        ("isweekend", is_weekend),
        ("roll", roll),
        ("set", set),
        ("isset", is_set),
        ("intlcal_set", set),
        ("setdate", set_date),
        ("setdatetime", set_date_time),
        ("setfirstdayofweek", set_first_day_of_week),
        ("setlenient", set_lenient),
        ("setrepeatedwalltimeoption", set_repeated_wall_time_option),
        ("setskippedwalltimeoption", set_skipped_wall_time_option),
        ("settime", set_time),
        ("settimezone", set_time_zone),
        ("todatetime", to_date_time),
    ],
    create: Some(create),
    no_new: false,
    no_clone: false,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

pub static GREGORIAN_CALENDAR: BuiltinClass = BuiltinClass {
    name: "intlgregoriancalendar",
    methods: &[
        ("__construct", gregorian_construct),
        ("createfromdate", create_from_date),
        ("createfromdatetime", create_from_date_time),
        ("setgregorianchange", set_gregorian_change),
        ("getgregorianchange", get_gregorian_change),
        ("isleapyear", is_leap_year),
    ],
    create: Some(create),
    no_new: false,
    no_clone: false,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

pub static FUNCS: &[crate::builtins::signatures::Function] = &[
    php_function!("intl", "intlcal_create_instance" => create_instance(
        php_param!(timezone: [crate::types::TypeDecl { mask: 33, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlTimeZone")), crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"DateTimeZone"))] }] = php_default!(null)),
        php_param!(locale: (null|string) = php_default!(null))
    ) -> [crate::types::TypeDecl { mask: 1, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlCalendar"))] }]),
    php_function!("intl", "intlcal_get_keyword_values_for_locale" => get_keyword_values_for_locale(
        php_param!(keyword: string),
        php_param!(locale: string),
        php_param!(onlyCommon: bool)
    ) -> [crate::types::TypeDecl { mask: 2, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlIterator"))] }]),
    php_function!("intl", "intlcal_get_now" => get_now() -> float),
    php_function!("intl", "intlcal_get_available_locales" => get_available_locales() -> array),
    php_function!("intl", "intlcal_get" => get(
        php_param!(calendar: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlCalendar"))] }]),
        php_param!(field: int)
    ) -> (false|int)),
    php_function!("intl", "intlcal_get_time" => get_time(
        php_param!(calendar: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlCalendar"))] }])
    ) -> (false|float)),
    php_function!("intl", "intlcal_set_time" => set_time(
        php_param!(calendar: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlCalendar"))] }]),
        php_param!(timestamp: float)
    ) -> bool),
    php_function!("intl", "intlcal_add" => add(
        php_param!(calendar: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlCalendar"))] }]),
        php_param!(field: int),
        php_param!(value: int)
    ) -> bool),
    php_function!("intl", "intlcal_set_time_zone" => set_time_zone(
        php_param!(calendar: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlCalendar"))] }]),
        php_param!(timezone: [crate::types::TypeDecl { mask: 33, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlTimeZone")), crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"DateTimeZone"))] }])
    ) -> bool),
    php_function!("intl", "intlcal_after" => after(
        php_param!(calendar: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlCalendar"))] }]),
        php_param!(other: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlCalendar"))] }])
    ) -> bool),
    php_function!("intl", "intlcal_before" => before(
        php_param!(calendar: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlCalendar"))] }]),
        php_param!(other: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlCalendar"))] }])
    ) -> bool),
    php_function!("intl", "intlcal_set" => set(
        php_param!(calendar: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlCalendar"))] }]),
        php_param!(year: int),
        php_param!(month: int),
        php_param!(dayOfMonth: int = ("UNKNOWN", crate::constexpr::CExpr::Const { name: crate::zval::ZStr::from_slice(b"UNKNOWN"), fallback: None, line: 2 })),
        php_param!(hour: int = ("UNKNOWN", crate::constexpr::CExpr::Const { name: crate::zval::ZStr::from_slice(b"UNKNOWN"), fallback: None, line: 2 })),
        php_param!(minute: int = ("UNKNOWN", crate::constexpr::CExpr::Const { name: crate::zval::ZStr::from_slice(b"UNKNOWN"), fallback: None, line: 2 })),
        php_param!(second: int = ("UNKNOWN", crate::constexpr::CExpr::Const { name: crate::zval::ZStr::from_slice(b"UNKNOWN"), fallback: None, line: 2 }))
    ) -> true; flags: 2048, attrs: vec![crate::func::AttrDecl { name: crate::zval::ZStr::from_slice(b"Deprecated"), args: vec![(Some(crate::zval::ZStr::from_slice(b"since")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"8.4")))), (Some(crate::zval::ZStr::from_slice(b"message")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"use IntlCalendar::set(), IntlCalendar::setDate(), or IntlCalendar::setDateTime() instead"))))], line: 1, strict_types: false, validation_error: None }], line_start: 2, line_end: 2),
    php_function!("intl", "intlcal_roll" => roll(
        php_param!(calendar: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlCalendar"))] }]),
        php_param!(field: int),
        php_param!(value: none)
    ) -> bool),
    php_function!("intl", "intlcal_clear" => clear(
        php_param!(calendar: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlCalendar"))] }]),
        php_param!(field: (null|int) = php_default!(null))
    ) -> true),
    php_function!("intl", "intlcal_field_difference" => field_difference(
        php_param!(calendar: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlCalendar"))] }]),
        php_param!(timestamp: float),
        php_param!(field: int)
    ) -> (false|int)),
    php_function!("intl", "intlcal_get_actual_maximum" => get_actual_maximum(
        php_param!(calendar: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlCalendar"))] }]),
        php_param!(field: int)
    ) -> (false|int)),
    php_function!("intl", "intlcal_get_actual_minimum" => get_actual_minimum(
        php_param!(calendar: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlCalendar"))] }]),
        php_param!(field: int)
    ) -> (false|int)),
    php_function!("intl", "intlcal_get_day_of_week_type" => get_day_of_week_type(
        php_param!(calendar: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlCalendar"))] }]),
        php_param!(dayOfWeek: int)
    ) -> (false|int)),
    php_function!("intl", "intlcal_get_first_day_of_week" => get_first_day_of_week(
        php_param!(calendar: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlCalendar"))] }])
    ) -> (false|int)),
    php_function!("intl", "intlcal_get_least_maximum" => get_least_maximum(
        php_param!(calendar: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlCalendar"))] }]),
        php_param!(field: int)
    ) -> (false|int)),
    php_function!("intl", "intlcal_get_greatest_minimum" => get_greatest_minimum(
        php_param!(calendar: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlCalendar"))] }]),
        php_param!(field: int)
    ) -> (false|int)),
    php_function!("intl", "intlcal_get_locale" => get_locale(
        php_param!(calendar: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlCalendar"))] }]),
        php_param!("type": int)
    ) -> (false|string)),
    php_function!("intl", "intlcal_get_maximum" => get_maximum(
        php_param!(calendar: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlCalendar"))] }]),
        php_param!(field: int)
    ) -> (false|int)),
    php_function!("intl", "intlcal_get_minimal_days_in_first_week" => get_minimal_days_in_first_week(
        php_param!(calendar: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlCalendar"))] }])
    ) -> (false|int)),
    php_function!("intl", "intlcal_set_minimal_days_in_first_week" => set_minimal_days_in_first_week(
        php_param!(calendar: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlCalendar"))] }]),
        php_param!(days: int)
    ) -> true),
    php_function!("intl", "intlcal_get_minimum" => get_minimum(
        php_param!(calendar: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlCalendar"))] }]),
        php_param!(field: int)
    ) -> (false|int)),
    php_function!("intl", "intlcal_get_time_zone" => get_time_zone(
        php_param!(calendar: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlCalendar"))] }])
    ) -> [crate::types::TypeDecl { mask: 2, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlTimeZone"))] }]),
    php_function!("intl", "intlcal_get_type" => get_type(
        php_param!(calendar: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlCalendar"))] }])
    ) -> string),
    php_function!("intl", "intlcal_get_weekend_transition" => get_weekend_transition(
        php_param!(calendar: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlCalendar"))] }]),
        php_param!(dayOfWeek: int)
    ) -> (false|int)),
    php_function!("intl", "intlcal_in_daylight_time" => in_daylight_time(
        php_param!(calendar: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlCalendar"))] }])
    ) -> bool),
    php_function!("intl", "intlcal_is_lenient" => is_lenient(
        php_param!(calendar: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlCalendar"))] }])
    ) -> bool),
    php_function!("intl", "intlcal_is_set" => is_set(
        php_param!(calendar: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlCalendar"))] }]),
        php_param!(field: int)
    ) -> bool),
    php_function!("intl", "intlcal_is_equivalent_to" => is_equivalent_to(
        php_param!(calendar: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlCalendar"))] }]),
        php_param!(other: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlCalendar"))] }])
    ) -> bool),
    php_function!("intl", "intlcal_is_weekend" => is_weekend(
        php_param!(calendar: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlCalendar"))] }]),
        php_param!(timestamp: (null|float) = php_default!(null))
    ) -> bool),
    php_function!("intl", "intlcal_set_first_day_of_week" => set_first_day_of_week(
        php_param!(calendar: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlCalendar"))] }]),
        php_param!(dayOfWeek: int)
    ) -> true),
    php_function!("intl", "intlcal_set_lenient" => set_lenient(
        php_param!(calendar: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlCalendar"))] }]),
        php_param!(lenient: bool)
    ) -> true),
    php_function!("intl", "intlcal_get_repeated_wall_time_option" => get_repeated_wall_time_option(
        php_param!(calendar: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlCalendar"))] }])
    ) -> int),
    php_function!("intl", "intlcal_equals" => equals(
        php_param!(calendar: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlCalendar"))] }]),
        php_param!(other: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlCalendar"))] }])
    ) -> bool),
    php_function!("intl", "intlcal_get_skipped_wall_time_option" => get_skipped_wall_time_option(
        php_param!(calendar: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlCalendar"))] }])
    ) -> int),
    php_function!("intl", "intlcal_set_repeated_wall_time_option" => set_repeated_wall_time_option(
        php_param!(calendar: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlCalendar"))] }]),
        php_param!(option: int)
    ) -> true),
    php_function!("intl", "intlcal_set_skipped_wall_time_option" => set_skipped_wall_time_option(
        php_param!(calendar: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlCalendar"))] }]),
        php_param!(option: int)
    ) -> true),
    php_function!("intl", "intlcal_from_date_time" => from_date_time(
        php_param!(datetime: [crate::types::TypeDecl { mask: 32, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"DateTime"))] }]),
        php_param!(locale: (null|string) = php_default!(null))
    ) -> [crate::types::TypeDecl { mask: 1, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlCalendar"))] }]),
    php_function!("intl", "intlcal_to_date_time" => to_date_time(
        php_param!(calendar: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlCalendar"))] }])
    ) -> [crate::types::TypeDecl { mask: 2, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"DateTime"))] }]),
    php_function!("intl", "intlcal_get_error_code" => get_error_code(
        php_param!(calendar: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlCalendar"))] }])
    ) -> (false|int)),
    php_function!("intl", "intlcal_get_error_message" => get_error_message(
        php_param!(calendar: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlCalendar"))] }])
    ) -> (false|string)),
    php_function!("intl", "intlgregcal_create_instance" => greg_create_instance(
        php_param!(timezoneOrYear: none = ("UNKNOWN", crate::constexpr::CExpr::Const { name: crate::zval::ZStr::from_slice(b"UNKNOWN"), fallback: None, line: 2 })),
        php_param!(localeOrMonth: none = ("UNKNOWN", crate::constexpr::CExpr::Const { name: crate::zval::ZStr::from_slice(b"UNKNOWN"), fallback: None, line: 2 })),
        php_param!(day: none = ("UNKNOWN", crate::constexpr::CExpr::Const { name: crate::zval::ZStr::from_slice(b"UNKNOWN"), fallback: None, line: 2 })),
        php_param!(hour: none = ("UNKNOWN", crate::constexpr::CExpr::Const { name: crate::zval::ZStr::from_slice(b"UNKNOWN"), fallback: None, line: 2 })),
        php_param!(minute: none = ("UNKNOWN", crate::constexpr::CExpr::Const { name: crate::zval::ZStr::from_slice(b"UNKNOWN"), fallback: None, line: 2 })),
        php_param!(second: none = ("UNKNOWN", crate::constexpr::CExpr::Const { name: crate::zval::ZStr::from_slice(b"UNKNOWN"), fallback: None, line: 2 }))
    ) -> [crate::types::TypeDecl { mask: 1, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlGregorianCalendar"))] }]; flags: 2048, attrs: vec![crate::func::AttrDecl { name: crate::zval::ZStr::from_slice(b"Deprecated"), args: vec![(Some(crate::zval::ZStr::from_slice(b"since")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"8.4")))), (Some(crate::zval::ZStr::from_slice(b"message")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"use IntlGregorianCalendar::__construct(), IntlGregorianCalendar::createFromDate(), or IntlGregorianCalendar::createFromDateTime() instead"))))], line: 1, strict_types: false, validation_error: None }], line_start: 2, line_end: 2),
    php_function!("intl", "intlgregcal_set_gregorian_change" => set_gregorian_change(
        php_param!(calendar: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlGregorianCalendar"))] }]),
        php_param!(timestamp: float)
    ) -> bool),
    php_function!("intl", "intlgregcal_get_gregorian_change" => get_gregorian_change(
        php_param!(calendar: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlGregorianCalendar"))] }])
    ) -> float),
    php_function!("intl", "intlgregcal_is_leap_year" => is_leap_year(
        php_param!(calendar: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlGregorianCalendar"))] }]),
        php_param!(year: int)
    ) -> bool),
];

// Owns native handles/scalars only; no collectable PHP references.
crate::native_leaf!(CalData, CalData { cal: _, error: _ });
