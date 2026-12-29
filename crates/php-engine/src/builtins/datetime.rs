//! ext/date (`ext/date/php_date.c`).
//!
//! Parsing, formatting and timezone resolution go through the vendored
//! timelib C library (`third_party/timelib`, taken from php-src
//! `ext/date/lib`), so `strtotime()`/`DateTime` accept exactly the strings
//! the reference does and `format()`/`diff()` compute identically. This
//! module is the PHP-side object model on top of it.

use crate::args::Arguments as CallArgs;
use std::cell::{LazyCell, RefCell};
use std::collections::HashMap;
use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_int};
use std::rc::Rc;

use super::timelib_ffi as tl;
use super::{BuiltinClass, arg, has_arg, this_obj};
use crate::array::{Key, ZArray};
use crate::class::ClassEntry;
use crate::object::{Extra, ZObj};
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

// ---- timezone info cache -----------------------------------------------------

thread_local! {
    /// `php_date_parse_tzfile`'s cache (`DATEG(tzcache)`): one parsed zone per name.
    static TZ_CACHE: RefCell<HashMap<Vec<u8>, *mut tl::timelib_tzinfo>> = RefCell::new(HashMap::new());
}

fn builtin_db() -> *const tl::timelib_tzdb {
    unsafe { tl::timelib_builtin_db() }
}

extern "C" fn tz_wrapper(
    name: *const c_char,
    _db: *const tl::timelib_tzdb,
    err: *mut c_int,
) -> *mut tl::timelib_tzinfo {
    parse_tzfile(unsafe { CStr::from_ptr(name) }.to_bytes(), Some(err))
}

/// `php_date_parse_tzfile`: cached `timelib_parse_tzfile`.
fn parse_tzfile(name: &[u8], mut err: Option<*mut c_int>) -> *mut tl::timelib_tzinfo {
    if let Some(p) = TZ_CACHE.with(|c| c.borrow().get(name).copied()) {
        return p;
    }
    let Ok(cname) = CString::new(name) else {
        return std::ptr::null_mut();
    };
    let mut code = 0;
    let tzi = unsafe { tl::timelib_parse_tzfile(cname.as_ptr(), builtin_db(), &mut code) };
    if let Some(e) = err.as_mut() {
        unsafe { **e = code };
    }
    if !tzi.is_null() {
        TZ_CACHE.with(|c| c.borrow_mut().insert(name.to_vec(), tzi));
    }
    tzi
}

pub fn tz_valid(name: &[u8]) -> bool {
    match CString::new(name) {
        Ok(n) => unsafe { tl::timelib_timezone_id_is_valid(n.as_ptr(), builtin_db()) != 0 },
        Err(_) => false,
    }
}

// ---- timelib_time helpers ----------------------------------------------------

/// Owned `timelib_time`, freed on drop (`timelib_time_dtor`).
pub struct TimeBox(*mut tl::timelib_time);

impl TimeBox {
    pub(crate) fn new() -> TimeBox {
        TimeBox(unsafe { tl::timelib_time_ctor() })
    }
    fn from_raw(p: *mut tl::timelib_time) -> TimeBox {
        TimeBox(p)
    }
    fn clone_time(&self) -> TimeBox {
        TimeBox(unsafe { tl::timelib_time_clone(self.0) })
    }
    fn t(&self) -> &tl::timelib_time {
        unsafe { &*self.0 }
    }
    fn m(&mut self) -> &mut tl::timelib_time {
        unsafe { &mut *self.0 }
    }
}

impl Drop for TimeBox {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { tl::timelib_time_dtor(self.0) };
        }
    }
}

impl Clone for TimeBox {
    fn clone(&self) -> TimeBox {
        self.clone_time()
    }
}

/// Owned `timelib_rel_time`.
pub struct RelBox(*mut tl::timelib_rel_time);

impl RelBox {
    fn clone_rel(&self) -> RelBox {
        RelBox(unsafe { tl::timelib_rel_time_clone(self.0) })
    }
    fn r(&self) -> &tl::timelib_rel_time {
        unsafe { &*self.0 }
    }
    fn m(&mut self) -> &mut tl::timelib_rel_time {
        unsafe { &mut *self.0 }
    }
}

impl Drop for RelBox {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { tl::timelib_rel_time_dtor(self.0) };
        }
    }
}

impl Clone for RelBox {
    fn clone(&self) -> RelBox {
        self.clone_rel()
    }
}

fn cstr_bytes(p: *const c_char) -> Vec<u8> {
    if p.is_null() {
        Vec::new()
    } else {
        unsafe { CStr::from_ptr(p) }.to_bytes().to_vec()
    }
}

fn with_cstr<R>(bytes: &[u8], f: impl FnOnce(*const c_char) -> R) -> Option<R> {
    let c = CString::new(bytes).ok()?;
    Some(f(c.as_ptr()))
}

/// The first parse error as PHP reports it: `(position, character, message)`.
fn first_error(err: *mut tl::timelib_error_container) -> Option<(i32, u8, Vec<u8>)> {
    if err.is_null() {
        return None;
    }
    let e = unsafe { &*err };
    if e.error_count == 0 || e.error_messages.is_null() {
        return None;
    }
    let m = unsafe { &*e.error_messages };
    Some((
        m.position,
        m.character.to_ne_bytes()[0],
        cstr_bytes(m.message as *const c_char),
    ))
}

fn free_errors(err: *mut tl::timelib_error_container) {
    if !err.is_null() {
        unsafe { tl::timelib_error_container_dtor(err) };
    }
}

/// `update_errors_warnings`: keep the last container that actually reported
/// something; a clean parse clears it.
fn update_errors_warnings(vm: &mut Vm, err: *mut tl::timelib_error_container) {
    vm.ext.date_last_errors = None;
    if err.is_null() {
        return;
    }
    let e = unsafe { &*err };
    if e.warning_count == 0 && e.error_count == 0 {
        return;
    }
    let mut a = ZArray::new();
    error_container(vm, &mut a, err);
    vm.ext.date_last_errors = Some(a);
}

/// `timelib_strtotime` into an owned time plus its error container.
fn strtotime(s: &[u8]) -> Option<(TimeBox, *mut tl::timelib_error_container)> {
    let mut err: *mut tl::timelib_error_container = std::ptr::null_mut();
    let t = with_cstr(s, |p| unsafe {
        tl::timelib_strtotime(p, s.len(), &mut err, builtin_db(), Some(tz_wrapper))
    })?;
    Some((TimeBox::from_raw(t), err))
}

/// `get_timezone_info()`: the default timezone as a tzinfo.
fn default_tz(vm: &Vm) -> *mut tl::timelib_tzinfo {
    parse_tzfile(&vm.ext.date_timezone, None)
}

fn default_timezone(vm: &Vm) -> Vec<u8> {
    vm.ext.date_timezone.clone()
}

pub(crate) fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn now_usecs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_micros() as i64)
        .unwrap_or(0)
}

// ---- the date object ---------------------------------------------------------

/// The timezone a DateTime carries: `zone_type` plus its payload.
pub struct TzRef {
    pub kind: c_int,
    /// `TIMELIB_ZONETYPE_ID`
    pub tzi: *mut tl::timelib_tzinfo,
    /// `TIMELIB_ZONETYPE_OFFSET` / `ABBR` offset
    pub offset: i64,
    /// `TIMELIB_ZONETYPE_ABBR` dst flag and abbreviation
    pub dst: c_int,
    pub abbr: Vec<u8>,
}

impl TzRef {
    fn from_time(t: &tl::timelib_time) -> TzRef {
        TzRef {
            kind: t.zone_type as c_int,
            tzi: t.tz_info,
            offset: t.z as i64,
            dst: t.dst,
            abbr: cstr_bytes(t.tz_abbr),
        }
    }
    /// The name `DateTimeZone::getName()` and `var_dump` report.
    fn name(&self) -> Vec<u8> {
        match self.kind {
            tl::TIMELIB_ZONETYPE_ID => {
                if self.tzi.is_null() {
                    Vec::new()
                } else {
                    cstr_bytes(unsafe { (*self.tzi).name })
                }
            }
            tl::TIMELIB_ZONETYPE_ABBR => self.abbr.clone(),
            _ => date_create_tz_offset_str(self.offset),
        }
    }
}

/// `date_create_tz_offset_str` in the pinned php-src. `snprintf` writes into
/// `sizeof("+05:00")` or `sizeof("+05:00:01")` and the zend_string length is
/// the untruncated return value, so a 100-hour offset is `"+100:3\0"`.
/// Format `e` uses a 97-byte buffer and keeps the full text (`offset_name`).
fn date_create_tz_offset_str(offset: i64) -> Vec<u8> {
    let full = offset_name(offset);
    let size = if offset % 60 == 0 { 7 } else { 10 };
    if full.len() < size {
        return full;
    }
    let mut out = full[..size - 1].to_vec();
    out.push(0);
    out
}

/// Full offset text (`+05:00` / `+05:00:01`), as `date_format`'s `e` prints it.
fn offset_name(offset: i64) -> Vec<u8> {
    let secs = offset % 60;
    let sign = if offset < 0 { '-' } else { '+' };
    if secs == 0 {
        format!(
            "{sign}{:02}:{:02}",
            (offset / 3600).abs(),
            ((offset % 3600) / 60).abs()
        )
        .into_bytes()
    } else {
        format!(
            "{sign}{:02}:{:02}:{:02}",
            (offset / 3600).abs(),
            ((offset % 3600) / 60).abs(),
            secs.abs()
        )
        .into_bytes()
    }
}

/// Native state of a DateTime / DateTimeImmutable object.
pub struct DateData {
    pub time: Option<TimeBox>,
}

/// Native state of a DateTimeZone object.
pub struct TzData {
    pub zone: Option<TzRef>,
}

/// Native state of a DateInterval object.
pub struct IntervalData {
    pub diff: Option<RelBox>,
    pub from_string: bool,
    pub date_string: Option<Vec<u8>>,
    /// `civil_or_wall == PHP_DATE_WALL`
    pub wall: bool,
}

/// Native state of a DatePeriod object.
pub struct PeriodData {
    pub start: Option<TimeBox>,
    pub current: Option<TimeBox>,
    pub end: Option<TimeBox>,
    pub interval: Option<RelBox>,
    pub recurrences: i64,
    pub include_start_date: bool,
    pub include_end_date: bool,
    /// class of the dates this period yields (`start_ce`)
    pub start_ce: Option<Rc<ClassEntry>>,
}

fn is_date_class(ce: &Rc<ClassEntry>) -> bool {
    ce.is_subclass_of_name(b"datetime") || ce.is_subclass_of_name(b"datetimeimmutable")
}

fn is_immutable(ce: &Rc<ClassEntry>) -> bool {
    ce.is_subclass_of_name(b"datetimeimmutable")
}

fn create_date(_vm: &mut Vm, _ce: &Rc<ClassEntry>) -> Extra {
    Extra::Native(Box::new(DateData { time: None }))
}

fn create_tz(_vm: &mut Vm, _ce: &Rc<ClassEntry>) -> Extra {
    Extra::Native(Box::new(TzData { zone: None }))
}

fn create_interval(_vm: &mut Vm, _ce: &Rc<ClassEntry>) -> Extra {
    Extra::Native(Box::new(IntervalData {
        diff: None,
        from_string: false,
        date_string: None,
        wall: false,
    }))
}

fn create_period_data() -> PeriodData {
    // date_object_new_period() leaves the struct zeroed until __construct
    PeriodData {
        start: None,
        current: None,
        end: None,
        interval: None,
        recurrences: 0,
        include_start_date: false,
        include_end_date: false,
        start_ce: None,
    }
}

fn create_period(_vm: &mut Vm, _ce: &Rc<ClassEntry>) -> Extra {
    Extra::Native(Box::new(create_period_data()))
}

// ---- DateTime construction ---------------------------------------------------

/// `php_date_initialize`: parse `time_str` and apply `$timezone`.
///
/// Returns the error message for `PHP_DATE_INIT_CTOR` (the constructor throws
/// it) or `None` on success; `retry` reports a plain parse failure.
enum InitResult {
    Ok,
    /// parse failed; the message is already formatted for the constructor
    ParseError(Vec<u8>),
}

fn initialize_date(
    vm: &mut Vm,
    time: &mut Option<TimeBox>,
    time_str: Option<&[u8]>,
    format: Option<&[u8]>,
    timezone: Option<&ZObj>,
    _ctor: bool,
) -> InitResult {
    let mut time_str = time_str.unwrap_or(b"").to_vec();
    if time_str.is_empty() && format.is_none() {
        time_str = b"now".to_vec();
    }

    let (parsed, err) = if let Some(fmt) = format {
        let mut e: *mut tl::timelib_error_container = std::ptr::null_mut();
        let p = with_cstr(fmt, |fp| {
            with_cstr(&time_str, |sp| unsafe {
                tl::timelib_parse_from_format(
                    fp,
                    sp,
                    time_str.len(),
                    &mut e,
                    builtin_db(),
                    Some(tz_wrapper),
                )
            })
        });
        match p {
            Some(Some(t)) => (TimeBox::from_raw(t), e),
            _ => return InitResult::ParseError(Vec::new()),
        }
    } else {
        match strtotime(&time_str) {
            Some(x) => x,
            None => return InitResult::ParseError(Vec::new()),
        }
    };

    update_errors_warnings(vm, err);
    let mut parsed = parsed;
    let had_error = err.is_null() || unsafe { (*err).error_count } > 0;
    if had_error && let Some((pos, ch, msg)) = first_error(err) {
        let ch = if ch == 0 { b' ' } else { ch };
        let mut m = b"Failed to parse time string (".to_vec();
        m.extend_from_slice(&time_str);
        m.extend_from_slice(format!(") at position {pos} (").as_bytes());
        m.push(ch);
        m.extend_from_slice(b"): ");
        m.extend_from_slice(&msg);
        free_errors(err);
        return InitResult::ParseError(m);
    }
    free_errors(err);

    // the timezone `$timezone` names, else the parsed zone, else the default
    let tz = match timezone {
        Some(o) if is_tz(o) => {
            let Some(z) = tz_object_zone(o) else {
                // date_initialize_timezone's `default:` case
                vm.throw_error(
                    "Error",
                    "The DateTimeZone object has not been correctly initialized by its constructor",
                );
                return InitResult::ParseError(Vec::new());
            };
            Some(z)
        }
        _ => timezone.and_then(tz_object_zone),
    };
    let mut now = TimeBox::new();
    match &tz {
        Some(z) => apply_zone(&mut now, z),
        None => {
            now.m().zone_type = tl::TIMELIB_ZONETYPE_ID as u32;
            now.m().tz_info = default_tz(vm);
        }
    }
    unsafe { tl::timelib_unixtime2local(now.0, now_secs()) };
    now.m().us = now_usecs();

    if format.is_none() && time_str == b"now" {
        *time = Some(now);
        return InitResult::Ok;
    }

    let options = if format.is_some() {
        tl::TIMELIB_NO_CLONE | tl::TIMELIB_OVERRIDE_TIME
    } else {
        tl::TIMELIB_NO_CLONE
    };
    unsafe { tl::timelib_fill_holes(parsed.0, now.0, options) };

    let tzi = if let Some(z) = &tz {
        if z.kind == tl::TIMELIB_ZONETYPE_ID {
            z.tzi
        } else {
            std::ptr::null_mut()
        }
    } else {
        unsafe { (*now.0).tz_info }
    };
    unsafe { tl::timelib_update_ts(parsed.0, tzi) };
    unsafe { tl::timelib_update_from_sse(parsed.0) };
    parsed.m().have_relative = 0;
    *time = Some(parsed);
    InitResult::Ok
}

fn apply_zone(t: &mut TimeBox, z: &TzRef) {
    match z.kind {
        tl::TIMELIB_ZONETYPE_OFFSET => unsafe {
            tl::timelib_set_timezone_from_offset(t.0, z.offset)
        },
        tl::TIMELIB_ZONETYPE_ABBR => {
            let mut abbr = z.abbr.clone();
            abbr.push(0);
            unsafe {
                tl::timelib_set_timezone_from_abbr(
                    t.0,
                    tl::timelib_abbr_info {
                        utc_offset: z.offset,
                        abbr: abbr.as_ptr() as *mut c_char,
                        dst: z.dst,
                    },
                )
            }
        }
        _ => unsafe { tl::timelib_set_timezone(t.0, z.tzi) },
    }
}

fn tz_object_zone(o: &ZObj) -> Option<TzRef> {
    o.native(|d: &mut TzData| d.zone.clone()).flatten()
}

/// ext/intl's view of a `DateTimeZone`: (zone_type, name, utc offset seconds).
#[cfg(feature = "ext-intl")]
pub(crate) fn zone_parts(o: &ZObj) -> Option<(c_int, Vec<u8>, i64)> {
    tz_object_zone(o).map(|z| (z.kind, z.name(), z.offset))
}

/// ext/intl's view of a DateTime's own zone: `None` when the object is
/// unconstructed, else (is_localtime, zone_type, name/abbreviation, offset).
#[cfg(feature = "ext-intl")]
pub(crate) fn datetime_zone_parts(o: &ZObj) -> Option<(bool, c_int, Vec<u8>, i64)> {
    o.native(|d: &mut DateData| {
        let t = unsafe { &*d.time.as_ref()?.0 };
        let z = TzRef::from_time(t);
        Some((t.is_localtime != 0, z.kind, z.name(), z.offset))
    })
    .flatten()
}

/// A DateTime/DateTimeImmutable's microseconds part, for ext/intl's
/// `intl_datetime_decompose`.
#[cfg(feature = "ext-intl")]
pub(crate) fn datetime_micros(o: &ZObj) -> Option<i64> {
    o.native(|d: &mut DateData| d.time.as_ref().map(|t| unsafe { (*t.0).us }))
        .flatten()
}

impl Clone for TzRef {
    fn clone(&self) -> TzRef {
        TzRef {
            kind: self.kind,
            tzi: self.tzi,
            offset: self.offset,
            dst: self.dst,
            abbr: self.abbr.clone(),
        }
    }
}

// ---- formatting --------------------------------------------------------------

const MON_FULL: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];
const MON_SHORT: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];
const DAY_FULL: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];
const DAY_SHORT: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];

fn english_suffix(d: i64) -> &'static str {
    if d % 10 == 1 && d % 100 != 11 {
        return "st";
    }
    if d % 10 == 2 && d % 100 != 12 {
        return "nd";
    }
    if d % 10 == 3 && d % 100 != 13 {
        return "rd";
    }
    "th"
}

/// The offset record `date_format()` uses for the localtime case.
struct Offset {
    offset: i64,
    is_dst: bool,
    abbr: Vec<u8>,
}

fn format_offset(t: &tl::timelib_time) -> Offset {
    match t.zone_type as c_int {
        tl::TIMELIB_ZONETYPE_ABBR => Offset {
            offset: t.z as i64 + t.dst as i64 * 3600,
            is_dst: t.dst != 0,
            abbr: cstr_bytes(t.tz_abbr),
        },
        tl::TIMELIB_ZONETYPE_OFFSET => Offset {
            offset: t.z as i64,
            is_dst: false,
            abbr: format!(
                "GMT{}{:02}{:02}",
                if t.z < 0 { '-' } else { '+' },
                (t.z / 3600).abs(),
                ((t.z % 3600) / 60).abs()
            )
            .into_bytes(),
        },
        tl::TIMELIB_ZONETYPE_ID => {
            let o = unsafe { tl::timelib_get_time_zone_info(t.sse, t.tz_info) };
            let r = Offset {
                offset: unsafe { (*o).offset } as i64,
                is_dst: unsafe { (*o).is_dst } != 0,
                abbr: cstr_bytes(unsafe { (*o).abbr }),
            };
            unsafe { tl::timelib_time_offset_dtor(o) };
            r
        }
        _ => Offset {
            offset: 0,
            is_dst: false,
            abbr: Vec::new(),
        },
    }
}

/// Most calendar and clock fields are already in the two-digit range.
/// Width is a minimum, including the sign for negative values (e.g. `y`).
#[inline]
fn append_two_digits(out: &mut Vec<u8>, value: i64) {
    if (0..100).contains(&value) {
        let n = value as u8;
        out.extend_from_slice(&[b'0' + n / 10, b'0' + n % 10]);
    } else {
        out.extend_from_slice(itoa::Buffer::new().format(value).as_bytes());
    }
}

fn append_offset(out: &mut Vec<u8>, offset: i64, colon: bool) {
    out.push(if offset < 0 { b'-' } else { b'+' });
    append_two_digits(out, (offset / 3600).abs());
    if colon {
        out.push(b':');
    }
    append_two_digits(out, ((offset % 3600) / 60).abs());
}

// Unlike Y, the compound formats count a negative year's sign in the width.
fn append_padded(out: &mut Vec<u8>, value: i64, width: usize) {
    let mut buf = itoa::Buffer::new();
    let digits = buf.format(value.unsigned_abs()).as_bytes();
    if value < 0 {
        out.push(b'-');
    }
    let padding = width.saturating_sub(digits.len() + usize::from(value < 0));
    out.extend_from_slice(&b"000000"[..padding]);
    out.extend_from_slice(digits);
}

/// `date_format()` from php_date.c.
pub(crate) fn date_format(fmt: &[u8], t: &tl::timelib_time, localtime: bool) -> Vec<u8> {
    if fmt.is_empty() {
        return Vec::new();
    }
    // Many formats need neither a timezone lookup nor a weekday. Escaped
    // tokens should not trigger either computation.
    let off = LazyCell::new(|| {
        if localtime {
            format_offset(t)
        } else {
            Offset {
                offset: 0,
                is_dst: false,
                abbr: Vec::new(),
            }
        }
    });
    let (y, mo, d, h, mi, s) = (t.y, t.m, t.d, t.h, t.i, t.s);
    let dow = LazyCell::new(|| unsafe { tl::timelib_day_of_week(y, mo, d) });
    let mut out = Vec::with_capacity(fmt.len().max(32));
    let mut i = 0;
    let (mut isoweek, mut isoyear) = (0i64, 0i64);
    let mut week_set = false;
    while i < fmt.len() {
        let c = fmt[i];
        match c {
            b'd' => append_two_digits(&mut out, d),
            b'D' => out.extend_from_slice(DAY_SHORT[*dow as usize].as_bytes()),
            b'j' => out.extend_from_slice(itoa::Buffer::new().format(d).as_bytes()),
            b'l' => out.extend_from_slice(DAY_FULL[*dow as usize].as_bytes()),
            b'S' => out.extend_from_slice(english_suffix(d).as_bytes()),
            b'w' => out.extend_from_slice(itoa::Buffer::new().format(*dow).as_bytes()),
            b'N' => out.extend_from_slice(
                itoa::Buffer::new()
                    .format(unsafe { tl::timelib_iso_day_of_week(y, mo, d) })
                    .as_bytes(),
            ),
            b'z' => out.extend_from_slice(
                itoa::Buffer::new()
                    .format(unsafe { tl::timelib_day_of_year(y, mo, d) })
                    .as_bytes(),
            ),
            b'W' => {
                if !week_set {
                    unsafe { tl::timelib_isoweek_from_date(y, mo, d, &mut isoweek, &mut isoyear) };
                    week_set = true;
                }
                append_two_digits(&mut out, isoweek);
            }
            b'o' => {
                if !week_set {
                    unsafe { tl::timelib_isoweek_from_date(y, mo, d, &mut isoweek, &mut isoyear) };
                    week_set = true;
                }
                out.extend_from_slice(itoa::Buffer::new().format(isoyear).as_bytes());
            }
            b'F' => out.extend_from_slice(MON_FULL[(mo - 1) as usize].as_bytes()),
            b'm' => append_two_digits(&mut out, mo),
            b'M' => out.extend_from_slice(MON_SHORT[(mo - 1) as usize].as_bytes()),
            b'n' => out.extend_from_slice(itoa::Buffer::new().format(mo).as_bytes()),
            b't' => out.extend_from_slice(
                itoa::Buffer::new()
                    .format(unsafe { tl::timelib_days_in_month(y, mo) })
                    .as_bytes(),
            ),
            b'L' => {
                let leap = (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
                out.push(if leap { b'1' } else { b'0' });
            }
            b'y' => append_two_digits(&mut out, y % 100),
            b'Y' | b'x' | b'X' => {
                let sign: &[u8] = if y < 0 {
                    b"-"
                } else if c == b'X' || (c == b'x' && y >= 10000) {
                    b"+"
                } else {
                    b""
                };
                let mut buf = itoa::Buffer::new();
                let digits = buf.format(y.unsigned_abs()).as_bytes();
                out.reserve(sign.len() + digits.len().max(4));
                out.extend_from_slice(sign);
                out.extend_from_slice(&b"0000"[..4usize.saturating_sub(digits.len())]);
                out.extend_from_slice(digits);
            }
            b'a' => out.extend_from_slice(if h >= 12 { b"pm" } else { b"am" }),
            b'A' => out.extend_from_slice(if h >= 12 { b"PM" } else { b"AM" }),
            b'B' => {
                let sse = t.sse;
                let mut retval = ((sse % 86400) + 3600) * 10;
                if retval < 0 {
                    retval += 864000;
                }
                let retval = (retval / 864) % 1000;
                append_padded(&mut out, retval, 3);
            }
            b'g' => out.extend_from_slice(
                itoa::Buffer::new()
                    .format(if h % 12 != 0 { h % 12 } else { 12 })
                    .as_bytes(),
            ),
            b'G' => out.extend_from_slice(itoa::Buffer::new().format(h).as_bytes()),
            b'h' => append_two_digits(&mut out, if h % 12 != 0 { h % 12 } else { 12 }),
            b'H' => append_two_digits(&mut out, h),
            b'i' => append_two_digits(&mut out, mi),
            b's' => append_two_digits(&mut out, s),
            b'u' => append_padded(&mut out, t.us, 6),
            b'v' => append_padded(&mut out, t.us / 1000, 3),
            b'I' => out.push(if localtime && off.is_dst { b'1' } else { b'0' }),
            b'p' if !localtime || matches!(off.abbr.as_slice(), b"UTC" | b"Z" | b"GMT+0000") => {
                out.push(b'Z');
            }
            b'p' | b'P' | b'O' => append_offset(&mut out, off.offset, c != b'O'),
            b'T' => {
                if localtime {
                    out.extend_from_slice(&off.abbr)
                } else {
                    out.extend_from_slice(b"GMT")
                }
            }
            b'e' => {
                if !localtime {
                    out.extend_from_slice(b"UTC");
                } else {
                    match t.zone_type as c_int {
                        tl::TIMELIB_ZONETYPE_ID => {
                            out.extend_from_slice(&cstr_bytes(unsafe { (*t.tz_info).name }))
                        }
                        tl::TIMELIB_ZONETYPE_ABBR => out.extend_from_slice(&off.abbr),
                        _ => out.extend_from_slice(&offset_name(off.offset)),
                    }
                }
            }
            b'Z' => out.extend_from_slice(itoa::Buffer::new().format(off.offset).as_bytes()),
            b'c' | b'r' => {
                if c == b'c' {
                    append_padded(&mut out, y, 4);
                    out.push(b'-');
                    append_two_digits(&mut out, mo);
                    out.push(b'-');
                    append_two_digits(&mut out, d);
                    out.push(b'T');
                } else {
                    out.extend_from_slice(DAY_SHORT[*dow as usize].as_bytes());
                    out.extend_from_slice(b", ");
                    append_two_digits(&mut out, d);
                    out.push(b' ');
                    out.extend_from_slice(MON_SHORT[(mo - 1) as usize].as_bytes());
                    out.push(b' ');
                    append_padded(&mut out, y, 4);
                    out.push(b' ');
                }
                append_two_digits(&mut out, h);
                out.push(b':');
                append_two_digits(&mut out, mi);
                out.push(b':');
                append_two_digits(&mut out, s);
                if c == b'r' {
                    out.push(b' ');
                }
                append_offset(&mut out, off.offset, c == b'c');
            }
            b'U' => out.extend_from_slice(itoa::Buffer::new().format(t.sse).as_bytes()),
            b'\\' => {
                // A trailing escape copies the format string's terminating NUL.
                i += 1;
                out.push(fmt.get(i).copied().unwrap_or(0));
            }
            other => out.push(other),
        }
        i += 1;
    }
    out
}

// ---- object property views ---------------------------------------------------

/// `date_object_to_hash`: the `date`/`timezone_type`/`timezone` view used by
/// `var_dump()`, `(array)`, `json_encode()` and `serialize()`.
fn date_props(t: &tl::timelib_time) -> ZArray {
    let mut a = ZArray::new();
    a.set(
        Key::from("date"),
        Zval::Str(ZStr::new(date_format(b"x-m-d H:i:s.u", t, true))),
    );
    if t.is_localtime != 0 {
        a.set(Key::from("timezone_type"), Zval::Long(t.zone_type as i64));
        let name = TzRef::from_time(t).name();
        a.set(Key::from("timezone"), Zval::Str(ZStr::new(name)));
    }
    a
}

fn tz_props(z: &TzRef) -> ZArray {
    let mut a = ZArray::new();
    a.set(Key::from("timezone_type"), Zval::Long(z.kind as i64));
    a.set(Key::from("timezone"), Zval::Str(ZStr::new(z.name())));
    a
}

fn interval_props(d: &IntervalData) -> ZArray {
    let mut a = ZArray::new();
    let Some(r) = &d.diff else {
        return a;
    };
    let r = r.r();
    if d.from_string {
        a.set(Key::from("from_string"), Zval::Bool(true));
        a.set(
            Key::from("date_string"),
            Zval::Str(ZStr::new(d.date_string.clone().unwrap_or_default())),
        );
        return a;
    }
    a.set(Key::from("y"), Zval::Long(r.y));
    a.set(Key::from("m"), Zval::Long(r.m));
    a.set(Key::from("d"), Zval::Long(r.d));
    a.set(Key::from("h"), Zval::Long(r.h));
    a.set(Key::from("i"), Zval::Long(r.i));
    a.set(Key::from("s"), Zval::Long(r.s));
    a.set(Key::from("f"), Zval::Double(r.us as f64 / 1_000_000.0));
    a.set(Key::from("invert"), Zval::Long(r.invert as i64));
    if r.days != tl::TIMELIB_UNSET {
        a.set(Key::from("days"), Zval::Long(r.days));
    } else {
        a.set(Key::from("days"), Zval::Bool(false));
    }
    a.set(Key::from("from_string"), Zval::Bool(false));
    a
}

/// A date object of the class a period was built from (`start_ce`).
fn instantiate_period_date(vm: &mut Vm, ce: &Option<Rc<ClassEntry>>) -> ZObj {
    match ce {
        Some(ce) => vm.instantiate_raw(ce),
        None => instantiate_date(vm, false),
    }
}

fn period_props(p: &PeriodData, vm: &mut Vm) -> ZArray {
    let mut a = ZArray::new();
    let mk = |t: &Option<TimeBox>, vm: &mut Vm| -> Zval {
        match t {
            Some(t) => {
                let o = instantiate_period_date(vm, &p.start_ce);
                o.native(|d: &mut DateData| d.time = Some(t.clone()));
                Zval::Obj(o)
            }
            None => Zval::Null,
        }
    };
    a.set(Key::from("start"), mk(&p.start, vm));
    a.set(Key::from("current"), mk(&p.current, vm));
    a.set(Key::from("end"), mk(&p.end, vm));
    match &p.interval {
        Some(r) => {
            let o = instantiate_interval(vm);
            o.native(|d: &mut IntervalData| {
                d.diff = Some(r.clone());
                d.wall = false;
            });
            a.set(Key::from("interval"), Zval::Obj(o));
        }
        None => {
            a.set(Key::from("interval"), Zval::Null);
        }
    }
    a.set(Key::from("recurrences"), Zval::Long(p.recurrences));
    a.set(
        Key::from("include_start_date"),
        Zval::Bool(p.include_start_date),
    );
    a.set(
        Key::from("include_end_date"),
        Zval::Bool(p.include_end_date),
    );
    a
}

// ---- object handlers ---------------------------------------------------------

fn is_interval(o: &ZObj) -> bool {
    o.ce().is_subclass_of_name(b"dateinterval")
}

pub(super) fn interval_rebuilds_properties(o: &ZObj) -> bool {
    is_interval(o) && o.native(|d: &mut IntervalData| d.diff.is_some()) == Some(true)
}

fn is_period(o: &ZObj) -> bool {
    o.ce().is_subclass_of_name(b"dateperiod")
}

fn is_tz(o: &ZObj) -> bool {
    o.ce().is_subclass_of_name(b"datetimezone")
}

/// `get_properties_for`: the debug/array/serialize view of a date object.
pub fn object_properties(vm: &mut Vm, o: &ZObj) -> Option<ZArray> {
    let a = date_properties(vm, o)?;
    // slots and dynamic properties come first, then the computed ones
    // (`std_get_properties` before the fields the extension adds)
    let mut m = ZArray::new();
    let ce = o.ce().clone();
    let props = o.props.borrow();
    for info in &ce.slots {
        let v = &props[info.slot as usize];
        if !v.is_undef() {
            m.set(
                Key::Str(crate::vm::objects::mangle_prop_name(info)),
                v.clone(),
            );
        }
    }
    drop(props);
    if let Some(d) = o.dyn_props.borrow().as_ref() {
        for (k, v) in d.iter() {
            m.set(k.clone(), v.clone());
        }
    }
    for (k, v) in a.iter() {
        m.set(k.clone(), v.clone());
    }
    Some(m)
}

fn date_properties(vm: &mut Vm, o: &ZObj) -> Option<ZArray> {
    if is_date_class(o.ce()) {
        let t = o.native(|d: &mut DateData| d.time.clone()).flatten();
        return Some(t.as_ref().map(|t| date_props(t.t())).unwrap_or_default());
    }
    if is_tz(o) {
        let z = tz_object_zone(o);
        return Some(z.as_ref().map(tz_props).unwrap_or_default());
    }
    if is_interval(o) {
        let d = o.native(|d: &mut IntervalData| IntervalData {
            diff: d.diff.clone(),
            from_string: d.from_string,
            date_string: d.date_string.clone(),
            wall: d.wall,
        })?;
        return Some(interval_props(&d));
    }
    if is_period(o) {
        let p = o.native(|p: &mut PeriodData| PeriodData {
            start: p.start.clone(),
            current: p.current.clone(),
            end: p.end.clone(),
            interval: p.interval.clone(),
            recurrences: p.recurrences,
            include_start_date: p.include_start_date,
            include_end_date: p.include_end_date,
            start_ce: p.start_ce.clone(),
        })?;
        return Some(period_props(&p, vm));
    }
    None
}

/// The native fields `get_object_vars()` sees: DateInterval and DatePeriod
/// install a `get_properties` handler, DateTime and DateTimeZone do not.
pub fn object_vars_props(vm: &mut Vm, o: &ZObj) -> Option<ZArray> {
    if is_period(o) {
        let p = o.native(|p: &mut PeriodData| PeriodData {
            start: p.start.clone(),
            current: p.current.clone(),
            end: p.end.clone(),
            interval: p.interval.clone(),
            recurrences: p.recurrences,
            include_start_date: p.include_start_date,
            include_end_date: p.include_end_date,
            start_ce: p.start_ce.clone(),
        })?;
        return p.start.is_some().then(|| period_props(&p, vm));
    }
    if is_interval(o) {
        let d = o.native(|d: &mut IntervalData| IntervalData {
            diff: d.diff.clone(),
            from_string: d.from_string,
            date_string: d.date_string.clone(),
            wall: d.wall,
        })?;
        return d.diff.is_some().then(|| interval_props(&d));
    }
    None
}

/// `date_interval_read_property`: DateInterval exposes its fields directly.
pub fn read_property(vm: &mut Vm, o: &ZObj, name: &ZStr) -> Option<Zval> {
    if is_period(o) {
        let p = o.native(|p: &mut PeriodData| PeriodData {
            start: p.start.clone(),
            current: p.current.clone(),
            end: p.end.clone(),
            interval: p.interval.clone(),
            recurrences: p.recurrences,
            include_start_date: p.include_start_date,
            include_end_date: p.include_end_date,
            start_ce: p.start_ce.clone(),
        })?;
        return period_props(&p, vm).query_str(name.as_bytes(), Zval::clone);
    }
    if !is_interval(o) {
        return None;
    }
    o.native(|d: &mut IntervalData| {
        let diff = d.diff.clone()?;
        let r = diff.r();
        let n = name.as_bytes();
        Some(match n {
            b"y" => Zval::Long(r.y),
            b"m" => Zval::Long(r.m),
            b"d" => Zval::Long(r.d),
            b"h" => Zval::Long(r.h),
            b"i" => Zval::Long(r.i),
            b"s" => Zval::Long(r.s),
            b"f" => Zval::Double(r.us as f64 / 1_000_000.0),
            b"invert" => Zval::Long(r.invert as i64),
            b"days" => {
                if r.days != tl::TIMELIB_UNSET {
                    Zval::Long(r.days)
                } else {
                    Zval::Bool(false)
                }
            }
            _ => return None,
        })
    })?
}

/// `date_interval_write_property`: writes land in the rel_time struct.
pub fn write_property(vm: &mut Vm, o: &ZObj, name: &ZStr, v: &Zval) -> Option<Option<Zval>> {
    if is_period(o) {
        period_write_error(vm, o, name);
        // internal props are readonly; anything else is a normal dynamic property
        return period_internal_prop(name.as_bytes()).then_some(None);
    }
    if !is_interval(o) {
        return None;
    }
    let n = name.as_bytes().to_vec();
    let long = crate::vm::ops::to_long(v);
    let handled = o.native(|d: &mut IntervalData| {
        // `date_interval_write_property`: uninitialized objects use the std handler
        let Some(diff) = &mut d.diff else {
            return false;
        };
        let r = diff.m();
        match n.as_slice() {
            b"y" => r.y = long,
            b"m" => r.m = long,
            b"d" => r.d = long,
            b"h" => r.h = long,
            b"i" => r.i = long,
            b"s" => r.s = long,
            b"f" => r.us = (crate::vm::ops::to_double(v) * 1_000_000.0) as i64,
            b"invert" => r.invert = long as c_int,
            _ => return false,
        }
        true
    });
    if handled.unwrap_or(false) {
        return Some(Some(v.clone()));
    }
    None
}

/// `date_period_write_property` / `date_period_get_property_ptr_ptr`: the
/// declared `DatePeriod` properties are virtual and readonly.
pub fn period_write_error(vm: &mut Vm, o: &ZObj, name: &ZStr) {
    if o.ce().is_subclass_of_name(b"dateperiod") && period_internal_prop(name.as_bytes()) {
        vm.plain_error(format!(
            "Cannot modify readonly property DatePeriod::${}",
            name.to_string_lossy()
        ));
    }
}

/// Clone: date/interval/period state is deep-copied.
pub fn clone_native(o: &ZObj) -> Option<Extra> {
    if is_date_class(o.ce()) {
        return o.native(|d: &mut DateData| {
            Extra::Native(Box::new(DateData {
                time: d.time.clone(),
            }))
        });
    }
    if is_tz(o) {
        return o.native(|d: &mut TzData| {
            Extra::Native(Box::new(TzData {
                zone: d.zone.clone(),
            }))
        });
    }
    if is_interval(o) {
        return o.native(|d: &mut IntervalData| {
            Extra::Native(Box::new(IntervalData {
                diff: d.diff.clone(),
                from_string: d.from_string,
                date_string: d.date_string.clone(),
                wall: d.wall,
            }))
        });
    }
    if is_period(o) {
        return o.native(|p: &mut PeriodData| {
            Extra::Native(Box::new(PeriodData {
                start: p.start.clone(),
                current: p.current.clone(),
                end: p.end.clone(),
                interval: p.interval.clone(),
                recurrences: p.recurrences,
                include_start_date: p.include_start_date,
                include_end_date: p.include_end_date,
                start_ce: p.start_ce.clone(),
            }))
        });
    }
    None
}

/// `date_object_compare_date` and friends.
pub fn compare(vm: &mut Vm, a: &Zval, b: &Zval) -> Option<i32> {
    let (Zval::Obj(x), Zval::Obj(y)) = (a, b) else {
        return None;
    };
    let lx = is_date_class(x.ce());
    let ly = is_date_class(y.ce());
    match (lx, ly) {
        (true, true) => {
            let tx = x.native(|d: &mut DateData| d.time.clone()).flatten();
            let ty = y.native(|d: &mut DateData| d.time.clone()).flatten();
            let (Some(tx), Some(ty)) = (tx, ty) else {
                vm.throw_error(
                    "DateObjectError",
                    "Trying to compare an incomplete DateTime or DateTimeImmutable object",
                );
                return Some(1);
            };
            if tx.t().sse_uptodate == 0 {
                unsafe { tl::timelib_update_ts(tx.0, tx.t().tz_info) };
            }
            if ty.t().sse_uptodate == 0 {
                unsafe { tl::timelib_update_ts(ty.0, ty.t().tz_info) };
            }
            let c = unsafe { tl::timelib_time_compare(tx.0, ty.0) };
            Some(if c < 0 {
                -1
            } else if c > 0 {
                1
            } else {
                0
            })
        }
        (false, false) if is_tz(x) && is_tz(y) => {
            // `date_object_compare_timezone`: an unhandled comparison throws and
            // yields UNCOMPARABLE, which `compare_function` reports as -1
            let (Some(zx), Some(zy)) = (tz_object_zone(x), tz_object_zone(y)) else {
                vm.throw_error(
                    "DateObjectError",
                    "Trying to compare uninitialized DateTimeZone objects",
                );
                return Some(-1);
            };
            if zx.kind != zy.kind {
                vm.throw_error(
                    "DateException",
                    "Cannot compare two different kinds of DateTimeZone objects",
                );
                return Some(-1);
            }
            let same = match zx.kind {
                tl::TIMELIB_ZONETYPE_OFFSET => zx.offset == zy.offset,
                tl::TIMELIB_ZONETYPE_ABBR => zx.abbr == zy.abbr,
                _ => {
                    zx.tzi.is_null() && zy.tzi.is_null()
                        || !zx.tzi.is_null()
                            && !zy.tzi.is_null()
                            && unsafe {
                                let a = cstr_bytes((*zx.tzi).name);
                                a == cstr_bytes((*zy.tzi).name)
                            }
                }
            };
            Some(if same { 0 } else { 1 })
        }
        // `date_interval_compare_objects`: P1M and P30D have no defined order,
        // so intervals are never comparable (UNCOMPARABLE is 1)
        (false, false) if is_interval(x) && is_interval(y) => {
            vm.warn("Cannot compare DateInterval objects");
            Some(1)
        }
        _ => None,
    }
}

// ---- object instantiation ----------------------------------------------------

fn class_or_none(vm: &mut Vm, name: &[u8]) -> Option<Rc<ClassEntry>> {
    vm.find_class(name)
}

fn instantiate_date(vm: &mut Vm, immutable: bool) -> ZObj {
    let name: &[u8] = if immutable {
        b"DateTimeImmutable"
    } else {
        b"DateTime"
    };
    let ce = class_or_none(vm, name).expect("DateTime class missing");
    vm.instantiate_raw(&ce)
}

fn instantiate_interval(vm: &mut Vm) -> ZObj {
    let ce = class_or_none(vm, b"DateInterval").expect("DateInterval class missing");
    vm.instantiate_raw(&ce)
}

fn instantiate_tz(vm: &mut Vm) -> ZObj {
    let ce = class_or_none(vm, b"DateTimeZone").expect("DateTimeZone class missing");
    vm.instantiate_raw(&ce)
}

fn instantiate_period(vm: &mut Vm) -> ZObj {
    let ce = class_or_none(vm, b"DatePeriod").expect("DatePeriod class missing");
    vm.instantiate_raw(&ce)
}

// ---- methods -----------------------------------------------------------------

fn this_date(vm: &mut Vm) -> Option<ZObj> {
    let o = this_obj(vm)?;
    if !is_date_class(o.ce()) {
        return None;
    }
    Some(o)
}

/// `DATE_CHECK_INITIALIZED`: an unconstructed object is a `DateObjectError`.
/// `date_throw_uninitialized_error`: names the internal base class a user
/// subclass failed to construct. `declared` is the `date_ce_*` the call site
/// checks against (e.g. `DateTimeInterface`), used when the object's own class
/// is internal.
fn uninitialized_error(vm: &mut Vm, o: &ZObj, declared: Option<&str>) {
    let ce = o.ce();
    let name = ce.name.to_string_lossy();
    if ce.flags & crate::class::cflags::INTERNAL != 0 {
        let name = declared.unwrap_or(&name);
        vm.throw_error(
            "DateObjectError",
            format!("Object of type {name} has not been correctly initialized by calling parent::__construct() in its constructor"),
        );
        return;
    }
    let mut parent = ce.parent.clone();
    let mut base = None;
    while let Some(c) = parent {
        if c.flags & crate::class::cflags::INTERNAL != 0 {
            base = Some(c.name.to_string_lossy());
        }
        parent = c.parent.clone();
    }
    let msg = match base {
        Some(b) => format!(
            "Object of type {name} (inheriting {b}) has not been correctly initialized by calling parent::__construct() in its constructor"
        ),
        None => format!(
            "Object of type {name} has not been correctly initialized by calling parent::__construct() in its constructor"
        ),
    };
    vm.throw_error("DateObjectError", msg);
}

fn check_date_init(vm: &mut Vm, o: &ZObj) -> Option<()> {
    check_date_init_as(vm, o, None)
}

/// `DATE_CHECK_INITIALIZED(dateobj->time, ce)` where `ce` is the declared
/// class the callee accepts; `None` keeps the object's own class name.
fn check_date_init_as(vm: &mut Vm, o: &ZObj, declared: Option<&str>) -> Option<()> {
    if o.native(|d: &mut DateData| d.time.is_some())
        .unwrap_or(false)
    {
        return Some(());
    }
    uninitialized_error(vm, o, declared);
    None
}

fn check_tz_init(vm: &mut Vm, o: &ZObj) -> Option<()> {
    if o.native(|d: &mut TzData| d.zone.is_some()).unwrap_or(false) {
        return Some(());
    }
    uninitialized_error(vm, o, Some("DateTimeZone"));
    None
}

fn check_interval_init(vm: &mut Vm, o: &ZObj) -> Option<()> {
    if o.native(|d: &mut IntervalData| d.diff.is_some())
        .unwrap_or(false)
    {
        return Some(());
    }
    uninitialized_error(vm, o, Some("DateInterval"));
    None
}

fn time_of(o: &ZObj) -> Option<TimeBox> {
    o.native(|d: &mut DateData| d.time.clone()).flatten()
}

// ---- DateTime methods --------------------------------------------------------

fn date_construct(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let ts = if has_arg(args, 0) {
        match vm.to_zstr(&arg(args, 0)) {
            Some(s) => s.as_bytes().to_vec(),
            None => return Zval::Null,
        }
    } else {
        b"now".to_vec()
    };
    let tz = if has_arg(args, 1) && !arg(args, 1).is_null() {
        match arg(args, 1) {
            Zval::Obj(z) => Some(z),
            _ => None,
        }
    } else {
        None
    };
    let mut time = None;
    match initialize_date(vm, &mut time, Some(&ts), None, tz.as_ref(), true) {
        InitResult::Ok => {
            o.native(|d: &mut DateData| d.time = time);
            Zval::Null
        }
        InitResult::ParseError(msg) => {
            vm.throw_error_bytes("DateMalformedStringException", &msg);
            Zval::Null
        }
    }
}

/// The class a static method was called on (`execute_data->This.value.ce`).
fn called_class(vm: &Vm) -> Option<Rc<ClassEntry>> {
    vm.frames.last().and_then(|f| f.called_scope_entry())
}

/// `object_init_ex(return_value, called class)`: an abstract subclass of a date
/// class cannot be built by its static constructors.
fn new_date_of(vm: &mut Vm, ce: Option<Rc<ClassEntry>>, immutable: bool) -> Option<ZObj> {
    match ce {
        Some(ce) => vm.instantiate(&ce),
        None => Some(instantiate_date(vm, immutable)),
    }
}

fn date_create_from_format_m(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    date_create_from_format_impl(vm, args, false)
}

fn date_create_from_timestamp_m(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let immutable = vm
        .frames
        .last()
        .and_then(|f| f.called_scope_entry())
        .map(|c| is_immutable(&c))
        .unwrap_or(false);
    let ce = called_class(vm);
    let Some(o) = new_date_of(vm, ce, immutable) else {
        return Zval::Null;
    };
    set_from_timestamp(vm, &o, &arg(args, 0));
    Zval::Obj(o)
}

/// `DateTime::createFromImmutable` / `createFromInterface` and their
/// `DateTimeImmutable` counterparts: clone the source date's time.
fn date_create_from_other(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let immutable = called_class(vm).is_some_and(|c| is_immutable(&c));
    let name = vm.current_function_name();
    let lcname = name.to_ascii_lowercase();
    let want: &[u8] = if lcname.ends_with("createfromimmutable") {
        b"datetimeimmutable"
    } else if lcname.ends_with("createfrommutable") {
        b"datetime"
    } else {
        b"datetimeinterface"
    };
    let Zval::Obj(src) = arg(args, 0) else {
        return Zval::Null;
    };
    if !src.ce().is_subclass_of_name(want) {
        let want_name = if want == b"datetimeinterface" {
            "DateTimeInterface"
        } else if want == b"datetimeimmutable" {
            "DateTimeImmutable"
        } else {
            "DateTime"
        };
        let msg = format!(
            "must be of type {want_name}, {} given",
            src.class_name().c_str()
        );
        vm.arg_error("TypeError", 1, &msg);
        return Zval::Null;
    }
    if check_date_init(vm, &src).is_none() {
        return Zval::Null;
    }
    let t = time_of(&src);
    let ce = called_class(vm);
    let Some(o) = new_date_of(vm, ce, immutable) else {
        return Zval::Null;
    };
    o.native(|d: &mut DateData| d.time = t);
    Zval::Obj(o)
}

/// `php_date_initialize_from_ts_long` / `_double`.
fn set_from_timestamp(vm: &mut Vm, o: &ZObj, v: &Zval) {
    let (sec, usec) = match v {
        Zval::Double(d) => {
            // `php_date_initialize_from_ts_double`: round to the microsecond,
            // carrying into the seconds, then normalise a negative remainder
            let sec_dval = d.trunc();
            if sec_dval.is_nan() || sec_dval >= i64::MAX as f64 || sec_dval < i64::MIN as f64 {
                let given = crate::vm::fmt::gcvt(*d, 6, 'e');
                let name = vm.current_function_name();
                vm.throw_error(
                    "DateRangeError",
                    format!(
                        "{name}(): Argument #1 ($timestamp) must be a finite number between {} and {}.999999, {given} given",
                        i64::MIN,
                        i64::MAX
                    ),
                );
                return;
            }
            let mut sec = sec_dval as i64;
            let mut usec = ((d - sec_dval) * 1_000_000.0).round() as i64;
            if usec.abs() == 1_000_000 {
                sec += if usec > 0 { 1 } else { -1 };
                usec = 0;
            }
            if usec < 0 {
                sec -= 1;
                usec += 1_000_000;
            }
            (sec, usec)
        }
        other => (crate::vm::ops::to_long(other), 0),
    };
    let mut t = TimeBox::new();
    t.m().zone_type = tl::TIMELIB_ZONETYPE_OFFSET as u32;
    unsafe { tl::timelib_unixtime2gmt(t.0, sec) };
    unsafe { tl::timelib_update_ts(t.0, std::ptr::null_mut()) };
    t.m().us = usec;
    o.native(|d: &mut DateData| d.time = Some(t));
}

/// `add_common_properties`: declared (mangled) and dynamic properties, keeping
/// keys the computed properties already set.
fn add_common_properties(o: &ZObj, a: &mut ZArray) {
    let ce = o.ce().clone();
    let props = o.props.borrow();
    for info in &ce.slots {
        let v = &props[info.slot as usize];
        if v.is_undef() {
            continue;
        }
        let k = crate::vm::objects::mangle_prop_name(info);
        if a.get_str(k.as_bytes()).is_none() {
            a.set(Key::Str(k), v.clone());
        }
    }
    drop(props);
    if let Some(d) = o.dyn_props.borrow().as_ref() {
        for (k, v) in d.iter() {
            if a.get(&k).is_none() {
                a.set(k.clone(), v.clone());
            }
        }
    }
}

/// `update_property` / `restore_custom_*_properties`: write back the
/// properties that are not part of the native state.
fn restore_custom_properties(vm: &mut Vm, o: &ZObj, a: &ZArray, is_internal: fn(&[u8]) -> bool) {
    for (k, v) in a.iter() {
        let Key::Str(name) = &*k else { continue };
        let raw = name.as_bytes();
        if matches!(&*v, Zval::Ref(_)) || is_internal(raw) {
            continue;
        }
        let (scope, plain) = if let Some(rest) = raw.strip_prefix(b"\0") {
            match rest.iter().position(|&c| c == 0) {
                Some(p) => {
                    let class = &rest[..p];
                    let prop = &rest[p + 1..];
                    if class == b"*" {
                        (Some(o.ce().clone()), prop.to_vec())
                    } else {
                        // `update_property`: an unknown private class is skipped
                        let Some(c) = class_or_none(vm, class) else {
                            continue;
                        };
                        (Some(c), prop.to_vec())
                    }
                }
                None => (None, raw.to_vec()),
            }
        } else {
            (None, raw.to_vec())
        };
        vm.write_property_scoped(o, &ZStr::new(plain), v.clone(), scope.as_ref(), true);
    }
}

fn date_internal_prop(n: &[u8]) -> bool {
    matches!(n, b"date" | b"timezone_type" | b"timezone")
}

fn interval_internal_prop(n: &[u8]) -> bool {
    matches!(
        n,
        b"y" | b"m"
            | b"d"
            | b"h"
            | b"i"
            | b"s"
            | b"f"
            | b"invert"
            | b"days"
            | b"from_string"
            | b"date_string"
    )
}

pub fn is_period_obj(o: &ZObj) -> bool {
    is_period(o)
}

/// `date_period_has_property`: an uninitialised period has none of its
/// internal properties set (they still exist).
pub fn period_isset(vm: &mut Vm, o: &ZObj, name: &ZStr) -> Option<bool> {
    let _ = vm;
    if !is_period(o) || !period_internal_prop(name.as_bytes()) {
        return None;
    }
    let started = o
        .native(|d: &mut PeriodData| d.start.is_some())
        .unwrap_or(false);
    (!started).then_some(false)
}

/// `date_period_unset_property`: the internal properties are readonly.
pub fn period_unset(vm: &mut Vm, o: &ZObj, name: &ZStr) -> bool {
    if !is_period(o) || !period_internal_prop(name.as_bytes()) {
        return false;
    }
    vm.plain_error(format!(
        "Cannot unset {}::${}",
        o.ce().name.to_string_lossy(),
        name.to_string_lossy()
    ));
    true
}

pub fn period_internal_prop(n: &[u8]) -> bool {
    matches!(
        n,
        b"start"
            | b"current"
            | b"end"
            | b"interval"
            | b"recurrences"
            | b"include_start_date"
            | b"include_end_date"
    )
}

/// `__serialize`: the `date`/`timezone_type`/`timezone` array plus custom props.
fn date_serialize(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_date(vm) else {
        return Zval::Null;
    };
    check_date_init(vm, &o);
    if vm.exception.is_some() {
        return Zval::Null;
    }
    let Some(t) = time_of(&o) else {
        return Zval::Null;
    };
    let mut a = date_props(t.t());
    add_common_properties(&o, &mut a);
    Zval::arr(a)
}

fn date_unserialize(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_date(vm) else {
        return Zval::Null;
    };
    let Zval::Arr(a) = arg(args, 0) else {
        return Zval::Null;
    };
    if !initialize_from_hash(vm, &o, &a) {
        // the message names the internal base class, not the subclass
        let name: &str = if is_immutable(o.ce()) {
            "DateTimeImmutable"
        } else {
            "DateTime"
        };
        vm.throw_error(
            "Error",
            format!("Invalid serialization data for {name} object"),
        );
        return Zval::Null;
    }
    restore_custom_properties(vm, &o, &a, date_internal_prop);
    Zval::Null
}

/// `php_date_initialize_from_hash`.
fn initialize_from_hash(vm: &mut Vm, o: &ZObj, a: &ZArray) -> bool {
    let date_entry = a.get_str(b"date");
    let Some(Zval::Str(date)) = date_entry.as_deref() else {
        return false;
    };
    let zone_type_entry = a.get_str(b"timezone_type");
    let Some(Zval::Long(zone_type)) = zone_type_entry.as_deref() else {
        return false;
    };
    let zone_entry = a.get_str(b"timezone");
    let Some(Zval::Str(zone)) = zone_entry.as_deref() else {
        return false;
    };
    let date = date.as_bytes().to_vec();
    let zone = zone.as_bytes().to_vec();
    let mut time = None;
    let ok = match *zone_type as c_int {
        tl::TIMELIB_ZONETYPE_OFFSET | tl::TIMELIB_ZONETYPE_ABBR => {
            let mut s = date.clone();
            s.push(b' ');
            s.extend_from_slice(&zone);
            matches!(
                initialize_date(vm, &mut time, Some(&s), None, None, false),
                InitResult::Ok
            )
        }
        tl::TIMELIB_ZONETYPE_ID => {
            let tzi = parse_tzfile(&zone, None);
            if tzi.is_null() {
                return false;
            }
            let tzo = instantiate_tz(vm);
            tzo.native(|d: &mut TzData| {
                d.zone = Some(TzRef {
                    kind: tl::TIMELIB_ZONETYPE_ID,
                    tzi,
                    offset: 0,
                    dst: 0,
                    abbr: Vec::new(),
                })
            });
            matches!(
                initialize_date(vm, &mut time, Some(&date), None, Some(&tzo), false),
                InitResult::Ok
            )
        }
        _ => false,
    };
    if !ok {
        return false;
    }
    o.native(|d: &mut DateData| d.time = time);
    true
}

fn date_format_m(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_date(vm) else {
        return Zval::Null;
    };
    let fmt = vm.to_zstr(&arg(args, 0)).unwrap_or_default();
    format_date_object(vm, &o, &fmt)
}

fn format_date_object(vm: &mut Vm, o: &ZObj, fmt: &[u8]) -> Zval {
    check_date_init(vm, o);
    if vm.exception.is_some() {
        return Zval::Null;
    }
    // Argument conversion is complete. Formatting cannot reenter PHP, so
    // the object can lend its timelib state without cloning it.
    let bytes = o.native(|data: &mut DateData| {
        let t = data.time.as_ref()?.t();
        Some(date_format(fmt, t, t.is_localtime != 0))
    });
    bytes
        .flatten()
        .map_or(Zval::Null, |out| Zval::Str(ZStr::new(out)))
}

fn date_get_timestamp(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_date(vm) else {
        return Zval::Null;
    };
    check_date_init(vm, &o);
    if vm.exception.is_some() {
        return Zval::Null;
    }
    let Some(t) = time_of(&o) else {
        return Zval::Null;
    };
    if t.t().sse_uptodate == 0 {
        unsafe { tl::timelib_update_ts(t.0, std::ptr::null_mut()) };
    }
    let mut err = 0;
    let ts = unsafe { tl::timelib_date_to_int(t.0, &mut err) };
    if err != 0 {
        vm.throw_error("DateRangeError", "Epoch doesn't fit in a PHP integer");
        return Zval::Null;
    }
    Zval::Long(ts)
}

fn date_get_microsecond(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_date(vm) else {
        return Zval::Null;
    };
    check_date_init(vm, &o);
    if vm.exception.is_some() {
        return Zval::Null;
    }
    match time_of(&o) {
        Some(t) => Zval::Long(t.t().us),
        None => Zval::Null,
    }
}

fn date_get_timezone(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_date(vm) else {
        return Zval::Null;
    };
    check_date_init(vm, &o);
    if vm.exception.is_some() {
        return Zval::Null;
    }
    let Some(t) = time_of(&o) else {
        return Zval::Null;
    };
    if t.t().is_localtime == 0 {
        return Zval::Bool(false);
    }
    let z = TzRef::from_time(t.t());
    let tzo = instantiate_tz(vm);
    tzo.native(|d: &mut TzData| d.zone = Some(z));
    Zval::Obj(tzo)
}

fn date_get_offset(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_date(vm) else {
        return Zval::Null;
    };
    check_date_init(vm, &o);
    if vm.exception.is_some() {
        return Zval::Null;
    }
    let Some(t) = time_of(&o) else {
        return Zval::Null;
    };
    let t = t.t();
    if t.is_localtime == 0 {
        return Zval::Long(0);
    }
    match t.zone_type as c_int {
        tl::TIMELIB_ZONETYPE_ID => {
            let off = unsafe { tl::timelib_get_time_zone_info(t.sse, t.tz_info) };
            let v = unsafe { (*off).offset } as i64;
            unsafe { tl::timelib_time_offset_dtor(off) };
            Zval::Long(v)
        }
        tl::TIMELIB_ZONETYPE_OFFSET => Zval::Long(t.z as i64),
        _ => Zval::Long(t.z as i64 + 3600 * t.dst as i64),
    }
}

/// `DateTime::modify` / `DateTimeImmutable::modify`.
fn date_modify(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_date(vm) else {
        return Zval::Null;
    };
    let modifier = vm
        .to_zstr(&arg(args, 0))
        .map(|s| s.as_bytes().to_vec())
        .unwrap_or_default();
    check_date_init(vm, &o);
    if vm.exception.is_some() {
        return Zval::Null;
    }
    let immutable = is_immutable(o.ce());
    let target = if immutable {
        clone_date(vm, &o)
    } else {
        o.clone()
    };
    let mut t = match time_of(&target) {
        Some(t) => t,
        None => return Zval::Null,
    };
    let Some((tmp, err)) = strtotime(&modifier) else {
        return Zval::Null;
    };
    update_errors_warnings(vm, err);
    if let Some((pos, ch, msg)) = first_error(err) {
        free_errors(err);
        let ch = if ch == 0 { b' ' } else { ch };
        let mut m = format!(
            "{}(): Failed to parse time string (",
            vm.current_function_name()
        )
        .into_bytes();
        m.extend_from_slice(&modifier);
        m.extend_from_slice(format!(") at position {pos} (").as_bytes());
        m.push(ch);
        m.extend_from_slice(b"): ");
        m.extend_from_slice(&msg);
        vm.throw_error_bytes("DateMalformedStringException", &m);
        return Zval::Null;
    }
    free_errors(err);

    t.m().relative = tmp.t().relative;
    t.m().have_relative = tmp.t().have_relative;
    t.m().sse_uptodate = 0;
    let src = tmp.t();
    if src.y != tl::TIMELIB_UNSET {
        t.m().y = src.y;
    }
    if src.m != tl::TIMELIB_UNSET {
        t.m().m = src.m;
    }
    if src.d != tl::TIMELIB_UNSET {
        t.m().d = src.d;
    }
    if src.h != tl::TIMELIB_UNSET {
        t.m().h = src.h;
        if src.i != tl::TIMELIB_UNSET {
            t.m().i = src.i;
            t.m().s = if src.s != tl::TIMELIB_UNSET { src.s } else { 0 };
        } else {
            t.m().i = 0;
            t.m().s = 0;
        }
    }
    if src.us != tl::TIMELIB_UNSET {
        t.m().us = src.us;
    }
    // `@<ts>` resets the zone to UTC
    if src.y == 1970
        && src.m == 1
        && src.d == 1
        && src.h == 0
        && src.i == 0
        && src.s == 0
        && src.us == 0
        && src.have_zone != 0
        && src.zone_type as c_int == tl::TIMELIB_ZONETYPE_OFFSET
        && src.z == 0
        && src.dst == 0
    {
        unsafe { tl::timelib_set_timezone_from_offset(t.0, 0) };
    }
    unsafe { tl::timelib_update_ts(t.0, std::ptr::null_mut()) };
    unsafe { tl::timelib_update_from_sse(t.0) };
    t.m().have_relative = 0;
    t.m().relative = zero_rel();
    target.native(|d: &mut DateData| d.time = Some(t));
    if immutable {
        Zval::Obj(target)
    } else {
        Zval::Obj(o)
    }
}

fn zero_rel() -> tl::timelib_rel_time {
    tl::timelib_rel_time {
        y: 0,
        m: 0,
        d: 0,
        h: 0,
        i: 0,
        s: 0,
        us: 0,
        weekday: 0,
        weekday_behavior: 0,
        first_last_day_of: 0,
        invert: 0,
        days: 0,
        special: tl::timelib_rel_special {
            type_: 0,
            amount: 0,
        },
        have_weekday_relative: 0,
        have_special_relative: 0,
    }
}

fn clone_date(vm: &mut Vm, o: &ZObj) -> ZObj {
    let ce = o.ce().clone();
    let n = vm.instantiate_raw(&ce);
    let t = o.native(|d: &mut DateData| d.time.clone()).flatten();
    n.native(|d: &mut DateData| d.time = t);
    // clone members (dynamic properties) too
    n
}

fn interval_arg(vm: &mut Vm, args: &mut CallArgs, idx: usize) -> Option<RelBox> {
    let v = arg(args, idx);
    let Zval::Obj(o) = v else {
        return None;
    };
    // `Z_PARAM_OBJECT_OF_CLASS`: any DateInterval subclass (CarbonInterval,
    // ...) is valid, not just the exact internal class.
    if !o.ce().is_subclass_of_name(b"dateinterval") {
        return None;
    }
    if !o
        .native(|d: &mut IntervalData| d.diff.is_some())
        .unwrap_or(false)
    {
        check_interval_init(vm, &o);
        return None;
    }
    o.native(|d: &mut IntervalData| d.diff.clone()).flatten()
}

fn interval_wall(o: &ZObj) -> bool {
    o.native(|d: &mut IntervalData| d.wall).unwrap_or(false)
}

fn date_add(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    date_add_sub(vm, args, false)
}

fn date_sub(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    date_add_sub(vm, args, true)
}

fn date_add_sub(vm: &mut Vm, args: &mut CallArgs, sub: bool) -> Zval {
    let Some(o) = this_date(vm) else {
        return Zval::Null;
    };
    check_date_init(vm, &o);
    if vm.exception.is_some() {
        return Zval::Null;
    }
    let Some(rel) = interval_arg(vm, args, 0) else {
        return Zval::Null;
    };
    if vm.exception.is_some() {
        return Zval::Null;
    }
    let wall = match arg(args, 0) {
        Zval::Obj(i) => interval_wall(&i),
        _ => false,
    };
    if sub && (rel.r().have_weekday_relative != 0 || rel.r().have_special_relative != 0) {
        let msg = "Only non-special relative time specifications are supported for subtraction";
        // DateTime::sub()/DateTimeImmutable::sub() install EH_THROW
        let name = vm.current_function_name();
        vm.throw_error("DateInvalidOperationException", format!("{name}(): {msg}"));
        return Zval::Null;
    }
    let immutable = is_immutable(o.ce());
    let target = if immutable {
        clone_date(vm, &o)
    } else {
        o.clone()
    };
    let Some(mut t) = time_of(&target) else {
        return Zval::Null;
    };
    let new = unsafe {
        match (sub, wall) {
            (false, false) => tl::timelib_add(t.0, rel.0),
            (false, true) => tl::timelib_add_wall(t.0, rel.0),
            (true, false) => tl::timelib_sub(t.0, rel.0),
            (true, true) => tl::timelib_sub_wall(t.0, rel.0),
        }
    };
    unsafe { tl::timelib_time_dtor(t.0) };
    t.0 = new;
    target.native(|d: &mut DateData| d.time = Some(t));
    if immutable {
        Zval::Obj(target)
    } else {
        Zval::Obj(o)
    }
}

fn date_diff(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_date(vm) else {
        return Zval::Null;
    };
    check_date_init(vm, &o);
    if vm.exception.is_some() {
        return Zval::Null;
    }
    let other = match arg(args, 0) {
        Zval::Obj(x) => x,
        _ => return Zval::Null,
    };
    check_date_init(vm, &other);
    if vm.exception.is_some() {
        return Zval::Null;
    }
    let absolute = has_arg(args, 1) && crate::vm::ops::truthy(&arg(args, 1));
    let Some(a) = time_of(&o) else {
        return Zval::Null;
    };
    let Some(b) = time_of(&other) else {
        return Zval::Null;
    };
    let diff = unsafe { tl::timelib_diff(a.0, b.0) };
    if absolute {
        unsafe { (*diff).invert = 0 };
    }
    let iv = instantiate_interval(vm);
    iv.native(|d: &mut IntervalData| {
        d.diff = Some(RelBox(diff));
        d.wall = false;
    });
    Zval::Obj(iv)
}

fn date_set_timestamp(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_date(vm) else {
        return Zval::Null;
    };
    check_date_init(vm, &o);
    if vm.exception.is_some() {
        return Zval::Null;
    }
    let ts = crate::vm::ops::to_long(&arg(args, 0));
    let immutable = is_immutable(o.ce());
    let target = if immutable {
        clone_date(vm, &o)
    } else {
        o.clone()
    };
    if let Some(mut t) = time_of(&target) {
        unsafe { tl::timelib_unixtime2local(t.0, ts) };
        unsafe { tl::timelib_update_ts(t.0, std::ptr::null_mut()) };
        t.m().us = 0;
        target.native(|d: &mut DateData| d.time = Some(t));
    }
    if immutable {
        Zval::Obj(target)
    } else {
        Zval::Obj(o)
    }
}

fn date_set_timezone(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_date(vm) else {
        return Zval::Null;
    };
    check_date_init(vm, &o);
    if vm.exception.is_some() {
        return Zval::Null;
    }
    let Zval::Obj(tzo) = arg(args, 0) else {
        return Zval::Null;
    };
    let Some(z) = tz_object_zone(&tzo) else {
        return Zval::Null;
    };
    let immutable = is_immutable(o.ce());
    let target = if immutable {
        clone_date(vm, &o)
    } else {
        o.clone()
    };
    if let Some(mut t) = time_of(&target) {
        match z.kind {
            tl::TIMELIB_ZONETYPE_OFFSET => unsafe {
                tl::timelib_set_timezone_from_offset(t.0, z.offset)
            },
            tl::TIMELIB_ZONETYPE_ABBR => apply_zone(&mut t, &z),
            _ => unsafe { tl::timelib_set_timezone(t.0, z.tzi) },
        }
        let sse = t.t().sse;
        unsafe { tl::timelib_unixtime2local(t.0, sse) };
        target.native(|d: &mut DateData| d.time = Some(t));
    }
    if immutable {
        Zval::Obj(target)
    } else {
        Zval::Obj(o)
    }
}

fn date_set_date(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_date(vm) else {
        return Zval::Null;
    };
    check_date_init(vm, &o);
    if vm.exception.is_some() {
        return Zval::Null;
    }
    let (y, m, d) = (
        crate::vm::ops::to_long(&arg(args, 0)),
        crate::vm::ops::to_long(&arg(args, 1)),
        crate::vm::ops::to_long(&arg(args, 2)),
    );
    let immutable = is_immutable(o.ce());
    let target = if immutable {
        clone_date(vm, &o)
    } else {
        o.clone()
    };
    if let Some(mut t) = time_of(&target) {
        t.m().y = y;
        t.m().m = m;
        t.m().d = d;
        unsafe { tl::timelib_update_ts(t.0, std::ptr::null_mut()) };
        target.native(|d: &mut DateData| d.time = Some(t));
    }
    if immutable {
        Zval::Obj(target)
    } else {
        Zval::Obj(o)
    }
}

fn date_set_time(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_date(vm) else {
        return Zval::Null;
    };
    check_date_init(vm, &o);
    if vm.exception.is_some() {
        return Zval::Null;
    }
    let h = crate::vm::ops::to_long(&arg(args, 0));
    let i = crate::vm::ops::to_long(&arg(args, 1));
    let s = if has_arg(args, 2) {
        crate::vm::ops::to_long(&arg(args, 2))
    } else {
        0
    };
    let us = if has_arg(args, 3) {
        crate::vm::ops::to_long(&arg(args, 3))
    } else {
        0
    };
    let immutable = is_immutable(o.ce());
    let target = if immutable {
        clone_date(vm, &o)
    } else {
        o.clone()
    };
    if let Some(mut t) = time_of(&target) {
        t.m().h = h;
        t.m().i = i;
        t.m().s = s;
        t.m().us = us;
        unsafe { tl::timelib_update_ts(t.0, std::ptr::null_mut()) };
        unsafe { tl::timelib_update_from_sse(t.0) };
        target.native(|d: &mut DateData| d.time = Some(t));
    }
    if immutable {
        Zval::Obj(target)
    } else {
        Zval::Obj(o)
    }
}

fn date_set_isodate(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_date(vm) else {
        return Zval::Null;
    };
    check_date_init(vm, &o);
    if vm.exception.is_some() {
        return Zval::Null;
    }
    let y = crate::vm::ops::to_long(&arg(args, 0));
    let w = crate::vm::ops::to_long(&arg(args, 1));
    let d = if has_arg(args, 2) {
        crate::vm::ops::to_long(&arg(args, 2))
    } else {
        1
    };
    let immutable = is_immutable(o.ce());
    let target = if immutable {
        clone_date(vm, &o)
    } else {
        o.clone()
    };
    if let Some(mut t) = time_of(&target) {
        t.m().y = y;
        t.m().m = 1;
        t.m().d = 1;
        t.m().relative = zero_rel();
        t.m().relative.d = unsafe { tl::timelib_daynr_from_weeknr(y, w, d) };
        t.m().have_relative = 1;
        unsafe { tl::timelib_update_ts(t.0, std::ptr::null_mut()) };
        target.native(|d: &mut DateData| d.time = Some(t));
    }
    if immutable {
        Zval::Obj(target)
    } else {
        Zval::Obj(o)
    }
}

fn date_set_microsecond(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_date(vm) else {
        return Zval::Null;
    };
    let us = crate::vm::ops::to_long(&arg(args, 0));
    if !(0..=999_999).contains(&us) {
        vm.arg_error(
            "DateRangeError",
            1,
            &format!("must be between 0 and 999999, {us} given"),
        );
        return Zval::Null;
    }
    check_date_init(vm, &o);
    if vm.exception.is_some() {
        return Zval::Null;
    }
    let immutable = is_immutable(o.ce());
    let target = if immutable {
        clone_date(vm, &o)
    } else {
        o.clone()
    };
    target.native(|d: &mut DateData| {
        if let Some(t) = &mut d.time {
            t.m().us = us;
        }
    });
    if immutable {
        Zval::Obj(target)
    } else {
        Zval::Obj(o)
    }
}

// ---- DateTimeZone methods ----------------------------------------------------

fn tz_construct(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let name = vm
        .to_zstr(&arg(args, 0))
        .map(|s| s.as_bytes().to_vec())
        .unwrap_or_default();
    match timezone_initialize(&name) {
        Ok(z) => {
            o.native(|d: &mut TzData| d.zone = Some(z));
            Zval::Null
        }
        Err(msg) => {
            vm.throw_error(
                "DateInvalidTimeZoneException",
                format!("DateTimeZone::__construct(): {msg}"),
            );
            Zval::Null
        }
    }
}

/// `timezone_initialize`: parse a zone name / abbreviation / offset.
fn timezone_initialize(name: &[u8]) -> Result<TzRef, String> {
    let display = String::from_utf8_lossy(name).into_owned();
    let mut dummy = TimeBox::new();
    let mut dst = 0;
    let mut not_found = 0;
    // rest_len is read inside: the C string only lives for this call
    let z = with_cstr(name, |p| unsafe {
        let mut ptr = p;
        let z = tl::timelib_parse_zone(
            &mut ptr,
            &mut dst,
            dummy.0,
            &mut not_found,
            builtin_db(),
            Some(tz_wrapper),
        );
        (z, CStr::from_ptr(ptr).to_bytes().len())
    });
    let Some((z, rest_len)) = z else {
        return Err(format!("Unknown or bad timezone ({display})"));
    };
    if !(z < 100 * 3600 && z > -100 * 3600) {
        return Err(format!("Timezone offset is out of range ({display})"));
    }
    dummy.m().z = z as c_int;
    dummy.m().dst = dst;
    if not_found == 0 && rest_len > 0 {
        return Err(format!("Unknown or bad timezone ({display})"));
    }
    if not_found != 0 {
        return Err(format!("Unknown or bad timezone ({display})"));
    }
    Ok(tz_ref_from_parsed(dummy.t()))
}

/// `set_timezone_from_timelib_time`: keep `zone_type` even when `parse_zone`
/// left the flag unset (abbreviation / `UTC` / `GMT` spellings).
fn tz_ref_from_parsed(t: &tl::timelib_time) -> TzRef {
    let mut z = TzRef::from_time(t);
    if z.kind != tl::TIMELIB_ZONETYPE_OFFSET
        && z.kind != tl::TIMELIB_ZONETYPE_ABBR
        && z.kind != tl::TIMELIB_ZONETYPE_ID
    {
        z.kind = tl::TIMELIB_ZONETYPE_ID;
    }
    z
}

fn tz_get_name(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    check_tz_init(vm, &o);
    if vm.exception.is_some() {
        return Zval::Null;
    }
    match tz_object_zone(&o) {
        Some(z) => Zval::Str(ZStr::new(z.name())),
        None => Zval::Null,
    }
}

fn tz_get_offset(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    offset_of(vm, &o, &arg(args, 0))
}

/// The procedural `timezone_offset_get()` takes the zone object as argument #1.
fn timezone_offset_get_fn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Zval::Obj(o) = arg(args, 0) else {
        return Zval::Null;
    };
    offset_of(vm, &o, &arg(args, 1))
}

fn offset_of(vm: &mut Vm, o: &ZObj, dt: &Zval) -> Zval {
    check_tz_init(vm, o);
    if vm.exception.is_some() {
        return Zval::Null;
    }
    let Some(z) = tz_object_zone(o) else {
        return Zval::Null;
    };
    let Zval::Obj(d) = dt else {
        return Zval::Null;
    };
    check_date_init(vm, d);
    if vm.exception.is_some() {
        return Zval::Null;
    }
    let Some(t) = time_of(d) else {
        return Zval::Null;
    };
    match z.kind {
        tl::TIMELIB_ZONETYPE_ID => {
            let off = unsafe { tl::timelib_get_time_zone_info(t.t().sse, z.tzi) };
            let v = unsafe { (*off).offset } as i64;
            unsafe { tl::timelib_time_offset_dtor(off) };
            Zval::Long(v)
        }
        tl::TIMELIB_ZONETYPE_OFFSET => Zval::Long(z.offset),
        _ => Zval::Long(z.offset + z.dst as i64 * 3600),
    }
}

fn tz_get_location(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    location_of(vm, &o)
}

fn location_of(vm: &mut Vm, o: &ZObj) -> Zval {
    check_tz_init(vm, o);
    if vm.exception.is_some() {
        return Zval::Null;
    }
    let Some(z) = tz_object_zone(o) else {
        return Zval::Null;
    };
    if z.kind != tl::TIMELIB_ZONETYPE_ID || z.tzi.is_null() {
        return Zval::Bool(false);
    }
    let loc = unsafe { &(*z.tzi).location };
    let mut a = ZArray::new();
    a.set(
        Key::from("country_code"),
        Zval::Str(ZStr::from_slice(&cstr_bytes(loc.country_code.as_ptr()))),
    );
    a.set(Key::from("latitude"), Zval::Double(loc.latitude));
    a.set(Key::from("longitude"), Zval::Double(loc.longitude));
    a.set(
        Key::from("comments"),
        Zval::Str(ZStr::new(cstr_bytes(loc.comments))),
    );
    Zval::arr(a)
}

/// `timezone_transitions_get`.
fn tz_get_transitions(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    transitions_of(vm, &o, args)
}

/// The zone object comes from `$this` or, procedurally, from argument #1.
fn transitions_of(vm: &mut Vm, o: &ZObj, args: &CallArgs) -> Zval {
    let o = o.clone();
    check_tz_init(vm, &o);
    if vm.exception.is_some() {
        return Zval::Null;
    }
    let Some(z) = tz_object_zone(&o) else {
        return Zval::Null;
    };
    if z.kind != tl::TIMELIB_ZONETYPE_ID {
        return Zval::Bool(false);
    }
    let begin = if has_arg(args, 0) {
        crate::vm::ops::to_long(&arg(args, 0))
    } else {
        i64::MIN
    };
    let end = if has_arg(args, 1) {
        crate::vm::ops::to_long(&arg(args, 1))
    } else {
        2147483647
    };
    let tzi = z.tzi;
    if tzi.is_null() {
        return Zval::Bool(false);
    }
    let tz = unsafe { &*tzi };
    let timecnt = tz.bit64[3] as usize;
    let trans = unsafe { std::slice::from_raw_parts(tz.trans, timecnt) };
    let idx = unsafe { std::slice::from_raw_parts(tz.trans_idx, timecnt) };
    let types = unsafe { std::slice::from_raw_parts(tz.type_, tz.bit64[4] as usize) };
    let abbrs = tz.timezone_abbr;

    let iso = |ts: i64| -> Vec<u8> {
        let t = TimeBox::new();
        unsafe { tl::timelib_unixtime2gmt(t.0, ts) };
        let t = t.t();
        format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}+00:00",
            t.y, t.m, t.d, t.h, t.i, t.s
        )
        .into_bytes()
    };
    let abbr_of =
        |i: usize| -> Vec<u8> { cstr_bytes(unsafe { abbrs.add(types[i].abbr_idx as usize) }) };
    let entry = |ts: i64, off: i64, isdst: bool, abbr: Vec<u8>| -> Zval {
        let mut a = ZArray::new();
        a.set(Key::from("ts"), Zval::Long(ts));
        a.set(Key::from("time"), Zval::Str(ZStr::new(iso(ts))));
        a.set(Key::from("offset"), Zval::Long(off));
        a.set(Key::from("isdst"), Zval::Bool(isdst));
        a.set(Key::from("abbr"), Zval::Str(ZStr::new(abbr)));
        Zval::arr(a)
    };
    let nominal =
        |ts: i64| -> Zval { entry(ts, types[0].offset as i64, types[0].isdst != 0, abbr_of(0)) };

    let mut out = ZArray::new();
    let mut begin_i = 0usize;
    let mut found = false;
    if begin == i64::MIN {
        out.push(nominal(begin));
        begin_i = 0;
        found = true;
    } else if timecnt > 0 {
        loop {
            if trans[begin_i] > begin {
                if begin_i > 0 {
                    let i = begin_i - 1;
                    out.push(entry(
                        begin,
                        types[idx[i] as usize].offset as i64,
                        types[idx[i] as usize].isdst != 0,
                        abbr_of(idx[i] as usize),
                    ));
                } else {
                    out.push(nominal(begin));
                }
                found = true;
                break;
            }
            begin_i += 1;
            if begin_i >= timecnt {
                break;
            }
        }
    }
    if !found {
        if timecnt > 0 {
            let has_dst_end =
                unsafe { !tz.posix_info.is_null() && !(*tz.posix_info).dst_end.is_null() };
            if has_dst_end {
                let tto = unsafe { tl::timelib_get_time_zone_info(begin, tzi) };
                out.push(entry(
                    begin,
                    unsafe { (*tto).offset } as i64,
                    unsafe { (*tto).is_dst } != 0,
                    cstr_bytes(unsafe { (*tto).abbr }),
                ));
                unsafe { tl::timelib_time_offset_dtor(tto) };
            } else {
                let i = timecnt - 1;
                out.push(entry(
                    begin,
                    types[idx[i] as usize].offset as i64,
                    types[idx[i] as usize].isdst != 0,
                    abbr_of(idx[i] as usize),
                ));
            }
        } else {
            out.push(nominal(begin));
        }
    }
    while begin_i < timecnt && trans[begin_i] < end {
        let i = begin_i;
        let ti = idx[i] as usize;
        out.push(entry(
            trans[i],
            types[ti].offset as i64,
            types[ti].isdst != 0,
            abbr_of(ti),
        ));
        begin_i += 1;
    }
    // zones with a POSIX rule string: synthesize the DST transitions after
    // the last explicit one (php_date.c:4395)
    let has_rule = unsafe { !tz.posix_info.is_null() && !(*tz.posix_info).dst_end.is_null() };
    if has_rule && timecnt > 0 {
        let last = trans[timecnt - 1];
        let (mut sy, mut ey) = (0i64, 0i64);
        let (mut dm, mut dd) = (0i64, 0i64);
        unsafe { tl::timelib_unixtime2date(last, &mut sy, &mut dm, &mut dd) };
        unsafe { tl::timelib_unixtime2date(end, &mut ey, &mut dm, &mut dd) };
        let mut y = sy;
        while y <= ey {
            let mut tr = tl::timelib_posix_transitions {
                count: 0,
                times: [0; 6],
                types: [0; 6],
            };
            unsafe { tl::timelib_get_transitions_for_year(tzi, y, &mut tr) };
            for j in 0..tr.count {
                let ts = tr.times[j];
                if ts <= last || ts < begin {
                    continue;
                }
                if ts > end {
                    return Zval::arr(out);
                }
                let ti = tr.types[j] as usize;
                out.push(entry(
                    ts,
                    types[ti].offset as i64,
                    types[ti].isdst != 0,
                    abbr_of(ti),
                ));
            }
            y += 1;
        }
    }
    Zval::arr(out)
}

fn tz_list_identifiers(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let what = if has_arg(args, 0) {
        crate::vm::ops::to_long(&arg(args, 0))
    } else {
        2047
    };
    let country = if has_arg(args, 1) && !arg(args, 1).is_null() {
        vm.to_zstr(&arg(args, 1)).map(|s| s.as_bytes().to_vec())
    } else {
        None
    };
    if what == 4096 && country.as_ref().is_none_or(|c| c.len() != 2) {
        vm.arg_error(
            "ValueError",
            2,
            "must be a two-letter ISO 3166-1 compatible country code when argument #1 ($timezoneGroup) is DateTimeZone::PER_COUNTRY",
        );
        return Zval::Null;
    }
    let db = unsafe { &*builtin_db() };
    let mut count = 0;
    let table = unsafe { tl::timelib_timezone_identifiers_list(builtin_db(), &mut count) };
    let entries = unsafe { std::slice::from_raw_parts(table, count.max(0) as usize) };
    let data = db.data;
    let mut out = ZArray::new();
    for e in entries {
        let pos = e.pos as usize;
        let is_zone = unsafe { *data.add(pos + 4) } == 1;
        if what == 4096 {
            let Some(c) = &country else { continue };
            let ok = unsafe { *data.add(pos + 5) == c[0] && *data.add(pos + 6) == c[1] };
            if ok {
                out.push(Zval::Str(ZStr::new(cstr_bytes(e.id))));
            }
        } else if what == 4095 || (check_id_allowed(&cstr_bytes(e.id), what) && is_zone) {
            out.push(Zval::Str(ZStr::new(cstr_bytes(e.id))));
        }
    }
    Zval::arr(out)
}

fn check_id_allowed(id: &[u8], what: i64) -> bool {
    const GROUPS: [(i64, &[u8]); 11] = [
        (1, b"africa/"),
        (2, b"america/"),
        (4, b"antarctica/"),
        (8, b"arctic/"),
        (16, b"asia/"),
        (32, b"atlantic/"),
        (64, b"australia/"),
        (128, b"europe/"),
        (256, b"indian/"),
        (512, b"pacific/"),
        (1024, b"utc"),
    ];
    GROUPS.iter().any(|(bit, p)| {
        what & bit != 0 && id.len() >= p.len() && id[..p.len()].eq_ignore_ascii_case(p)
    })
}

fn tz_list_abbreviations(_vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let mut out = ZArray::new();
    let mut entry = unsafe { tl::timelib_timezone_abbreviations_list() };
    if entry.is_null() {
        return Zval::arr(out);
    }
    loop {
        let e = unsafe { &*entry };
        if e.name.is_null() {
            break;
        }
        let name = cstr_bytes(e.name);
        let mut item = ZArray::new();
        item.set(Key::from("dst"), Zval::Bool(e.type_ != 0));
        item.set(Key::from("offset"), Zval::Long(e.gmtoffset as i64));
        item.set(
            Key::from("timezone_id"),
            Zval::Str(ZStr::new(cstr_bytes(e.full_tz_name))),
        );
        let key = Key::Str(ZStr::new(name));
        let mut list = match out.get(&key).as_deref() {
            Some(Zval::Arr(a)) => (**a).clone(),
            _ => ZArray::new(),
        };
        list.push(Zval::arr(item));
        out.set(key, Zval::arr(list));
        entry = unsafe { entry.add(1) };
    }
    Zval::arr(out)
}

// ---- DateInterval methods ----------------------------------------------------

fn interval_construct(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let s = vm
        .to_zstr(&arg(args, 0))
        .map(|s| s.as_bytes().to_vec())
        .unwrap_or_default();
    match interval_initialize(&s) {
        Ok(r) => {
            o.native(|d: &mut IntervalData| {
                d.diff = Some(r);
                d.wall = true;
            });
            Zval::Null
        }
        Err(what) => {
            vm.throw_error(
                "DateMalformedIntervalStringException",
                format!("{what} ({})", String::from_utf8_lossy(&s)),
            );
            Zval::Null
        }
    }
}

/// `date_interval_initialize`. The error is the exception message.
fn interval_initialize(s: &[u8]) -> Result<RelBox, &'static str> {
    let (b, e, p, _r, err) = strtointerval(s);
    let had_error = err.is_null() || unsafe { (*err).error_count } > 0;
    if had_error {
        free_errors(err);
        return Err("Unknown or bad format");
    }
    free_errors(err);
    if !p.is_null() {
        return Ok(RelBox(p));
    }
    match (!b.is_null()).then_some(b).zip((!e.is_null()).then_some(e)) {
        Some((b, e)) => {
            let b = TimeBox::from_raw(b);
            let e = TimeBox::from_raw(e);
            unsafe { tl::timelib_update_ts(b.0, std::ptr::null_mut()) };
            unsafe { tl::timelib_update_ts(e.0, std::ptr::null_mut()) };
            Ok(RelBox(unsafe { tl::timelib_diff(b.0, e.0) }))
        }
        _ => {
            if !b.is_null() {
                drop(TimeBox::from_raw(b));
            }
            if !e.is_null() {
                drop(TimeBox::from_raw(e));
            }
            Err("Failed to parse interval")
        }
    }
}

fn strtointerval(
    s: &[u8],
) -> (
    *mut tl::timelib_time,
    *mut tl::timelib_time,
    *mut tl::timelib_rel_time,
    i32,
    *mut tl::timelib_error_container,
) {
    let mut b: *mut tl::timelib_time = std::ptr::null_mut();
    let mut e: *mut tl::timelib_time = std::ptr::null_mut();
    let mut p: *mut tl::timelib_rel_time = std::ptr::null_mut();
    let mut r = 0;
    let mut err: *mut tl::timelib_error_container = std::ptr::null_mut();
    with_cstr(s, |cp| unsafe {
        tl::timelib_strtointerval(cp, s.len(), &mut b, &mut e, &mut p, &mut r, &mut err)
    });
    (b, e, p, r, err)
}

fn interval_format(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    interval_format_of(vm, &o, args)
}

/// The interval comes from `$this` or, procedurally, from argument #1.
fn interval_format_of(vm: &mut Vm, o: &ZObj, args: &CallArgs) -> Zval {
    let o = o.clone();
    check_interval_init(vm, &o);
    if vm.exception.is_some() {
        return Zval::Null;
    }
    let fmt = vm
        .to_zstr(&arg(args, 0))
        .map(|s| s.as_bytes().to_vec())
        .unwrap_or_default();
    let Some(r) = o.native(|d: &mut IntervalData| d.diff.clone()).flatten() else {
        return Zval::Null;
    };
    Zval::Str(ZStr::new(interval_format_impl(&fmt, r.r())))
}

fn interval_format_impl(fmt: &[u8], t: &tl::timelib_rel_time) -> Vec<u8> {
    if fmt.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut have_spec = false;
    for &c in fmt {
        if have_spec {
            match c {
                b'Y' => out.extend_from_slice(format!("{:02}", t.y).as_bytes()),
                b'y' => out.extend_from_slice(t.y.to_string().as_bytes()),
                b'M' => out.extend_from_slice(format!("{:02}", t.m).as_bytes()),
                b'm' => out.extend_from_slice(t.m.to_string().as_bytes()),
                b'D' => out.extend_from_slice(format!("{:02}", t.d).as_bytes()),
                b'd' => out.extend_from_slice(t.d.to_string().as_bytes()),
                b'H' => out.extend_from_slice(format!("{:02}", t.h).as_bytes()),
                b'h' => out.extend_from_slice(t.h.to_string().as_bytes()),
                b'I' => out.extend_from_slice(format!("{:02}", t.i).as_bytes()),
                b'i' => out.extend_from_slice(t.i.to_string().as_bytes()),
                b'S' => out.extend_from_slice(format!("{:02}", t.s).as_bytes()),
                b's' => out.extend_from_slice(t.s.to_string().as_bytes()),
                b'F' => out.extend_from_slice(format!("{:06}", t.us).as_bytes()),
                b'f' => out.extend_from_slice(t.us.to_string().as_bytes()),
                b'a' => {
                    if t.days != tl::TIMELIB_UNSET {
                        out.extend_from_slice(t.days.to_string().as_bytes());
                    } else {
                        out.extend_from_slice(b"(unknown)");
                    }
                }
                b'r' => {
                    if t.invert != 0 {
                        out.push(b'-');
                    }
                }
                b'R' => out.push(if t.invert != 0 { b'-' } else { b'+' }),
                b'%' => out.push(b'%'),
                other => {
                    out.push(b'%');
                    out.push(other);
                }
            }
            have_spec = false;
        } else if c == b'%' {
            have_spec = true;
        } else {
            out.push(c);
        }
    }
    out
}

fn interval_serialize(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    check_interval_init(vm, &o);
    if vm.exception.is_some() {
        return Zval::Null;
    }
    let d = o.native(|d: &mut IntervalData| IntervalData {
        diff: d.diff.clone(),
        from_string: d.from_string,
        date_string: d.date_string.clone(),
        wall: d.wall,
    });
    let Some(d) = d else {
        return Zval::Null;
    };
    let mut a = interval_props(&d);
    add_common_properties(&o, &mut a);
    Zval::arr(a)
}

fn interval_unserialize(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let Zval::Arr(a) = arg(args, 0) else {
        return Zval::Null;
    };
    interval_from_hash(vm, &o, &a);
    restore_custom_properties(vm, &o, &a, interval_internal_prop);
    Zval::Null
}

/// `php_date_interval_initialize_from_hash`.
fn interval_from_hash(vm: &mut Vm, o: &ZObj, a: &ZArray) {
    let s_entry = a.get_str(b"date_string");
    if let Some(Zval::Str(s)) = s_entry.as_deref() {
        let s = s.as_bytes().to_vec();
        let Some((t, err)) = strtotime(&s) else {
            return;
        };
        if let Some((pos, ch, msg)) = first_error(err) {
            free_errors(err);
            let ch = if ch == 0 { b' ' } else { ch };
            let mut m = b"Unknown or bad format (".to_vec();
            m.extend_from_slice(&s);
            m.extend_from_slice(format!(") at position {pos} (").as_bytes());
            m.push(ch);
            m.extend_from_slice(b") while unserializing: ");
            m.extend_from_slice(&msg);
            vm.throw_error_bytes("Error", &m);
            return;
        }
        free_errors(err);
        let rel = t.t().relative;
        o.native(|d: &mut IntervalData| {
            d.diff = Some(RelBox(unsafe { tl::timelib_rel_time_ctor() }));
            if let Some(r) = &mut d.diff {
                *r.m() = rel;
            }
            d.from_string = true;
            d.date_string = Some(s.clone());
            d.wall = false;
        });
        return;
    }
    // `PHP_DATE_INTERVAL_READ_PROPERTY` reads the member only when
    // `Z_TYPE_P(z_arg) <= IS_STRING`, so an array, object, resource — or the
    // IS_REFERENCE a `R:` entry leaves in the table — takes the default
    let scalar = |v: &Zval| {
        !matches!(
            v,
            Zval::Arr(_) | Zval::Obj(_) | Zval::Resource(_) | Zval::Ref(_)
        )
    };
    let long = |k: &[u8], def: i64| -> i64 {
        match a.get_str(k) {
            Some(v) if scalar(&v) => crate::vm::ops::to_long(&v),
            _ => def,
        }
    };
    let mut r = zero_rel();
    r.y = long(b"y", -1);
    r.m = long(b"m", -1);
    r.d = long(b"d", -1);
    r.h = long(b"h", -1);
    r.i = long(b"i", -1);
    r.s = long(b"s", -1);
    if let Some(v) = a.get_str(b"f") {
        // `dval_to_lval` warns and wraps when the value is out of range
        r.us = vm.dval_to_lval(crate::vm::ops::to_double(&v) * 1_000_000.0);
    }
    r.weekday = long(b"weekday", -1) as c_int;
    r.weekday_behavior = long(b"weekday_behavior", -1) as c_int;
    r.first_last_day_of = long(b"first_last_day_of", -1) as c_int;
    r.invert = long(b"invert", 0) as c_int;
    r.days = match a.get_str(b"days").as_deref() {
        Some(Zval::Bool(false)) => tl::TIMELIB_UNSET,
        Some(v) if !matches!(v, Zval::Arr(_) | Zval::Obj(_) | Zval::Resource(_)) => {
            crate::vm::ops::to_long(v)
        }
        _ => -1,
    };
    r.special.type_ = long(b"special_type", 0) as u32;
    r.special.amount = long(b"special_amount", -1);
    r.have_weekday_relative = long(b"have_weekday_relative", 0) as u32;
    r.have_special_relative = long(b"have_special_relative", 0) as u32;
    let wall = a
        .query_str(b"civil_or_wall", |v| crate::vm::ops::to_long(v) == 2)
        .unwrap_or(false);
    o.native(|d: &mut IntervalData| {
        d.diff = Some(RelBox(unsafe { tl::timelib_rel_time_ctor() }));
        if let Some(diff) = &mut d.diff {
            *diff.m() = r;
        }
        d.wall = wall;
        d.from_string = false;
        d.date_string = None;
    });
}

fn tz_serialize(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    check_tz_init(vm, &o);
    if vm.exception.is_some() {
        return Zval::Null;
    }
    let Some(z) = tz_object_zone(&o) else {
        return Zval::Null;
    };
    let mut a = tz_props(&z);
    add_common_properties(&o, &mut a);
    Zval::arr(a)
}

fn tz_unserialize(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let Zval::Arr(a) = arg(args, 0) else {
        return Zval::Null;
    };
    let ok = match (
        a.get_str(b"timezone_type").as_deref(),
        a.get_str(b"timezone").as_deref(),
    ) {
        (Some(Zval::Long(t)), Some(Zval::Str(z))) if (1..=3).contains(t) => {
            let z = z.as_bytes().to_vec();
            match timezone_initialize(&z) {
                Ok(zone) => {
                    o.native(|d: &mut TzData| d.zone = Some(zone));
                    true
                }
                Err(_) => false,
            }
        }
        _ => false,
    };
    if !ok {
        vm.throw_error(
            "Error",
            "Invalid serialization data for DateTimeZone object",
        );
        return Zval::Null;
    }
    restore_custom_properties(vm, &o, &a, |n| matches!(n, b"timezone_type" | b"timezone"));
    Zval::Null
}

fn interval_create_from_date_string(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let s = vm
        .to_zstr(&arg(args, 0))
        .map(|s| s.as_bytes().to_vec())
        .unwrap_or_default();
    let Some((t, err)) = strtotime(&s) else {
        return Zval::Bool(false);
    };
    if let Some((pos, ch, msg)) = first_error(err) {
        free_errors(err);
        let ch = if ch == 0 { b' ' } else { ch };
        // throw_error() adds no function-name prefix
        let mut m = b"Unknown or bad format (".to_vec();
        m.extend_from_slice(&s);
        m.extend_from_slice(format!(") at position {pos} (").as_bytes());
        m.push(ch);
        m.extend_from_slice(b"): ");
        m.extend_from_slice(&msg);
        vm.throw_error_bytes("DateMalformedIntervalStringException", &m);
        return Zval::Null;
    }
    free_errors(err);
    if t.t().have_date != 0 || t.t().have_time != 0 || t.t().have_zone != 0 {
        let mut m = b"String '".to_vec();
        m.extend_from_slice(&s);
        m.extend_from_slice(b"' contains non-relative elements");
        vm.throw_error_bytes("DateMalformedIntervalStringException", &m);
        return Zval::Null;
    }
    let iv = instantiate_interval(vm);
    let rel = t.t().relative;
    iv.native(|d: &mut IntervalData| {
        d.diff = Some(RelBox(unsafe { tl::timelib_rel_time_ctor() }));
        if let Some(r) = &mut d.diff {
            *r.m() = rel;
        }
        d.from_string = true;
        d.date_string = Some(s.clone());
        d.wall = false;
    });
    Zval::Obj(iv)
}

// ---- DatePeriod --------------------------------------------------------------

fn period_construct(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    // (DateTimeInterface, DateInterval, int|DateTime [, int]) or (string [, int])
    // a double __construct() call starts over from scratch
    o.native(|d: &mut PeriodData| *d = create_period_data());
    // the ZPP overloads are tried in order ("OOl|l", "OOO|l", "s|l"), so an
    // object that is not a DateTimeInterface falls through to the string form
    let Zval::Obj(start) = arg(args, 0) else {
        return period_construct_from_string(vm, &o, args);
    };
    if !crate::vm::errors::is_instance_of_name(start.ce(), b"datetimeinterface") {
        return period_construct_from_string(vm, &o, args);
    }
    check_date_init_as(vm, &start, Some("DateTimeInterface"));
    if vm.exception.is_some() {
        return Zval::Null;
    }
    let Zval::Obj(iv) = arg(args, 1) else {
        vm.type_error(
            "DatePeriod::__construct() accepts (DateTimeInterface, DateInterval, int [, int]), or (DateTimeInterface, DateInterval, DateTime [, int]), or (string [, int]) as arguments",
        );
        return Zval::Null;
    };
    let Some(interval) = iv.native(|d: &mut IntervalData| d.diff.clone()).flatten() else {
        check_interval_init(vm, &iv);
        return Zval::Null;
    };
    let mut end = None;
    let mut recurrences = 0;
    let options;
    match arg(args, 2) {
        Zval::Obj(e) => {
            check_date_init_as(vm, &e, Some("DateTimeInterface"));
            if vm.exception.is_some() {
                return Zval::Null;
            }
            end = time_of(&e);
            options = if has_arg(args, 3) {
                crate::vm::ops::to_long(&arg(args, 3))
            } else {
                0
            };
        }
        other => {
            recurrences = crate::vm::ops::to_long(&other);
            options = if has_arg(args, 3) {
                crate::vm::ops::to_long(&arg(args, 3))
            } else {
                0
            };
        }
    }
    let start_ce = start.ce().clone();
    o.native(|d: &mut PeriodData| {
        d.start = time_of(&start);
        d.interval = Some(interval);
        d.end = end;
        d.recurrences = recurrences;
        d.start_ce = Some(start_ce);
    });
    period_finish(vm, &o, "DatePeriod::__construct", options);
    Zval::Null
}

/// The `(string [, int])` overload of `DatePeriod::__construct`.
fn period_construct_from_string(vm: &mut Vm, o: &ZObj, args: &CallArgs) -> Zval {
    let v = arg(args, 0);
    // "s|l" coerces any scalar, but takes one to two arguments
    let scalar = has_arg(args, 0)
        && matches!(
            v,
            Zval::Str(_) | Zval::Long(_) | Zval::Double(_) | Zval::Bool(_) | Zval::Null
        );
    if !scalar || args.len() > 2 {
        vm.type_error(
            "DatePeriod::__construct() accepts (DateTimeInterface, DateInterval, int [, int]), or (DateTimeInterface, DateInterval, DateTime [, int]), or (string [, int]) as arguments",
        );
        return Zval::Null;
    }
    if v.is_null() {
        vm.deprecated(
            "DatePeriod::__construct(): Passing null to parameter #1 ($start) of type string is deprecated",
        );
        if vm.exception.is_some() {
            return Zval::Null;
        }
    }
    let s = vm.to_zstr(&v).unwrap_or_else(ZStr::empty);
    vm.deprecated(
        "Calling DatePeriod::__construct(string $isostr, int $options = 0) is deprecated, use DatePeriod::createFromISO8601String() instead",
    );
    if vm.exception.is_some() {
        return Zval::Null;
    }
    let options = if has_arg(args, 1) {
        crate::vm::ops::to_long(&arg(args, 1))
    } else {
        0
    };
    let name = "DatePeriod::__construct";
    if !period_from_iso(vm, o, name, s.as_bytes()) {
        return Zval::Null;
    }
    period_finish(vm, o, name, options);
    Zval::Null
}

/// `date_period_init_finish`.
fn period_finish(vm: &mut Vm, o: &ZObj, func: &str, options: i64) {
    const MAX: i64 = i32::MAX as i64 - 8;
    let has_end = o
        .native(|d: &mut PeriodData| d.end.is_some())
        .unwrap_or(false);
    let recurrences = o.native(|d: &mut PeriodData| d.recurrences).unwrap_or(0);
    if !has_end && !(1..=MAX).contains(&recurrences) {
        vm.throw_error(
            "DateMalformedPeriodStringException",
            format!(
                "{func}(): Recurrence count must be greater or equal to 1 and lower than {}",
                MAX + 1
            ),
        );
        return;
    }
    let include_start = options & 1 == 0;
    let include_end = options & 2 != 0;
    let total = recurrences + i64::from(include_start) + i64::from(include_end);
    if total > MAX {
        vm.throw_error(
            "DateMalformedStringException",
            format!("{func}(): Recurrence count must be greater or equal to 1 and lower than {} (including options)", MAX + 1),
        );
        return;
    }
    o.native(|d: &mut PeriodData| {
        d.include_start_date = include_start;
        d.include_end_date = include_end;
        d.recurrences = total;
    });
}

/// `date_period_initialize`: parse an ISO 8601 interval string.
fn period_from_iso(vm: &mut Vm, o: &ZObj, func: &str, s: &[u8]) -> bool {
    let (b, e, p, r, err) = strtointerval(s);
    let had_error = err.is_null() || unsafe { (*err).error_count } > 0;
    free_errors(err);
    if had_error {
        // `throw_exception_ex`: no "func():" prefix here
        vm.throw_error(
            "DateMalformedPeriodStringException",
            format!("Unknown or bad format ({})", String::from_utf8_lossy(s)),
        );
        return false;
    }
    let start = (!b.is_null()).then(|| TimeBox::from_raw(b));
    let end = (!e.is_null()).then(|| TimeBox::from_raw(e));
    let interval = (!p.is_null()).then(|| RelBox(p));
    if start.is_none() {
        vm.throw_error(
            "DateMalformedPeriodStringException",
            format!(
                "{func}(): ISO interval must contain a start date, \"{}\" given",
                String::from_utf8_lossy(s)
            ),
        );
        return false;
    }
    if interval.is_none() {
        vm.throw_error(
            "DateMalformedPeriodStringException",
            format!(
                "{func}(): ISO interval must contain an interval, \"{}\" given",
                String::from_utf8_lossy(s)
            ),
        );
        return false;
    }
    if end.is_none() && r == 0 {
        vm.throw_error(
            "DateMalformedPeriodStringException",
            format!(
                "{func}(): ISO interval must contain an end date or a recurrence count, \"{}\" given",
                String::from_utf8_lossy(s)
            ),
        );
        return false;
    }
    let start = start.unwrap();
    if let Some(e) = end {
        unsafe { tl::timelib_update_ts(e.0, std::ptr::null_mut()) };
        o.native(|d: &mut PeriodData| d.end = Some(e));
    }
    unsafe { tl::timelib_update_ts(start.0, std::ptr::null_mut()) };
    // `__construct(string)` uses DateTime, createFromISO8601String() DateTimeImmutable
    let base: &[u8] = if func.starts_with("DatePeriod::__construct") {
        b"datetime"
    } else {
        b"datetimeimmutable"
    };
    let start_ce = class_or_none(vm, base);
    o.native(|d: &mut PeriodData| {
        d.start = Some(start);
        d.interval = interval;
        d.recurrences = r as i64;
        d.start_ce = start_ce;
    });
    true
}

fn period_create_from_iso(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let o = match called_class(vm) {
        Some(ce) => match vm.instantiate(&ce) {
            Some(o) => o,
            None => return Zval::Null,
        },
        None => instantiate_period(vm),
    };
    let s = vm
        .to_zstr(&arg(args, 0))
        .map(|s| s.as_bytes().to_vec())
        .unwrap_or_default();
    let options = if has_arg(args, 1) {
        crate::vm::ops::to_long(&arg(args, 1))
    } else {
        0
    };
    let name = "DatePeriod::createFromISO8601String";
    if !period_from_iso(vm, &o, name, &s) {
        return Zval::Null;
    }
    period_finish(vm, &o, name, options);
    if vm.exception.is_some() {
        return Zval::Null;
    }
    Zval::Obj(o)
}

fn period_get_start(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let Some((Some(t), ce)) = o.native(|d: &mut PeriodData| (d.start.clone(), d.start_ce.clone()))
    else {
        check_period_init(vm, &o);
        return Zval::Null;
    };
    let d = instantiate_period_date(vm, &ce);
    d.native(|s: &mut DateData| s.time = Some(t));
    Zval::Obj(d)
}

fn period_get_end(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let Some((Some(t), ce)) = o.native(|d: &mut PeriodData| (d.end.clone(), d.start_ce.clone()))
    else {
        return Zval::Null;
    };
    let d = instantiate_period_date(vm, &ce);
    d.native(|s: &mut DateData| s.time = Some(t));
    Zval::Obj(d)
}

fn period_get_interval(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let r = o.native(|d: &mut PeriodData| d.interval.clone()).flatten();
    let Some(r) = r else {
        check_period_init(vm, &o);
        return Zval::Null;
    };
    let iv = instantiate_interval(vm);
    iv.native(|d: &mut IntervalData| {
        d.diff = Some(r);
        d.wall = false;
    });
    Zval::Obj(iv)
}

fn period_get_recurrences(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let (rec, inc_start, inc_end) = match o
        .native(|d: &mut PeriodData| (d.recurrences, d.include_start_date, d.include_end_date))
    {
        Some(v) => v,
        None => return Zval::Null,
    };
    let n = rec - i64::from(inc_start) - i64::from(inc_end);
    if n == 0 {
        return Zval::Null;
    }
    Zval::Long(n)
}

fn period_serialize(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    check_period_init(vm, &o);
    if vm.exception.is_some() {
        return Zval::Null;
    }
    // `date_period_object_to_hash` then `add_common_properties`: the native
    // fields come first and the custom ones last
    let Some(p) = o.native(|p: &mut PeriodData| PeriodData {
        start: p.start.clone(),
        current: p.current.clone(),
        end: p.end.clone(),
        interval: p.interval.clone(),
        recurrences: p.recurrences,
        include_start_date: p.include_start_date,
        include_end_date: p.include_end_date,
        start_ce: p.start_ce.clone(),
    }) else {
        return Zval::Null;
    };
    let mut a = period_props(&p, vm);
    add_common_properties(&o, &mut a);
    Zval::arr(a)
}

/// `DateTime::__set_state` / `DateTimeImmutable::__set_state`.
fn date_set_state(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let immutable = called_class(vm).is_some_and(|c| is_immutable(&c));
    let name: &[u8] = if immutable {
        b"DateTimeImmutable"
    } else {
        b"DateTime"
    };
    // `php_date_instantiate(date_ce_date, ...)`: the base class, whatever the
    // called scope is
    let o = instantiate_date(vm, immutable);
    let Zval::Arr(a) = arg(args, 0) else {
        return Zval::Null;
    };
    if !initialize_from_hash(vm, &o, &a) {
        vm.throw_error(
            "Error",
            format!(
                "Invalid serialization data for {} object",
                String::from_utf8_lossy(name)
            ),
        );
        return Zval::Null;
    }
    Zval::Obj(o)
}

fn tz_set_state(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let o = instantiate_tz(vm);
    let Zval::Arr(a) = arg(args, 0) else {
        return Zval::Null;
    };
    let ok = match (
        a.get_str(b"timezone_type").as_deref(),
        a.get_str(b"timezone").as_deref(),
    ) {
        (Some(Zval::Long(t)), Some(Zval::Str(z))) if (1..=3).contains(t) => {
            match timezone_initialize(z.as_bytes()) {
                Ok(zone) => {
                    o.native(|d: &mut TzData| d.zone = Some(zone));
                    true
                }
                Err(_) => false,
            }
        }
        _ => false,
    };
    if !ok {
        vm.throw_error(
            "Error",
            "Invalid serialization data for DateTimeZone object",
        );
        return Zval::Null;
    }
    Zval::Obj(o)
}

fn interval_set_state(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let o = instantiate_interval(vm);
    let Zval::Arr(a) = arg(args, 0) else {
        return Zval::Null;
    };
    interval_from_hash(vm, &o, &a);
    Zval::Obj(o)
}

fn period_set_state(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let o = instantiate_period(vm);
    let Zval::Arr(a) = arg(args, 0) else {
        return Zval::Null;
    };
    if !period_from_hash(vm, &o, &a) {
        vm.throw_error("Error", "Invalid serialization data for DatePeriod object");
        return Zval::Null;
    }
    Zval::Obj(o)
}

fn period_unserialize(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let Zval::Arr(a) = arg(args, 0) else {
        return Zval::Null;
    };
    if !period_from_hash(vm, &o, &a) {
        vm.throw_error("Error", "Invalid serialization data for DatePeriod object");
        return Zval::Null;
    }
    restore_custom_properties(vm, &o, &a, period_internal_prop);
    Zval::Null
}

/// `php_date_period_initialize_from_hash`: "this function does no rollback on
/// error", so every accepted entry stays on the object.
fn period_from_hash(_vm: &mut Vm, o: &ZObj, a: &ZArray) -> bool {
    // a date value must be a constructed date object, or null
    let date_of = |k: &[u8]| -> Option<Option<TimeBox>> {
        match &*a.get_str(k)? {
            Zval::Obj(x) if is_date_class(x.ce()) => {
                let t = time_of(x)?;
                o.native(|d: &mut PeriodData| {
                    let ce = x.ce().clone();
                    if k == b"start" {
                        d.start = Some(t.clone());
                        d.start_ce = Some(ce);
                    } else if d.start_ce.is_some() {
                        if k == b"end" {
                            d.end = Some(t.clone());
                        } else {
                            d.current = Some(t.clone());
                        }
                    }
                });
                Some(Some(t))
            }
            Zval::Null => Some(None),
            _ => None,
        }
    };
    // end/current objects need the start object's class
    for k in [&b"start"[..], b"end", b"current"] {
        let Some(v) = date_of(k) else {
            return false;
        };
        if k != b"start" && v.is_some() {
            let has_ce = o
                .native(|d: &mut PeriodData| d.start_ce.is_some())
                .unwrap_or(false);
            if !has_ce {
                return false;
            }
        }
    }
    match a.get_str(b"interval").as_deref() {
        // `Z_OBJCE_P(ht_entry) == date_ce_interval`: no subclass
        Some(Zval::Obj(x)) if x.ce().lcname.as_bytes() == b"dateinterval" => {
            let Some(diff) = x.native(|d: &mut IntervalData| d.diff.clone()).flatten() else {
                return false;
            };
            o.native(|d: &mut PeriodData| d.interval = Some(diff));
        }
        _ => return false,
    }
    match a.get_str(b"recurrences").as_deref() {
        Some(Zval::Long(r)) if (0..=i32::MAX as i64).contains(r) => {
            let r = *r;
            o.native(|d: &mut PeriodData| d.recurrences = r);
        }
        _ => return false,
    }
    for (k, set) in [
        (&b"include_start_date"[..], true),
        (&b"include_end_date"[..], false),
    ] {
        match a.get_str(k).as_deref() {
            Some(Zval::Bool(b)) => {
                let b = *b;
                o.native(|d: &mut PeriodData| {
                    if set {
                        d.include_start_date = b;
                    } else {
                        d.include_end_date = b;
                    }
                });
            }
            _ => return false,
        }
    }
    true
}

fn check_period_init(vm: &mut Vm, o: &ZObj) -> Option<()> {
    if o.native(|d: &mut PeriodData| d.start.is_some())
        .unwrap_or(false)
    {
        return Some(());
    }
    uninitialized_error(vm, o, None);
    None
}

/// `date_period_advance`.
fn period_advance(t: &mut TimeBox, rel: &RelBox) {
    t.m().have_relative = 1;
    t.m().relative = *rel.r();
    t.m().sse_uptodate = 0;
    unsafe { tl::timelib_update_ts(t.0, std::ptr::null_mut()) };
    unsafe { tl::timelib_update_from_sse(t.0) };
}

/// State of the `InternalIterator` returned by `DatePeriod::getIterator()`.
/// The cursor itself lives in the period (`PeriodData::current`), as in
/// `date_period_it`, so the period's properties follow the iteration.
#[derive(Default)]
pub struct PeriodIterData {
    current: Option<ZObj>,
    period: Option<ZObj>,
    index: i64,
    rewound: bool,
    /// `iterator_init` takes a store handle for the C-level wrapper, so
    /// the iterator costs two handles (wrapper, then InternalIterator)
    _wrapper: Option<crate::object::IterHandle>,
}

fn create_period_iter(_vm: &mut Vm, _ce: &Rc<ClassEntry>) -> Extra {
    let wrapper = Some(crate::object::IterHandle::take());
    Extra::Native(Box::new(PeriodIterData {
        _wrapper: wrapper,
        ..Default::default()
    }))
}

/// Is this the `InternalIterator` handed out by `DatePeriod::getIterator()`?
pub fn is_period_iter(o: &ZObj) -> bool {
    match &*o.extra.borrow() {
        Extra::Native(b) => b.is::<PeriodIterData>(),
        _ => false,
    }
}

pub fn uses_native_period_iterator(o: &ZObj) -> bool {
    o.ce().is_subclass_of_name(b"dateperiod")
        && o.ce()
            .find_method(b"getiterator")
            .is_some_and(|method| matches!(method.body, crate::func::FuncBody::Builtin(_)))
}

pub fn is_native_period_iterator(o: &ZObj) -> bool {
    o.native(|state: &mut PeriodIterData| state.period.is_some() && state._wrapper.is_none())
        .unwrap_or(false)
}

/// The native foreach wrapper uses a single object-store slot.
pub fn native_period_iterator(vm: &mut Vm, period: ZObj) -> Option<ZObj> {
    let ce = class_or_none(vm, b"InternalIterator")?;
    let state = PeriodIterData {
        period: Some(period),
        ..Default::default()
    };
    Some(ZObj::new(ce, Vec::new(), Extra::Native(Box::new(state))))
}

/// `date_period_it_rewind`: start again from the period's start date.
fn period_iter_rewind(vm: &mut Vm, o: &ZObj) -> bool {
    let Some(period) = o
        .native(|d: &mut PeriodIterData| d.period.clone())
        .flatten()
    else {
        return false;
    };
    let Some((start, rel, inc_start)) = period
        .native(|p: &mut PeriodData| (p.start.clone(), p.interval.clone(), p.include_start_date))
    else {
        return false;
    };
    let (Some(start), Some(rel)) = (start, rel) else {
        vm.throw_error(
            "DateObjectError",
            "Object of type DatePeriod has not been correctly initialized by calling parent::__construct() in its constructor",
        );
        return false;
    };
    let mut cur = start;
    if !inc_start {
        period_advance(&mut cur, &rel);
    }
    period.native(|p: &mut PeriodData| p.current = Some(cur));
    drop(o.native(|d: &mut PeriodIterData| d.current.take()));
    o.native(|d: &mut PeriodIterData| {
        d.index = 0;
        d.rewound = true;
    });
    true
}

/// `internal_iterator_ensure_rewound`.
fn period_iter_ensure(vm: &mut Vm, o: &ZObj) -> bool {
    if o.native(|d: &mut PeriodIterData| d.rewound)
        .unwrap_or(false)
    {
        return true;
    }
    period_iter_rewind(vm, o)
}

/// `date_period_it_has_more`.
fn period_iter_valid(vm: &mut Vm, o: &ZObj) -> bool {
    if !period_iter_ensure(vm, o) {
        return false;
    }
    let Some(period) = o
        .native(|d: &mut PeriodIterData| d.period.clone())
        .flatten()
    else {
        return false;
    };
    let index = match o.native(|d: &mut PeriodIterData| d.index) {
        Some(v) => v,
        None => return false,
    };
    let Some((cur, end, recs, inc_end)) = period.native(|p: &mut PeriodData| {
        (
            p.current.clone(),
            p.end.clone(),
            p.recurrences,
            p.include_end_date,
        )
    }) else {
        return false;
    };
    let Some(cur) = cur else { return false };
    match &end {
        Some(e) => {
            if cur.t().sse == e.t().sse {
                if inc_end {
                    cur.t().us <= e.t().us
                } else {
                    cur.t().us < e.t().us
                }
            } else {
                cur.t().sse < e.t().sse
            }
        }
        None => index < recs,
    }
}

fn period_get_iterator(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(p) = this_obj(vm) else {
        return Zval::Null;
    };
    let Some(ce) = class_or_none(vm, b"InternalIterator") else {
        return Zval::Null;
    };
    let it = vm.instantiate_raw(&ce);
    it.native(|d: &mut PeriodIterData| d.period = Some(p));
    Zval::Obj(it)
}

fn internal_iter_construct(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    vm.throw_error("Error", "Cannot manually construct InternalIterator");
    Zval::Null
}

fn internal_iter_fetch(vm: &mut Vm) -> Option<ZObj> {
    let o = this_obj(vm)?;
    #[cfg(feature = "ext-libxml")]
    let dom_list = crate::builtins::dom::nodelist::is_list_iter(&o);
    #[cfg(not(feature = "ext-libxml"))]
    let dom_list = false;
    if o.native(|d: &mut PeriodIterData| d.period.is_some())
        .unwrap_or(false)
        || dom_list
        || crate::builtins::classobj::is_weakmap_iter(&o)
        || crate::builtins::pdo::is_pdo_iter(&o)
    {
        return Some(o);
    }
    vm.throw_error(
        "Error",
        "The InternalIterator object has not been properly initialized",
    );
    None
}

/// `InternalIterator::current`: a fresh date object for the period's cursor.
fn period_iter_current(vm: &mut Vm, o: &ZObj) -> Zval {
    if !period_iter_ensure(vm, o) {
        return Zval::Null;
    }
    let Some(period) = o
        .native(|d: &mut PeriodIterData| d.period.clone())
        .flatten()
    else {
        return Zval::Null;
    };
    let Some((cur, ce)) =
        period.native(|p: &mut PeriodData| (p.current.clone(), p.start_ce.clone()))
    else {
        return Zval::Null;
    };
    let Some(cur) = cur else { return Zval::Null };
    drop(o.native(|d: &mut PeriodIterData| d.current.take()));
    let d = instantiate_date(vm, ce.as_ref().is_some_and(is_immutable));
    d.native(|s: &mut DateData| s.time = Some(cur));
    o.native(|state: &mut PeriodIterData| state.current = Some(d.clone()));
    Zval::Obj(d)
}

fn period_iter_key(vm: &mut Vm, o: &ZObj) -> Zval {
    if !period_iter_ensure(vm, o) {
        return Zval::Null;
    }
    o.native(|d: &mut PeriodIterData| Zval::Long(d.index))
        .unwrap_or(Zval::Null)
}

fn period_iter_next(vm: &mut Vm, o: &ZObj) {
    if !period_iter_ensure(vm, o) {
        return;
    }
    let Some(period) = o
        .native(|d: &mut PeriodIterData| d.period.clone())
        .flatten()
    else {
        return;
    };
    let rel = period
        .native(|p: &mut PeriodData| p.interval.clone())
        .flatten();
    let Some(rel) = rel else { return };
    let Some((cur, ce)) = period
        .native(|p: &mut PeriodData| {
            let cur = p.current.as_mut()?;
            period_advance(cur, &rel);
            Some((cur.clone(), p.start_ce.clone()))
        })
        .flatten()
    else {
        return;
    };
    // date_period_it_move_forward creates a temporary property value
    // before invalidating the iterator's last result.
    let current = instantiate_period_date(vm, &ce);
    current.native(|d: &mut DateData| d.time = Some(cur));
    drop(current);
    o.native(|d: &mut PeriodIterData| d.index += 1);
    drop(o.native(|d: &mut PeriodIterData| d.current.take()));
}

fn internal_iter_current(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = internal_iter_fetch(vm) else {
        return Zval::Null;
    };
    if crate::builtins::pdo::is_pdo_iter(&o) {
        return crate::builtins::pdo::iter_call(vm, &o, b"current").unwrap_or(Zval::Null);
    }
    if crate::builtins::classobj::is_weakmap_iter(&o) {
        return crate::builtins::classobj::weakmap_iter_current(&o);
    }
    // a DOMNodeList's iterator carries its own state (ext/dom/dom_iterators.c)
    #[cfg(feature = "ext-libxml")]
    if crate::builtins::dom::nodelist::is_list_iter(&o) {
        return crate::builtins::dom::nodelist::iter_current(vm, &o);
    }
    period_iter_current(vm, &o)
}

fn internal_iter_key(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = internal_iter_fetch(vm) else {
        return Zval::Null;
    };
    if crate::builtins::pdo::is_pdo_iter(&o) {
        return crate::builtins::pdo::iter_call(vm, &o, b"key").unwrap_or(Zval::Null);
    }
    if crate::builtins::classobj::is_weakmap_iter(&o) {
        return crate::builtins::classobj::weakmap_iter_key(&o);
    }
    #[cfg(feature = "ext-libxml")]
    if crate::builtins::dom::nodelist::is_list_iter(&o) {
        return crate::builtins::dom::nodelist::iter_key(&o);
    }
    period_iter_key(vm, &o)
}

fn internal_iter_valid(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = internal_iter_fetch(vm) else {
        return Zval::Null;
    };
    if crate::builtins::pdo::is_pdo_iter(&o) {
        return crate::builtins::pdo::iter_call(vm, &o, b"valid").unwrap_or(Zval::Null);
    }
    if crate::builtins::classobj::is_weakmap_iter(&o) {
        return Zval::Bool(crate::builtins::classobj::weakmap_iter_valid(&o));
    }
    #[cfg(feature = "ext-libxml")]
    if crate::builtins::dom::nodelist::is_list_iter(&o) {
        return Zval::Bool(crate::builtins::dom::nodelist::iter_valid(vm, &o));
    }
    Zval::Bool(period_iter_valid(vm, &o))
}

fn internal_iter_next(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = internal_iter_fetch(vm) else {
        return Zval::Null;
    };
    if crate::builtins::pdo::is_pdo_iter(&o) {
        return crate::builtins::pdo::iter_call(vm, &o, b"next").unwrap_or(Zval::Null);
    }
    if crate::builtins::classobj::is_weakmap_iter(&o) {
        crate::builtins::classobj::weakmap_iter_next(&o);
        return Zval::Null;
    }
    #[cfg(feature = "ext-libxml")]
    if crate::builtins::dom::nodelist::is_list_iter(&o) {
        crate::builtins::dom::nodelist::iter_next(vm, &o);
        return Zval::Null;
    }
    period_iter_next(vm, &o);
    Zval::Null
}

fn internal_iter_rewind(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = internal_iter_fetch(vm) else {
        return Zval::Null;
    };
    if crate::builtins::pdo::is_pdo_iter(&o) {
        return crate::builtins::pdo::iter_call(vm, &o, b"rewind").unwrap_or(Zval::Null);
    }
    if crate::builtins::classobj::is_weakmap_iter(&o) {
        crate::builtins::classobj::weakmap_iter_rewind(&o);
        return Zval::Null;
    }
    #[cfg(feature = "ext-libxml")]
    if crate::builtins::dom::nodelist::is_token_list_iter(&o) {
        crate::builtins::dom::nodelist::iter_rewind(vm, &o);
        return Zval::Null;
    }
    #[cfg(feature = "ext-libxml")]
    if crate::builtins::dom::nodelist::is_list_iter(&o) {
        // the DOM iterator has no rewind func: `InternalIterator::rewind` only
        // allows it while no iteration has happened yet
        let started = o
            .native(|d: &mut crate::builtins::dom::nodelist::ListIterData| d.index != 0)
            .unwrap_or(false);
        if started {
            vm.throw_error("Error", "Iterator does not support rewinding");
        }
        return Zval::Null;
    }
    period_iter_rewind(vm, &o);
    Zval::Null
}

/// foreach over a DatePeriod runs the iterator funcs without a call frame, so
/// an error thrown there has no `InternalIterator->...()` trace entry.
pub fn period_iter_call(vm: &mut Vm, o: &ZObj, name: &[u8]) -> Option<Zval> {
    Some(match name {
        b"rewind" => {
            period_iter_rewind(vm, o);
            Zval::Null
        }
        b"valid" => Zval::Bool(period_iter_valid(vm, o)),
        b"current" => period_iter_current(vm, o),
        b"key" => period_iter_key(vm, o),
        b"next" => {
            period_iter_next(vm, o);
            Zval::Null
        }
        _ => return None,
    })
}

pub static INTERNAL_ITERATOR: BuiltinClass = BuiltinClass {
    name: "internaliterator",
    methods: &[
        ("__construct", internal_iter_construct),
        ("current", internal_iter_current),
        ("key", internal_iter_key),
        ("next", internal_iter_next),
        ("valid", internal_iter_valid),
        ("rewind", internal_iter_rewind),
    ],
    create: Some(create_period_iter),
    no_new: false,
    no_clone: false,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

// ---- plain functions ---------------------------------------------------------

fn date_fn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    date_impl(vm, args, false)
}

fn gmdate_fn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    date_impl(vm, args, true)
}

// date() and gmdate() have second precision. Keep the last short result
// as bytes only, so each call still returns an independent PHP string.
// TZ_CACHE owns a stable zone per name for the thread's lifetime. None is
// gmdate(), whose zone tokens differ even from date() in the UTC zone.
struct TimestampFormat {
    second: i64,
    zone: Option<*mut tl::timelib_tzinfo>,
    format_len: usize,
    len: usize,
    bytes: [u8; 128],
}

thread_local! {
    static LAST_TIMESTAMP: RefCell<Option<TimestampFormat>> = const { RefCell::new(None) };
}

fn date_impl(vm: &mut Vm, args: &mut CallArgs, gmt: bool) -> Zval {
    let fmt = match arg(args, 0) {
        Zval::Str(s) => s,
        value => match vm.to_zstr(&value) {
            Some(s) => s,
            None => return Zval::Str(ZStr::empty()),
        },
    };
    let ts = match arg(args, 1) {
        Zval::Null | Zval::Undef => now_secs(),
        value => crate::vm::ops::to_long(&value),
    };
    let zone = (!gmt).then(|| default_tz(vm));
    LAST_TIMESTAMP.with(|last| {
        let mut last = last.borrow_mut();
        if let Some(hit) = last.as_ref()
            && hit.second == ts
            && hit.zone == zone
            && hit.bytes[..hit.format_len] == *fmt.as_bytes()
        {
            return Zval::Str(ZStr::from_slice(&hit.bytes[hit.format_len..hit.len]));
        }

        let out = if let Some(tz) = zone {
            let mut t = TimeBox::new();
            t.m().tz_info = tz;
            t.m().zone_type = tl::TIMELIB_ZONETYPE_ID as u32;
            unsafe { tl::timelib_unixtime2local(t.0, ts) };
            date_format(&fmt, t.t(), true)
        } else {
            format_gmt(&fmt, ts)
        };
        let len = fmt.len() + out.len();
        if len <= 128 {
            let mut bytes = [0; 128];
            bytes[..fmt.len()].copy_from_slice(&fmt);
            bytes[fmt.len()..len].copy_from_slice(&out);
            *last = Some(TimestampFormat {
                second: ts,
                zone,
                format_len: fmt.len(),
                len,
                bytes,
            });
        }
        Zval::Str(ZStr::new(out))
    })
}

/// `php_format_date(fmt, ts, 0)`: format a Unix timestamp as UTC.
pub fn format_gmt(fmt: &[u8], ts: i64) -> Vec<u8> {
    let t = TimeBox::new();
    unsafe { tl::timelib_unixtime2gmt(t.0, ts) };
    date_format(fmt, t.t(), false)
}

/// Parse a date with UTC as its default timezone and retain any explicit zone
/// when formatting it. Relative expressions use the supplied reference time.
pub fn parse_and_format_utc(
    input: &[u8],
    fmt: &[u8],
    reference: i64,
) -> Option<(i64, i64, Vec<u8>)> {
    let (time, errors) = strtotime(input)?;
    let invalid = errors.is_null() || unsafe { (*errors).error_count } > 0;
    free_errors(errors);
    if invalid {
        return None;
    }
    let mut now = TimeBox::new();
    let zone = parse_tzfile(b"UTC", None);
    now.m().tz_info = zone;
    now.m().zone_type = tl::TIMELIB_ZONETYPE_ID as u32;
    unsafe {
        tl::timelib_unixtime2local(now.0, reference);
        tl::timelib_fill_holes(time.0, now.0, tl::TIMELIB_NO_CLONE);
        tl::timelib_update_ts(time.0, zone);
        tl::timelib_update_from_sse(time.0);
    }
    Some((time.t().sse, time.t().us, date_format(fmt, time.t(), true)))
}

/// `php_format_date(fmt, ts, 1)` in the process timezone: the FPM log needs
/// local time and cannot pass its own `tz` before a `Vm` exists.
/// `format_local_public` with the zone chosen by the caller: the FPM master
/// logs before a `Vm` exists, and its timestamps are system local time.
pub enum Zone {
    Utc,
    Local,
    Named(&'static [u8]),
}

/// `tzset()`'s answer: the zone the process runs in (`/etc/localtime` on a
/// host without `TZ`), which is what `zlog_print_time`'s `localtime_r` uses.
fn system_timezone() -> Vec<u8> {
    if let Ok(tz) = std::env::var("TZ") {
        if let Some(name) = tz.strip_prefix(':') {
            return name.as_bytes().to_vec();
        }
        if !tz.is_empty() {
            return tz.into_bytes();
        }
    }
    if let Ok(link) = std::fs::read_link("/etc/localtime")
        && let Some(s) = link.to_str()
        && let Some((_, name)) = s.split_once("zoneinfo/")
    {
        return name.as_bytes().to_vec();
    }
    b"UTC".to_vec()
}

pub fn format_zoned(fmt: &[u8], ts: i64, zone: Zone) -> Vec<u8> {
    match zone {
        Zone::Utc => {
            let t = TimeBox::new();
            unsafe { tl::timelib_unixtime2gmt(t.0, ts) };
            date_format(fmt, t.t(), false)
        }
        Zone::Local => {
            // a name the database does not know leaves no offset; PHP treats
            // an unknown default zone as UTC, and so does localtime_r with an
            // unresolvable TZ
            let name = system_timezone();
            if !tz_valid(&name) {
                return format_zoned(fmt, ts, Zone::Utc);
            }
            format_local(fmt, ts, &name)
        }
        Zone::Named(tz) => format_local(fmt, ts, tz),
    }
}

/// `format_local_public` with the zone chosen by the caller.
pub fn format_local_public(fmt: &[u8], ts: i64) -> Vec<u8> {
    format_local(fmt, ts, b"UTC")
}

/// `php_format_date(fmt, ts, 1)`: format a Unix timestamp in `tz`.
pub(crate) fn format_local(fmt: &[u8], ts: i64, tz: &[u8]) -> Vec<u8> {
    let mut t = TimeBox::new();
    t.m().tz_info = parse_tzfile(tz, None);
    t.m().zone_type = tl::TIMELIB_ZONETYPE_ID as u32;
    unsafe { tl::timelib_unixtime2local(t.0, ts) };
    date_format(fmt, t.t(), true)
}

/// `php_strftime`: format through libc, like the reference does.
fn strftime_impl(vm: &mut Vm, args: &mut CallArgs, gmt: bool) -> Zval {
    // the declaration carries `#[\Deprecated]`
    let fmt = vm
        .to_zstr(&arg(args, 0))
        .map(|s| s.as_bytes().to_vec())
        .unwrap_or_default();
    if fmt.is_empty() {
        return Zval::Bool(false);
    }
    let ts = if has_arg(args, 1) && !arg(args, 1).is_null() {
        crate::vm::ops::to_long(&arg(args, 1))
    } else {
        now_secs()
    };
    let mut t = TimeBox::new();

    let offset = if gmt {
        unsafe { tl::timelib_unixtime2gmt(t.0, ts) };
        std::ptr::null_mut()
    } else {
        let tzi = default_tz(vm);
        t.m().tz_info = tzi;
        t.m().zone_type = tl::TIMELIB_ZONETYPE_ID as u32;
        unsafe { tl::timelib_unixtime2local(t.0, ts) };
        unsafe { tl::timelib_get_time_zone_info(ts, tzi) }
    };
    let m = t.t();
    let gmt_zone = c"GMT";
    let mut ta = tl::tm {
        tm_sec: m.s as c_int,
        tm_min: m.i as c_int,
        tm_hour: m.h as c_int,
        tm_mday: m.d as c_int,
        tm_mon: (m.m - 1) as c_int,
        tm_year: (m.y - 1900) as c_int,
        tm_wday: unsafe { tl::timelib_day_of_week(m.y, m.m, m.d) } as c_int,
        tm_yday: unsafe { tl::timelib_day_of_year(m.y, m.m, m.d) } as c_int,
        tm_isdst: 0,
        tm_gmtoff: 0,
        tm_zone: gmt_zone.as_ptr(),
    };
    if !offset.is_null() {
        let o = unsafe { &*offset };
        ta.tm_isdst = o.is_dst as c_int;
        ta.tm_gmtoff = o.offset as _;
        ta.tm_zone = o.abbr;
    }
    let Ok(cfmt) = CString::new(fmt) else {
        return Zval::Bool(false);
    };
    let mut buf_len = 256usize;
    let mut reallocs = 5;
    let mut buf: Vec<u8> = vec![0; buf_len];
    let mut real_len;
    // reads LC_TIME, which a concurrent setlocale may rewrite
    let _locale = crate::builtins::locale::locale_lock();
    loop {
        real_len =
            unsafe { tl::strftime(buf.as_mut_ptr() as *mut c_char, buf_len, cfmt.as_ptr(), &ta) };
        if real_len != buf_len && real_len != 0 {
            break;
        }
        buf_len *= 2;
        buf.resize(buf_len, 0);
        reallocs -= 1;
        if reallocs == 0 {
            break;
        }
    }
    if !offset.is_null() {
        unsafe { tl::timelib_time_offset_dtor(offset) };
    }
    if real_len == 0 || real_len == buf_len {
        return Zval::Bool(false);
    }
    buf.truncate(real_len);
    Zval::Str(ZStr::new(buf))
}

/// `INI_FLT(name)`: the `-d` value when set, else the php-src default.
fn ini_float(vm: &Vm, name: &str, default: f64) -> f64 {
    vm.ini
        .get(name.as_bytes())
        .and_then(|v| std::str::from_utf8(v.as_bytes()).ok()?.trim().parse().ok())
        .unwrap_or(default)
}

/// `php_do_date_sunrise_sunset`.
fn sun_rise_set(vm: &mut Vm, args: &mut CallArgs, sunset: bool) -> Zval {
    let time = crate::vm::ops::to_long(&arg(args, 0));
    let retformat = if has_arg(args, 1) {
        crate::vm::ops::to_long(&arg(args, 1))
    } else {
        1 // SUNFUNCS_RET_STRING
    };
    let flt = |i: usize, ini: &str, def: f64| -> f64 {
        match args.get(i) {
            Some(v) if !v.is_null() && !v.is_undef() => crate::vm::ops::to_double(&v),
            _ => ini_float(vm, ini, def),
        }
    };
    let latitude = flt(2, "date.default_latitude", 31.7667);
    let longitude = flt(3, "date.default_longitude", 35.2333);
    let zenith = flt(
        4,
        if sunset {
            "date.sunset_zenith"
        } else {
            "date.sunrise_zenith"
        },
        90.833333,
    );
    let gmt_null = match args.get(5) {
        Some(v) => v.is_null() || v.is_undef(),
        None => true,
    };
    let gmt_offset = if gmt_null {
        0.0
    } else {
        crate::vm::ops::to_double(&arg(args, 5))
    };
    if !matches!(retformat, 0..=2) {
        // shared by date_sunrise()/date_sunset(): name the function as called
        let name = if sunset {
            "date_sunset"
        } else {
            "date_sunrise"
        };
        vm.value_error(
            format!("{name}(): Argument #2 ($returnFormat) must be one of SUNFUNCS_RET_TIMESTAMP, SUNFUNCS_RET_STRING, or SUNFUNCS_RET_DOUBLE"),
        );
        return Zval::Null;
    }
    let altitude = 90.0 - zenith;
    if !latitude.is_finite() || !longitude.is_finite() {
        return Zval::Bool(false);
    }
    let tzi = default_tz(vm);
    let mut t = TimeBox::new();
    t.m().tz_info = tzi;
    t.m().zone_type = tl::TIMELIB_ZONETYPE_ID as u32;
    let gmt_offset = if gmt_null {
        unsafe { tl::timelib_get_current_offset(t.0) as f64 / 3600.0 }
    } else {
        gmt_offset
    };
    unsafe { tl::timelib_unixtime2local(t.0, time) };
    let (mut h_rise, mut h_set) = (0.0f64, 0.0f64);
    let (mut rise, mut set, mut transit) = (0i64, 0i64, 0i64);
    let rs = unsafe {
        tl::timelib_astro_rise_set_altitude(
            t.0,
            longitude,
            latitude,
            altitude,
            1,
            &mut h_rise,
            &mut h_set,
            &mut rise,
            &mut set,
            &mut transit,
        )
    };
    if rs != 0 {
        return Zval::Bool(false);
    }
    if retformat == 0 {
        return Zval::Long(if sunset { set } else { rise });
    }
    let mut n = (if sunset { h_set } else { h_rise }) + gmt_offset;
    if !n.is_nan() && !(0.0..=24.0).contains(&n) {
        n -= (n / 24.0).floor() * 24.0;
    }
    if !(0.0..=24.0).contains(&n) {
        return Zval::Bool(false);
    }
    if retformat == 1 {
        return Zval::str(format!(
            "{:02}:{:02}",
            n as i32,
            (60.0 * (n - n.trunc())) as i32
        ));
    }
    Zval::Double(n)
}

fn date_sunrise_fn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    sun_rise_set(vm, args, false)
}

fn date_sunset_fn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    sun_rise_set(vm, args, true)
}

fn date_sun_info_fn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let time = crate::vm::ops::to_long(&arg(args, 0));
    let latitude = crate::vm::ops::to_double(&arg(args, 1));
    let longitude = crate::vm::ops::to_double(&arg(args, 2));
    if !latitude.is_finite() {
        vm.value_error("date_sun_info(): Argument #2 ($latitude) must be finite");
        return Zval::Null;
    }
    if !longitude.is_finite() {
        vm.value_error("date_sun_info(): Argument #3 ($longitude) must be finite");
        return Zval::Null;
    }
    let tzi = default_tz(vm);
    let mut t = TimeBox::new();
    t.m().tz_info = tzi;
    t.m().zone_type = tl::TIMELIB_ZONETYPE_ID as u32;
    unsafe { tl::timelib_unixtime2local(t.0, time) };
    let mut t2 = TimeBox::new();
    let mut a = ZArray::new();
    let mut d = 0.0f64;
    let (mut rise, mut set, mut transit) = (0i64, 0i64, 0i64);
    let mut phase = |a: &mut ZArray, t2: &mut TimeBox, altitude: f64, upper: i32, k0, k1| -> i64 {
        let rs = unsafe {
            tl::timelib_astro_rise_set_altitude(
                t.0,
                longitude,
                latitude,
                altitude,
                upper,
                &mut d,
                &mut d,
                &mut rise,
                &mut set,
                &mut transit,
            )
        };
        match rs {
            -1 | 1 => {
                let v = Zval::Bool(rs == 1);
                a.set(Key::from(k0), v.clone());
                a.set(Key::from(k1), v);
            }
            _ => {
                let mut err = 0;
                t2.m().sse = rise;
                let r = unsafe { tl::timelib_date_to_int(t2.0, &mut err) };
                a.set(Key::from(k0), Zval::Long(r));
                t2.m().sse = set;
                let s = unsafe { tl::timelib_date_to_int(t2.0, &mut err) };
                a.set(Key::from(k1), Zval::Long(s));
            }
        }
        transit
    };
    let tr = phase(&mut a, &mut t2, -35.0 / 60.0, 1, "sunrise", "sunset");
    a.set(Key::from("transit"), Zval::Long(tr));
    phase(
        &mut a,
        &mut t2,
        -6.0,
        0,
        "civil_twilight_begin",
        "civil_twilight_end",
    );
    phase(
        &mut a,
        &mut t2,
        -12.0,
        0,
        "nautical_twilight_begin",
        "nautical_twilight_end",
    );
    phase(
        &mut a,
        &mut t2,
        -18.0,
        0,
        "astronomical_twilight_begin",
        "astronomical_twilight_end",
    );
    Zval::arr(a)
}

fn gettimeofday_fn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let as_float = has_arg(args, 0) && crate::vm::ops::truthy(&arg(args, 0));
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let (sec, usec) = (now.as_secs() as i64, now.subsec_micros() as i64);
    if as_float {
        return Zval::Double(sec as f64 + usec as f64 / 1_000_000.0);
    }
    let tzi = default_tz(vm);
    let offset = unsafe { tl::timelib_get_time_zone_info(sec, tzi) };
    let (minuteswest, dsttime) = if offset.is_null() {
        (0, 0)
    } else {
        let o = unsafe { &*offset };
        let r = (-o.offset / 60, o.is_dst as i64);
        unsafe { tl::timelib_time_offset_dtor(offset) };
        r
    };
    let mut a = ZArray::new();
    a.set(Key::from("sec"), Zval::Long(sec));
    a.set(Key::from("usec"), Zval::Long(usec));
    a.set(Key::from("minuteswest"), Zval::Long(minuteswest as i64));
    a.set(Key::from("dsttime"), Zval::Long(dsttime));
    Zval::arr(a)
}

fn strftime_fn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    strftime_impl(vm, args, false)
}

fn gmstrftime_fn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    strftime_impl(vm, args, true)
}

fn strtotime_fn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let s = match vm.to_zstr(&arg(args, 0)) {
        Some(s) => s,
        None => return Zval::Bool(false),
    };
    if s.is_empty() {
        return Zval::Bool(false);
    }
    let preset = if has_arg(args, 1) && !arg(args, 1).is_null() {
        crate::vm::ops::to_long(&arg(args, 1))
    } else {
        now_secs()
    };
    let tzi = default_tz(vm);
    let Some((t, err)) = strtotime(s.as_bytes()) else {
        return Zval::Bool(false);
    };
    let parse_error = err.is_null() || unsafe { (*err).error_count } > 0;
    free_errors(err);
    if parse_error {
        return Zval::Bool(false);
    }
    let t = t;
    let mut now = TimeBox::new();
    now.m().tz_info = tzi;
    now.m().zone_type = tl::TIMELIB_ZONETYPE_ID as u32;
    unsafe { tl::timelib_unixtime2local(now.0, preset) };
    unsafe { tl::timelib_fill_holes(t.0, now.0, tl::TIMELIB_NO_CLONE) };
    unsafe { tl::timelib_update_ts(t.0, tzi) };
    let mut overflow = 0;
    let ts = unsafe { tl::timelib_date_to_int(t.0, &mut overflow) };
    if overflow != 0 {
        vm.warn("strtotime(): Epoch doesn't fit in a PHP integer");
        return Zval::Bool(false);
    }
    Zval::Long(ts)
}

fn mktime_fn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    mktime_impl(vm, args, false)
}

fn gmmktime_fn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    mktime_impl(vm, args, true)
}

fn mktime_impl(vm: &mut Vm, args: &mut CallArgs, gmt: bool) -> Zval {
    let mut now = TimeBox::new();
    let tzi = if gmt {
        std::ptr::null_mut()
    } else {
        let tzi = default_tz(vm);
        now.m().tz_info = tzi;
        now.m().zone_type = tl::TIMELIB_ZONETYPE_ID as u32;
        tzi
    };
    if gmt {
        unsafe { tl::timelib_unixtime2gmt(now.0, now_secs()) };
    } else {
        unsafe { tl::timelib_unixtime2local(now.0, now_secs()) };
    }
    now.m().h = crate::vm::ops::to_long(&arg(args, 0));
    if has_arg(args, 1) && !arg(args, 1).is_null() {
        now.m().i = crate::vm::ops::to_long(&arg(args, 1));
    }
    if has_arg(args, 2) && !arg(args, 2).is_null() {
        now.m().s = crate::vm::ops::to_long(&arg(args, 2));
    }
    if has_arg(args, 3) && !arg(args, 3).is_null() {
        now.m().m = crate::vm::ops::to_long(&arg(args, 3));
    }
    if has_arg(args, 4) && !arg(args, 4).is_null() {
        now.m().d = crate::vm::ops::to_long(&arg(args, 4));
    }
    if has_arg(args, 5) && !arg(args, 5).is_null() {
        let mut yea = crate::vm::ops::to_long(&arg(args, 5));
        if (0..70).contains(&yea) {
            yea += 2000;
        } else if (70..=100).contains(&yea) {
            yea += 1900;
        }
        now.m().y = yea;
    }
    unsafe { tl::timelib_update_ts(now.0, tzi) };
    let mut overflow = 0;
    let ts = unsafe { tl::timelib_date_to_int(now.0, &mut overflow) };
    if overflow != 0 {
        let name = if gmt { "gmmktime" } else { "mktime" };
        vm.warn(format!("{name}(): Epoch doesn't fit in a PHP integer"));
        return Zval::Bool(false);
    }
    Zval::Long(ts)
}

/// `strptime` (ext/standard/datetime.c:33): libc's strptime, with the tm
/// fields and the unparsed tail.
#[cfg(not(target_os = "wasi"))]
fn strptime_fn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let ts = vm
        .to_zstr(&arg(args, 0))
        .map(|s| s.as_bytes().to_vec())
        .unwrap_or_default();
    let fmt = vm
        .to_zstr(&arg(args, 1))
        .map(|s| s.as_bytes().to_vec())
        .unwrap_or_default();
    // the C strings stop at the first NUL; offsets index the original bytes
    let ts_c = match CString::new(ts.clone()) {
        Ok(c) => c,
        Err(e) => {
            let n = e.nul_position();
            CString::new(&ts[..n]).unwrap_or_default()
        }
    };
    let fmt_c = match CString::new(fmt.clone()) {
        Ok(c) => c,
        Err(e) => {
            let n = e.nul_position();
            CString::new(&fmt[..n]).unwrap_or_default()
        }
    };
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let ret = unsafe { libc::strptime(ts_c.as_ptr(), fmt_c.as_ptr(), &mut tm) };
    if ret.is_null() {
        return Zval::Bool(false);
    }
    let start = ts_c.as_bytes().as_ptr() as usize;
    let consumed = ret as usize - start;
    let mut out = ZArray::new();
    for (k, v) in [
        ("tm_sec", tm.tm_sec),
        ("tm_min", tm.tm_min),
        ("tm_hour", tm.tm_hour),
        ("tm_mday", tm.tm_mday),
        ("tm_mon", tm.tm_mon),
        ("tm_year", tm.tm_year),
        ("tm_wday", tm.tm_wday),
        ("tm_yday", tm.tm_yday),
    ] {
        out.set(Key::from(k), Zval::Long(v as i64));
    }
    out.set(
        Key::from("unparsed"),
        Zval::Str(ZStr::new(ts.get(consumed..).unwrap_or(&[]).to_vec())),
    );
    Zval::arr(out)
}

fn checkdate_fn(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let m = crate::vm::ops::to_long(&arg(args, 0));
    let d = crate::vm::ops::to_long(&arg(args, 1));
    let y = crate::vm::ops::to_long(&arg(args, 2));
    Zval::Bool((1..=32767).contains(&y) && unsafe { tl::timelib_valid_date(y, m, d) } != 0)
}

fn date_default_timezone_set_fn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let zone = vm
        .to_zstr(&arg(args, 0))
        .map(|s| s.as_bytes().to_vec())
        .unwrap_or_default();
    if !tz_valid(&zone) {
        vm.notice(format!(
            "date_default_timezone_set(): Timezone ID '{}' is invalid",
            String::from_utf8_lossy(&zone)
        ));
        return Zval::Bool(false);
    }
    vm.ext.date_timezone = zone;
    Zval::Bool(true)
}

fn idate_fn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let fmt = vm
        .to_zstr(&arg(args, 0))
        .map(|s| s.as_bytes().to_vec())
        .unwrap_or_default();
    if fmt.len() != 1 {
        vm.warn("idate(): idate format is one char");
        return Zval::Bool(false);
    }
    let ts = if has_arg(args, 1) && !arg(args, 1).is_null() {
        crate::vm::ops::to_long(&arg(args, 1))
    } else {
        now_secs()
    };
    let mut t = TimeBox::new();
    t.m().tz_info = default_tz(vm);
    t.m().zone_type = tl::TIMELIB_ZONETYPE_ID as u32;
    unsafe { tl::timelib_unixtime2local(t.0, ts) };
    let t = t.t();
    let (y, mo, d) = (t.y, t.m, t.d);
    let (mut iw, mut iy) = (0, 0);
    unsafe { tl::timelib_isoweek_from_date(y, mo, d, &mut iw, &mut iy) };
    let off = format_offset(t);
    let r = match fmt[0] {
        b'd' | b'j' => d,
        b'N' => unsafe { tl::timelib_iso_day_of_week(y, mo, d) },
        b'w' => unsafe { tl::timelib_day_of_week(y, mo, d) },
        b'z' => unsafe { tl::timelib_day_of_year(y, mo, d) },
        b'W' => iw,
        b'm' | b'n' => mo,
        b't' => unsafe { tl::timelib_days_in_month(y, mo) },
        b'L' => i64::from((y % 4 == 0 && y % 100 != 0) || y % 400 == 0),
        b'y' => y % 100,
        b'Y' => y,
        b'o' => iy,
        b'B' => {
            let sse = t.sse;
            let mut retval = (sse - (sse - ((sse % 86400) + 3600))) * 10;
            if retval < 0 {
                retval += 864000;
            }
            (retval / 864) % 1000
        }
        b'g' | b'h' => {
            if t.h % 12 != 0 {
                t.h % 12
            } else {
                12
            }
        }
        b'H' | b'G' => t.h,
        b'i' => t.i,
        b's' => t.s,
        b'I' => i64::from(off.is_dst),
        b'Z' => off.offset,
        b'U' => t.sse,
        _ => {
            vm.warn("idate(): Unrecognized date format token");
            return Zval::Bool(false);
        }
    };
    Zval::Long(r)
}

fn localtime_fn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let ts = if has_arg(args, 0) && !arg(args, 0).is_null() {
        crate::vm::ops::to_long(&arg(args, 0))
    } else {
        now_secs()
    };
    let assoc = has_arg(args, 1) && crate::vm::ops::truthy(&arg(args, 1));
    let mut t = TimeBox::new();
    t.m().tz_info = default_tz(vm);
    t.m().zone_type = tl::TIMELIB_ZONETYPE_ID as u32;
    unsafe { tl::timelib_unixtime2local(t.0, ts) };
    let t = t.t();
    let (y, mo, d) = (t.y, t.m, t.d);
    let wday = unsafe { tl::timelib_day_of_week(y, mo, d) };
    let yday = unsafe { tl::timelib_day_of_year(y, mo, d) };
    let vals = [
        ("tm_sec", t.s),
        ("tm_min", t.i),
        ("tm_hour", t.h),
        ("tm_mday", t.d),
        ("tm_mon", mo - 1),
        ("tm_year", y - 1900),
        ("tm_wday", wday),
        ("tm_yday", yday),
        ("tm_isdst", t.dst as i64),
    ];
    let mut a = ZArray::new();
    for (k, v) in vals {
        if assoc {
            a.set(Key::from(k), Zval::Long(v));
        } else {
            a.push(Zval::Long(v));
        }
    }
    Zval::arr(a)
}

fn getdate_fn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let ts = if has_arg(args, 0) && !arg(args, 0).is_null() {
        crate::vm::ops::to_long(&arg(args, 0))
    } else {
        now_secs()
    };
    let mut t = TimeBox::new();
    t.m().tz_info = default_tz(vm);
    t.m().zone_type = tl::TIMELIB_ZONETYPE_ID as u32;
    unsafe { tl::timelib_unixtime2local(t.0, ts) };
    let t = t.t();
    let (y, mo, d) = (t.y, t.m, t.d);
    let wday = unsafe { tl::timelib_day_of_week(y, mo, d) };
    let yday = unsafe { tl::timelib_day_of_year(y, mo, d) };
    let mut a = ZArray::new();
    a.set(Key::from("seconds"), Zval::Long(t.s));
    a.set(Key::from("minutes"), Zval::Long(t.i));
    a.set(Key::from("hours"), Zval::Long(t.h));
    a.set(Key::from("mday"), Zval::Long(t.d));
    a.set(Key::from("wday"), Zval::Long(wday));
    a.set(Key::from("mon"), Zval::Long(mo));
    a.set(Key::from("year"), Zval::Long(y));
    a.set(Key::from("yday"), Zval::Long(yday));
    a.set(
        Key::from("weekday"),
        Zval::Str(ZStr::from_slice(DAY_FULL[wday as usize].as_bytes())),
    );
    a.set(
        Key::from("month"),
        Zval::Str(ZStr::from_slice(MON_FULL[(mo - 1) as usize].as_bytes())),
    );
    a.set(Key::Int(0), Zval::Long(ts));
    Zval::arr(a)
}

/// `zval_from_error_container`: the warnings/errors arrays date_parse reports.
fn error_container(vm: &mut Vm, out: &mut ZArray, err: *mut tl::timelib_error_container) {
    let (mut wcount, mut ecount) = (0, 0);
    let mut warnings = ZArray::new();
    let mut errors = ZArray::new();
    if !err.is_null() {
        let e = unsafe { &*err };
        wcount = e.warning_count;
        ecount = e.error_count;
        for i in 0..e.warning_count as usize {
            let m = unsafe { &*e.warning_messages.add(i) };
            warnings.set(
                Key::Int(m.position as i64),
                Zval::Str(ZStr::new(cstr_bytes(m.message as *const c_char))),
            );
        }
        for i in 0..e.error_count as usize {
            let m = unsafe { &*e.error_messages.add(i) };
            errors.set(
                Key::Int(m.position as i64),
                Zval::Str(ZStr::new(cstr_bytes(m.message as *const c_char))),
            );
        }
    }
    out.set(Key::from("warning_count"), Zval::Long(wcount as i64));
    out.set(Key::from("warnings"), Zval::arr(warnings));
    out.set(Key::from("error_count"), Zval::Long(ecount as i64));
    out.set(Key::from("errors"), Zval::arr(errors));
    let _ = vm;
}

fn parse_time_element(a: &mut ZArray, name: &str, v: i64) {
    if v == tl::TIMELIB_UNSET {
        a.set(Key::from(name), Zval::Bool(false));
    } else {
        a.set(Key::from(name), Zval::Long(v));
    }
}

/// `php_date_do_return_parsed_time`.
fn parsed_time_array(
    vm: &mut Vm,
    t: &tl::timelib_time,
    err: *mut tl::timelib_error_container,
) -> Zval {
    let mut a = ZArray::new();
    parse_time_element(&mut a, "year", t.y);
    parse_time_element(&mut a, "month", t.m);
    parse_time_element(&mut a, "day", t.d);
    parse_time_element(&mut a, "hour", t.h);
    parse_time_element(&mut a, "minute", t.i);
    parse_time_element(&mut a, "second", t.s);
    if t.us == tl::TIMELIB_UNSET {
        a.set(Key::from("fraction"), Zval::Bool(false));
    } else {
        a.set(
            Key::from("fraction"),
            Zval::Double(t.us as f64 / 1_000_000.0),
        );
    }
    error_container(vm, &mut a, err);
    a.set(Key::from("is_localtime"), Zval::Bool(t.is_localtime != 0));
    if t.is_localtime != 0 {
        parse_time_element(&mut a, "zone_type", t.zone_type as i64);
        match t.zone_type as c_int {
            tl::TIMELIB_ZONETYPE_OFFSET => {
                parse_time_element(&mut a, "zone", t.z as i64);
                a.set(Key::from("is_dst"), Zval::Bool(t.dst != 0));
            }
            tl::TIMELIB_ZONETYPE_ID => {
                if !t.tz_abbr.is_null() {
                    a.set(
                        Key::from("tz_abbr"),
                        Zval::Str(ZStr::new(cstr_bytes(t.tz_abbr))),
                    );
                }
                if !t.tz_info.is_null() {
                    a.set(
                        Key::from("tz_id"),
                        Zval::Str(ZStr::new(cstr_bytes(unsafe { (*t.tz_info).name }))),
                    );
                }
            }
            tl::TIMELIB_ZONETYPE_ABBR => {
                parse_time_element(&mut a, "zone", t.z as i64);
                a.set(Key::from("is_dst"), Zval::Bool(t.dst != 0));
                a.set(
                    Key::from("tz_abbr"),
                    Zval::Str(ZStr::new(cstr_bytes(t.tz_abbr))),
                );
            }
            _ => {}
        }
    }
    if t.have_relative != 0 {
        let r = &t.relative;
        let mut e = ZArray::new();
        e.set(Key::from("year"), Zval::Long(r.y));
        e.set(Key::from("month"), Zval::Long(r.m));
        e.set(Key::from("day"), Zval::Long(r.d));
        e.set(Key::from("hour"), Zval::Long(r.h));
        e.set(Key::from("minute"), Zval::Long(r.i));
        e.set(Key::from("second"), Zval::Long(r.s));
        if r.have_weekday_relative != 0 {
            e.set(Key::from("weekday"), Zval::Long(r.weekday as i64));
        }
        if r.have_special_relative != 0 && r.special.type_ == tl::TIMELIB_SPECIAL_WEEKDAY {
            e.set(Key::from("weekdays"), Zval::Long(r.special.amount));
        }
        if r.first_last_day_of != 0 {
            let k = if r.first_last_day_of == tl::TIMELIB_SPECIAL_FIRST_DAY_OF_MONTH {
                "first_day_of_month"
            } else {
                "last_day_of_month"
            };
            e.set(Key::from(k), Zval::Bool(true));
        }
        a.set(Key::from("relative"), Zval::arr(e));
    }
    Zval::arr(a)
}

fn date_parse_fn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let s = vm
        .to_zstr(&arg(args, 0))
        .map(|s| s.as_bytes().to_vec())
        .unwrap_or_default();
    let Some((t, err)) = strtotime(&s) else {
        return Zval::Bool(false);
    };
    let r = parsed_time_array(vm, t.t(), err);
    free_errors(err);
    r
}

fn date_parse_from_format_fn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let fmt = vm
        .to_zstr(&arg(args, 0))
        .map(|s| s.as_bytes().to_vec())
        .unwrap_or_default();
    let s = vm
        .to_zstr(&arg(args, 1))
        .map(|s| s.as_bytes().to_vec())
        .unwrap_or_default();
    let mut err: *mut tl::timelib_error_container = std::ptr::null_mut();
    let p = with_cstr(&fmt, |fp| {
        with_cstr(&s, |sp| unsafe {
            tl::timelib_parse_from_format(fp, sp, s.len(), &mut err, builtin_db(), Some(tz_wrapper))
        })
    });
    let Some(Some(t)) = p else {
        return Zval::Bool(false);
    };
    let t = TimeBox::from_raw(t);
    let r = parsed_time_array(vm, t.t(), err);
    free_errors(err);
    r
}

fn date_default_timezone_get_fn(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    Zval::Str(ZStr::new(default_timezone(vm)))
}

fn timezone_open_fn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let name = vm
        .to_zstr(&arg(args, 0))
        .map(|s| s.as_bytes().to_vec())
        .unwrap_or_default();
    match timezone_initialize(&name) {
        Ok(z) => {
            let o = instantiate_tz(vm);
            o.native(|d: &mut TzData| d.zone = Some(z));
            Zval::Obj(o)
        }
        Err(msg) => {
            vm.warn(format!("timezone_open(): {msg}"));
            Zval::Bool(false)
        }
    }
}

fn timezone_transitions_get_fn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Zval::Obj(o) = arg(args, 0) else {
        return Zval::Null;
    };
    transitions_of(vm, &o, &args.slice(1..))
}

fn timezone_location_get_fn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    // the procedural form receives the zone as argument #1
    let Zval::Obj(o) = arg(args, 0) else {
        return Zval::Null;
    };
    location_of(vm, &o)
}

fn date_get_last_errors_fn(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    match &vm.ext.date_last_errors {
        Some(a) => Zval::arr(a.clone()),
        None => Zval::Bool(false),
    }
}

fn timezone_name_get_fn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Zval::Obj(o) = arg(args, 0) else {
        return Zval::Null;
    };
    check_tz_init(vm, &o);
    if vm.exception.is_some() {
        return Zval::Null;
    }
    match tz_object_zone(&o) {
        Some(z) => Zval::Str(ZStr::new(z.name())),
        None => Zval::Null,
    }
}

fn timezone_name_from_abbr_fn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let abbr = vm
        .to_zstr(&arg(args, 0))
        .map(|s| s.as_bytes().to_vec())
        .unwrap_or_default();
    let gmtoffset = if has_arg(args, 1) {
        crate::vm::ops::to_long(&arg(args, 1))
    } else {
        -1
    };
    let isdst = if has_arg(args, 2) {
        crate::vm::ops::to_long(&arg(args, 2))
    } else {
        -1
    };
    let r = with_cstr(&abbr, |p| unsafe {
        tl::timelib_timezone_id_from_abbr(p, gmtoffset, isdst as c_int)
    });
    match r {
        Some(p) if !p.is_null() => Zval::Str(ZStr::new(cstr_bytes(p))),
        _ => Zval::Bool(false),
    }
}

fn timezone_version_get_fn(_vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let db = unsafe { &*builtin_db() };
    Zval::Str(ZStr::new(cstr_bytes(db.version)))
}

fn timezone_identifiers_list_fn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    tz_list_identifiers(vm, args)
}

fn timezone_abbreviations_list_fn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    tz_list_abbreviations(vm, args)
}

fn date_format_fn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Zval::Obj(o) = arg(args, 0) else {
        return Zval::Null;
    };
    let fmt = vm.to_zstr(&arg(args, 1)).unwrap_or_default();
    format_date_object(vm, &o, &fmt)
}

fn date_timestamp_get_fn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Zval::Obj(o) = arg(args, 0) else {
        return Zval::Null;
    };
    check_date_init(vm, &o);
    if vm.exception.is_some() {
        return Zval::Null;
    }
    let Some(t) = time_of(&o) else {
        return Zval::Null;
    };
    if t.t().sse_uptodate == 0 {
        unsafe { tl::timelib_update_ts(t.0, std::ptr::null_mut()) };
    }
    Zval::Long(t.t().sse)
}

fn date_offset_get_fn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Zval::Obj(o) = arg(args, 0) else {
        return Zval::Null;
    };
    check_date_init(vm, &o);
    if vm.exception.is_some() {
        return Zval::Null;
    }
    let Some(t) = time_of(&o) else {
        return Zval::Null;
    };
    let t = t.t();
    if t.is_localtime == 0 {
        return Zval::Long(0);
    }
    match t.zone_type as c_int {
        tl::TIMELIB_ZONETYPE_ID => {
            let off = unsafe { tl::timelib_get_time_zone_info(t.sse, t.tz_info) };
            let v = unsafe { (*off).offset } as i64;
            unsafe { tl::timelib_time_offset_dtor(off) };
            Zval::Long(v)
        }
        tl::TIMELIB_ZONETYPE_OFFSET => Zval::Long(t.z as i64),
        _ => Zval::Long(t.z as i64 + 3600 * t.dst as i64),
    }
}

fn date_timezone_get_fn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Zval::Obj(o) = arg(args, 0) else {
        return Zval::Null;
    };
    check_date_init(vm, &o);
    if vm.exception.is_some() {
        return Zval::Null;
    }
    let Some(t) = time_of(&o) else {
        return Zval::Null;
    };
    if t.t().is_localtime == 0 {
        return Zval::Bool(false);
    }
    let z = TzRef::from_time(t.t());
    let tzo = instantiate_tz(vm);
    tzo.native(|d: &mut TzData| d.zone = Some(z));
    Zval::Obj(tzo)
}

fn date_create_fn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    date_create_impl(vm, args, false)
}

fn date_create_immutable_fn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    date_create_impl(vm, args, true)
}

fn date_create_impl(vm: &mut Vm, args: &mut CallArgs, immutable: bool) -> Zval {
    let s = if has_arg(args, 0) {
        vm.to_zstr(&arg(args, 0))
            .map(|s| s.as_bytes().to_vec())
            .unwrap_or_default()
    } else {
        b"now".to_vec()
    };
    let tz = match arg(args, 1) {
        Zval::Obj(z) => Some(z),
        _ => None,
    };
    let mut time = None;
    match initialize_date(vm, &mut time, Some(&s), None, tz.as_ref(), false) {
        InitResult::Ok => {
            let o = instantiate_date(vm, immutable);
            o.native(|d: &mut DateData| d.time = time);
            Zval::Obj(o)
        }
        InitResult::ParseError(_) => Zval::Bool(false),
    }
}

fn date_create_from_format_fn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    date_create_from_format_impl(vm, args, false)
}

fn date_create_immutable_from_format_fn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    date_create_from_format_impl(vm, args, true)
}

fn date_create_from_format_impl(vm: &mut Vm, args: &mut CallArgs, immutable: bool) -> Zval {
    let fmt = vm
        .to_zstr(&arg(args, 0))
        .map(|s| s.as_bytes().to_vec())
        .unwrap_or_default();
    let s = vm
        .to_zstr(&arg(args, 1))
        .map(|s| s.as_bytes().to_vec())
        .unwrap_or_default();
    let tz = match arg(args, 2) {
        Zval::Obj(z) => Some(z),
        _ => None,
    };
    let mut time = None;
    // `object_init_ex(return_value, execute_data->This.value.ce)`: a subclass
    // calling the inherited static method gets an instance of itself
    let ce = called_class(vm);
    match initialize_date(vm, &mut time, Some(&s), Some(&fmt), tz.as_ref(), false) {
        InitResult::Ok => {
            let Some(o) = new_date_of(vm, ce, immutable) else {
                return Zval::Null;
            };
            o.native(|d: &mut DateData| d.time = time);
            Zval::Obj(o)
        }
        InitResult::ParseError(_) => Zval::Bool(false),
    }
}

fn date_modify_fn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Zval::Obj(o) = arg(args, 0) else {
        return Zval::Null;
    };
    let modifier = vm
        .to_zstr(&arg(args, 1))
        .map(|s| s.as_bytes().to_vec())
        .unwrap_or_default();
    check_date_init(vm, &o);
    if vm.exception.is_some() {
        return Zval::Null;
    }
    let Some(mut t) = time_of(&o) else {
        return Zval::Null;
    };
    let Some((tmp, err)) = strtotime(&modifier) else {
        return Zval::Bool(false);
    };
    if let Some((pos, ch, msg)) = first_error(err) {
        free_errors(err);
        let ch = if ch == 0 { b' ' } else { ch };
        let mut m = b"date_modify(): Failed to parse time string (".to_vec();
        m.extend_from_slice(&modifier);
        m.extend_from_slice(format!(") at position {pos} (").as_bytes());
        m.push(ch);
        m.extend_from_slice(b"): ");
        m.extend_from_slice(&msg);
        vm.warn(String::from_utf8_lossy(&m));
        return Zval::Bool(false);
    }
    free_errors(err);
    t.m().relative = tmp.t().relative;
    t.m().have_relative = tmp.t().have_relative;
    t.m().sse_uptodate = 0;
    unsafe { tl::timelib_update_ts(t.0, std::ptr::null_mut()) };
    unsafe { tl::timelib_update_from_sse(t.0) };
    o.native(|d: &mut DateData| d.time = Some(t));
    Zval::Obj(o)
}

fn date_add_fn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Zval::Obj(o) = arg(args, 0) else {
        return Zval::Null;
    };
    let Zval::Obj(iv) = arg(args, 1) else {
        return Zval::Null;
    };
    check_date_init(vm, &o);
    if vm.exception.is_some() {
        return Zval::Null;
    }
    let Some(rel) = iv.native(|d: &mut IntervalData| d.diff.clone()).flatten() else {
        check_interval_init(vm, &iv);
        return Zval::Null;
    };
    let wall = interval_wall(&iv);
    let Some(mut t) = time_of(&o) else {
        return Zval::Null;
    };
    let new = unsafe {
        if wall {
            tl::timelib_add_wall(t.0, rel.0)
        } else {
            tl::timelib_add(t.0, rel.0)
        }
    };
    unsafe { tl::timelib_time_dtor(t.0) };
    t.0 = new;
    o.native(|d: &mut DateData| d.time = Some(t));
    Zval::Obj(o)
}

fn date_sub_fn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Zval::Obj(o) = arg(args, 0) else {
        return Zval::Null;
    };
    let Zval::Obj(iv) = arg(args, 1) else {
        return Zval::Null;
    };
    check_date_init(vm, &o);
    if vm.exception.is_some() {
        return Zval::Null;
    }
    let Some(rel) = iv.native(|d: &mut IntervalData| d.diff.clone()).flatten() else {
        check_interval_init(vm, &iv);
        return Zval::Null;
    };
    // php_date_sub has no EH_THROW, so date_sub() only warns
    let r = rel.r();
    if r.have_weekday_relative != 0 || r.have_special_relative != 0 {
        vm.warn(
            "date_sub(): Only non-special relative time specifications are supported for subtraction",
        );
        return Zval::Obj(o);
    }
    let wall = interval_wall(&iv);
    let Some(mut t) = time_of(&o) else {
        return Zval::Null;
    };
    let new = unsafe {
        if wall {
            tl::timelib_sub_wall(t.0, rel.0)
        } else {
            tl::timelib_sub(t.0, rel.0)
        }
    };
    unsafe { tl::timelib_time_dtor(t.0) };
    t.0 = new;
    o.native(|d: &mut DateData| d.time = Some(t));
    Zval::Obj(o)
}

fn date_diff_fn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Zval::Obj(a) = arg(args, 0) else {
        return Zval::Null;
    };
    let Zval::Obj(b) = arg(args, 1) else {
        return Zval::Null;
    };
    check_date_init(vm, &a);
    check_date_init(vm, &b);
    if vm.exception.is_some() {
        return Zval::Null;
    }
    let absolute = has_arg(args, 2) && crate::vm::ops::truthy(&arg(args, 2));
    let Some(ta) = time_of(&a) else {
        return Zval::Null;
    };
    let Some(tb) = time_of(&b) else {
        return Zval::Null;
    };
    let diff = unsafe { tl::timelib_diff(ta.0, tb.0) };
    if absolute {
        unsafe { (*diff).invert = 0 };
    }
    let iv = instantiate_interval(vm);
    iv.native(|d: &mut IntervalData| {
        d.diff = Some(RelBox(diff));
        d.wall = false;
    });
    Zval::Obj(iv)
}

fn date_timestamp_set_fn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Zval::Obj(o) = arg(args, 0) else {
        return Zval::Null;
    };
    check_date_init(vm, &o);
    if vm.exception.is_some() {
        return Zval::Null;
    }
    let ts = crate::vm::ops::to_long(&arg(args, 1));
    if let Some(mut t) = time_of(&o) {
        unsafe { tl::timelib_unixtime2local(t.0, ts) };
        unsafe { tl::timelib_update_ts(t.0, std::ptr::null_mut()) };
        t.m().us = 0;
        o.native(|d: &mut DateData| d.time = Some(t));
    }
    Zval::Obj(o)
}

fn date_timezone_set_fn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Zval::Obj(o) = arg(args, 0) else {
        return Zval::Null;
    };
    let Zval::Obj(tzo) = arg(args, 1) else {
        return Zval::Null;
    };
    check_date_init(vm, &o);
    if vm.exception.is_some() {
        return Zval::Null;
    }
    let Some(z) = tz_object_zone(&tzo) else {
        return Zval::Null;
    };
    if let Some(mut t) = time_of(&o) {
        apply_zone(&mut t, &z);
        let sse = t.t().sse;
        unsafe { tl::timelib_unixtime2local(t.0, sse) };
        o.native(|d: &mut DateData| d.time = Some(t));
    }
    Zval::Obj(o)
}

fn date_date_set_fn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Zval::Obj(o) = arg(args, 0) else {
        return Zval::Null;
    };
    check_date_init(vm, &o);
    if vm.exception.is_some() {
        return Zval::Null;
    }
    let (y, m, d) = (
        crate::vm::ops::to_long(&arg(args, 1)),
        crate::vm::ops::to_long(&arg(args, 2)),
        crate::vm::ops::to_long(&arg(args, 3)),
    );
    if let Some(mut t) = time_of(&o) {
        t.m().y = y;
        t.m().m = m;
        t.m().d = d;
        unsafe { tl::timelib_update_ts(t.0, std::ptr::null_mut()) };
        o.native(|d: &mut DateData| d.time = Some(t));
    }
    Zval::Obj(o)
}

fn date_time_set_fn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Zval::Obj(o) = arg(args, 0) else {
        return Zval::Null;
    };
    check_date_init(vm, &o);
    if vm.exception.is_some() {
        return Zval::Null;
    }
    let h = crate::vm::ops::to_long(&arg(args, 1));
    let i = crate::vm::ops::to_long(&arg(args, 2));
    let s = if has_arg(args, 3) {
        crate::vm::ops::to_long(&arg(args, 3))
    } else {
        0
    };
    let us = if has_arg(args, 4) {
        crate::vm::ops::to_long(&arg(args, 4))
    } else {
        0
    };
    if let Some(mut t) = time_of(&o) {
        t.m().h = h;
        t.m().i = i;
        t.m().s = s;
        t.m().us = us;
        unsafe { tl::timelib_update_ts(t.0, std::ptr::null_mut()) };
        unsafe { tl::timelib_update_from_sse(t.0) };
        o.native(|d: &mut DateData| d.time = Some(t));
    }
    Zval::Obj(o)
}

fn date_isodate_set_fn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Zval::Obj(o) = arg(args, 0) else {
        return Zval::Null;
    };
    check_date_init(vm, &o);
    if vm.exception.is_some() {
        return Zval::Null;
    }
    let y = crate::vm::ops::to_long(&arg(args, 1));
    let w = crate::vm::ops::to_long(&arg(args, 2));
    let d = if has_arg(args, 3) {
        crate::vm::ops::to_long(&arg(args, 3))
    } else {
        1
    };
    if let Some(mut t) = time_of(&o) {
        t.m().y = y;
        t.m().m = 1;
        t.m().d = 1;
        t.m().relative = zero_rel();
        t.m().relative.d = unsafe { tl::timelib_daynr_from_weeknr(y, w, d) };
        t.m().have_relative = 1;
        unsafe { tl::timelib_update_ts(t.0, std::ptr::null_mut()) };
        o.native(|d: &mut DateData| d.time = Some(t));
    }
    Zval::Obj(o)
}

fn date_interval_format_fn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Zval::Obj(o) = arg(args, 0) else {
        return Zval::Null;
    };
    interval_format_of(vm, &o, &args.slice(1..))
}

fn date_interval_create_from_date_string_fn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let s = vm
        .to_zstr(&arg(args, 0))
        .map(|s| s.as_bytes().to_vec())
        .unwrap_or_default();
    let Some((t, err)) = strtotime(&s) else {
        return Zval::Bool(false);
    };
    if let Some((pos, ch, msg)) = first_error(err) {
        free_errors(err);
        let ch = if ch == 0 { b' ' } else { ch };
        let mut m = b"date_interval_create_from_date_string(): Unknown or bad format (".to_vec();
        m.extend_from_slice(&s);
        m.extend_from_slice(format!(") at position {pos} (").as_bytes());
        m.push(ch);
        m.extend_from_slice(b"): ");
        m.extend_from_slice(&msg);
        vm.warn(String::from_utf8_lossy(&m));
        return Zval::Bool(false);
    }
    free_errors(err);
    if t.t().have_date != 0 || t.t().have_time != 0 || t.t().have_zone != 0 {
        let mut m = b"date_interval_create_from_date_string(): String '".to_vec();
        m.extend_from_slice(&s);
        m.extend_from_slice(b"' contains non-relative elements");
        vm.warn(String::from_utf8_lossy(&m));
        return Zval::Bool(false);
    }
    let iv = instantiate_interval(vm);
    let rel = t.t().relative;
    iv.native(|d: &mut IntervalData| {
        d.diff = Some(RelBox(unsafe { tl::timelib_rel_time_ctor() }));
        if let Some(r) = &mut d.diff {
            *r.m() = rel;
        }
        d.from_string = true;
        d.date_string = Some(s.clone());
        d.wall = false;
    });
    Zval::Obj(iv)
}

// ---- class registration ------------------------------------------------------

pub static DATETIME: BuiltinClass = BuiltinClass {
    name: "datetime",
    methods: &[
        ("__construct", date_construct),
        ("format", date_format_m),
        ("gettimestamp", date_get_timestamp),
        ("getmicrosecond", date_get_microsecond),
        ("gettimezone", date_get_timezone),
        ("getoffset", date_get_offset),
        ("modify", date_modify),
        ("add", date_add),
        ("sub", date_sub),
        ("diff", date_diff),
        ("settimestamp", date_set_timestamp),
        ("settimezone", date_set_timezone),
        ("setdate", date_set_date),
        ("settime", date_set_time),
        ("setisodate", date_set_isodate),
        ("setmicrosecond", date_set_microsecond),
        ("__set_state", date_set_state),
        ("createfromformat", date_create_from_format_m),
        ("createfromtimestamp", date_create_from_timestamp_m),
        ("createfromimmutable", date_create_from_other),
        ("createfrommutable", date_create_from_other),
        ("createfrominterface", date_create_from_other),
        ("getlasterrors", date_get_last_errors_fn),
        ("__serialize", date_serialize),
        ("__unserialize", date_unserialize),
        ("__wakeup", date_unserialize),
    ],
    create: Some(create_date),
    no_new: false,
    no_clone: false,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

pub static DATETIME_IMMUTABLE: BuiltinClass = BuiltinClass {
    name: "datetimeimmutable",
    methods: DATETIME.methods,
    create: Some(create_date),
    no_new: false,
    no_clone: false,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

pub static DATETIME_ZONE: BuiltinClass = BuiltinClass {
    name: "datetimezone",
    methods: &[
        ("__construct", tz_construct),
        ("getname", tz_get_name),
        ("getoffset", tz_get_offset),
        ("getlocation", tz_get_location),
        ("gettransitions", tz_get_transitions),
        ("listidentifiers", tz_list_identifiers),
        ("listabbreviations", tz_list_abbreviations),
        ("__set_state", tz_set_state),
        ("__serialize", tz_serialize),
        ("__unserialize", tz_unserialize),
        ("__wakeup", tz_unserialize),
    ],
    create: Some(create_tz),
    no_new: false,
    no_clone: false,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

pub static DATE_INTERVAL: BuiltinClass = BuiltinClass {
    name: "dateinterval",
    methods: &[
        ("__construct", interval_construct),
        ("format", interval_format),
        ("createfromdatestring", interval_create_from_date_string),
        ("__set_state", interval_set_state),
        ("__serialize", interval_serialize),
        ("__unserialize", interval_unserialize),
        ("__wakeup", interval_unserialize),
    ],
    create: Some(create_interval),
    no_new: false,
    no_clone: false,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

pub static DATE_PERIOD: BuiltinClass = BuiltinClass {
    name: "dateperiod",
    methods: &[
        ("__construct", period_construct),
        ("createfromiso8601string", period_create_from_iso),
        ("getstartdate", period_get_start),
        ("getenddate", period_get_end),
        ("getdateinterval", period_get_interval),
        ("getrecurrences", period_get_recurrences),
        ("getiterator", period_get_iterator),
        ("__set_state", period_set_state),
        ("__serialize", period_serialize),
        ("__unserialize", period_unserialize),
        ("__wakeup", period_unserialize),
    ],
    create: Some(create_period),
    no_new: false,
    no_clone: false,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

/// `DATE_*` format constants (also used by the `DateTimeInterface` declaration).
pub fn register(vm: &mut Vm) {
    const STRS: &[(&str, &str)] = &[
        ("DATE_ATOM", "Y-m-d\\TH:i:sP"),
        ("DATE_COOKIE", "l, d-M-Y H:i:s T"),
        ("DATE_ISO8601", "Y-m-d\\TH:i:sO"),
        ("DATE_ISO8601_EXPANDED", "X-m-d\\TH:i:sP"),
        ("DATE_RFC822", "D, d M y H:i:s O"),
        ("DATE_RFC850", "l, d-M-y H:i:s T"),
        ("DATE_RFC1036", "D, d M y H:i:s O"),
        ("DATE_RFC1123", "D, d M Y H:i:s O"),
        ("DATE_RFC7231", "D, d M Y H:i:s \\G\\M\\T"),
        ("DATE_RFC2822", "D, d M Y H:i:s O"),
        ("DATE_RFC3339", "Y-m-d\\TH:i:sP"),
        ("DATE_RFC3339_EXTENDED", "Y-m-d\\TH:i:s.vP"),
        ("DATE_RSS", "D, d M Y H:i:s O"),
        ("DATE_W3C", "Y-m-d\\TH:i:sP"),
    ];
    for (n, v) in STRS {
        vm.define_constant(ZStr::from(*n), Zval::from(*v), true);
    }
    const INTS: &[(&str, i64)] = &[
        ("SUNFUNCS_RET_TIMESTAMP", 0),
        ("SUNFUNCS_RET_STRING", 1),
        ("SUNFUNCS_RET_DOUBLE", 2),
    ];
    for (n, v) in INTS {
        vm.define_constant(ZStr::from(*n), Zval::Long(*v), true);
    }
}

pub static FUNCS: &[crate::builtins::signatures::Function] = &[
    php_function!("date", "date" => date_fn(
        php_param!(format: string),
        php_param!(timestamp: (null|int) = php_default!(null))
    ) -> string),
    php_function!("date", "gmdate" => gmdate_fn(
        php_param!(format: string),
        php_param!(timestamp: (null|int) = php_default!(null))
    ) -> string),
    php_function!("date", "strtotime" => strtotime_fn(
        php_param!(datetime: string),
        php_param!(baseTimestamp: (null|int) = php_default!(null))
    ) -> (false|int)),
    php_function!("date", "strftime" => strftime_fn(
        php_param!(format: string),
        php_param!(timestamp: (null|int) = php_default!(null))
    ) -> (false|string); flags: 2048, attrs: vec![crate::func::AttrDecl { name: crate::zval::ZStr::from_slice(b"Deprecated"), args: vec![(Some(crate::zval::ZStr::from_slice(b"since")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"8.1")))), (Some(crate::zval::ZStr::from_slice(b"message")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"use IntlDateFormatter::format() instead"))))], line: 1, strict_types: false, validation_error: None }], line_start: 2, line_end: 2),
    php_function!("date", "gmstrftime" => gmstrftime_fn(
        php_param!(format: string),
        php_param!(timestamp: (null|int) = php_default!(null))
    ) -> (false|string); flags: 2048, attrs: vec![crate::func::AttrDecl { name: crate::zval::ZStr::from_slice(b"Deprecated"), args: vec![(Some(crate::zval::ZStr::from_slice(b"since")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"8.1")))), (Some(crate::zval::ZStr::from_slice(b"message")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"use IntlDateFormatter::format() instead"))))], line: 1, strict_types: false, validation_error: None }], line_start: 2, line_end: 2),
    php_function!("standard", "gettimeofday" => gettimeofday_fn(
        php_param!(as_float: bool = php_default!(false))
    ) -> (float|array)),
    php_function!("date", "date_sunrise" => date_sunrise_fn(
        php_param!(timestamp: int),
        php_param!(returnFormat: int = ("SUNFUNCS_RET_STRING", crate::constexpr::CExpr::Const { name: crate::zval::ZStr::from_slice(b"SUNFUNCS_RET_STRING"), fallback: None, line: 3 })),
        php_param!(latitude: (null|float) = php_default!(null)),
        php_param!(longitude: (null|float) = php_default!(null)),
        php_param!(zenith: (null|float) = php_default!(null)),
        php_param!(utcOffset: (null|float) = php_default!(null))
    ) -> (false|int|float|string); flags: 2048, attrs: vec![crate::func::AttrDecl { name: crate::zval::ZStr::from_slice(b"Deprecated"), args: vec![(Some(crate::zval::ZStr::from_slice(b"since")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"8.1")))), (Some(crate::zval::ZStr::from_slice(b"message")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"use date_sun_info() instead"))))], line: 1, strict_types: false, validation_error: None }], line_start: 2, line_end: 5),
    php_function!("date", "date_sunset" => date_sunset_fn(
        php_param!(timestamp: int),
        php_param!(returnFormat: int = ("SUNFUNCS_RET_STRING", crate::constexpr::CExpr::Const { name: crate::zval::ZStr::from_slice(b"SUNFUNCS_RET_STRING"), fallback: None, line: 3 })),
        php_param!(latitude: (null|float) = php_default!(null)),
        php_param!(longitude: (null|float) = php_default!(null)),
        php_param!(zenith: (null|float) = php_default!(null)),
        php_param!(utcOffset: (null|float) = php_default!(null))
    ) -> (false|int|float|string); flags: 2048, attrs: vec![crate::func::AttrDecl { name: crate::zval::ZStr::from_slice(b"Deprecated"), args: vec![(Some(crate::zval::ZStr::from_slice(b"since")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"8.1")))), (Some(crate::zval::ZStr::from_slice(b"message")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"use date_sun_info() instead"))))], line: 1, strict_types: false, validation_error: None }], line_start: 2, line_end: 5),
    php_function!("date", "date_sun_info" => date_sun_info_fn(
        php_param!(timestamp: int),
        php_param!(latitude: float),
        php_param!(longitude: float)
    ) -> array),
    php_function!("date", "mktime" => mktime_fn(
        php_param!(hour: int),
        php_param!(minute: (null|int) = php_default!(null)),
        php_param!(second: (null|int) = php_default!(null)),
        php_param!(month: (null|int) = php_default!(null)),
        php_param!(day: (null|int) = php_default!(null)),
        php_param!(year: (null|int) = php_default!(null))
    ) -> (false|int); line_end: 3),
    php_function!("date", "gmmktime" => gmmktime_fn(
        php_param!(hour: int),
        php_param!(minute: (null|int) = php_default!(null)),
        php_param!(second: (null|int) = php_default!(null)),
        php_param!(month: (null|int) = php_default!(null)),
        php_param!(day: (null|int) = php_default!(null)),
        php_param!(year: (null|int) = php_default!(null))
    ) -> (false|int); line_end: 3),
    php_function!("date", "checkdate" => checkdate_fn(
        php_param!(month: int),
        php_param!(day: int),
        php_param!(year: int)
    ) -> bool),
    #[cfg(not(target_os = "wasi"))]
    php_function!("standard", "strptime" => strptime_fn(
        php_param!(timestamp: string),
        php_param!(format: string)
    ) -> (false|array); flags: 2048, attrs: vec![crate::func::AttrDecl { name: crate::zval::ZStr::from_slice(b"Deprecated"), args: vec![(Some(crate::zval::ZStr::from_slice(b"since")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"8.2")))), (Some(crate::zval::ZStr::from_slice(b"message")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"use date_parse_from_format() (for locale-independent parsing), or IntlDateFormatter::parse() (for locale-dependent parsing) instead"))))], line: 1, strict_types: false, validation_error: None }], line_start: 2, line_end: 2),
    php_function!("date", "date_default_timezone_set" => date_default_timezone_set_fn(
        php_param!(timezoneId: string)
    ) -> bool),
    php_function!("date", "date_default_timezone_get" => date_default_timezone_get_fn() -> string),
    php_function!("date", "idate" => idate_fn(
        php_param!(format: string),
        php_param!(timestamp: (null|int) = php_default!(null))
    ) -> (false|int)),
    php_function!("date", "localtime" => localtime_fn(
        php_param!(timestamp: (null|int) = php_default!(null)),
        php_param!(associative: bool = php_default!(false))
    ) -> array),
    php_function!("date", "getdate" => getdate_fn(php_param!(timestamp: (null|int) = php_default!(null))) -> array),
    php_function!("date", "date_parse" => date_parse_fn(php_param!(datetime: string)) -> array),
    php_function!("date", "date_parse_from_format" => date_parse_from_format_fn(
        php_param!(format: string),
        php_param!(datetime: string)
    ) -> array),
    php_function!("date", "date_get_last_errors" => date_get_last_errors_fn() -> (false|array)),
    php_function!("date", "timezone_offset_get" => timezone_offset_get_fn(
        php_param!(object: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"DateTimeZone"))] }]),
        php_param!(datetime: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"DateTimeInterface"))] }])
    ) -> int),
    php_function!("date", "timezone_transitions_get" => timezone_transitions_get_fn(
        php_param!(object: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"DateTimeZone"))] }]),
        php_param!(timestampBegin: int = ("PHP_INT_MIN", crate::constexpr::CExpr::Const { name: crate::zval::ZStr::from_slice(b"PHP_INT_MIN"), fallback: None, line: 2 })),
        php_param!(timestampEnd: int = php_default!(2147483647))
    ) -> (false|array); line_end: 2),
    php_function!("date", "timezone_location_get" => timezone_location_get_fn(
        php_param!(object: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"DateTimeZone"))] }])
    ) -> (false|array)),
    php_function!("date", "timezone_open" => timezone_open_fn(
        php_param!(timezone: string)
    ) -> [crate::types::TypeDecl { mask: 2, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"DateTimeZone"))] }]),
    php_function!("date", "timezone_name_get" => timezone_name_get_fn(
        php_param!(object: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"DateTimeZone"))] }])
    ) -> string),
    php_function!("date", "timezone_name_from_abbr" => timezone_name_from_abbr_fn(
        php_param!(abbr: string),
        php_param!(utcOffset: int = ("-1", crate::constexpr::CExpr::Lit(crate::zval::Zval::Long(-1)))),
        php_param!(isDST: int = ("-1", crate::constexpr::CExpr::Lit(crate::zval::Zval::Long(-1))))
    ) -> (false|string)),
    php_function!("date", "timezone_version_get" => timezone_version_get_fn() -> string),
    php_function!("date", "timezone_identifiers_list" => timezone_identifiers_list_fn(
        php_param!(timezoneGroup: int = ("DateTimeZone::ALL", crate::constexpr::CExpr::ClassConst { class: crate::constexpr::CClass::Named { name: crate::zval::ZStr::from_slice(b"DateTimeZone"), attr: crate::constexpr::NameAttr::NotFq }, src: crate::zval::ZStr::from_slice(b"DateTimeZone"), line: 1, name: Box::new(crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"ALL")))) })),
        php_param!(countryCode: (null|string) = php_default!(null))
    ) -> array),
    php_function!("date", "timezone_abbreviations_list" => timezone_abbreviations_list_fn() -> array),
    php_function!("date", "date_format" => date_format_fn(
        php_param!(object: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"DateTimeInterface"))] }]),
        php_param!(format: string)
    ) -> string),
    php_function!("date", "date_timestamp_get" => date_timestamp_get_fn(
        php_param!(object: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"DateTimeInterface"))] }])
    ) -> int),
    php_function!("date", "date_offset_get" => date_offset_get_fn(
        php_param!(object: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"DateTimeInterface"))] }])
    ) -> int),
    php_function!("date", "date_timezone_get" => date_timezone_get_fn(
        php_param!(object: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"DateTimeInterface"))] }])
    ) -> [crate::types::TypeDecl { mask: 2, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"DateTimeZone"))] }]),
    php_function!("date", "date_create" => date_create_fn(
        php_param!(datetime: string = ("'now'", crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"now"))))),
        php_param!(timezone: [crate::types::TypeDecl { mask: 1, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"DateTimeZone"))] }] = php_default!(null))
    ) -> [crate::types::TypeDecl { mask: 2, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"DateTime"))] }]),
    php_function!("date", "date_create_immutable" => date_create_immutable_fn(
        php_param!(datetime: string = ("'now'", crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"now"))))),
        php_param!(timezone: [crate::types::TypeDecl { mask: 1, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"DateTimeZone"))] }] = php_default!(null))
    ) -> [crate::types::TypeDecl { mask: 2, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"DateTimeImmutable"))] }]; line_end: 2),
    php_function!("date", "date_create_from_format" => date_create_from_format_fn(
        php_param!(format: string),
        php_param!(datetime: string),
        php_param!(timezone: [crate::types::TypeDecl { mask: 1, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"DateTimeZone"))] }] = php_default!(null))
    ) -> [crate::types::TypeDecl { mask: 2, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"DateTime"))] }]; line_end: 2),
    php_function!("date", "date_create_immutable_from_format" => date_create_immutable_from_format_fn(
        php_param!(format: string),
        php_param!(datetime: string),
        php_param!(timezone: [crate::types::TypeDecl { mask: 1, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"DateTimeZone"))] }] = php_default!(null))
    ) -> [crate::types::TypeDecl { mask: 2, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"DateTimeImmutable"))] }]; line_end: 2),
    php_function!("date", "date_modify" => date_modify_fn(
        php_param!(object: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"DateTime"))] }]),
        php_param!(modifier: string)
    ) -> [crate::types::TypeDecl { mask: 2, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"DateTime"))] }]),
    php_function!("date", "date_add" => date_add_fn(
        php_param!(object: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"DateTime"))] }]),
        php_param!(interval: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"DateInterval"))] }])
    ) -> [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"DateTime"))] }]),
    php_function!("date", "date_sub" => date_sub_fn(
        php_param!(object: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"DateTime"))] }]),
        php_param!(interval: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"DateInterval"))] }])
    ) -> [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"DateTime"))] }]),
    php_function!("date", "date_diff" => date_diff_fn(
        php_param!(baseObject: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"DateTimeInterface"))] }]),
        php_param!(targetObject: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"DateTimeInterface"))] }]),
        php_param!(absolute: bool = php_default!(false))
    ) -> [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"DateInterval"))] }]; line_end: 2),
    php_function!("date", "date_timestamp_set" => date_timestamp_set_fn(
        php_param!(object: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"DateTime"))] }]),
        php_param!(timestamp: int)
    ) -> [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"DateTime"))] }]),
    php_function!("date", "date_timezone_set" => date_timezone_set_fn(
        php_param!(object: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"DateTime"))] }]),
        php_param!(timezone: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"DateTimeZone"))] }])
    ) -> [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"DateTime"))] }]),
    php_function!("date", "date_date_set" => date_date_set_fn(
        php_param!(object: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"DateTime"))] }]),
        php_param!(year: int),
        php_param!(month: int),
        php_param!(day: int)
    ) -> [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"DateTime"))] }]),
    php_function!("date", "date_time_set" => date_time_set_fn(
        php_param!(object: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"DateTime"))] }]),
        php_param!(hour: int),
        php_param!(minute: int),
        php_param!(second: int = php_default!(0)),
        php_param!(microsecond: int = php_default!(0))
    ) -> [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"DateTime"))] }]; line_end: 2),
    php_function!("date", "date_isodate_set" => date_isodate_set_fn(
        php_param!(object: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"DateTime"))] }]),
        php_param!(year: int),
        php_param!(week: int),
        php_param!(dayOfWeek: int = php_default!(1))
    ) -> [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"DateTime"))] }]),
    php_function!("date", "date_interval_format" => date_interval_format_fn(
        php_param!(object: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"DateInterval"))] }]),
        php_param!(format: string)
    ) -> string),
    php_function!("date", "date_interval_create_from_date_string" => date_interval_create_from_date_string_fn(
        php_param!(datetime: string)
    ) -> [crate::types::TypeDecl { mask: 2, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"DateInterval"))] }]),
];

// Owns native handles/scalars only; no collectable PHP references.
crate::native_leaf!(DateData, DateData { time: _ });

// Owns native handles/scalars only; no collectable PHP references.
crate::native_leaf!(TzData, TzData { zone: _ });

// Owns native handles/scalars only; no collectable PHP references.
crate::native_leaf!(
    IntervalData,
    IntervalData {
        diff: _,
        from_string: _,
        date_string: _,
        wall: _
    }
);

// Owns native handles/scalars only; no collectable PHP references.
crate::native_leaf!(
    PeriodData,
    PeriodData {
        start: _,
        current: _,
        end: _,
        interval: _,
        recurrences: _,
        include_start_date: _,
        include_end_date: _,
        start_ce: _
    }
);

impl crate::object::NativeData for PeriodIterData {
    // ext/date/php_date.c: date_period_it_funcs has no get_gc.
    fn gc_trace(&self, _: &mut dyn FnMut(&crate::zval::Zval)) {}

    fn trace(&self, visit: &mut dyn FnMut(&crate::zval::Zval)) {
        if let Some(o) = &self.current {
            visit(&Zval::Obj(o.clone()));
        }
        if let Some(o) = &self.period {
            visit(&Zval::Obj(o.clone()));
        }
    }
}
