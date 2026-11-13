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

//! Formatting for libmagic's rule operands.

use std::ffi::{CStr, c_char, c_int};
use std::io::Write;
use std::ptr;

use super::magic_set;

const LOCAL: c_int = 1;
const WINDOWS: c_int = 2;
const LITTLE_ENDIAN_VARINT: c_int = 52;
const RAW: c_int = 0x100;

unsafe extern "C" {
    fn tzset();
}

// Output buffers follow snprintf's truncation and NUL termination.
pub(super) unsafe fn write_bytes(
    buffer: *mut c_char,
    capacity: usize,
    bytes: &[u8],
) -> *mut c_char {
    if capacity != 0 {
        let len = bytes.len().min(capacity - 1);
        unsafe {
            ptr::copy_nonoverlapping(bytes.as_ptr(), buffer.cast(), len);
            buffer.add(len).write(0);
        }
    }
    buffer
}

/// # Safety
/// Buffer must point to capacity writable bytes. Input must point to the
/// rule's initialized 128-byte value, disjoint from the output.
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn file_fmtvarint(
    buffer: *mut c_char,
    capacity: usize,
    input: *const u8,
    kind: c_int,
) -> *mut c_char {
    let value = unsafe {
        super::database::php_rs_magic_decode_varint(
            input,
            128,
            i32::from(kind == LITTLE_ENDIAN_VARINT),
        )
    } as i64;
    let mut bytes = [0; 20];
    let capacity_written = bytes.len();
    let mut output = bytes.as_mut_slice();
    let _ = write!(output, "{value}");
    let len = capacity_written - output.len();
    unsafe { write_bytes(buffer, capacity, &bytes[..len]) }
}

/// # Safety
/// Buffer must point to capacity writable bytes.
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn file_fmtdatetime(
    buffer: *mut c_char,
    capacity: usize,
    value: u64,
    flags: c_int,
) -> *mut c_char {
    let time = if flags & WINDOWS != 0 {
        super::cdf_time::php_rs_cdf_timestamp_seconds(value as i64)
    } else {
        value as libc::time_t
    };
    let max = if size_of::<libc::time_t>() > 4 {
        0x3aff_f487_cf_i64
    } else {
        i64::from(i32::MAX)
    };
    if i128::from(time) <= i128::from(max) {
        let mut tm = std::mem::MaybeUninit::uninit();
        let date = if flags & LOCAL != 0 {
            unsafe { tzset() };
            unsafe { libc::localtime_r(&time, tm.as_mut_ptr()) }
        } else {
            unsafe { libc::gmtime_r(&time, tm.as_mut_ptr()) }
        };
        let mut formatted = [0; 128];
        if !date.is_null() && !unsafe { libc::asctime_r(date, formatted.as_mut_ptr()) }.is_null() {
            let text = unsafe { CStr::from_ptr(formatted.as_ptr()) }.to_bytes();
            let text = text.split(|&byte| byte == b'\n').next().unwrap_or_default();
            return unsafe { write_bytes(buffer, capacity, text) };
        }
    }
    unsafe { write_bytes(buffer, capacity, b"*Invalid datetime*") }
}

unsafe fn format_calendar(
    buffer: *mut c_char,
    capacity: usize,
    tm: &libc::tm,
    format: &CStr,
    fallback: &[u8],
) -> *mut c_char {
    if capacity != 0 {
        let _locale = super::super::locale::locale_lock();
        if unsafe { libc::strftime(buffer, capacity, format.as_ptr(), tm) } == 0 {
            unsafe { write_bytes(buffer, capacity, fallback) };
        }
    }
    buffer
}

/// # Safety
/// Buffer must point to capacity writable bytes.
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn file_fmtdate(
    buffer: *mut c_char,
    capacity: usize,
    value: u16,
) -> *mut c_char {
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    tm.tm_mday = i32::from(value & 31);
    tm.tm_mon = i32::from((value >> 5) & 15) - 1;
    tm.tm_year = i32::from(value >> 9) + 80;
    unsafe { format_calendar(buffer, capacity, &tm, c"%a, %b %d %Y", b"*Invalid date*") }
}

/// # Safety
/// Buffer must point to capacity writable bytes.
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn file_fmttime(
    buffer: *mut c_char,
    capacity: usize,
    value: u16,
) -> *mut c_char {
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    tm.tm_sec = i32::from(value & 31) * 2;
    tm.tm_min = i32::from((value >> 5) & 63);
    tm.tm_hour = i32::from(value >> 11);
    unsafe { format_calendar(buffer, capacity, &tm, c"%T", b"*Invalid time*") }
}

/// # Safety
/// The magic set must be live. Input must point to len readable bytes and
/// output to capacity writable bytes. Both buffers must be disjoint.
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn file_printable(
    ms: *mut magic_set,
    buffer: *mut c_char,
    capacity: usize,
    input: *const u8,
    len: usize,
) -> *mut c_char {
    if capacity == 0 {
        return buffer;
    }
    let raw = unsafe { super::magic_getflags(ms) } & RAW != 0;
    let _locale = (!raw).then(super::super::locale::locale_lock);
    let mut written = 0;
    for i in 0..len {
        if written == capacity - 1 {
            break;
        }
        let byte = unsafe { input.add(i).read() };
        if byte == 0 {
            break;
        }
        if raw || unsafe { libc::isprint(byte.into()) } != 0 {
            unsafe { buffer.add(written).write(byte as c_char) };
            written += 1;
        } else {
            if capacity - written < 5 {
                break;
            }
            let escaped = [
                b'\\',
                b'0' + (byte >> 6),
                b'0' + ((byte >> 3) & 7),
                b'0' + (byte & 7),
            ];
            unsafe { ptr::copy_nonoverlapping(escaped.as_ptr(), buffer.add(written).cast(), 4) };
            written += 4;
        }
    }
    unsafe { buffer.add(written).write(0) };
    buffer
}

// libmagic uses %[-0-9.]*s to select a string operand for numeric rules.
fn string_format(format: &[u8]) -> bool {
    format.split(|&byte| byte == b'%').skip(1).any(|part| {
        part.iter()
            .copied()
            .find(|byte| !byte.is_ascii_digit() && !matches!(byte, b'-' | b'.'))
            == Some(b's')
    })
}

fn before_nul(bytes: &[u8]) -> &[u8] {
    bytes.split(|&byte| byte == 0).next().unwrap_or_default()
}

fn expand(mut input: &[u8], executable: bool, output: &mut [u8]) -> Option<()> {
    let mut output = output.split_last_mut()?.1;
    while let Some(start) = input.windows(2).position(|pair| pair == b"${") {
        let (literal, rest) = input.split_at(start);
        output.write_all(literal).ok()?;
        let rest = rest[2..].strip_prefix(b"x?")?;
        let colon = rest.iter().position(|&byte| byte == b':')?;
        let after_colon = &rest[colon + 1..];
        let close = after_colon.iter().position(|&byte| byte == b'}')?;
        let replacement = if executable {
            &rest[..colon]
        } else {
            &after_colon[..close]
        };
        output.write_all(replacement).ok()?;
        input = &after_colon[close + 1..];
    }
    // Reserve one byte for the terminator, including when output is full.
    output.write_all(input).ok()
}

unsafe extern "C" {
    fn php_rs_magic_is_executable(ms: *const magic_set) -> c_int;
}

pub(super) unsafe fn print_separator(ms: *mut magic_set, first_line: c_int) -> c_int {
    if first_line != 0 {
        0
    } else {
        unsafe { super::detectors::file_separator(ms) }
    }
}

pub(super) unsafe fn annotation(
    ms: *mut magic_set,
    rule: &super::evaluator::Rule,
    flags: c_int,
    first_line: c_int,
) -> c_int {
    use super::detectors::{APPLE, EXTENSION, MIME_TYPE, file_printf};

    let mut formatted = [0u8; 128];
    let text = if flags & APPLE != 0 && rule.apple[0] != 0 {
        before_nul(&rule.apple)
    } else if flags & EXTENSION != 0 && rule.extension[0] != 0 {
        before_nul(&rule.extension)
    } else if flags & MIME_TYPE != 0 && rule.mime[0] != 0 {
        let mime = before_nul(&rule.mime);
        let executable = unsafe { php_rs_magic_is_executable(ms) } != 0;
        if expand(mime, executable, &mut formatted).is_none() {
            mime
        } else {
            before_nul(&formatted)
        }
    } else {
        return 0;
    };
    // Copy the selected bytes into a terminated string for the shared writer.
    let mut text_buffer = [0u8; 129];
    text_buffer[..text.len()].copy_from_slice(text);
    if unsafe { print_separator(ms, first_line) } == -1
        || unsafe { file_printf(ms, c"%s".as_ptr(), text_buffer.as_ptr().cast::<c_char>()) } == -1
    {
        -1
    } else {
        1
    }
}

use super::{detectors::file_printf, evaluator::Rule, matching::php_rs_magic_check_fields};

unsafe extern "C" {
    fn php_rs_magic_description_error(ms: *mut magic_set, kind: u8);
    fn file_fmtnum(
        buffer: *mut c_char,
        capacity: usize,
        input: *const c_char,
        base: c_int,
    ) -> *const c_char;
    fn file_pstring_length_size(ms: *mut magic_set, rule: *const Rule) -> usize;
    fn file_print_guid(buffer: *mut c_char, capacity: usize, guid: *const u64) -> c_int;
    fn file_oomem(ms: *mut magic_set, len: usize);
}

fn terminated<const N: usize>(bytes: &[u8]) -> [u8; N] {
    let mut output = [0; N];
    let count = bytes.len().min(N - 1);
    output[..count].copy_from_slice(&bytes[..count]);
    output
}

fn trim_space(bytes: &[u8]) -> (usize, usize) {
    let _locale = super::super::locale::locale_lock();
    let space = |byte: u8| unsafe { libc::isspace(byte.into()) != 0 };
    let first = bytes
        .iter()
        .position(|&byte| !space(byte))
        .unwrap_or(bytes.len());
    let last = bytes
        .iter()
        .rposition(|&byte| !space(byte))
        .map_or(first, |i| i + 1);
    (first, last)
}

/// The magic state and rule must remain valid during formatting.
pub(super) unsafe fn description(ms: *mut magic_set, rule: *mut Rule) -> c_int {
    let entry = unsafe { &*rule };
    let original = terminated::<65>(before_nul(&entry.description));
    if matches!(entry.kind, 3 | 47) {
        return unsafe { file_printf(ms, c"%s".as_ptr(), original.as_ptr().cast::<c_char>()) };
    }
    if matches!(entry.kind, 41 | 45 | 46) {
        return 0;
    }

    let mut expanded = [0; 65];
    let executable = unsafe { php_rs_magic_is_executable(ms) } != 0;
    let format = if expand(before_nul(&original), executable, &mut expanded).is_some() {
        expanded.as_ptr().cast::<c_char>()
    } else {
        original.as_ptr().cast::<c_char>()
    };
    let mut value = ptr::null_mut();
    let mut search = ptr::null_mut();
    unsafe { php_rs_magic_check_fields(ms, &raw mut value, &raw mut search) };
    let bytes = unsafe { &mut *value };
    let modifiers = u32::from_ne_bytes(entry.operands[4..8].try_into().unwrap());
    let operand = &entry.operands[8..];
    let mut text = [0 as c_char; 512];
    let output = text.as_mut_ptr();

    let integer_width = match entry.kind {
        1 => 1,
        2 | 7 | 10 => 2,
        4 | 8 | 11 | 23 => 4,
        24..=26 | 50 => 8,
        _ => 0,
    };
    if integer_width != 0 {
        let unsigned = entry.flags & 0x08 != 0;
        let integer = match integer_width {
            1 if unsigned => i64::from(bytes[0]),
            1 => i64::from(bytes[0] as i8),
            2 if unsigned => i64::from(u16::from_ne_bytes(bytes[..2].try_into().unwrap())),
            2 => i64::from(i16::from_ne_bytes(bytes[..2].try_into().unwrap())),
            4 if unsigned => i64::from(u32::from_ne_bytes(bytes[..4].try_into().unwrap())),
            4 => i64::from(i32::from_ne_bytes(bytes[..4].try_into().unwrap())),
            _ => i64::from_ne_bytes(bytes[..8].try_into().unwrap()),
        };
        return unsafe {
            match string_format(std::ffi::CStr::from_ptr(format).to_bytes()) {
                true => {
                    let mut buffer = [0u8; 21];
                    let mut writer = buffer.as_mut_slice();
                    if unsigned {
                        let _ = write!(writer, "{}", integer as u64);
                    } else {
                        let _ = write!(writer, "{integer}");
                    }
                    file_printf(ms, format, buffer.as_ptr().cast::<c_char>())
                }
                _ if integer_width == 8 && unsigned => file_printf(ms, format, integer as u64),
                _ if integer_width == 8 => file_printf(ms, format, integer),
                _ if unsigned => file_printf(ms, format, integer as u32),
                _ => file_printf(ms, format, integer as c_int),
            }
        };
    }

    match entry.kind {
        5 | 13 | 18 | 19 | 48 => {
            let string = if entry.kind != 48 && matches!(entry.relation, b'=' | b'!') {
                operand
            } else if entry.kind == 48 {
                bytes.as_slice()
            } else {
                let mut end = before_nul(bytes).len();
                if operand[0] == 0
                    && let Some(line) = bytes[..end]
                        .iter()
                        .position(|byte| matches!(byte, b'\r' | b'\n'))
                {
                    bytes[line] = 0;
                    end = line;
                }
                if modifiers & (1 << 13) != 0 {
                    let (first, last) = trim_space(&bytes[..end]);
                    if last < end {
                        bytes[last] = 0;
                    }
                    &bytes[first..last]
                } else {
                    &bytes[..end]
                }
            };
            unsafe { file_printable(ms, output, text.len(), string.as_ptr(), string.len()) };
        }
        6 | 9 | 12 | 21 | 14..=16 | 22 | 27..=32 | 42..=44 => {
            let (timestamp, flags) = match entry.kind {
                6 | 9 | 12 | 21 => (
                    u64::from(u32::from_ne_bytes(bytes[..4].try_into().unwrap())),
                    0,
                ),
                14..=16 | 22 => (
                    u64::from(u32::from_ne_bytes(bytes[..4].try_into().unwrap())),
                    LOCAL,
                ),
                27..=29 => (u64::from_ne_bytes(bytes[..8].try_into().unwrap()), 0),
                30..=32 => (u64::from_ne_bytes(bytes[..8].try_into().unwrap()), LOCAL),
                _ => (u64::from_ne_bytes(bytes[..8].try_into().unwrap()), WINDOWS),
            };
            unsafe { file_fmtdatetime(output, 26, timestamp, flags) };
        }
        33..=38 => {
            let number = if entry.kind <= 35 {
                f64::from(f32::from_ne_bytes(bytes[..4].try_into().unwrap()))
            } else {
                f64::from_ne_bytes(bytes[..8].try_into().unwrap())
            };
            return unsafe {
                match string_format(std::ffi::CStr::from_ptr(format).to_bytes()) {
                    true => {
                        libc::snprintf(output, 128, c"%g".as_ptr(), number);
                        file_printf(ms, format, output)
                    }
                    false => file_printf(ms, format, number),
                }
            };
        }
        17 | 20 => {
            let search = unsafe { &*search };
            if search.start.is_null() {
                unsafe { file_oomem(ms, search.match_len) };
                return -1;
            }
            let data =
                before_nul(unsafe { std::slice::from_raw_parts(search.start, search.match_len) });
            let data = if modifiers & (1 << 13) != 0 {
                let (first, last) = trim_space(data);
                &data[first..last]
            } else {
                data
            };
            unsafe { file_printable(ms, output, text.len(), data.as_ptr(), data.len()) };
        }
        49 => {
            let guid = [
                u64::from_ne_bytes(bytes[..8].try_into().unwrap()),
                u64::from_ne_bytes(bytes[8..16].try_into().unwrap()),
            ];
            unsafe { file_print_guid(output, 128, guid.as_ptr()) };
        }
        53..=55 => {
            let date = u16::from_ne_bytes(bytes[..2].try_into().unwrap());
            unsafe { file_fmtdate(output, 26, date) };
        }
        56..=58 => {
            let time = u16::from_ne_bytes(bytes[..2].try_into().unwrap());
            unsafe { file_fmttime(output, 26, time) };
        }
        59 => {
            let number = terminated::<129>(before_nul(operand));
            unsafe { file_fmtnum(output, 128, number.as_ptr().cast(), 8) };
        }
        _ => {
            unsafe { php_rs_magic_description_error(ms, entry.kind) };
            return -1;
        }
    }
    let result = unsafe { file_printf(ms, format, output) };
    if result != -1
        && entry.kind == 13
        && !matches!(entry.relation, b'=' | b'!')
        && unsafe { file_pstring_length_size(ms, rule) } == libc::c_ulong::MAX as usize
    {
        return -1;
    }
    result
}
