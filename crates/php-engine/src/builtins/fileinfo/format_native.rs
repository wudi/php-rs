//! Native calendar, character classification and numeric formatting boundaries.
#![deny(unsafe_code)]

use std::ffi::{CStr, c_int};

#[derive(Default)]
pub(super) struct Calendar {
    pub(super) year: i32,
    pub(super) month: i32,
    pub(super) day: i32,
    pub(super) hour: i32,
    pub(super) minute: i32,
    pub(super) second: i32,
}

// Initialize the foreign tm layout, including platform-specific extension fields.
#[allow(unsafe_code)]
fn calendar(fields: Calendar) -> libc::tm {
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    tm.tm_year = fields.year;
    tm.tm_mon = fields.month;
    tm.tm_mday = fields.day;
    tm.tm_hour = fields.hour;
    tm.tm_min = fields.minute;
    tm.tm_sec = fields.second;
    tm
}

// Genuine C calendar normalization; fields are copied into its ABI structure.
#[allow(unsafe_code)]
pub(super) fn mktime(fields: Calendar) -> libc::time_t {
    unsafe { libc::mktime(&mut calendar(fields)) }
}

// The native formatter writes to an initialized, sufficiently sized stack array.
// Calendar output, including extreme signed years, has room beyond asctime's 26 bytes.
#[allow(unsafe_code)]
pub(super) fn asctime(
    time: libc::time_t,
    local: bool,
    refresh_timezone: bool,
) -> Option<[u8; 128]> {
    unsafe extern "C" {
        fn tzset();
    }
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let mut bytes = [0u8; 128];
    unsafe {
        if refresh_timezone {
            tzset();
        }
        let date = if local {
            libc::localtime_r(&time, &mut tm)
        } else {
            libc::gmtime_r(&time, &mut tm)
        };
        if date.is_null() || libc::asctime_r(date, bytes.as_mut_ptr().cast()).is_null() {
            return None;
        }
    }
    Some(bytes)
}

// Native strftime preserves locale-dependent calendar text and failure behavior.
#[allow(unsafe_code)]
pub(super) fn strftime(output: &mut [u8], fields: Calendar, format: &CStr) -> bool {
    let tm = calendar(fields);
    let _locale = super::super::locale::locale_lock();
    unsafe {
        libc::strftime(
            output.as_mut_ptr().cast(),
            output.len(),
            format.as_ptr(),
            &tm,
        ) != 0
    }
}

// Native byte classification preserves the active C locale.
#[allow(unsafe_code)]
pub(super) fn is_print(byte: u8) -> bool {
    unsafe { libc::isprint(byte.into()) != 0 }
}

// Native byte classification preserves the active C locale.
#[allow(unsafe_code)]
pub(super) fn is_space(byte: u8) -> bool {
    unsafe { libc::isspace(byte.into()) != 0 }
}

// Bounded C strings satisfy strtoull's readable-input and returned-end contracts.
#[allow(unsafe_code)]
pub(super) fn parse_unsigned(input: &CStr, base: c_int) -> Option<u64> {
    // Invalid bases may leave the foreign end pointer untouched.
    if base != 0 && !(2..=36).contains(&base) {
        return None;
    }
    #[cfg(target_os = "macos")]
    let errno = unsafe { libc::__error() };
    #[cfg(target_os = "linux")]
    let errno = unsafe { libc::__errno_location() };
    let mut end = std::ptr::null_mut();
    unsafe {
        errno.write(0);
        let value = libc::strtoull(input.as_ptr(), &mut end, base);
        (!end.is_null() && *end == 0 && *errno == 0).then_some(value)
    }
}

// Static C float conversions preserve native precision, spelling and truncation.
#[allow(unsafe_code)]
pub(super) fn float(output: &mut [u8], value: f64, uppercase: bool) {
    let format = if uppercase { c"%G" } else { c"%g" };
    unsafe {
        libc::snprintf(
            output.as_mut_ptr().cast(),
            output.len(),
            format.as_ptr(),
            value,
        );
    }
}
