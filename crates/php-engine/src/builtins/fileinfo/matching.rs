/*
 * Copyright (c) Ian F. Darwin 1986-1995.
 * Software written by Ian F. Darwin and others;
 * maintained 1995-present by Christos Zoulas and others.
 *
 * Redistribution and use in source and binary forms, with or without
 * modification, are permitted provided that the following conditions
 * are met:
 * 1. Redistributions of source code must retain the above copyright
 *    notice immediately at the beginning of the file, without modification,
 *    this list of conditions, and the following disclaimer.
 * 2. Redistributions in binary form must reproduce the above copyright
 *    notice, this list of conditions and the following disclaimer in the
 *    documentation and/or other materials provided with the distribution.
 *
 * THIS SOFTWARE IS PROVIDED BY THE AUTHOR AND CONTRIBUTORS ``AS IS'' AND
 * ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE
 * IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE
 * ARE DISCLAIMED. IN NO EVENT SHALL THE AUTHOR OR CONTRIBUTORS BE LIABLE FOR
 * ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL
 * DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS
 * OR SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION)
 * HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT
 * LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY
 * OUT OF THE USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF
 * SUCH DAMAGE.
 */

//! String and search rules for the fileinfo magic database.

const VALUE_CAPACITY: usize = 128;
const COMPACT_SPACE: u32 = 1 << 0;
const OPTIONAL_SPACE: u32 = 1 << 1;
const IGNORE_LOWERCASE: u32 = 1 << 2;
const IGNORE_UPPERCASE: u32 = 1 << 3;
const FULL_WORD: u32 = 1 << 14;

fn is_space(byte: u8) -> bool {
    unsafe { libc::isspace(byte.into()) != 0 }
}

fn compare(pattern: &[u8], data: &[u8], flags: u32) -> i32 {
    if flags == 0 {
        return data
            .iter()
            .zip(pattern)
            .find_map(|(&actual, &expected)| {
                (actual != expected).then(|| i32::from(actual) - i32::from(expected))
            })
            .unwrap_or_else(|| i32::from(data.len() < pattern.len()));
    }

    let limit = if flags & (COMPACT_SPACE | OPTIONAL_SPACE) == 0 {
        data.len().min(pattern.len())
    } else {
        data.len()
    };
    let mut offset = 0;
    for (index, &expected) in pattern.iter().enumerate() {
        if offset >= limit {
            return 1;
        }
        let actual = data[offset];
        let difference = unsafe {
            if flags & IGNORE_LOWERCASE != 0 && libc::islower(expected.into()) != 0 {
                libc::tolower(actual.into()) - i32::from(expected)
            } else if flags & IGNORE_UPPERCASE != 0 && libc::isupper(expected.into()) != 0 {
                libc::toupper(actual.into()) - i32::from(expected)
            } else if flags & COMPACT_SPACE != 0 && is_space(expected) {
                if !is_space(actual) {
                    return 1;
                }
                offset += 1;
                if !pattern.get(index + 1).copied().is_some_and(is_space) {
                    offset += data[offset..limit]
                        .iter()
                        .take(2048)
                        .take_while(|&&byte| is_space(byte))
                        .count();
                }
                continue;
            } else if flags & OPTIONAL_SPACE != 0 && is_space(expected) {
                offset += data[offset..limit]
                    .iter()
                    .take_while(|&&byte| is_space(byte))
                    .count();
                continue;
            } else {
                i32::from(actual) - i32::from(expected)
            }
        };
        if difference != 0 {
            return difference;
        }
        offset += 1;
    }
    i32::from(
        flags & FULL_WORD != 0
            && data
                .get(offset)
                .is_some_and(|&byte| byte != 0 && !is_space(byte)),
    )
}

fn uses_locale(flags: u32) -> bool {
    flags & (COMPACT_SPACE | OPTIONAL_SPACE | IGNORE_LOWERCASE | IGNORE_UPPERCASE | FULL_WORD) != 0
}

/// # Safety
/// Pattern must point to the rule's 128-byte value field. Data must point
/// to `data_len` readable bytes.
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn php_rs_magic_compare_string(
    pattern: *const u8,
    pattern_len: usize,
    data: *const u8,
    data_len: usize,
    flags: u32,
) -> u64 {
    if pattern_len > VALUE_CAPACITY {
        return 1;
    }
    let pattern = unsafe { std::slice::from_raw_parts(pattern, pattern_len) };
    let data = unsafe { std::slice::from_raw_parts(data, data_len) };
    let _locale = uses_locale(flags).then(super::super::locale::locale_lock);
    compare(pattern, data, flags) as u64
}

/// # Safety
/// Pattern and data must point to readable buffers of their respective lengths.
/// The output offset must point to one writable word disjoint from both buffers.
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn php_rs_magic_search(
    pattern: *const u8,
    pattern_len: usize,
    data: *const u8,
    data_len: usize,
    range: usize,
    flags: u32,
    match_offset: *mut usize,
) -> u64 {
    let Some(last) = data_len.checked_sub(pattern_len) else {
        return 1;
    };
    let pattern = unsafe { std::slice::from_raw_parts(pattern, pattern_len) };
    let data = unsafe { std::slice::from_raw_parts(data, data_len) };
    if flags == 0 && !pattern.is_empty() {
        // PHP's byte search includes a candidate starting exactly at range.
        let last = if range == 0 { last } else { last.min(range) };
        let Some(offset) = data[..last + pattern_len]
            .windows(pattern_len)
            .position(|window| window == pattern)
        else {
            return 1;
        };
        unsafe { match_offset.write(offset) };
        return 0;
    }

    let end = if range == 0 {
        last + 1
    } else {
        range.min(last + 1)
    };
    let _locale = uses_locale(flags).then(super::super::locale::locale_lock);
    let mut difference = 1;
    for offset in 0..end {
        difference = compare(pattern, &data[offset..], flags);
        if difference == 0 {
            unsafe { match_offset.write(offset) };
            return 0;
        }
    }
    // If the rule exhausted its range, libmagic compares the last mismatch.
    if range != 0 && end == range {
        difference as u64
    } else {
        1
    }
}

/// # Safety
/// Value must point to one initialized and writable rule value.
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn php_rs_magic_signextend(kind: u8, value: *mut u64) -> i32 {
    let input = unsafe { value.read() };
    // The v19 type tags are shared with libmagic/file.h. DOS date/time
    // operands use 32-bit sign extension even though the data reads 16 bits.
    let extended = match kind {
        1 => input as i8 as i64 as u64,
        2 | 7 | 10 => input as i16 as i64 as u64,
        4 | 6 | 8 | 9 | 11 | 12 | 14..=16 | 21..=23 | 33..=35 | 53..=58 => {
            input as i32 as i64 as u64
        }
        3 | 5 | 13 | 17..=20 | 24..=32 | 36..=38 | 41..=52 | 59 => return 1,
        _ => return 0,
    };
    unsafe { value.write(extended) };
    1
}

#[unsafe(no_mangle)]
pub(super) extern "C" fn php_rs_magic_compare_integer(
    actual: u64,
    expected: u64,
    relation: u8,
    unsigned: i32,
) -> i32 {
    i32::from(match relation {
        b'x' => true,
        b'!' => actual != expected,
        b'=' => actual == expected,
        b'>' if unsigned != 0 => actual > expected,
        b'<' if unsigned != 0 => actual < expected,
        b'>' => (actual as i64) > (expected as i64),
        b'<' => (actual as i64) < (expected as i64),
        b'&' => actual & expected == expected,
        b'^' => actual & expected != expected,
        _ => return -1,
    })
}

#[unsafe(no_mangle)]
pub(super) extern "C" fn php_rs_magic_compare_float(
    actual: f64,
    expected: f64,
    relation: u8,
) -> i32 {
    i32::from(match relation {
        b'x' => true,
        b'!' => actual != expected,
        b'=' => actual == expected,
        b'>' => actual > expected,
        b'<' => actual < expected,
        _ => return -1,
    })
}

use std::ffi::c_int;
use std::ptr;

use super::{evaluator::Rule, magic_set, offset::Search};

unsafe extern "C" {
    pub(super) fn php_rs_magic_check_fields(
        ms: *mut magic_set,
        value: *mut *mut [u8; 128],
        search: *mut *mut Search,
    );
    fn php_rs_magic_check_error(ms: *mut magic_set, rule: *mut Rule, reason: c_int);
    fn php_rs_magic_check_debug(
        ms: *mut magic_set,
        rule: *mut Rule,
        actual: u64,
        expected: u64,
        matched: c_int,
    );
    fn php_rs_magic_der_debug();
}

fn native_u16(bytes: &[u8]) -> u16 {
    u16::from_ne_bytes([bytes[0], bytes[1]])
}

fn native_u32(bytes: &[u8]) -> u32 {
    u32::from_ne_bytes(bytes[..4].try_into().unwrap())
}

fn native_u64(bytes: &[u8]) -> u64 {
    u64::from_ne_bytes(bytes[..8].try_into().unwrap())
}

/// The rule and magic state must be valid and exclusively accessible.
pub(super) unsafe fn check_rule(ms: *mut magic_set, rule: *mut Rule, flags: c_int) -> c_int {
    let mut value = ptr::null_mut();
    let mut search = ptr::null_mut();
    unsafe { php_rs_magic_check_fields(ms, &raw mut value, &raw mut search) };
    let kind = unsafe { (*rule).kind };
    let relation = unsafe { (*rule).relation };
    let unsigned = unsafe { (*rule).flags } & 0x08 != 0;
    let operands = unsafe { &(*rule).operands };
    let mask_flags = native_u32(&operands[4..]);
    let operand = &operands[8..];
    let pattern_len = usize::from(unsafe { (*rule).value_len });
    let expected = native_u64(operand);
    let (mut actual, expected) = match kind {
        1 => (u64::from(unsafe { (*value)[0] }), expected),
        2 | 7 | 10 | 53..=58 => (u64::from(native_u16(unsafe { &*value })), expected),
        4 | 6 | 8 | 9 | 11 | 12 | 14..=16 | 21..=23 => {
            (u64::from(native_u32(unsafe { &*value })), expected)
        }
        24..=32 | 42..=44 | 50 => (native_u64(unsafe { &*value }), expected),
        33..=38 => {
            let (actual, expected, reason) = if kind <= 35 {
                (
                    f64::from(f32::from_bits(native_u32(unsafe { &*value }))),
                    f64::from(f32::from_bits(native_u32(operand))),
                    1,
                )
            } else {
                (
                    f64::from_bits(native_u64(unsafe { &*value })),
                    f64::from_bits(expected),
                    2,
                )
            };
            let matched = php_rs_magic_compare_float(actual, expected, relation);
            if matched < 0 {
                unsafe { php_rs_magic_check_error(ms, rule, reason) };
            }
            return matched;
        }
        3 | 47 => (0, 0),
        5 | 13 | 18 | 19 | 59 => {
            let modifiers = if matches!(kind, 18 | 19) {
                0
            } else {
                mask_flags
            };
            let difference = unsafe {
                php_rs_magic_compare_string(
                    operand.as_ptr(),
                    pattern_len,
                    value.cast(),
                    VALUE_CAPACITY,
                    modifiers,
                )
            };
            (difference, 0)
        }
        20 => {
            let search = unsafe { &mut *search };
            if search.start.is_null() {
                return 0;
            }
            let mut index = 0;
            let range = native_u32(operands) as usize;
            let difference = unsafe {
                php_rs_magic_search(
                    operand.as_ptr(),
                    pattern_len.min(VALUE_CAPACITY),
                    search.start,
                    search.len,
                    range,
                    mask_flags,
                    &raw mut index,
                )
            };
            if difference == 0 {
                search.offset = search.offset.wrapping_add(index);
                search.match_len = search.len - index;
            }
            (difference, 0)
        }
        17 => {
            let search = unsafe { &mut *search };
            let input = if search.len == 0 || search.start.is_null() {
                &[]
            } else {
                unsafe { std::slice::from_raw_parts(search.start, search.len) }
            };
            let Some(pattern) = operand.get(..pattern_len) else {
                return -1;
            };
            match super::regex::find(pattern, input, mask_flags & 0x0c != 0) {
                Ok(Some((index, length))) => {
                    search.start = search.start.wrapping_add(index);
                    search.offset = search.offset.wrapping_add(index);
                    search.match_len = length;
                    (0, 0)
                }
                Ok(None) => (1, 0),
                Err(()) => return -1,
            }
        }
        46 => return c_int::from(native_u64(unsafe { &*value }) != 0),
        41 | 45 => return 1,
        48 => {
            let search = unsafe { &*search };
            let status = unsafe {
                super::der::php_rs_magic_der_match(
                    search.start,
                    search.len,
                    operand.as_ptr().cast(),
                    value,
                )
            };
            if status < 0 && flags & 1 != 0 {
                unsafe { php_rs_magic_der_debug() };
            }
            return status.max(0);
        }
        49 => {
            let difference = unsafe { libc::memcmp(operand.as_ptr().cast(), value.cast(), 16) };
            (difference as u64, 0)
        }
        _ => {
            unsafe { php_rs_magic_check_error(ms, rule, 0) };
            return -1;
        }
    };
    if !unsigned {
        // Every tag reaching this comparison is supported by sign extension.
        unsafe { php_rs_magic_signextend(kind, &raw mut actual) };
    }
    let matched = php_rs_magic_compare_integer(actual, expected, relation, c_int::from(unsigned));
    if matched < 0 {
        unsafe { php_rs_magic_check_error(ms, rule, 3) };
    } else if flags & 1 != 0 {
        unsafe { php_rs_magic_check_debug(ms, rule, actual, expected, matched) };
    }
    matched
}
