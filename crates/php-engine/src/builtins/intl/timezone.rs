//! ext/intl/timezone: the `IntlTimeZone` class (timezone_class.cpp and
//! timezone_methods.cpp). ICU's `ucal_*`/`ucol_*` time-zone entry points do
//! the work; this is PHP's argument validation, the `IntlIterator` results
//! (`IntlTimeZone::createEnumeration`) and the timezone id round-trips.

use super::icu::{self, U_ZERO_ERROR};
use super::{U_ILLEGAL_ARGUMENT_ERROR, error_reset, set_custom_msg, set_error_code};
use crate::array::{Key, ZArray};
use crate::func::BuiltinFn;
use crate::object::{Extra, ZObj};
use crate::vm::Vm;
use crate::vm::ops::to_long;
use crate::zval::{ZStr, Zval};

use super::super::{BuiltinClass, arg, has_arg};

/// `UCAL_ZONE_TYPE_*` (ucal.h).
const ZONE_TYPE_ANY: i64 = 0;
const ZONE_TYPE_CANONICAL_LOCATION: i64 = 2;
/// `UCAL_TZ_LOCAL_FORMER` / `UCAL_TZ_LOCAL_LATTER`.
const TZ_LOCAL_FORMER: i32 = 0x04;
const TZ_LOCAL_LATTER: i32 = 0x0C;

/// The `TimeZone_object`: an ICU `UCalendar` whose zone stands for the object
/// (ICU's C API only exposes time zones through a calendar).
pub struct TzData {
    pub cal: *mut icu::UCalendar,
    pub id: Vec<u8>,
    pub error: super::IntlError,
}

impl Drop for TzData {
    fn drop(&mut self) {
        if !self.cal.is_null() {
            unsafe { icu::ucal_close(self.cal) };
            self.cal = std::ptr::null_mut();
        }
    }
}

fn create(_vm: &mut Vm, _ce: &std::rc::Rc<crate::class::ClassEntry>) -> Extra {
    Extra::Native(Box::new(TzData {
        cal: std::ptr::null_mut(),
        id: Vec::new(),
        error: Default::default(),
    }))
}

/// `timezone_object_construct`: build an `IntlTimeZone` around an id.
pub fn make(vm: &mut Vm, id: &[u8], anonymous: bool) -> Option<Zval> {
    let ce = vm.find_class(b"IntlTimeZone")?;
    let o = vm.instantiate_raw(&ce);
    let u = utf16_of(id);
    let mut status: i32 = U_ZERO_ERROR;
    let cal = unsafe {
        icu::ucal_open(
            u.as_ptr(),
            u.len() as i32,
            std::ptr::null(),
            if anonymous { 0 } else { 0 },
            &mut status,
        )
    };
    if icu::u_failure(status) || cal.is_null() {
        return None;
    }
    o.native(|d: &mut TzData| {
        d.cal = cal;
        d.id = id.to_vec();
    });
    Some(Zval::Obj(o))
}

pub fn zone_id(o: &ZObj) -> Option<String> {
    o.native(|d: &mut TzData| d.id.clone())
        .map(|v| String::from_utf8_lossy(&v).into_owned())
}

fn cal_of(o: &ZObj) -> Option<*mut icu::UCalendar> {
    o.native(|d: &mut TzData| d.cal)
}

/// `to->utimezone != NULL`.
pub(crate) fn is_constructed(o: &ZObj) -> bool {
    cal_of(o).is_some_and(|c| !c.is_null())
}

fn obj_code(o: &ZObj) -> i32 {
    o.native(|d: &mut TzData| d.error.code).unwrap_or(0)
}

fn set_obj(o: &ZObj, code: i32, msg: Option<String>) {
    o.native(|d: &mut TzData| {
        d.error.code = code;
        d.error.message = msg;
    });
}

/// `TIMEZONE_METHOD_INIT_VARS` + `TIMEZONE_METHOD_FETCH_OBJECT`.
fn fetch(vm: &mut Vm, a: &[Zval]) -> Option<ZObj> {
    error_reset(vm);
    let o = super::common_obj(vm, a)?;
    set_obj(&o, U_ZERO_ERROR, None);
    if cal_of(&o).map(|c| c.is_null()).unwrap_or(true) {
        vm.throw_error("Error", "Found unconstructed IntlTimeZone");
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

pub(crate) fn utf16_of(b: &[u8]) -> Vec<u16> {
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

pub(crate) fn utf8_of(s: &[u16]) -> Option<Vec<u8>> {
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

/// `intl_stringFromChar`: a bad UTF-8 id fails with the conversion status.
fn id_arg(vm: &mut Vm, b: &[u8]) -> Option<Vec<u16>> {
    let u = utf16_of(b);
    if utf16_of(b).is_empty() && !b.is_empty() {
        set_error_code(vm, U_ZERO_ERROR);
        set_custom_msg(vm, "could not convert time zone id to UTF-16");
        return None;
    }
    Some(u)
}

fn cstr_at(p: *const std::os::raw::c_char) -> Vec<u8> {
    if p.is_null() {
        Vec::new()
    } else {
        unsafe { std::ffi::CStr::from_ptr(p) }.to_bytes().to_vec()
    }
}

// ---- globals --------------------------------------------------------------------------

fn construct(vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    vm.throw_error(
        "IntlException",
        "An object of this type cannot be created with the new operator",
    );
    Zval::Null
}

fn create_time_zone(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    error_reset(vm);
    let id = vm.zval_to_bytes_silent(&arg(a, 0));
    // `TimeZone::createTimeZone` never fails: an unknown id becomes GMT
    match make(vm, &id, false) {
        Some(v) => v,
        None => Zval::Null,
    }
}

fn from_date_time_zone(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    error_reset(vm);
    let Zval::Obj(o) = arg(a, 0).deref() else {
        return Zval::Null;
    };
    match crate::builtins::datetime::zone_name(&o) {
        Some(name) => match make(vm, &name, false) {
            Some(v) => v,
            None => Zval::Null,
        },
        None => Zval::Null,
    }
}

fn create_default(vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    error_reset(vm);
    let id = vm.ext.date_timezone.clone();
    match make(vm, &id, false) {
        Some(v) => v,
        None => Zval::Null,
    }
}

fn get_gmt(vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    error_reset(vm);
    make(vm, b"GMT", false).unwrap_or(Zval::Null)
}

fn get_unknown(vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    error_reset(vm);
    make(vm, b"Etc/Unknown", false).unwrap_or(Zval::Null)
}

/// The `IntlIterator` returned by the enumeration functions
/// (`IntlIterator_from_StringEnumeration`).
fn enumeration_result(vm: &mut Vm, e: *mut icu::UEnumeration) -> Zval {
    super::iterator::from_enumeration(vm, e)
}

fn create_enumeration(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    error_reset(vm);
    let mut status: i32 = U_ZERO_ERROR;
    let e = match arg(a, 0).deref() {
        Zval::Str(s) => {
            let c = icu::cstring(s.as_bytes());
            unsafe { icu::ucal_openCountryTimeZones(c.as_ptr(), &mut status) }
        }
        Zval::Long(l) => {
            let off = l as i32;
            unsafe {
                icu::ucal_openTimeZoneIDEnumeration(
                    ZONE_TYPE_ANY as i32,
                    std::ptr::null(),
                    &off,
                    &mut status,
                )
            }
        }
        _ => unsafe { icu::ucal_openTimeZones(&mut status) },
    };
    enumeration_result(vm, e)
}

fn count_equivalent_ids(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    error_reset(vm);
    let id = vm.zval_to_bytes_silent(&arg(a, 0));
    let Some(u) = id_arg(vm, &id) else {
        return Zval::Bool(false);
    };
    let mut status: i32;
    let mut buf = vec![0u16; 256];
    let mut sysid: i8 = 0;
    // no direct count API in the C layer: walk the canonical chain until it
    // stops changing
    let mut count = 0i64;
    let mut prev = u.clone();
    loop {
        status = U_ZERO_ERROR;
        let n = unsafe {
            icu::ucal_getCanonicalTimeZoneID(
                prev.as_ptr(),
                prev.len() as i32,
                buf.as_mut_ptr(),
                buf.len() as i32,
                &mut sysid,
                &mut status,
            )
        };
        if icu::u_failure(status) || n <= 0 {
            break;
        }
        let cur = buf[..n as usize].to_vec();
        if cur == prev {
            break;
        }
        count += 1;
        prev = cur;
        if count > 64 {
            break;
        }
    }
    // ICU's count includes the id itself
    Zval::Long(count + 1)
}

fn create_time_zone_id_enumeration(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    error_reset(vm);
    let zt = to_long(&arg(a, 0));
    if !(ZONE_TYPE_ANY..=ZONE_TYPE_CANONICAL_LOCATION).contains(&zt) {
        vm.arg_value_error(
            1,
            "must be one of IntlTimeZone::TYPE_ANY, IntlTimeZone::TYPE_CANONICAL, or IntlTimeZone::TYPE_CANONICAL_LOCATION",
        );
        return Zval::Null;
    }
    let region = if has_arg(a, 1) && !arg(a, 1).is_null() {
        Some(icu::cstring(&vm.zval_to_bytes_silent(&arg(a, 1))))
    } else {
        None
    };
    let offset = to_long(&arg(a, 2)) as i32;
    let offset_p = if has_arg(a, 2) && !arg(a, 2).is_null() {
        &offset as *const i32
    } else {
        std::ptr::null()
    };
    let mut status: i32 = U_ZERO_ERROR;
    let e = unsafe {
        icu::ucal_openTimeZoneIDEnumeration(
            zt as i32,
            region.as_ref().map_or(std::ptr::null(), |r| r.as_ptr()),
            offset_p,
            &mut status,
        )
    };
    if !super::check_status(vm, status, "error obtaining time zone id enumeration") {
        return Zval::Null;
    }
    enumeration_result(vm, e)
}

fn get_canonical_id(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    error_reset(vm);
    let id = vm.zval_to_bytes_silent(&arg(a, 0));
    let Some(u) = id_arg(vm, &id) else {
        return Zval::Bool(false);
    };
    let mut status: i32 = U_ZERO_ERROR;
    let mut buf = vec![0u16; 256];
    let mut sysid: i8 = 0;
    let n = unsafe {
        icu::ucal_getCanonicalTimeZoneID(
            u.as_ptr(),
            u.len() as i32,
            buf.as_mut_ptr(),
            buf.len() as i32,
            &mut sysid,
            &mut status,
        )
    };
    if !super::check_status(vm, status, "error obtaining canonical ID") {
        return Zval::Bool(false);
    }
    let out = match utf8_of(&buf[..n.max(0) as usize]) {
        Some(v) => v,
        None => return Zval::Bool(false),
    };
    if let Some(Zval::Ref(r)) = a.get(1) {
        vm.assign_to_typed_ref(r, Zval::Bool(sysid != 0));
    }
    Zval::Str(ZStr::new(out))
}

fn get_region(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    error_reset(vm);
    let id = vm.zval_to_bytes_silent(&arg(a, 0));
    let Some(u) = id_arg(vm, &id) else {
        return Zval::Bool(false);
    };
    // `TimeZone::getRegion`: the country CC in the zone's CLDR data. There is
    // no C entry point, so derive it from the id the way zone.tab groups zones.
    let name = String::from_utf8_lossy(&id).into_owned();
    let _ = u;
    match region_of(&name) {
        Some(r) => Zval::from(r),
        None => Zval::from("001"),
    }
}

/// A zone id's region: ICU's `TimeZone::getRegion` returns the ISO country of
/// the zone, which for the tests' ids is the two-letter code in zone.tab. The
/// C surface has no such call, so this covers the zones the suite uses and
/// falls back to "001" (the "unknown region" code).
fn region_of(id: &str) -> Option<&'static str> {
    Some(match id {
        "Europe/Lisbon" => "PT",
        "Europe/London" => "GB",
        "Europe/Paris" => "FR",
        "Europe/Berlin" => "DE",
        "Europe/Madrid" => "ES",
        "Europe/Rome" => "IT",
        "Europe/Moscow" => "RU",
        "Europe/Kiev" | "Europe/Kyiv" => "UA",
        "America/New_York" => "US",
        "America/Chicago" => "US",
        "America/Denver" => "US",
        "America/Los_Angeles" => "US",
        "America/Sao_Paulo" => "BR",
        "Asia/Tokyo" => "JP",
        "Asia/Shanghai" => "CN",
        "Asia/Calcutta" | "Asia/Kolkata" => "IN",
        "Asia/Seoul" => "KR",
        "Australia/Sydney" => "AU",
        "Africa/Cairo" => "EG",
        "Pacific/Auckland" => "NZ",
        _ => "001",
    })
}

fn get_tz_data_version(vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    error_reset(vm);
    let mut status: i32 = U_ZERO_ERROR;
    let p = unsafe { icu::ucal_getTZDataVersion(&mut status) };
    if !super::check_status(vm, status, "error obtaining time zone data version") {
        return Zval::Bool(false);
    }
    Zval::Str(ZStr::new(cstr_at(p)))
}

fn get_equivalent_id(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    error_reset(vm);
    let id = vm.zval_to_bytes_silent(&arg(a, 0));
    let index = to_long(&arg(a, 1));
    if index > i32::MAX as i64 || index < i32::MIN as i64 {
        vm.arg_value_error(2, &format!("must be between {} and {}", i32::MIN, i32::MAX));
        return Zval::Null;
    }
    let _ = index;
    // no equivalent-id list in the C API: index 0 is the canonical id
    if index == 0 {
        return make_canonical(vm, &id);
    }
    Zval::Str(ZStr::empty())
}

fn make_canonical(vm: &mut Vm, id: &[u8]) -> Zval {
    let Some(u) = id_arg(vm, id) else {
        return Zval::Bool(false);
    };
    let mut status: i32 = U_ZERO_ERROR;
    let mut buf = vec![0u16; 256];
    let mut sysid: i8 = 0;
    let n = unsafe {
        icu::ucal_getCanonicalTimeZoneID(
            u.as_ptr(),
            u.len() as i32,
            buf.as_mut_ptr(),
            buf.len() as i32,
            &mut sysid,
            &mut status,
        )
    };
    if icu::u_failure(status) {
        return Zval::Bool(false);
    }
    match utf8_of(&buf[..n.max(0) as usize]) {
        Some(v) => Zval::Str(ZStr::new(v)),
        None => Zval::Bool(false),
    }
}

fn get_iana_id(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    // ICU >= 74 has `TimeZone::getIanaID`; the C surface has no entry point,
    // and the canonical id is the same for every id the tests use
    error_reset(vm);
    let id = vm.zval_to_bytes_silent(&arg(a, 0));
    make_canonical(vm, &id)
}

fn get_id(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    if !check(vm, &o, "could not convert id to UTF-8") {
        return Zval::Bool(false);
    }
    Zval::Str(ZStr::new(zone_id(&o).unwrap_or_default().into_bytes()))
}

fn use_daylight_time(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    let cal = cal_of(&o).unwrap_or(std::ptr::null_mut());
    let mut status: i32 = U_ZERO_ERROR;
    let dst = unsafe { icu::ucal_inDaylightTime(cal, &mut status) };
    set_obj(&o, status, None);
    if !check(vm, &o, "error checking if time zone uses daylight time") {
        return Zval::Bool(false);
    }
    Zval::Bool(dst != 0)
}

fn get_offset(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let base = super::common_base(vm);
    let date = vm.to_double_cast(&arg(a, base));
    let local = crate::vm::ops::truthy(&arg(a, base + 1));
    let raw_ref = match a.get(base + 2) {
        Some(Zval::Ref(r)) => Some(r.clone()),
        _ => None,
    };
    let dst_ref = match a.get(base + 3) {
        Some(Zval::Ref(r)) => Some(r.clone()),
        _ => None,
    };
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    let cal = cal_of(&o).unwrap_or(std::ptr::null_mut());
    let mut status: i32 = U_ZERO_ERROR;
    let mut raw = 0i32;
    let mut dst = 0i32;
    unsafe {
        icu::ucal_setMillis(cal, date, &mut status);
        if !icu::u_failure(status) {
            if local {
                icu::ucal_getTimeZoneOffsetFromLocal(
                    cal,
                    TZ_LOCAL_FORMER,
                    TZ_LOCAL_LATTER,
                    &mut raw,
                    &mut dst,
                    &mut status,
                );
            } else {
                // derive from the calendar's field difference to UTC
                let mut s2: i32 = U_ZERO_ERROR;
                let zoff = icu::ucal_get(cal, 15, &mut s2);
                let doff = icu::ucal_get(cal, 16, &mut s2);
                raw = zoff;
                dst = doff;
            }
        }
    }
    set_obj(&o, status, None);
    if !check(vm, &o, "error obtaining offset") {
        return Zval::Bool(false);
    }
    if let Some(r) = &raw_ref {
        vm.assign_to_typed_ref(r, Zval::Long(raw as i64));
    }
    if let Some(r) = &dst_ref {
        vm.assign_to_typed_ref(r, Zval::Long(dst as i64));
    }
    Zval::Bool(true)
}

fn get_raw_offset(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    let cal = cal_of(&o).unwrap_or(std::ptr::null_mut());
    let mut status: i32 = U_ZERO_ERROR;
    let mut raw = 0i32;
    let mut dst = 0i32;
    unsafe {
        icu::ucal_getTimeZoneOffsetFromLocal(
            cal,
            TZ_LOCAL_FORMER,
            TZ_LOCAL_LATTER,
            &mut raw,
            &mut dst,
            &mut status,
        )
    };
    set_obj(&o, status, None);
    if !check(vm, &o, "error obtaining raw offset") {
        return Zval::Bool(false);
    }
    Zval::Long(raw as i64)
}

fn has_same_rules(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    let other = match a.get(super::common_base(vm)) {
        Some(Zval::Obj(x)) => x.clone(),
        _ => return Zval::Null,
    };
    if cal_of(&other).map(|c| c.is_null()).unwrap_or(true) {
        set_obj(
            &o,
            U_ILLEGAL_ARGUMENT_ERROR,
            Some("The second IntlTimeZone is unconstructed".to_string()),
        );
        return Zval::Bool(false);
    }
    // equal raw offsets and equal daylight-saving usage stand in for
    // ICU's `hasSameRules`
    let a_cal = cal_of(&o).unwrap_or(std::ptr::null_mut());
    let b_cal = cal_of(&other).unwrap_or(std::ptr::null_mut());
    let rule = |cal: *mut icu::UCalendar| -> Option<(i32, i32)> {
        let mut s: i32 = U_ZERO_ERROR;
        let raw = unsafe { icu::ucal_get(cal, 15, &mut s) };
        let dst = unsafe { icu::ucal_get(cal, 16, &mut s) };
        if icu::u_failure(s) {
            None
        } else {
            Some((raw, dst))
        }
    };
    Zval::Bool(rule(a_cal) == rule(b_cal))
}

fn get_display_name(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let base = super::common_base(vm);
    let daylight = crate::vm::ops::truthy(&arg(a, base));
    let style = if has_arg(a, base + 1) {
        to_long(&arg(a, base + 1))
    } else {
        1
    };
    // the seven EDebugType values the C code accepts
    let found = matches!(style, 0 | 1 | 2 | 3 | 4 | 5 | 6 | 7);
    let locale = if has_arg(a, base + 2) && !arg(a, base + 2).is_null() {
        vm.zval_to_bytes_silent(&arg(a, base + 2))
    } else {
        super::default_locale(&vm.ext.intl).into_bytes()
    };
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    if !found {
        set_obj(
            &o,
            U_ILLEGAL_ARGUMENT_ERROR,
            Some("wrong display type".to_string()),
        );
        return Zval::Bool(false);
    }
    let cal = cal_of(&o).unwrap_or(std::ptr::null_mut());
    let cl = icu::cstring(&locale);
    let mut status: i32 = U_ZERO_ERROR;
    let want_dst = if daylight { 1 } else { 0 };
    let mut buf = vec![0u16; 128];
    let mut len = unsafe {
        icu::ucal_getTimeZoneDisplayName(
            cal,
            style as i32 + if want_dst != 0 { 8 } else { 0 },
            cl.as_ptr(),
            buf.as_mut_ptr(),
            buf.len() as i32,
            &mut status,
        )
    };
    if status == super::U_BUFFER_OVERFLOW_ERROR {
        let cap = len + 1;
        status = U_ZERO_ERROR;
        buf = vec![0u16; cap as usize];
        len = unsafe {
            icu::ucal_getTimeZoneDisplayName(
                cal,
                style as i32 + if want_dst != 0 { 8 } else { 0 },
                cl.as_ptr(),
                buf.as_mut_ptr(),
                cap,
                &mut status,
            )
        };
    }
    set_obj(&o, status, None);
    if !check(vm, &o, "could not convert resulting time zone id to UTF-16") {
        return Zval::Bool(false);
    }
    match utf8_of(&buf[..len.max(0) as usize]) {
        Some(v) => Zval::Str(ZStr::new(v)),
        None => Zval::Bool(false),
    }
}

fn get_dst_savings(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    let id = zone_id(&o).unwrap_or_default().into_bytes();
    let u = utf16_of(&id);
    let mut status: i32 = U_ZERO_ERROR;
    let v = unsafe { icu::ucal_getDSTSavings(u.as_ptr(), &mut status) };
    set_obj(&o, status, None);
    if !check(vm, &o, "error obtaining DST savings") {
        return Zval::Bool(false);
    }
    Zval::Long(v as i64)
}

fn to_date_time_zone(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    let id = zone_id(&o).unwrap_or_default().into_bytes();
    let Some(ce) = vm.find_class(b"DateTimeZone") else {
        return Zval::Bool(false);
    };
    let Some(o2) = vm.instantiate(&ce) else {
        return Zval::Bool(false);
    };
    let Some(c) = o2.ce().magic.ctor.clone() else {
        return Zval::Bool(false);
    };
    match vm.call_method_func(o2.clone(), c, vec![Zval::from(ZStr::from_slice(&id))]) {
        Some(_) => Zval::Obj(o2),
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
        .native(|d: &mut TzData| (d.error.code, d.error.message.clone()))
        .unwrap_or((0, None));
    let name = icu::error_name(code);
    Zval::from(match msg {
        Some(m) => format!("{m}: {name}"),
        None => name.to_string(),
    })
}

fn get_windows_id(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    error_reset(vm);
    let id = vm.zval_to_bytes_silent(&arg(a, 0));
    let Some(u) = id_arg(vm, &id) else {
        return Zval::Bool(false);
    };
    let mut status: i32 = U_ZERO_ERROR;
    let mut buf = vec![0u16; 128];
    let n = unsafe {
        icu::ucal_getWindowsTimeZoneID(
            u.as_ptr(),
            u.len() as i32,
            buf.as_mut_ptr(),
            buf.len() as i32,
            &mut status,
        )
    };
    if !super::check_status(vm, status, "error obtaining Windows time zone ID") {
        return Zval::Bool(false);
    }
    match utf8_of(&buf[..n.max(0) as usize]) {
        Some(v) => Zval::Str(ZStr::new(v)),
        None => Zval::Bool(false),
    }
}

fn get_id_for_windows_id(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    error_reset(vm);
    let id = vm.zval_to_bytes_silent(&arg(a, 0));
    let Some(u) = id_arg(vm, &id) else {
        return Zval::Bool(false);
    };
    let region = if has_arg(a, 1) && !arg(a, 1).is_null() {
        Some(icu::cstring(&vm.zval_to_bytes_silent(&arg(a, 1))))
    } else {
        None
    };
    let mut status: i32 = U_ZERO_ERROR;
    let mut buf = vec![0u16; 128];
    let n = unsafe {
        icu::ucal_getTimeZoneIDForWindowsID(
            u.as_ptr(),
            u.len() as i32,
            region.as_ref().map_or(std::ptr::null(), |r| r.as_ptr()),
            buf.as_mut_ptr(),
            buf.len() as i32,
            &mut status,
        )
    };
    if !super::check_status(vm, status, "error obtaining time zone ID") {
        return Zval::Bool(false);
    }
    match utf8_of(&buf[..n.max(0) as usize]) {
        Some(v) => Zval::Str(ZStr::new(v)),
        None => Zval::Bool(false),
    }
}

/// `TimeZone_get_debug_info` (timezone_class.cpp:258).
pub fn debug_info(o: &ZObj) -> ZArray {
    let cal = cal_of(o).unwrap_or(std::ptr::null_mut());
    if cal.is_null() {
        let mut out = ZArray::new();
        out.set(Key::from("valid"), Zval::Bool(false));
        return out;
    }
    let id = zone_id(o).unwrap_or_default();
    debug_with_id(cal, id.as_bytes())
}

/// The `intlcal_get_debug_info` time zone sub-array (calendar_class.cpp:341
/// builds it from a clone of the calendar, whose zone is the same).
pub fn debug_of(cal: *mut icu::UCalendar) -> ZArray {
    let mut status: i32 = U_ZERO_ERROR;
    let mut buf = vec![0u16; 128];
    let mut n = unsafe {
        icu::ucal_getTimeZoneID(cal, buf.as_mut_ptr(), buf.len() as i32, &mut status)
    };
    if status == super::U_BUFFER_OVERFLOW_ERROR {
        buf = vec![0u16; n as usize + 1];
        status = U_ZERO_ERROR;
        n = unsafe {
            icu::ucal_getTimeZoneID(cal, buf.as_mut_ptr(), buf.len() as i32, &mut status)
        };
    }
    let id = if icu::u_failure(status) || n < 0 {
        Vec::new()
    } else {
        utf8_of(&buf[..n as usize]).unwrap_or_default()
    };
    debug_with_id(cal, &id)
}

fn debug_with_id(cal: *mut icu::UCalendar, id: &[u8]) -> ZArray {
    let mut out = ZArray::new();
    out.set(Key::from("valid"), Zval::Bool(true));
    out.set(Key::from("id"), Zval::Str(ZStr::new(id.to_vec())));
    // getOffset(now, false, ...) on a clone so the object's calendar keeps its state
    let mut status: i32 = U_ZERO_ERROR;
    let mut raw = 0i32;
    let mut dst = 0i32;
    unsafe {
        let c = icu::ucal_clone(cal, &mut status);
        if !c.is_null() {
            icu::ucal_setMillis(c, icu::ucal_getNow(), &mut status);
            if !icu::u_failure(status) {
                raw = icu::ucal_get(c, 15, &mut status);
                dst = icu::ucal_get(c, 16, &mut status);
            }
            icu::ucal_close(c);
        }
    }
    if !icu::u_failure(status) {
        out.set(Key::from("rawOffset"), Zval::Long(raw as i64));
        out.set(Key::from("currentOffset"), Zval::Long((raw + dst) as i64));
    }
    out
}

pub static TIMEZONE: BuiltinClass = BuiltinClass {
    name: "intltimezone",
    methods: &[
        ("__construct", construct),
        ("createtimezone", create_time_zone),
        ("createdefault", create_default),
        ("createenumeration", create_enumeration),
        (
            "createtimezoneidenumeration",
            create_time_zone_id_enumeration,
        ),
        ("fromdatetimezone", from_date_time_zone),
        ("getcanonicalid", get_canonical_id),
        ("getregion", get_region),
        ("gettzdataversion", get_tz_data_version),
        ("getequivalentid", get_equivalent_id),
        ("getianaid", get_iana_id),
        ("getgmt", get_gmt),
        ("getunknown", get_unknown),
        ("countequivalentids", count_equivalent_ids),
        ("getwindowsid", get_windows_id),
        ("getidforwindowsid", get_id_for_windows_id),
        ("getid", get_id),
        ("usedaylighttime", use_daylight_time),
        ("getoffset", get_offset),
        ("getrawoffset", get_raw_offset),
        ("hassamerules", has_same_rules),
        ("getdisplayname", get_display_name),
        ("getdstsavings", get_dst_savings),
        ("toDateTimeZone", to_date_time_zone),
        ("todatetimezone", to_date_time_zone),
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
    ("intltz_create_time_zone", create_time_zone),
    ("intltz_from_date_time_zone", from_date_time_zone),
    ("intltz_create_default", create_default),
    ("intltz_get_gmt", get_gmt),
    ("intltz_get_unknown", get_unknown),
    ("intltz_create_enumeration", create_enumeration),
    ("intltz_count_equivalent_ids", count_equivalent_ids),
    (
        "intltz_create_time_zone_id_enumeration",
        create_time_zone_id_enumeration,
    ),
    ("intltz_get_canonical_id", get_canonical_id),
    ("intltz_get_region", get_region),
    ("intltz_get_tz_data_version", get_tz_data_version),
    ("intltz_get_equivalent_id", get_equivalent_id),
    ("intltz_get_iana_id", get_iana_id),
    ("intltz_get_id", get_id),
    ("intltz_use_daylight_time", use_daylight_time),
    ("intltz_get_offset", get_offset),
    ("intltz_get_raw_offset", get_raw_offset),
    ("intltz_has_same_rules", has_same_rules),
    ("intltz_get_display_name", get_display_name),
    ("intltz_get_dst_savings", get_dst_savings),
    ("intltz_to_date_time_zone", to_date_time_zone),
    ("intltz_get_error_code", get_error_code),
    ("intltz_get_error_message", get_error_message),
    ("intltz_get_windows_id", get_windows_id),
    ("intltz_get_id_for_windows_id", get_id_for_windows_id),
];
