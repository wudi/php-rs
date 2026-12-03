//! Native token conversions. Rust parsers receive bounded suffixes, never end pointers.
#![deny(unsafe_code)]

use std::ffi::{CStr, c_char, c_int};

pub(super) struct Parsed<'a, T> {
    pub(super) value: T,
    pub(super) tail: &'a CStr,
    /// Captured after a cleared conversion; unchecked conversions report zero.
    pub(super) errno: c_int,
}

// errno belongs to the calling native thread; no pointer leaves this adapter.
#[allow(unsafe_code)]
fn errno(clear: bool) -> c_int {
    #[cfg(target_os = "macos")]
    let slot = unsafe { libc::__error() };
    #[cfg(target_os = "linux")]
    let slot = unsafe { libc::__errno_location() };
    unsafe {
        if clear {
            slot.write(0);
        }
        slot.read()
    }
}

fn convert<T>(
    input: &CStr,
    clear_errno: bool,
    parse: impl FnOnce(*const c_char, &mut *mut c_char) -> T,
) -> Parsed<'_, T> {
    if clear_errno {
        errno(true);
    }
    let mut end = std::ptr::null_mut();
    let value = parse(input.as_ptr(), &mut end);
    let error = if clear_errno { errno(false) } else { 0 };
    // The native conversion's end must lie in the supplied string, including NUL.
    // Validate addresses before constructing an ordinary safe CStr suffix.
    let consumed = end
        .addr()
        .checked_sub(input.as_ptr().addr())
        .filter(|&n| !end.is_null() && n <= input.to_bytes().len())
        .expect("native numeric conversion returned an invalid end position");
    Parsed {
        value,
        tail: &input[consumed..],
        errno: error,
    }
}

#[allow(unsafe_code)]
pub(super) fn signed(input: &CStr) -> Parsed<'_, libc::c_long> {
    convert(input, false, |start, end| unsafe {
        libc::strtol(start, end, 0)
    })
}

#[allow(unsafe_code)]
pub(super) fn unsigned_long(input: &CStr) -> Parsed<'_, libc::c_ulong> {
    convert(input, false, |start, end| unsafe {
        libc::strtoul(start, end, 0)
    })
}

#[allow(unsafe_code)]
pub(super) fn unsigned(input: &CStr, clear_errno: bool) -> Parsed<'_, u64> {
    convert(input, clear_errno, |start, end| unsafe {
        libc::strtoull(start, end, 0)
    })
}

#[allow(unsafe_code)]
pub(super) fn double(input: &CStr) -> Parsed<'_, f64> {
    convert(input, true, |start, end| unsafe {
        libc::strtod(start, end)
    })
}

// Preserve scanf field widths, permissive numeric syntax and native GUID layout.
#[allow(unsafe_code)]
pub(super) fn guid(input: &CStr) -> Option<[u8; 16]> {
    let (mut first, mut second, mut third) = (0u32, 0u16, 0u16);
    let mut tail = [0u8; 8];
    let fields = unsafe {
        libc::sscanf(
            input.as_ptr(),
            c"%8x-%4hx-%4hx-%2hhx%2hhx-%2hhx%2hhx%2hhx%2hhx%2hhx%2hhx".as_ptr(),
            &raw mut first,
            &raw mut second,
            &raw mut third,
            &raw mut tail[0],
            &raw mut tail[1],
            &raw mut tail[2],
            &raw mut tail[3],
            &raw mut tail[4],
            &raw mut tail[5],
            &raw mut tail[6],
            &raw mut tail[7],
        )
    };
    if fields != 11 {
        return None;
    }
    let mut guid = [0; 16];
    guid[..4].copy_from_slice(&first.to_ne_bytes());
    guid[4..6].copy_from_slice(&second.to_ne_bytes());
    guid[6..8].copy_from_slice(&third.to_ne_bytes());
    guid[8..].copy_from_slice(&tail);
    Some(guid)
}

#[allow(unsafe_code)]
pub(super) fn readable(path: &CStr) -> bool {
    unsafe { libc::access(path.as_ptr(), libc::R_OK) == 0 }
}

// Keep host qsort's equal-root permutation: equal roots can have distinct children.
// C only moves initialized Copy proxy records, never Box/Vec owners.
// The synchronous comparator retains neither pointers nor Rust references.
#[allow(unsafe_code)]
pub(super) fn sort_entries(entries: &mut [super::database::SortEntry]) {
    unsafe extern "C" fn compare(
        left: *const std::ffi::c_void,
        right: *const std::ffi::c_void,
    ) -> c_int {
        let left = unsafe { &*left.cast::<super::database::SortEntry>() };
        let right = unsafe { &*right.cast::<super::database::SortEntry>() };
        super::database::compare_sort_entries(left, right) as c_int
    }
    unsafe {
        libc::qsort(
            entries.as_mut_ptr().cast(),
            entries.len(),
            size_of::<super::database::SortEntry>(),
            Some(compare),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conversions_return_bounded_unconsumed_suffixes() {
        let n = unsigned(c"  -0755UL description", true);
        assert_eq!(n.value, 493u64.wrapping_neg());
        assert_eq!(n.tail, c"UL description");
        assert_eq!(n.errno, 0);
        let n = signed(c"-0x20.l)");
        assert_eq!(n.value, -32);
        assert_eq!(n.tail, c".l)");
        let n = unsigned(c"08", true);
        assert_eq!((n.value, n.tail), (0, c"8"));
        let n = unsigned(c"+", true);
        assert_eq!((n.value, n.tail), (0, c"+"));
        let n = double(c"0x1.8p+0 suffix");
        assert_eq!((n.value, n.tail, n.errno), (1.5, c" suffix", 0));
    }

    #[test]
    fn overflow_reports_errno_and_the_native_end_independently() {
        let n = unsigned(c"18446744073709551616UL", true);
        assert_eq!(n.value, u64::MAX);
        assert_eq!(n.tail, c"UL");
        assert_eq!(n.errno, libc::ERANGE);
        // Modifier/factor conversions do not reset an existing native errno.
        unsigned_long(c"12x");
        assert_eq!(errno(false), libc::ERANGE);
        let n = double(c"1e999 rest");
        assert!(n.value.is_infinite());
        assert_eq!(n.tail, c" rest");
        assert_eq!(n.errno, libc::ERANGE);
        assert_eq!(unsigned(c"", true).tail, c"");
    }

    #[test]
    fn invalid_foreign_end_positions_are_rejected_before_slicing() {
        for position in 0..3 {
            let result = std::panic::catch_unwind(|| {
                convert(c"x", false, |start, end| {
                    *end = match position {
                        0 => std::ptr::null_mut(),
                        1 => start.wrapping_sub(1).cast_mut(),
                        _ => start.wrapping_add(2).cast_mut(),
                    };
                    0
                });
            });
            assert!(result.is_err());
        }
    }
}
