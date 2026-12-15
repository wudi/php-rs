//! ext/intl/timezone: the `IntlTimeZone` class (timezone_class.cpp and
//! timezone_methods.cpp). ICU's `ucal_*`/`ucol_*` time-zone entry points do
//! the work; this is PHP's argument validation, the `IntlIterator` results
//! (`IntlTimeZone::createEnumeration`) and the timezone id round-trips.

use crate::args::Arguments as CallArgs;
use std::ffi::c_char;

use super::icu::{self, U_ZERO_ERROR};
use super::{U_ILLEGAL_ARGUMENT_ERROR, error_reset, set_custom_msg, set_error_code};
use crate::array::{Key, ZArray};
use crate::object::{Extra, ZObj};
use crate::vm::Vm;
use crate::vm::ops::to_long;
use crate::zval::{ZStr, Zval};

use super::super::{BuiltinClass, arg, has_arg};

/// `UCAL_ZONE_TYPE_*` (ucal.h).
const ZONE_TYPE_ANY: i64 = 0;
const ZONE_TYPE_CANONICAL_LOCATION: i64 = 2;
/// Owns the same ICU TimeZone object used by PHP.
pub struct TzData {
    zone: *mut std::ffi::c_void,
    pub id: Vec<u8>,
    pub error: super::IntlError,
}

impl Drop for TzData {
    fn drop(&mut self) {
        if !self.zone.is_null() {
            unsafe { icu::phprs_tz_close(self.zone) };
            self.zone = std::ptr::null_mut();
        }
    }
}

fn create(_vm: &mut Vm, _ce: &std::rc::Rc<crate::class::ClassEntry>) -> Extra {
    Extra::Native(Box::new(TzData {
        zone: std::ptr::null_mut(),
        id: Vec::new(),
        error: Default::default(),
    }))
}

#[repr(i32)]
enum ZoneKind {
    Named,
    Default,
    Gmt,
    Unknown,
}

pub fn make(vm: &mut Vm, id: &[u8], _anonymous: bool) -> Option<Zval> {
    make_zone(vm, id, ZoneKind::Named)
}

fn make_zone(vm: &mut Vm, id: &[u8], kind: ZoneKind) -> Option<Zval> {
    let ce = vm.find_class(b"IntlTimeZone")?;
    let o = vm.instantiate_raw(&ce);
    let u = utf16_of(id);
    let zone = unsafe { icu::phprs_tz_open(u.as_ptr(), u.len() as i32, kind as i32) };
    if zone.is_null() {
        return None;
    }
    o.native(|data: &mut TzData| {
        data.zone = zone;
        let mut buf = [0u16; 128];
        let len = unsafe { icu::phprs_tz_id(zone, buf.as_mut_ptr(), buf.len() as i32) } as usize;
        data.id = if len <= buf.len() {
            utf8_of(&buf[..len]).unwrap_or_default()
        } else {
            let mut buf = vec![0u16; len];
            unsafe { icu::phprs_tz_id(zone, buf.as_mut_ptr(), buf.len() as i32) };
            utf8_of(&buf).unwrap_or_default()
        };
    });
    Some(Zval::Obj(o))
}

pub fn zone_id(o: &ZObj) -> Option<String> {
    o.native(|data: &mut TzData| String::from_utf8_lossy(&data.id).into_owned())
}

fn zone_of(o: &ZObj) -> *mut std::ffi::c_void {
    o.native(|data: &mut TzData| data.zone)
        .unwrap_or(std::ptr::null_mut())
}

pub(crate) fn is_constructed(o: &ZObj) -> bool {
    !zone_of(o).is_null()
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
fn fetch(vm: &mut Vm, a: &CallArgs) -> Option<ZObj> {
    error_reset(vm);
    let o = super::common_obj(vm, a)?;
    set_obj(&o, U_ZERO_ERROR, None);
    if !is_constructed(&o) {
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

/// The conversion plus ICU's status: `intl_stringFromChar` reports
/// `U_INVALID_CHAR_FOUND` for malformed UTF-8 rather than failing silently.
/// `intl_errors_set(err, code, msg)`: the object's error and the global one.
fn errors_set(vm: &mut Vm, o: Option<&ZObj>, code: i32, msg: &str) {
    if let Some(o) = o {
        let full = format!("{}(): {msg}", vm.current_function_name());
        set_obj(o, code, Some(full));
    }
    super::error_set(vm, code, msg);
}

pub(crate) fn utf16_status(b: &[u8]) -> (Vec<u16>, i32) {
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
        return (Vec::new(), status);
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
        return (Vec::new(), status);
    }
    out.truncate(got.max(0) as usize);
    (out, U_ZERO_ERROR)
}

pub(crate) fn utf16_of(b: &[u8]) -> Vec<u16> {
    utf16_status(b).0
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
    let (u, status) = utf16_status(b);
    if icu::u_failure(status) {
        super::error_set(vm, status, "could not convert time zone id to UTF-16");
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

fn construct(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    vm.throw_error(
        "IntlException",
        "An object of this type cannot be created with the new operator",
    );
    Zval::Null
}

fn create_time_zone(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    error_reset(vm);
    let id = vm.zval_to_bytes_silent(&arg(a, 0));
    if id_arg(vm, &id).is_none() {
        return Zval::Null;
    }
    // `TimeZone::createTimeZone` never fails: an unknown id becomes GMT
    match make(vm, &id, false) {
        Some(v) => v,
        None => Zval::Null,
    }
}

fn from_date_time_zone(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    error_reset(vm);
    let Zval::Obj(o) = arg(a, 0).deref() else {
        return Zval::Null;
    };
    let Some((kind, name, offset)) = crate::builtins::datetime::zone_parts(&o) else {
        return Zval::Null;
    };
    // `timezone_convert_datetimezone`: an offset zone becomes GMT+hh:mm, other
    // zones keep their name (the abbreviation for TIMELIB_ZONETYPE_ABBR).
    let id = if kind == super::calendar::TIMELIB_ZONETYPE_OFFSET {
        match super::calendar::offset_zone_id(vm, offset, None) {
            Some(v) => v,
            None => return Zval::Null,
        }
    } else {
        name
    };
    if !super::calendar::zone_known(&utf16_of(&id)) {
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
    match make(vm, &id, false) {
        Some(v) => v,
        None => Zval::Null,
    }
}

fn create_default(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    error_reset(vm);
    make_zone(vm, b"", ZoneKind::Default).unwrap_or(Zval::Null)
}

fn get_gmt(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    error_reset(vm);
    make_zone(vm, b"", ZoneKind::Gmt).unwrap_or(Zval::Null)
}

fn get_unknown(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    error_reset(vm);
    make_zone(vm, b"", ZoneKind::Unknown).unwrap_or(Zval::Null)
}

/// The `IntlIterator` returned by the enumeration functions
/// (`IntlIterator_from_StringEnumeration`).
fn enumeration_result(vm: &mut Vm, e: *mut icu::UEnumeration) -> Zval {
    super::iterator::from_enumeration(vm, e)
}

fn create_enumeration(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    error_reset(vm);
    let mut status: i32 = U_ZERO_ERROR;
    let e = match arg(a, 0).deref() {
        Zval::Str(s) => {
            let c = icu::cstring(s.as_bytes());
            unsafe { icu::ucal_openCountryTimeZones(c.as_ptr(), &mut status) }
        }
        Zval::Long(l) => {
            if !(i32::MIN as i64..=i32::MAX as i64).contains(&l) {
                vm.arg_value_error(1, &format!("must be between {} and {}", i32::MIN, i32::MAX));
                return Zval::Null;
            }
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

fn count_equivalent_ids(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    error_reset(vm);
    let id = vm.zval_to_bytes_silent(&arg(a, 0));
    let Some(u) = id_arg(vm, &id) else {
        return Zval::Bool(false);
    };
    let n = unsafe { icu::phprs_tz_count_equivalent_ids(u.as_ptr(), u.len() as i32) };
    Zval::Long(n as i64)
}

fn create_time_zone_id_enumeration(vm: &mut Vm, a: &mut CallArgs) -> Zval {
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
    let offset_arg = to_long(&arg(a, 2));
    let has_offset = has_arg(a, 2) && !arg(a, 2).is_null();
    if has_offset && !(i32::MIN as i64..=i32::MAX as i64).contains(&offset_arg) {
        vm.arg_value_error(3, &format!("must be between {} and {}", i32::MIN, i32::MAX));
        return Zval::Null;
    }
    let offset = offset_arg as i32;
    let offset_p = if has_offset {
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

fn get_canonical_id(vm: &mut Vm, a: &mut CallArgs) -> Zval {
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
    if let Some(Zval::Ref(r)) = a.get(1).as_deref() {
        vm.assign_to_typed_ref(r, Zval::Bool(sysid != 0));
    }
    Zval::Str(ZStr::new(out))
}

fn get_region(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    error_reset(vm);
    let id = vm.zval_to_bytes_silent(&arg(a, 0));
    let Some(u) = id_arg(vm, &id) else {
        return Zval::Bool(false);
    };
    let mut status: i32 = U_ZERO_ERROR;
    // php passes a three-byte buffer, so "001" sets a
    // U_STRING_NOT_TERMINATED_WARNING that still counts as success
    let mut out: [c_char; 3] = [0; 3];
    let n = unsafe {
        icu::phprs_tz_region(
            u.as_ptr(),
            u.len() as i32,
            out.as_mut_ptr(),
            out.len() as i32,
            &mut status,
        )
    };
    if !super::check_status(vm, status, "error obtaining region") {
        return Zval::Bool(false);
    }
    let s: Vec<u8> = out[..n.max(0) as usize]
        .iter()
        .map(|&c| c.to_ne_bytes()[0])
        .collect();
    Zval::Str(ZStr::new(s))
}

fn get_tz_data_version(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    error_reset(vm);
    let mut status: i32 = U_ZERO_ERROR;
    let p = unsafe { icu::ucal_getTZDataVersion(&mut status) };
    if !super::check_status(vm, status, "error obtaining time zone data version") {
        return Zval::Bool(false);
    }
    Zval::Str(ZStr::new(cstr_at(p)))
}

fn get_equivalent_id(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    error_reset(vm);
    let id = vm.zval_to_bytes_silent(&arg(a, 0));
    let index = to_long(&arg(a, 1));
    if !(i32::MIN as i64..=i32::MAX as i64).contains(&index) {
        vm.arg_value_error(2, &format!("must be between {} and {}", i32::MIN, i32::MAX));
        return Zval::Null;
    }
    let Some(u) = id_arg(vm, &id) else {
        return Zval::Bool(false);
    };
    let mut buf = vec![0u16; 256];
    let n = unsafe {
        icu::phprs_tz_equivalent_id(
            u.as_ptr(),
            u.len() as i32,
            index as i32,
            buf.as_mut_ptr(),
            buf.len() as i32,
        )
    };
    match utf8_of(&buf[..n.max(0) as usize]) {
        Some(v) => Zval::Str(ZStr::new(v)),
        None => Zval::Bool(false),
    }
}

fn get_iana_id(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    error_reset(vm);
    let id = vm.zval_to_bytes_silent(&arg(a, 0));
    let Some(u) = id_arg(vm, &id) else {
        return Zval::Bool(false);
    };
    let mut status: i32 = U_ZERO_ERROR;
    let mut buf = vec![0u16; 256];
    let n = unsafe {
        icu::phprs_tz_iana_id(
            u.as_ptr(),
            u.len() as i32,
            buf.as_mut_ptr(),
            buf.len() as i32,
            &mut status,
        )
    };
    if !super::check_status(vm, status, "error obtaining IANA ID") {
        return Zval::Bool(false);
    }
    match utf8_of(&buf[..n.max(0) as usize]) {
        Some(v) => Zval::Str(ZStr::new(v)),
        None => Zval::Bool(false),
    }
}

fn get_id(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    if !check(vm, &o, "could not convert id to UTF-8") {
        return Zval::Bool(false);
    }
    Zval::Str(ZStr::new(zone_id(&o).unwrap_or_default().into_bytes()))
}

fn use_daylight_time(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    Zval::Bool(unsafe { icu::phprs_tz_use_daylight_time(zone_of(&o)) } != 0)
}

fn get_offset(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let base = super::common_base(vm);
    let date = vm.to_double_cast(&arg(a, base));
    let local = crate::vm::ops::truthy(&arg(a, base + 1));
    let raw_ref = match a.get(base + 2).as_deref() {
        Some(Zval::Ref(r)) => Some(r.clone()),
        _ => None,
    };
    let dst_ref = match a.get(base + 3).as_deref() {
        Some(Zval::Ref(r)) => Some(r.clone()),
        _ => None,
    };
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    let mut status = U_ZERO_ERROR;
    let mut raw = 0;
    let mut dst = 0;
    unsafe {
        icu::phprs_tz_offset(
            zone_of(&o),
            date,
            i32::from(local),
            &mut raw,
            &mut dst,
            &mut status,
        )
    };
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

fn get_raw_offset(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    Zval::Long(i64::from(unsafe { icu::phprs_tz_raw_offset(zone_of(&o)) }))
}

fn has_same_rules(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    let other = match a.get(super::common_base(vm)).as_deref() {
        Some(Zval::Obj(x)) => x.clone(),
        _ => return Zval::Null,
    };
    if !is_constructed(&other) {
        errors_set(
            vm,
            Some(&o),
            U_ILLEGAL_ARGUMENT_ERROR,
            "The second IntlTimeZone is unconstructed",
        );
        return Zval::Bool(false);
    }
    Zval::Bool(unsafe { icu::phprs_tz_has_same_rules(zone_of(&o), zone_of(&other)) } != 0)
}

fn get_display_name(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let base = super::common_base(vm);
    let daylight = crate::vm::ops::truthy(&arg(a, base));
    let style = if has_arg(a, base + 1) {
        to_long(&arg(a, base + 1))
    } else {
        2 // TimeZone::LONG
    };
    let locale = if has_arg(a, base + 2) && !arg(a, base + 2).is_null() {
        vm.zval_to_bytes_silent(&arg(a, base + 2))
    } else {
        super::default_locale(&*vm.ext.intl_mut()).into_bytes()
    };
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    // `TimeZone::SHORT` (1) .. `GENERIC_LOCATION` (8)
    if !(1..=8).contains(&style) {
        errors_set(vm, Some(&o), U_ILLEGAL_ARGUMENT_ERROR, "wrong display type");
        return Zval::Bool(false);
    }
    let zone = zone_of(&o);
    let cl = icu::cstring(&locale);
    let mut buf = vec![0u16; 128];
    let mut n = unsafe {
        icu::phprs_tz_display_name(
            zone,
            daylight as i32,
            style as i32,
            cl.as_ptr(),
            buf.as_mut_ptr(),
            buf.len() as i32,
        )
    };
    if n >= buf.len() as i32 {
        buf = vec![0u16; n as usize + 1];
        n = unsafe {
            icu::phprs_tz_display_name(
                zone,
                daylight as i32,
                style as i32,
                cl.as_ptr(),
                buf.as_mut_ptr(),
                buf.len() as i32,
            )
        };
    }
    match utf8_of(&buf[..n.max(0) as usize]) {
        Some(v) => Zval::Str(ZStr::new(v)),
        None => Zval::Bool(false),
    }
}

fn get_dst_savings(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    Zval::Long(i64::from(unsafe { icu::phprs_tz_dst_savings(zone_of(&o)) }))
}

fn to_date_time_zone(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    let id = zone_id(&o).unwrap_or_default().into_bytes();
    let Some(ce) = vm.find_class(b"DateTimeZone") else {
        return Zval::Bool(false);
    };
    let Some(z) = vm.instantiate(&ce) else {
        return Zval::Bool(false);
    };
    if id.starts_with(b"GMT") {
        // the DateTimeZone constructor does not take offset zones
        let off = i64::from(unsafe { icu::phprs_tz_raw_offset(zone_of(&o)) }) / 1000;
        z.native(|d: &mut crate::builtins::datetime::TzData| {
            d.zone = Some(crate::builtins::datetime::TzRef {
                kind: super::calendar::TIMELIB_ZONETYPE_OFFSET,
                tzi: std::ptr::null_mut(),
                offset: off,
                dst: 0,
                abbr: Vec::new(),
            });
        });
        return Zval::Obj(z);
    }
    let Some(c) = z.ce().magic.ctor.clone() else {
        return Zval::Bool(false);
    };
    if vm
        .call_method_func(z.clone(), c, vec![Zval::from(ZStr::from_slice(&id))])
        .is_none()
    {
        // `object_init_with_constructor` failure becomes an IntlException that
        // chains the constructor's own exception
        let prev = vm.exception.take();
        let ex = vm.new_exception(
            b"IntlException",
            b"DateTimeZone constructor threw exception",
            0,
        );
        if let Some(p) = prev {
            crate::vm::errors::set_previous(&ex, &p);
        }
        vm.throw(ex);
        return Zval::Bool(false);
    }
    Zval::Obj(z)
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
        .native(|d: &mut TzData| (d.error.code, d.error.message.clone()))
        .unwrap_or((0, None));
    let name = icu::error_name(code);
    Zval::from(match msg {
        Some(m) => format!("{m}: {name}"),
        None => name.to_string(),
    })
}

fn get_windows_id(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    set_error_code(vm, U_ZERO_ERROR);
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
    if !super::check_status(vm, status, "Unable to get timezone from windows ID") {
        return Zval::Bool(false);
    }
    if n <= 0 {
        super::error_set(vm, U_ILLEGAL_ARGUMENT_ERROR, "unknown system timezone");
        return Zval::Bool(false);
    }
    match utf8_of(&buf[..n.max(0) as usize]) {
        Some(v) => Zval::Str(ZStr::new(v)),
        None => Zval::Bool(false),
    }
}

fn get_id_for_windows_id(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    set_error_code(vm, U_ZERO_ERROR);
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
    if !super::check_status(vm, status, "unable to get windows ID for timezone") {
        return Zval::Bool(false);
    }
    if n <= 0 {
        super::error_set(vm, U_ILLEGAL_ARGUMENT_ERROR, "unknown windows timezone");
        return Zval::Bool(false);
    }
    match utf8_of(&buf[..n.max(0) as usize]) {
        Some(v) => Zval::Str(ZStr::new(v)),
        None => Zval::Bool(false),
    }
}

/// `TimeZone_clone_obj`: clone the ICU zone; an unconstructed object throws.
pub fn clone_data(vm: &mut Vm, o: &ZObj) -> Option<Extra> {
    let zone = o.native(|data: &mut TzData| data.zone)?;
    if zone.is_null() {
        vm.throw_error("Error", "Cannot clone uninitialized IntlTimeZone");
        return Some(Extra::None);
    }
    let cloned = unsafe { icu::phprs_tz_clone(zone) };
    if cloned.is_null() {
        vm.throw_error("Error", "Failed to clone IntlTimeZone");
        return Some(Extra::None);
    }
    let id = zone_id(o).unwrap_or_default().into_bytes();
    Some(Extra::Native(Box::new(TzData {
        zone: cloned,
        id,
        error: Default::default(),
    })))
}

/// `TimeZone_compare_objects`: `ZEND_UNCOMPARABLE` (1) unless the ICU zones
/// compare equal, which `TimeZone::operator==` decides by id.
pub fn compare(vm: &mut Vm, a: &Zval, b: &Zval) -> Option<i32> {
    let (Zval::Obj(x), Zval::Obj(y)) = (a, b) else {
        return None;
    };
    if !x.ce().is_subclass_of_name(b"intltimezone") || !y.ce().is_subclass_of_name(b"intltimezone")
    {
        return None;
    }
    if !is_constructed(x) || !is_constructed(y) {
        vm.throw_error(
            "Exception",
            "Comparison with at least one unconstructed IntlTimeZone operand",
        );
        return Some(1);
    }
    let eq = unsafe { icu::phprs_tz_equals(zone_of(x), zone_of(y)) };
    Some(if eq != 0 { 0 } else { 1 })
}

/// `TimeZone_get_debug_info` (timezone_class.cpp:258).
pub fn debug_info(o: &ZObj) -> ZArray {
    let zone = zone_of(o);
    let mut out = ZArray::new();
    out.set(Key::from("valid"), Zval::Bool(!zone.is_null()));
    if !zone.is_null() {
        out.set(Key::from("id"), Zval::from(zone_id(o).unwrap_or_default()));
        let mut status = U_ZERO_ERROR;
        let mut raw = 0;
        let mut dst = 0;
        unsafe {
            icu::phprs_tz_offset(zone, icu::ucal_getNow(), 0, &mut raw, &mut dst, &mut status)
        };
        if !icu::u_failure(status) {
            out.set(Key::from("rawOffset"), Zval::Long(i64::from(raw)));
            out.set(
                Key::from("currentOffset"),
                Zval::Long(i64::from(raw) + i64::from(dst)),
            );
        }
    }
    out
}

/// The `intlcal_get_debug_info` time zone sub-array (calendar_class.cpp:341
/// builds it from a clone of the calendar, whose zone is the same).
pub(crate) fn debug_of(cal: *mut icu::UCalendar) -> ZArray {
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

pub static FUNCS: &[crate::builtins::signatures::Function] = &[
    php_function!("intl", "intltz_create_time_zone" => create_time_zone(
        php_param!(timezoneId: string)
    ) -> [crate::types::TypeDecl { mask: 1, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlTimeZone"))] }]),
    php_function!("intl", "intltz_from_date_time_zone" => from_date_time_zone(
        php_param!(timezone: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"DateTimeZone"))] }])
    ) -> [crate::types::TypeDecl { mask: 1, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlTimeZone"))] }]),
    php_function!("intl", "intltz_create_default" => create_default() -> [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlTimeZone"))] }]),
    php_function!("intl", "intltz_get_gmt" => get_gmt() -> [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlTimeZone"))] }]),
    php_function!("intl", "intltz_get_unknown" => get_unknown() -> [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlTimeZone"))] }]),
    php_function!("intl", "intltz_create_enumeration" => create_enumeration(
        php_param!(countryOrRawOffset: (null|int|string) = php_default!(null))
    ) -> [crate::types::TypeDecl { mask: 2, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlIterator"))] }]),
    php_function!("intl", "intltz_count_equivalent_ids" => count_equivalent_ids(
        php_param!(timezoneId: string)
    ) -> (false|int)),
    php_function!("intl", "intltz_create_time_zone_id_enumeration" => create_time_zone_id_enumeration(
        php_param!("type": int),
        php_param!(region: (null|string) = php_default!(null)),
        php_param!(rawOffset: (null|int) = php_default!(null))
    ) -> [crate::types::TypeDecl { mask: 2, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlIterator"))] }]),
    php_function!("intl", "intltz_get_canonical_id" => get_canonical_id(
        php_param!(timezoneId: string),
        php_param!(&isSystemId: none = php_default!(null))
    ) -> (false|string)),
    php_function!("intl", "intltz_get_region" => get_region(php_param!(timezoneId: string)) -> (false|string)),
    php_function!("intl", "intltz_get_tz_data_version" => get_tz_data_version() -> (false|string)),
    php_function!("intl", "intltz_get_equivalent_id" => get_equivalent_id(
        php_param!(timezoneId: string),
        php_param!(offset: int)
    ) -> (false|string)),
    php_function!("intl", "intltz_get_iana_id" => get_iana_id(php_param!(timezoneId: string)) -> (false|string)),
    php_function!("intl", "intltz_get_id" => get_id(
        php_param!(timezone: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlTimeZone"))] }])
    ) -> (false|string)),
    php_function!("intl", "intltz_use_daylight_time" => use_daylight_time(
        php_param!(timezone: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlTimeZone"))] }])
    ) -> bool),
    php_function!("intl", "intltz_get_offset" => get_offset(
        php_param!(timezone: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlTimeZone"))] }]),
        php_param!(timestamp: float),
        php_param!(local: bool),
        php_param!(&rawOffset: none),
        php_param!(&dstOffset: none)
    ) -> bool),
    php_function!("intl", "intltz_get_raw_offset" => get_raw_offset(
        php_param!(timezone: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlTimeZone"))] }])
    ) -> int),
    php_function!("intl", "intltz_has_same_rules" => has_same_rules(
        php_param!(timezone: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlTimeZone"))] }]),
        php_param!(other: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlTimeZone"))] }])
    ) -> bool),
    php_function!("intl", "intltz_get_display_name" => get_display_name(
        php_param!(timezone: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlTimeZone"))] }]),
        php_param!(dst: bool = php_default!(false)),
        php_param!(style: int = ("IntlTimeZone::DISPLAY_LONG", crate::constexpr::CExpr::ClassConst { class: crate::constexpr::CClass::Named { name: crate::zval::ZStr::from_slice(b"IntlTimeZone"), attr: crate::constexpr::NameAttr::NotFq }, src: crate::zval::ZStr::from_slice(b"IntlTimeZone"), line: 1, name: Box::new(crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"DISPLAY_LONG")))) })),
        php_param!(locale: (null|string) = php_default!(null))
    ) -> (false|string)),
    php_function!("intl", "intltz_get_dst_savings" => get_dst_savings(
        php_param!(timezone: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlTimeZone"))] }])
    ) -> int),
    php_function!("intl", "intltz_to_date_time_zone" => to_date_time_zone(
        php_param!(timezone: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlTimeZone"))] }])
    ) -> [crate::types::TypeDecl { mask: 2, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"DateTimeZone"))] }]),
    php_function!("intl", "intltz_get_error_code" => get_error_code(
        php_param!(timezone: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlTimeZone"))] }])
    ) -> (false|int)),
    php_function!("intl", "intltz_get_error_message" => get_error_message(
        php_param!(timezone: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"IntlTimeZone"))] }])
    ) -> (false|string)),
    php_function!("intl", "intltz_get_windows_id" => get_windows_id(php_param!(timezoneId: string)) -> (false|string)),
    php_function!("intl", "intltz_get_id_for_windows_id" => get_id_for_windows_id(
        php_param!(timezoneId: string),
        php_param!(region: (null|string) = php_default!(null))
    ) -> (false|string)),
];

// Owns native handles/scalars only; no collectable PHP references.
crate::native_leaf!(
    TzData,
    TzData {
        zone: _,
        id: _,
        error: _
    }
);
