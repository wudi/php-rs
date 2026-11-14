//! ext/intl/timezone: the `IntlTimeZone` class (timezone_class.cpp and
//! timezone_methods.cpp). Timezone objects store their ID and rule type in Rust.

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

/// The `TimeZone_object`. An empty ID marks an unconstructed object.
#[derive(Default)]
pub struct TzData {
    id: Vec<u8>,
    uses_simple_timezone_default_savings: bool,
    fixed_singleton: bool,
    host_offset: Option<i32>,
    error: super::IntlError,
}

fn create(_vm: &mut Vm, _ce: &std::rc::Rc<crate::class::ClassEntry>) -> Extra {
    Extra::Native(Box::new(TzData::default()))
}

/// ICU first checks system IDs, then parses custom GMT offsets, and falls
/// back to a fixed-offset unknown zone.
pub fn make(vm: &mut Vm, id: &[u8]) -> Option<Zval> {
    let ce = vm.find_class(b"IntlTimeZone")?;
    let o = vm.instantiate_raw(&ce);
    let (actual, simple) = if id == b"Etc/Unknown"
        || (!id.contains(&0)
            && !id.contains(&b':')
            && canonical_system_zone(id, id.len()).is_some())
    {
        (id.to_vec(), false)
    } else if let Some(custom) = custom_gmt_id(id) {
        (custom.into_bytes(), true)
    } else {
        (b"Etc/Unknown".to_vec(), true)
    };
    o.native(|data: &mut TzData| {
        data.id = actual;
        data.uses_simple_timezone_default_savings = simple;
    });
    Some(Zval::Obj(o))
}

pub fn zone_id(o: &ZObj) -> Option<String> {
    o.native(|d: &mut TzData| String::from_utf8_lossy(&d.id).into_owned())
}

/// `to->utimezone != NULL`.
pub(crate) fn is_constructed(o: &ZObj) -> bool {
    o.native(|d: &mut TzData| !d.id.is_empty()).unwrap_or(false)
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
    // An unrecognized ID becomes Etc/Unknown.
    match make(vm, &id) {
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
    match make(vm, &id) {
        Some(v) => v,
        None => Zval::Null,
    }
}

fn create_default(vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    error_reset(vm);
    let host = &*super::host_timezone::DEFAULT;
    if host.id.is_empty() || host.id == b"Etc/Unknown" {
        return make(vm, b"Etc/Unknown").unwrap_or(Zval::Null);
    }
    if let Some(entry) = zone_entries().find(|entry| entry.id.as_bytes() == host.id)
        && (!(3..=4).contains(&host.id.len()) || entry.raw_offset == host.raw_offset)
    {
        return make(vm, &host.id).unwrap_or(Zval::Null);
    }
    let Some(ce) = vm.find_class(b"IntlTimeZone") else {
        return Zval::Null;
    };
    let zone = vm.instantiate_raw(&ce);
    zone.native(|data: &mut TzData| {
        data.id = host.id.clone();
        data.host_offset = Some(host.raw_offset);
        data.uses_simple_timezone_default_savings = true;
    });
    Zval::Obj(zone)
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
    let value = make(vm, id).unwrap_or(Zval::Null);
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
    dst_savings: i32,
    rules_group: usize,
    cldr_alias: bool,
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
                    cldr_alias: fields.next() == Some("1"),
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
    !id.contains(&0)
        && ((!id.contains(&b':') && canonical_system_zone(id, utf16_len).is_some())
            || id == b"Etc/Unknown"
            || custom_gmt_id(id).is_some())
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
    Zval::from(canonical)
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
    super::check_status(vm, U_ILLEGAL_ARGUMENT_ERROR, "error obtaining IANA ID");
    Zval::Bool(false)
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
    let id = zone_id(&o).unwrap_or_default();
    Zval::Bool(object_observes_daylight(&o, &id))
}

fn object_observes_daylight(o: &ZObj, id: &str) -> bool {
    if o.native(|data: &mut TzData| data.host_offset.is_some())
        .unwrap_or(false)
    {
        return false;
    }
    // ICU bases this query on the current UTC year, independent of the
    // calendar's stored time or PHP's configured timezone.
    let seconds = (super::calendar::now_millis() / 1000.0).floor() as libc::time_t;
    let mut date = std::mem::MaybeUninit::uninit();
    if unsafe { libc::gmtime_r(&seconds, date.as_mut_ptr()) }.is_null() {
        return false;
    }
    let year = unsafe { date.assume_init() }.tm_year + 1900;
    observes_daylight_in_year(id, year)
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
    let id = zone_id(&o).unwrap_or_default();
    let simple = o
        .native(|data: &mut TzData| {
            data.fixed_singleton || data.uses_simple_timezone_default_savings
        })
        .unwrap_or(false);
    let offsets = if simple {
        super::timezone_offsets::fixed(date, local, object_raw_offset(&o, &id))
    } else {
        super::timezone_offsets::named(&id, date, local).unwrap_or_else(|| {
            super::timezone_offsets::fixed(date, local, fixed_raw_offset(&id).unwrap_or(0))
        })
    };
    let Some((raw, dst)) = offsets else {
        set_obj(&o, U_ILLEGAL_ARGUMENT_ERROR, None);
        check(vm, &o, "error obtaining offset");
        return Zval::Bool(false);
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
    Zval::Long(i64::from(object_raw_offset(&o, &id)))
}

fn object_raw_offset(o: &ZObj, id: &str) -> i32 {
    if let Some(raw) = o.native(|data: &mut TzData| data.host_offset).flatten() {
        return raw;
    }
    zone_entries()
        .find(|entry| entry.id == id)
        .map(|entry| entry.raw_offset)
        .or_else(|| fixed_raw_offset(id))
        .unwrap_or(0)
}

fn has_same_rules(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    let other = match a.get(super::common_base(vm)) {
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
        (None, None) => object_raw_offset(&o, &a_id) == object_raw_offset(&other, &b_id),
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
    let id = zone_id(&o).unwrap_or_default();
    let host_offset = o.native(|data: &mut TzData| data.host_offset).flatten();
    if let Some(mut offset) = host_offset.or_else(|| match id.as_str() {
        "GMT+0" | "GMT-0" => None,
        _ => fixed_raw_offset(&id),
    }) {
        // Fixed zones without localized names use GMT. Generic styles can
        // request the hypothetical daylight offset even for fixed rules.
        if daylight && matches!(style, 3 | 4 | 8) {
            offset = offset.saturating_add(dst_savings_for_id(&o, &id));
        }
        let style = match style {
            5 => super::gmt::Style::IsoBasic,
            1 | 3 | 7 => super::gmt::Style::LocalizedShort,
            _ => super::gmt::Style::LocalizedLong,
        };
        return Zval::from(super::gmt::display(offset, &locale, style));
    }
    if matches!(style, 5 | 6) {
        let mut offset = object_raw_offset(&o, &id);
        if daylight && object_observes_daylight(&o, &id) {
            offset += dst_savings_for_id(&o, &id);
        }
        let style = if style == 5 {
            super::gmt::Style::IsoBasic
        } else {
            super::gmt::Style::LocalizedLong
        };
        return Zval::from(super::gmt::display(offset, &locale, style));
    }
    let u = utf16_of(id.as_bytes());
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
    Zval::Long(i64::from(dst_savings_for_id(&o, &id)))
}

fn dst_savings_for_id(o: &ZObj, id: &str) -> i32 {
    let uses_simple_timezone_default_savings = o
        .native(|d: &mut TzData| d.fixed_singleton || d.uses_simple_timezone_default_savings)
        .unwrap_or(false);
    if uses_simple_timezone_default_savings {
        3_600_000
    } else if let Some(entry) = zone_entries().find(|entry| entry.id == id) {
        entry.dst_savings
    } else if custom_gmt_parts(id.as_bytes()).is_some() {
        3_600_000
    } else {
        0
    }
}

fn to_date_time_zone(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    let id = zone_id(&o).unwrap_or_default();
    let Some(ce) = vm.find_class(b"DateTimeZone") else {
        return Zval::Bool(false);
    };
    let Some(z) = vm.instantiate(&ce) else {
        return Zval::Bool(false);
    };
    if id.starts_with("GMT") {
        let off = i64::from(object_raw_offset(&o, &id)) / 1000;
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
        .call_method_func(
            z.clone(),
            c,
            vec![Zval::from(ZStr::from_slice(id.as_bytes()))],
        )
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
static CANONICAL_ZONE_CACHE: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashSet<&'static str>>,
> = std::sync::LazyLock::new(Default::default);

fn canonical_system_zone(id: &[u8], utf16_len: usize) -> Option<&'static ZoneEntry> {
    if utf16_len > 128 {
        return None;
    }
    let prefix = icu::cstr_bytes(id);
    if prefix.contains(&b':') {
        let alias: Vec<u8> = prefix
            .iter()
            .map(|&byte| if byte == b':' { b'/' } else { byte })
            .collect();
        return zone_entries().find(|entry| entry.cldr_alias && entry.id.as_bytes() == alias);
    }
    let entry = zone_entries().find(|entry| entry.id.as_bytes() == prefix)?;
    let mut cache = CANONICAL_ZONE_CACHE
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if prefix == id {
        cache.insert(entry.id);
        Some(entry)
    } else if entry.cldr_alias || cache.contains(entry.id) {
        // CLDR aliases look up their resource key as a NUL-terminated string.
        // System IDs otherwise need a matching key in the canonical cache.
        Some(entry)
    } else {
        None
    }
}

fn get_windows_id(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    set_error_code(vm, U_ZERO_ERROR);
    let id = vm.zval_to_bytes_silent(&arg(a, 0));
    let Some(units) = id_arg(vm, &id) else {
        return Zval::Bool(false);
    };

    if let Some(entry) = canonical_system_zone(&id, units.len())
        && let Some(windows) = IANA_WINDOWS_ZONES
            .lines()
            .skip(2)
            .filter_map(|row| row.split_once('\t'))
            .find_map(|(zone, windows)| (zone == entry.id).then_some(windows))
    {
        return Zval::from(windows);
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

/// `TimeZone_clone_obj`: copy the zone and start with a clean error state.
pub fn clone_data(vm: &mut Vm, o: &ZObj) -> Option<Extra> {
    let data = o.native(|data: &mut TzData| TzData {
        id: data.id.clone(),
        fixed_singleton: data.fixed_singleton,
        host_offset: data.host_offset,
        uses_simple_timezone_default_savings: data.uses_simple_timezone_default_savings,
        error: Default::default(),
    })?;
    if data.id.is_empty() {
        vm.throw_error("Error", "Cannot clone uninitialized IntlTimeZone");
        return Some(Extra::None);
    }
    Some(Extra::Native(Box::new(data)))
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
    Some(i32::from(
        xi != yi || object_raw_offset(x, &xi) != object_raw_offset(y, &yi),
    ))
}

/// `TimeZone_get_debug_info` (timezone_class.cpp:258).
pub fn debug_info(o: &ZObj) -> ZArray {
    if !is_constructed(o) {
        let mut out = ZArray::new();
        out.set(Key::from("valid"), Zval::Bool(false));
        return out;
    }
    let id = zone_id(o).unwrap_or_default();
    debug_with_id(
        id.as_bytes(),
        o.native(|data: &mut TzData| data.host_offset).flatten(),
    )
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
    debug_with_id(&id, None)
}

fn debug_with_id(id: &[u8], host_offset: Option<i32>) -> ZArray {
    let mut out = ZArray::new();
    out.set(Key::from("valid"), Zval::Bool(true));
    out.set(Key::from("id"), Zval::Str(ZStr::new(id.to_vec())));
    let id = std::str::from_utf8(id).unwrap_or_default();
    let now = super::calendar::now_millis();
    if let Some((raw, dst)) = host_offset.map(|raw| (raw, 0)).or_else(|| {
        super::timezone_offsets::named(id, now, false)
            .unwrap_or_else(|| fixed_raw_offset(id).map(|raw| (raw, 0)))
    }) {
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

// Owns no collectable PHP references.
crate::native_leaf!(
    TzData,
    TzData {
        id: _,
        uses_simple_timezone_default_savings: _,
        fixed_singleton: _,
        host_offset: _,
        error: _
    }
);
