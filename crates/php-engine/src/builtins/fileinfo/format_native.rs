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

// Native strerror_r writes into exclusively owned storage. Unlike strerror's
// shared buffer, the result can be copied without another worker invalidating it.
#[allow(unsafe_code)]
pub(super) fn error_text(errno: c_int) -> Vec<u8> {
    let _pause = crate::mem::pause();
    let mut bytes = vec![0u8; 256];
    loop {
        let result = unsafe { libc::strerror_r(errno, bytes.as_mut_ptr().cast(), bytes.len()) };
        if result != libc::ERANGE {
            break;
        }
        let len = bytes
            .len()
            .checked_mul(2)
            .expect("native error text too large");
        bytes.resize(len, 0);
    }
    let len = bytes
        .iter()
        .position(|&byte| byte == 0)
        .unwrap_or(bytes.len());
    bytes.truncate(len);
    bytes
}

#[cfg(test)]
mod tests {
    #[test]
    #[allow(unsafe_code)]
    fn owned_error_text_matches_native_error_bytes() {
        let _locale = super::super::super::locale::locale_lock();
        for errno in [0, libc::ENOENT, libc::EINVAL, -1, i32::MAX] {
            // Only this comparison reads strerror's foreign, immediately copied buffer.
            let expected = unsafe { std::ffi::CStr::from_ptr(libc::strerror(errno)) }
                .to_bytes()
                .to_vec();
            assert_eq!(super::error_text(errno), expected, "errno {errno}");
        }
    }
}

#[allow(unsafe_code)]
pub(super) fn is_lower(byte: u8) -> bool {
    unsafe { libc::islower(byte.into()) != 0 }
}
#[allow(unsafe_code)]
pub(super) fn is_upper(byte: u8) -> bool {
    unsafe { libc::isupper(byte.into()) != 0 }
}
#[allow(unsafe_code)]
pub(super) fn to_lower(byte: u8) -> c_int {
    unsafe { libc::tolower(byte.into()) }
}
#[allow(unsafe_code)]
pub(super) fn to_upper(byte: u8) -> c_int {
    unsafe { libc::toupper(byte.into()) }
}
// The native difference's magnitude is PHP-visible, not just its sign.
#[allow(unsafe_code)]
pub(super) fn compare_guid(left: &[u8; 16], right: &[u8; 16]) -> c_int {
    unsafe { libc::memcmp(left.as_ptr().cast(), right.as_ptr().cast(), 16) }
}
