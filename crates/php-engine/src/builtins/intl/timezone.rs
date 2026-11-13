//! ext/intl/timezone: the `IntlTimeZone` class (timezone_class.cpp and
//! timezone_methods.cpp). ICU's `ucal_*`/`ucol_*` time-zone entry points do
//! the work; this is PHP's argument validation, the `IntlIterator` results
//! (`IntlTimeZone::createEnumeration`) and the timezone id round-trips.

use super::icu::{self, U_ZERO_ERROR};
pub(crate) use super::utf::{utf8_or_none as utf8_of, utf16_or_empty as utf16_of};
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
    uses_simple_timezone_default_savings: bool,
    fixed_singleton: bool,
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
        uses_simple_timezone_default_savings: false,
        fixed_singleton: false,
        error: Default::default(),
    }))
}

/// `timezone_object_construct`: build an `IntlTimeZone` around an id. The
/// stored id is the zone's own `getID()` (ICU canonicalizes: `utc` opens the
/// unknown zone, whose id is `Etc/Unknown`; `GMT+0405` becomes `GMT+04:05`).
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
    let mut actual = Vec::new();
    let mut buf = vec![0u16; 128];
    let mut st: i32 = U_ZERO_ERROR;
    let mut n =
        unsafe { icu::ucal_getTimeZoneID(cal, buf.as_mut_ptr(), buf.len() as i32, &mut st) };
    if st == super::U_BUFFER_OVERFLOW_ERROR {
        buf = vec![0u16; n as usize + 1];
        st = U_ZERO_ERROR;
        n = unsafe { icu::ucal_getTimeZoneID(cal, buf.as_mut_ptr(), buf.len() as i32, &mut st) };
    }
    if !icu::u_failure(st) && n >= 0 {
        actual = utf8_of(&buf[..n as usize]).unwrap_or_default();
    }
    o.native(|d: &mut TzData| {
        d.cal = cal;
        // A custom zero offset or an unrecognized ID can share an exposed
        // ID with a system zone while retaining SimpleTimeZone's DST savings.
        d.uses_simple_timezone_default_savings = (actual == b"Etc/Unknown" && id != actual)
            || (actual == b"GMT"
                && custom_gmt_parts(id).is_some()
                && !zone_entries().any(|entry| entry.id.as_bytes() == id));
        d.id = if actual.is_empty() {
            id.to_vec()
        } else {
            actual
        };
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

pub(crate) fn utf16_status(bytes: &[u8]) -> (Vec<u16>, i32) {
    match super::utf::utf16(bytes) {
        Ok(units) => (units, U_ZERO_ERROR),
        Err(code) => (Vec::new(), code),
    }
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
    if id_arg(vm, &id).is_none() {
        return Zval::Null;
    }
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

fn create_default(vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    error_reset(vm);
    let mut status: i32 = U_ZERO_ERROR;
    let mut buf = vec![0u16; 128];
    let mut n =
        unsafe { icu::ucal_getDefaultTimeZone(buf.as_mut_ptr(), buf.len() as i32, &mut status) };
    if status == super::U_BUFFER_OVERFLOW_ERROR {
        buf = vec![0u16; n as usize + 1];
        status = U_ZERO_ERROR;
        n = unsafe {
            icu::ucal_getDefaultTimeZone(buf.as_mut_ptr(), buf.len() as i32, &mut status)
        };
    }
    if icu::u_failure(status) {
        return Zval::Null;
    }
    let id = utf8_of(&buf[..n.max(0) as usize]).unwrap_or_default();
    make(vm, &id, false).unwrap_or(Zval::Null)
}

fn get_gmt(vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    error_reset(vm);
    fixed_singleton(vm, b"GMT")
}

fn get_unknown(vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    error_reset(vm);
    fixed_singleton(vm, b"Etc/Unknown")
}

fn fixed_singleton(vm: &mut Vm, id: &[u8]) -> Zval {
    let value = make(vm, id, false).unwrap_or(Zval::Null);
    if let Zval::Obj(zone) = &value {
        zone.native(|data: &mut TzData| data.fixed_singleton = true);
    }
    value
}

struct ZoneEntry {
    id: &'static str,
    region: &'static str,
    region_status: i32,
    zone_type: i64,
    raw_offset: i32,
    canonical_id: &'static str,
    iana_id: &'static str,
    dst_savings: i64,
    rules_group: usize,
}

const ZONE_DATA: &str = include_str!("timezone_regions.txt");

fn zone_entries() -> impl Iterator<Item = &'static ZoneEntry> {
    static ENTRIES: std::sync::LazyLock<Vec<ZoneEntry>> = std::sync::LazyLock::new(|| {
        ZONE_DATA
            .lines()
            .skip(3)
            .map(|row| {
                let mut fields = row.split('\t');
                ZoneEntry {
                    id: fields.next().unwrap(),
                    region: fields.next().unwrap(),
                    region_status: fields.next().unwrap().parse().unwrap(),
                    zone_type: fields.next().unwrap().parse().unwrap(),
                    raw_offset: fields.next().unwrap().parse().unwrap(),
                    canonical_id: fields.next().unwrap(),
                    iana_id: fields.next().unwrap(),
                    dst_savings: fields.next().unwrap().parse().unwrap(),
                    rules_group: fields.next().unwrap().parse().unwrap(),
                }
            })
            .collect()
    });
    ENTRIES.iter()
}

fn zone_enumeration(
    vm: &mut Vm,
    zone_type: i64,
    region: Option<&[u8]>,
    offset: Option<i32>,
) -> Zval {
    let items = zone_entries()
        .filter(|entry| {
            entry.zone_type >= zone_type
                && region.is_none_or(|region| {
                    entry
                        .region
                        .as_bytes()
                        .eq_ignore_ascii_case(icu::cstr_bytes(region))
                })
                && offset.is_none_or(|offset| entry.raw_offset == offset)
        })
        .map(|entry| Zval::from(entry.id))
        .collect();
    super::iterator::make(vm, items).unwrap_or(Zval::Bool(false))
}

fn create_enumeration(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    error_reset(vm);
    match arg(a, 0).deref() {
        Zval::Str(s) => zone_enumeration(vm, ZONE_TYPE_ANY, Some(s.as_bytes()), None),
        Zval::Long(l) => {
            let Ok(offset) = i32::try_from(l) else {
                vm.arg_value_error(1, &format!("must be between {} and {}", i32::MIN, i32::MAX));
                return Zval::Null;
            };
            zone_enumeration(vm, ZONE_TYPE_ANY, None, Some(offset))
        }
        _ => zone_enumeration(vm, ZONE_TYPE_ANY, None, None),
    }
}

fn equivalent_zone_group(id: &[u8]) -> Option<&'static str> {
    include_str!("equivalent_zones.txt")
        .lines()
        .skip(3)
        .find(|group| group.split('\t').any(|zone| zone.as_bytes() == id))
}

fn count_equivalent_ids(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    error_reset(vm);
    let id = vm.zval_to_bytes_silent(&arg(a, 0));
    if id_arg(vm, &id).is_none() {
        return Zval::Bool(false);
    }
    Zval::Long(equivalent_zone_group(&id).map_or(0, |group| group.split('\t').count() as i64))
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
        Some(vm.zval_to_bytes_silent(&arg(a, 1)))
    } else {
        None
    };
    let offset_arg = to_long(&arg(a, 2));
    let has_offset = has_arg(a, 2) && !arg(a, 2).is_null();
    if has_offset && !(i32::MIN as i64..=i32::MAX as i64).contains(&offset_arg) {
        vm.arg_value_error(3, &format!("must be between {} and {}", i32::MIN, i32::MAX));
        return Zval::Null;
    }
    zone_enumeration(
        vm,
        zt,
        region.as_deref(),
        has_offset.then_some(offset_arg as i32),
    )
}

fn custom_gmt_parts(id: &[u8]) -> Option<(char, u32, u32, u32)> {
    if !id.get(..3)?.eq_ignore_ascii_case(b"GMT") {
        return None;
    }
    let sign = match *id.get(3)? {
        b'+' => '+',
        b'-' => '-',
        _ => return None,
    };
    let mut groups = [(0, 0); 3];
    let mut count = 0;
    for (index, part) in std::str::from_utf8(&id[4..]).ok()?.split(':').enumerate() {
        let (value, width) = groups.get_mut(index)?;
        for ch in part.chars() {
            let digit = super::uchar::decimal_digit(ch as u32)?;
            // ICU's number parser consumes one digit per UTF-16 code unit.
            for _ in 0..ch.len_utf16() {
                *width += 1;
                if *width > 6 {
                    return None;
                }
                *value = *value * 10 + digit;
            }
        }
        if *width == 0 {
            return None;
        }
        count += 1;
    }
    let [
        (first, width),
        (minute, minute_width),
        (second, second_width),
    ] = groups;
    let (hour, minute, second) = match count {
        1 if width <= 2 => (first, 0, 0),
        1 if width <= 4 => (first / 100, first % 100, 0),
        1 => (first / 10_000, first / 100 % 100, first % 100),
        2 | 3 if width <= 2 && minute_width == 2 && (count == 2 || second_width == 2) => {
            (first, minute, second)
        }
        _ => return None,
    };
    if hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    Some((sign, hour, minute, second))
}

fn custom_gmt_id(id: &[u8]) -> Option<String> {
    let (sign, hour, minute, second) = custom_gmt_parts(id)?;
    Some(if hour == 0 && minute == 0 && second == 0 {
        "GMT".to_owned()
    } else if second == 0 {
        format!("GMT{sign}{hour:02}:{minute:02}")
    } else {
        format!("GMT{sign}{hour:02}:{minute:02}:{second:02}")
    })
}

pub(super) fn known_zone_id(id: &[u8], utf16_len: usize) -> bool {
    canonical_system_zone(id, utf16_len).is_some()
        || id == b"Etc/Unknown"
        || custom_gmt_id(id).is_some()
}

fn get_canonical_id(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    error_reset(vm);
    let id = vm.zval_to_bytes_silent(&arg(a, 0));
    let Some(u) = id_arg(vm, &id) else {
        return Zval::Bool(false);
    };
    if let Some(entry) = canonical_system_zone(&id, u.len()) {
        if let Some(Zval::Ref(r)) = a.get(1) {
            vm.assign_to_typed_ref(r, Zval::Bool(true));
        }
        return Zval::from(entry.canonical_id);
    }
    if !id.contains(&0) {
        let canonical = if id == b"Etc/Unknown" {
            Some("Etc/Unknown".to_owned())
        } else {
            custom_gmt_id(&id)
        };
        let Some(canonical) = canonical else {
            super::check_status(vm, U_ILLEGAL_ARGUMENT_ERROR, "error obtaining canonical ID");
            return Zval::Bool(false);
        };
        if let Some(Zval::Ref(r)) = a.get(1) {
            vm.assign_to_typed_ref(r, Zval::Bool(false));
        }
        return Zval::from(canonical);
    }
    // Other intl methods can populate ICU's embedded-NUL canonical ID cache.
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
    if id_arg(vm, &id).is_none() {
        return Zval::Bool(false);
    }
    if let Some(entry) = zone_entries().find(|entry| entry.id.as_bytes() == id) {
        set_error_code(vm, entry.region_status);
        return Zval::from(entry.region);
    }
    super::check_status(vm, U_ILLEGAL_ARGUMENT_ERROR, "error obtaining region");
    Zval::Bool(false)
}

fn get_tz_data_version(vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    error_reset(vm);
    let version = ZONE_DATA
        .lines()
        .nth(2)
        .and_then(|line| line.strip_prefix("# tzdata="))
        .expect("generated timezone table includes its tzdata version");
    Zval::from(version)
}

fn get_equivalent_id(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    error_reset(vm);
    let id = vm.zval_to_bytes_silent(&arg(a, 0));
    let index = to_long(&arg(a, 1));
    if !(i32::MIN as i64..=i32::MAX as i64).contains(&index) {
        vm.arg_value_error(2, &format!("must be between {} and {}", i32::MIN, i32::MAX));
        return Zval::Null;
    }
    if id_arg(vm, &id).is_none() {
        return Zval::Bool(false);
    }
    let zone = usize::try_from(index).ok().and_then(|index| {
        equivalent_zone_group(&id).and_then(|group| group.split('\t').nth(index))
    });
    Zval::from(zone.unwrap_or_default())
}

fn get_iana_id(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    error_reset(vm);
    let id = vm.zval_to_bytes_silent(&arg(a, 0));
    let Some(u) = id_arg(vm, &id) else {
        return Zval::Bool(false);
    };
    if let Some(entry) = canonical_system_zone(&id, u.len()) {
        return Zval::from(entry.iana_id);
    }
    if !id.contains(&0) {
        super::check_status(vm, U_ILLEGAL_ARGUMENT_ERROR, "error obtaining IANA ID");
        return Zval::Bool(false);
    }
    // An embedded NUL may resolve through ICU's shared canonical ID cache.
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

fn get_id(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    if !check(vm, &o, "could not convert id to UTF-8") {
        return Zval::Bool(false);
    }
    Zval::Str(ZStr::new(zone_id(&o).unwrap_or_default().into_bytes()))
}

fn fixed_raw_offset(id: &str) -> Option<i32> {
    if id == "Etc/Unknown" {
        return Some(0);
    }
    let (sign, hour, minute, second) = custom_gmt_parts(id.as_bytes())?;
    let millis = (hour * 3600 + minute * 60 + second) as i32 * 1000;
    Some(if sign == '-' { -millis } else { millis })
}

fn observes_daylight_in_year(id: &str, year: i32) -> bool {
    include_str!("timezone_daylight.txt")
        .lines()
        .skip(3)
        .find_map(|row| {
            let (zone, rest) = row.split_once('\t')?;
            (zone == id).then_some(rest)
        })
        .and_then(|row| row.split_once('\t'))
        .is_some_and(|(recurring, historical)| {
            recurring.parse::<i32>().is_ok_and(|first| year >= first)
                || historical.split(',').any(|range| {
                    let Some((first, last)) = range.split_once(':') else {
                        return false;
                    };
                    first.parse::<i32>().is_ok_and(|first| year >= first)
                        && last.parse::<i32>().is_ok_and(|last| year <= last)
                })
        })
}

fn use_daylight_time(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    // ICU bases this query on the current UTC year, independent of the
    // calendar's stored time or PHP's configured timezone.
    let seconds = (super::calendar::now_millis() / 1000.0).floor() as libc::time_t;
    let mut date = std::mem::MaybeUninit::uninit();
    if unsafe { libc::gmtime_r(&seconds, date.as_mut_ptr()) }.is_null() {
        return Zval::Bool(false);
    }
    let year = unsafe { date.assume_init() }.tm_year + 1900;
    let id = zone_id(&o).unwrap_or_default();
    Zval::Bool(observes_daylight_in_year(&id, year))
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
    // Leave dates outside the range of ordinary calendar arithmetic to ICU.
    let fixed = (date.abs() <= 8.64e15)
        .then(|| zone_id(&o).and_then(|id| fixed_raw_offset(&id)))
        .flatten();
    let (raw, dst) = if let Some(raw) = fixed {
        (raw, 0)
    } else {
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
        (raw, dst)
    };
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
    let id = zone_id(&o).unwrap_or_default();
    if let Some(entry) = zone_entries().find(|entry| entry.id == id) {
        return Zval::Long(i64::from(entry.raw_offset));
    }
    if let Some(offset) = fixed_raw_offset(&id) {
        return Zval::Long(i64::from(offset));
    }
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
        errors_set(
            vm,
            Some(&o),
            U_ILLEGAL_ARGUMENT_ERROR,
            "The second IntlTimeZone is unconstructed",
        );
        return Zval::Bool(false);
    }
    let a_id = zone_id(&o).unwrap_or_default();
    let b_id = zone_id(&other).unwrap_or_default();
    let group = |zone: &ZObj, id: &str| {
        if zone
            .native(|data: &mut TzData| {
                data.fixed_singleton || data.uses_simple_timezone_default_savings
            })
            .unwrap_or(false)
        {
            return None;
        }
        let id = if id == "Etc/Unknown" { "GMT" } else { id };
        zone_entries()
            .find(|entry| entry.id == id)
            .map(|entry| entry.rules_group)
    };
    let same = match (group(&o, &a_id), group(&other, &b_id)) {
        (Some(a), Some(b)) => a == b,
        (None, None) => {
            fixed_raw_offset(&a_id).unwrap_or(0) == fixed_raw_offset(&b_id).unwrap_or(0)
        }
        _ => false,
    };
    Zval::Bool(same)
}

fn get_display_name(vm: &mut Vm, a: &mut [Zval]) -> Zval {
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
        super::default_locale(&vm.ext.intl).into_bytes()
    };
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    // `TimeZone::SHORT` (1) .. `GENERIC_LOCATION` (8)
    if !(1..=8).contains(&style) {
        errors_set(vm, Some(&o), U_ILLEGAL_ARGUMENT_ERROR, "wrong display type");
        return Zval::Bool(false);
    }
    let id = zone_id(&o).unwrap_or_default().into_bytes();
    let u = utf16_of(&id);
    let cl = icu::cstring(&locale);
    let mut buf = vec![0u16; 128];
    let mut n = unsafe {
        icu::phprs_tz_display_name(
            u.as_ptr(),
            u.len() as i32,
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
                u.as_ptr(),
                u.len() as i32,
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

fn get_dst_savings(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    let id = zone_id(&o).unwrap_or_default();
    let uses_simple_timezone_default_savings = o
        .native(|d: &mut TzData| d.fixed_singleton || d.uses_simple_timezone_default_savings)
        .unwrap_or(false);
    let savings = if uses_simple_timezone_default_savings {
        3_600_000
    } else if let Some(entry) = zone_entries().find(|entry| entry.id == id) {
        entry.dst_savings
    } else if custom_gmt_parts(id.as_bytes()).is_some() {
        3_600_000
    } else {
        0
    };
    Zval::Long(savings)
}

fn to_date_time_zone(vm: &mut Vm, a: &mut [Zval]) -> Zval {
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
        let cal = cal_of(&o).unwrap_or(std::ptr::null_mut());
        let mut status: i32 = U_ZERO_ERROR;
        let raw = unsafe { icu::ucal_get(cal, 15, &mut status) };
        let off = if icu::u_failure(status) {
            0
        } else {
            raw as i64 / 1000
        };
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

const IANA_WINDOWS_ZONES: &str = include_str!("iana_windows_zones.txt");

// ICU caches canonical IDs process-wide. Its cache treats an embedded NUL
// as the end of the key even though an uncached lookup receives the full ID.
static WINDOWS_CANONICAL_CACHE: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashSet<&'static str>>,
> = std::sync::LazyLock::new(Default::default);

fn canonical_system_zone(id: &[u8], utf16_len: usize) -> Option<&'static ZoneEntry> {
    let prefix = icu::cstr_bytes(id);
    let entry = zone_entries().find(|entry| entry.id.as_bytes() == prefix)?;
    let mut cache = WINDOWS_CANONICAL_CACHE
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if prefix == id {
        cache.insert(entry.id);
        Some(entry)
    } else {
        (utf16_len <= 128 && cache.contains(entry.id)).then_some(entry)
    }
}

fn get_windows_id(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    set_error_code(vm, U_ZERO_ERROR);
    let id = vm.zval_to_bytes_silent(&arg(a, 0));
    let Some(units) = id_arg(vm, &id) else {
        return Zval::Bool(false);
    };

    let prefix = icu::cstr_bytes(&id);
    for row in IANA_WINDOWS_ZONES.lines().skip(2) {
        let Some((zone, windows)) = row.split_once('\t') else {
            continue;
        };
        if zone.as_bytes() != prefix {
            continue;
        }
        if canonical_system_zone(&id, units.len()).is_some() {
            return Zval::from(windows);
        }
        // Other intl methods can also populate ICU's canonical ID cache.
        let mut status = U_ZERO_ERROR;
        let mut system = 0;
        let mut buffer = [0; 129];
        unsafe {
            icu::ucal_getCanonicalTimeZoneID(
                units.as_ptr(),
                units.len() as i32,
                buffer.as_mut_ptr(),
                buffer.len() as i32,
                &mut system,
                &mut status,
            )
        };
        if !icu::u_failure(status) && system != 0 {
            return Zval::from(windows);
        }
        break;
    }
    super::error_set(vm, U_ILLEGAL_ARGUMENT_ERROR, "unknown system timezone");
    Zval::Bool(false)
}

const WINDOWS_ZONES: &str = include_str!("windows_zones.txt");

fn get_id_for_windows_id(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    set_error_code(vm, U_ZERO_ERROR);
    let id = vm.zval_to_bytes_silent(&arg(a, 0));
    if id_arg(vm, &id).is_none() {
        return Zval::Bool(false);
    }
    let id = icu::cstr_bytes(&id);
    let region = vm.zval_to_bytes_silent(&arg(a, 1));
    let region = icu::cstr_bytes(&region);
    let mut fallback = None;
    for row in WINDOWS_ZONES.lines().skip(2) {
        let Some((name, mapping)) = row.split_once('\t') else {
            continue;
        };
        if name.as_bytes() != id {
            continue;
        }
        let Some((territory, zone)) = mapping.split_once('\t') else {
            continue;
        };
        if territory.as_bytes() == region {
            return Zval::from(zone);
        }
        if territory == "001" {
            fallback = Some(zone);
        }
    }
    if let Some(zone) = fallback {
        return Zval::from(zone);
    }
    super::error_set(vm, U_ILLEGAL_ARGUMENT_ERROR, "unknown windows timezone");
    Zval::Bool(false)
}

/// `TimeZone_clone_obj`: clone the ICU zone; an unconstructed object throws.
pub fn clone_data(vm: &mut Vm, o: &ZObj) -> Option<Extra> {
    let cal = cal_of(o)?;
    if cal.is_null() {
        vm.throw_error("Error", "Cannot clone uninitialized IntlTimeZone");
        return Some(Extra::None);
    }
    let mut status: i32 = U_ZERO_ERROR;
    let n = unsafe { icu::ucal_clone(cal, &mut status) };
    if icu::u_failure(status) || n.is_null() {
        vm.throw_error("Error", "Failed to clone IntlTimeZone");
        return Some(Extra::None);
    }
    let id = zone_id(o).unwrap_or_default().into_bytes();
    Some(Extra::Native(Box::new(TzData {
        cal: n,
        id,
        fixed_singleton: o
            .native(|data: &mut TzData| data.fixed_singleton)
            .unwrap_or(false),
        uses_simple_timezone_default_savings: o
            .native(|d: &mut TzData| d.uses_simple_timezone_default_savings)
            .unwrap_or(false),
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
    let fixed_class = |zone: &ZObj| {
        zone.native(|data: &mut TzData| {
            data.fixed_singleton || data.uses_simple_timezone_default_savings
        })
    };
    if fixed_class(x) != fixed_class(y) {
        return Some(1);
    }
    let xi = zone_id(x).unwrap_or_default();
    let yi = zone_id(y).unwrap_or_default();
    // Named zones with the same ID have the same rules in the timezone database.
    Some(i32::from(xi != yi))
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
    if let Some(offset) = std::str::from_utf8(id).ok().and_then(fixed_raw_offset) {
        out.set(Key::from("rawOffset"), Zval::Long(i64::from(offset)));
        out.set(Key::from("currentOffset"), Zval::Long(i64::from(offset)));
        return out;
    }
    // getOffset(now, false, ...) on a clone so the object's calendar keeps its state
    let mut status: i32 = U_ZERO_ERROR;
    let mut raw = 0i32;
    let mut dst = 0i32;
    unsafe {
        let c = icu::ucal_clone(cal, &mut status);
        if !c.is_null() {
            icu::ucal_setMillis(c, super::calendar::now_millis(), &mut status);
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

// Owns native handles/scalars only; no collectable PHP references.
crate::native_leaf!(
    TzData,
    TzData {
        cal: _,
        id: _,
        uses_simple_timezone_default_savings: _,
        fixed_singleton: _,
        error: _
    }
);
