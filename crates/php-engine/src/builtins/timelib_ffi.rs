//! Minimal FFI bindings for the vendored timelib (php-src `ext/date/lib`).
//!
//! Only the structs and functions the date extension needs are declared here;
//! field order and types mirror `timelib.h` exactly, since the C library
//! writes them directly.

#![allow(non_camel_case_types, non_snake_case, dead_code)]

use std::os::raw::{c_char, c_int, c_longlong};

pub type timelib_sll = c_longlong;

pub const TIMELIB_UNSET: timelib_sll = -9999999;

pub const TIMELIB_ZONETYPE_OFFSET: c_int = 1;
pub const TIMELIB_ZONETYPE_ABBR: c_int = 2;
pub const TIMELIB_ZONETYPE_ID: c_int = 3;

pub const TIMELIB_NO_CLONE: c_int = 0x02;
pub const TIMELIB_OVERRIDE_TIME: c_int = 0x01;

pub const TIMELIB_SPECIAL_WEEKDAY: u32 = 0x01;
pub const TIMELIB_SPECIAL_DAY_OF_WEEK_IN_MONTH: u32 = 0x02;
pub const TIMELIB_SPECIAL_LAST_DAY_OF_WEEK_IN_MONTH: u32 = 0x03;
pub const TIMELIB_SPECIAL_FIRST_DAY_OF_MONTH: c_int = 0x01;
pub const TIMELIB_SPECIAL_LAST_DAY_OF_MONTH: c_int = 0x02;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct timelib_rel_time {
    pub y: timelib_sll,
    pub m: timelib_sll,
    pub d: timelib_sll,
    pub h: timelib_sll,
    pub i: timelib_sll,
    pub s: timelib_sll,
    pub us: timelib_sll,
    pub weekday: c_int,
    pub weekday_behavior: c_int,
    pub first_last_day_of: c_int,
    pub invert: c_int,
    pub days: timelib_sll,
    pub special: timelib_rel_special,
    pub have_weekday_relative: u32,
    pub have_special_relative: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct timelib_rel_special {
    pub type_: u32,
    pub amount: timelib_sll,
}

#[repr(C)]
pub struct timelib_time {
    pub y: timelib_sll,
    pub m: timelib_sll,
    pub d: timelib_sll,
    pub h: timelib_sll,
    pub i: timelib_sll,
    pub s: timelib_sll,
    pub us: timelib_sll,
    pub z: c_int,
    pub tz_abbr: *mut c_char,
    pub tz_info: *mut timelib_tzinfo,
    pub dst: c_int,
    pub relative: timelib_rel_time,
    pub sse: timelib_sll,
    pub have_time: u32,
    pub have_date: u32,
    pub have_zone: u32,
    pub have_relative: u32,
    pub have_weeknr_day: u32,
    pub sse_uptodate: u32,
    pub tim_uptodate: u32,
    pub is_localtime: u32,
    pub zone_type: u32,
}

#[repr(C)]
pub struct timelib_time_offset {
    pub offset: i32,
    pub leap_secs: u32,
    pub is_dst: u32,
    pub abbr: *mut c_char,
    pub transition_time: timelib_sll,
}

#[repr(C)]
pub struct timelib_error_message {
    pub error_code: c_int,
    pub position: c_int,
    pub character: c_char,
    pub message: *mut c_char,
}

#[repr(C)]
pub struct timelib_error_container {
    pub error_messages: *mut timelib_error_message,
    pub warning_messages: *mut timelib_error_message,
    pub error_count: c_int,
    pub warning_count: c_int,
}

#[repr(C)]
pub struct timelib_tzdb_index_entry {
    pub id: *mut c_char,
    pub pos: u32,
}

#[repr(C)]
pub struct timelib_tzdb {
    pub version: *const c_char,
    pub index_size: c_int,
    pub index: *const timelib_tzdb_index_entry,
    pub data: *const u8,
}

#[repr(C)]
pub struct timelib_tz_lookup_table {
    pub name: *const c_char,
    pub type_: c_int,
    pub gmtoffset: f32,
    pub full_tz_name: *const c_char,
}

#[repr(C)]
pub struct tlocinfo {
    pub country_code: [c_char; 3],
    pub latitude: f64,
    pub longitude: f64,
    pub comments: *mut c_char,
}

#[repr(C)]
pub struct timelib_posix_trans_info {
    pub type_: c_int,
    pub days_or_mwd: [c_int; 3],
    pub hour: c_int,
}

#[repr(C)]
pub struct timelib_posix_str {
    pub std: *mut c_char,
    pub std_offset: timelib_sll,
    pub dst: *mut c_char,
    pub dst_offset: timelib_sll,
    pub dst_begin: *mut timelib_posix_trans_info,
    pub dst_end: *mut timelib_posix_trans_info,
    pub type_index_std_type: c_int,
    pub type_index_dst_type: c_int,
}

#[repr(C)]
pub struct timelib_tzinfo {
    pub name: *mut c_char,
    pub _bit32: [u32; 6],
    pub bit64: [u64; 6],
    pub trans: *mut i64,
    pub trans_idx: *mut u8,
    pub type_: *mut Ttinfo,
    pub timezone_abbr: *mut c_char,
    pub leap_times: *mut c_void,
    pub bc: u8,
    pub location: tlocinfo,
    pub posix_string: *mut c_char,
    pub posix_info: *mut timelib_posix_str,
}

pub type c_void = std::ffi::c_void;

/// `struct _ttinfo` from `timelib_private.h`.
#[repr(C)]
pub struct Ttinfo {
    pub offset: i32,
    pub isdst: c_int,
    pub abbr_idx: u32,
    pub isstdcnt: u32,
    pub isgmtcnt: u32,
}

pub type tz_get_wrapper =
    Option<extern "C" fn(*const c_char, *const timelib_tzdb, *mut c_int) -> *mut timelib_tzinfo>;

unsafe extern "C" {
    pub fn timelib_builtin_db() -> *const timelib_tzdb;
    pub fn timelib_timezone_identifiers_list(
        tzdb: *const timelib_tzdb,
        count: *mut c_int,
    ) -> *const timelib_tzdb_index_entry;
    pub fn timelib_timezone_id_is_valid(timezone: *const c_char, tzdb: *const timelib_tzdb)
        -> c_int;
    pub fn timelib_parse_tzfile(
        timezone: *const c_char,
        tzdb: *const timelib_tzdb,
        error_code: *mut c_int,
    ) -> *mut timelib_tzinfo;
    pub fn timelib_tzinfo_dtor(tz: *mut timelib_tzinfo);

    pub fn timelib_strtotime(
        s: *const c_char,
        len: usize,
        errors: *mut *mut timelib_error_container,
        tzdb: *const timelib_tzdb,
        tz_get_wrapper: tz_get_wrapper,
    ) -> *mut timelib_time;
    pub fn timelib_parse_from_format(
        format: *const c_char,
        s: *const c_char,
        len: usize,
        errors: *mut *mut timelib_error_container,
        tzdb: *const timelib_tzdb,
        tz_get_wrapper: tz_get_wrapper,
    ) -> *mut timelib_time;
    pub fn timelib_strtointerval(
        s: *const c_char,
        len: usize,
        begin: *mut *mut timelib_time,
        end: *mut *mut timelib_time,
        period: *mut *mut timelib_rel_time,
        recurrences: *mut c_int,
        errors: *mut *mut timelib_error_container,
    );
    pub fn timelib_error_container_dtor(errors: *mut timelib_error_container);

    pub fn timelib_time_ctor() -> *mut timelib_time;
    pub fn timelib_time_dtor(t: *mut timelib_time);
    pub fn timelib_time_clone(t: *mut timelib_time) -> *mut timelib_time;
    pub fn timelib_time_compare(t1: *mut timelib_time, t2: *mut timelib_time) -> c_int;

    pub fn timelib_rel_time_ctor() -> *mut timelib_rel_time;
    pub fn timelib_rel_time_dtor(t: *mut timelib_rel_time);
    pub fn timelib_rel_time_clone(t: *mut timelib_rel_time) -> *mut timelib_rel_time;

    pub fn timelib_time_offset_ctor() -> *mut timelib_time_offset;
    pub fn timelib_time_offset_dtor(t: *mut timelib_time_offset);

    pub fn timelib_update_ts(t: *mut timelib_time, tzi: *mut timelib_tzinfo);
    pub fn timelib_update_from_sse(t: *mut timelib_time);
    pub fn timelib_unixtime2gmt(t: *mut timelib_time, ts: timelib_sll);
    pub fn timelib_unixtime2local(t: *mut timelib_time, ts: timelib_sll);
    pub fn timelib_set_timezone_from_offset(t: *mut timelib_time, utc_offset: timelib_sll);
    pub fn timelib_set_timezone_from_abbr(t: *mut timelib_time, info: timelib_abbr_info);
    pub fn timelib_set_timezone(t: *mut timelib_time, tz: *mut timelib_tzinfo);
    pub fn timelib_fill_holes(parsed: *mut timelib_time, now: *mut timelib_time, options: c_int);

    pub fn timelib_date_to_int(d: *mut timelib_time, error: *mut c_int) -> c_longlong;
    pub fn timelib_do_normalize(t: *mut timelib_time);
    pub fn timelib_do_rel_normalize(base: *mut timelib_time, rt: *mut timelib_rel_time);

    pub fn timelib_get_time_zone_info(
        ts: timelib_sll,
        tz: *mut timelib_tzinfo,
    ) -> *mut timelib_time_offset;
    pub fn timelib_get_time_zone_offset_info(
        ts: timelib_sll,
        tz: *mut timelib_tzinfo,
        offset: *mut i32,
        transition_time: *mut timelib_sll,
        is_dst: *mut u32,
    ) -> c_int;
    pub fn timelib_get_current_offset(t: *mut timelib_time) -> timelib_sll;
    pub fn timelib_same_timezone(one: *mut timelib_time, two: *mut timelib_time) -> c_int;

    pub fn timelib_diff(one: *mut timelib_time, two: *mut timelib_time) -> *mut timelib_rel_time;
    pub fn timelib_diff_days(one: *mut timelib_time, two: *mut timelib_time) -> c_int;
    pub fn timelib_add(t: *mut timelib_time, interval: *mut timelib_rel_time)
    -> *mut timelib_time;
    pub fn timelib_add_wall(
        t: *mut timelib_time,
        interval: *mut timelib_rel_time,
    ) -> *mut timelib_time;
    pub fn timelib_sub(t: *mut timelib_time, interval: *mut timelib_rel_time)
    -> *mut timelib_time;
    pub fn timelib_sub_wall(
        t: *mut timelib_time,
        interval: *mut timelib_rel_time,
    ) -> *mut timelib_time;

    pub fn timelib_day_of_week(y: timelib_sll, m: timelib_sll, d: timelib_sll) -> timelib_sll;
    pub fn timelib_iso_day_of_week(y: timelib_sll, m: timelib_sll, d: timelib_sll) -> timelib_sll;
    pub fn timelib_day_of_year(y: timelib_sll, m: timelib_sll, d: timelib_sll) -> timelib_sll;
    pub fn timelib_days_in_month(y: timelib_sll, m: timelib_sll) -> timelib_sll;
    pub fn timelib_isoweek_from_date(
        y: timelib_sll,
        m: timelib_sll,
        d: timelib_sll,
        iw: *mut timelib_sll,
        iy: *mut timelib_sll,
    );
    pub fn timelib_daynr_from_weeknr(iy: timelib_sll, iw: timelib_sll, id: timelib_sll)
    -> timelib_sll;
    pub fn timelib_valid_date(y: timelib_sll, m: timelib_sll, d: timelib_sll) -> c_int;
    pub fn timelib_valid_time(h: timelib_sll, i: timelib_sll, s: timelib_sll) -> c_int;

    pub fn timelib_parse_zone(
        ptr: *mut *const c_char,
        dst: *mut c_int,
        t: *mut timelib_time,
        tz_not_found: *mut c_int,
        tzdb: *const timelib_tzdb,
        tz_wrapper: tz_get_wrapper,
    ) -> c_longlong;
    pub fn timelib_timezone_abbreviations_list() -> *const timelib_tz_lookup_table;
    pub fn timelib_timezone_id_from_abbr(
        abbr: *const c_char,
        gmtoffset: c_longlong,
        isdst: c_int,
    ) -> *const c_char;
    pub fn timelib_get_error_message(error_code: c_int) -> *const c_char;
    pub fn timelib_unixtime2date(
        ts: timelib_sll,
        y: *mut timelib_sll,
        m: *mut timelib_sll,
        d: *mut timelib_sll,
    );
    pub fn timelib_astro_rise_set_altitude(
        t_loc: *mut timelib_time,
        lon: f64,
        lat: f64,
        altit: f64,
        upper_limb: c_int,
        h_rise: *mut f64,
        h_set: *mut f64,
        ts_rise: *mut timelib_sll,
        ts_set: *mut timelib_sll,
        ts_transit: *mut timelib_sll,
    ) -> c_int;
    pub fn timelib_get_transitions_for_year(
        tz: *mut timelib_tzinfo,
        year: timelib_sll,
        transitions: *mut timelib_posix_transitions,
    );
}

/// libc `struct tm` (macOS/glibc layout).
#[repr(C)]
pub struct tm {
    pub tm_sec: c_int,
    pub tm_min: c_int,
    pub tm_hour: c_int,
    pub tm_mday: c_int,
    pub tm_mon: c_int,
    pub tm_year: c_int,
    pub tm_wday: c_int,
    pub tm_yday: c_int,
    pub tm_isdst: c_int,
    pub tm_gmtoff: std::os::raw::c_long,
    pub tm_zone: *const c_char,
}

unsafe extern "C" {
    pub fn strftime(
        s: *mut c_char,
        max: usize,
        format: *const c_char,
        tm: *const tm,
    ) -> usize;
}

/// `timelib_posix_transitions` from `timelib.h`.
#[repr(C)]
pub struct timelib_posix_transitions {
    pub count: usize,
    pub times: [timelib_sll; 6],
    pub types: [timelib_sll; 6],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct timelib_abbr_info {
    pub utc_offset: timelib_sll,
    pub abbr: *mut c_char,
    pub dst: c_int,
}
