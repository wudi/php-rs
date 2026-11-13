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

//! Indirect offsets in v19 fileinfo rules.

use std::ffi::c_int;

const SIGNED: u8 = 0x20;
const INVERT: u8 = 0x40;
const INDIRECT: u8 = 0x80;
const OCTAL: u8 = 59;

fn width(kind: u8) -> Option<usize> {
    Some(match kind {
        1 => 1,
        2 | 7 | 10 => 2,
        4 | 8 | 11 | 23 | 39 | 40 => 4,
        25 | 26 => 8,
        _ => return None,
    })
}

fn read_number(bytes: &[u8], kind: u8, signed: bool, primary: bool) -> Option<i64> {
    let width = width(kind)?;
    let bytes = bytes.get(..width)?;
    let value = match (kind, bytes) {
        (1, &[a]) => u64::from(a),
        (2, &[a, b]) => u64::from(u16::from_ne_bytes([a, b])),
        (7, &[a, b]) => u64::from(u16::from_be_bytes([a, b])),
        (10, &[a, b]) => u64::from(u16::from_le_bytes([a, b])),
        (4, &[a, b, c, d]) => u64::from(u32::from_ne_bytes([a, b, c, d])),
        (8 | 39, &[a, b, c, d]) => u64::from(u32::from_be_bytes([a, b, c, d])),
        (11 | 40, &[a, b, c, d]) => u64::from(u32::from_le_bytes([a, b, c, d])),
        (23, &[a, b, c, d]) => u64::from(u32::from_be_bytes([b, a, d, c])),
        (25, _) => u64::from_le_bytes(bytes.try_into().ok()?),
        (26, _) => u64::from_be_bytes(bytes.try_into().ok()?),
        _ => return None,
    };
    // ID3's secondary operand uses ordinary endian decoding.
    let value = if primary && matches!(kind, 39 | 40) {
        (0..4).fold(0, |decoded, index| {
            decoded | (((value >> (index * 8)) & 0x7f) << (index * 7))
        })
    } else {
        value
    };
    if signed {
        let shift = 64 - width * 8;
        Some(((value << shift) as i64) >> shift)
    } else {
        Some(value as i64)
    }
}

fn calculate(lhs: i64, operand: i64, op: u8) -> Option<u32> {
    let range = i64::from(i32::MIN) + 1..i64::from(u32::MAX);
    if !range.contains(&lhs) || !range.contains(&operand) {
        return None;
    }
    let mut value = if operand == 0 {
        lhs
    } else {
        match op & 7 {
            0 => lhs & operand,
            1 => lhs | operand,
            2 => lhs ^ operand,
            3 => lhs + operand,
            4 => lhs - operand,
            5 => lhs.checked_mul(operand)?,
            6 => lhs / operand,
            _ => lhs % operand,
        }
    };
    if op & INVERT != 0 {
        value = !value;
    }
    (value < i64::from(u32::MAX)).then_some(value as u32)
}

fn indirect_offset(
    data: &[u8],
    snapshot: &[u8; 128],
    offset: u32,
    kind: u8,
    op: u8,
    operand: i32,
    pattern_len: u8,
) -> Option<u32> {
    let remaining = data.get(offset as usize..)?.len();
    let signed = op & SIGNED != 0;
    let mut operand = i64::from(operand);
    let lhs = if kind == OCTAL {
        if remaining < usize::from(pattern_len) {
            return None;
        }
        // Libmagic parses the copied rule value with strtoull. Supply an
        // explicit terminator even when the snapshot filled the whole union.
        let mut octal = [0u8; 129];
        octal[..128].copy_from_slice(snapshot);
        let _locale = super::super::locale::locale_lock();
        let value = unsafe { libc::strtoull(octal.as_ptr().cast(), std::ptr::null_mut(), 8) };
        let value = value as i64;
        if op & INDIRECT != 0 {
            operand = value;
        }
        value
    } else {
        if remaining < width(kind)? {
            return None;
        }
        if op & INDIRECT != 0 {
            let index = usize::try_from(i64::from(offset) + operand).ok()?;
            operand = read_number(data.get(index..)?, kind, signed, false)?;
        }
        read_number(snapshot, kind, signed, true)?
    };
    calculate(lhs, operand, op)
}

/// # Safety
/// Nonempty input must contain `len` readable bytes. Snapshot must point
/// to the initialized 128-byte rule value. Result must be writable and
/// disjoint from both buffers.
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn php_rs_magic_indirect_offset(
    data: *const u8,
    len: usize,
    snapshot: *const [u8; 128],
    offset: u32,
    kind: u8,
    op: u8,
    operand: i32,
    pattern_len: u8,
    result: *mut u32,
) -> c_int {
    let data = if len == 0 {
        &[]
    } else {
        unsafe { std::slice::from_raw_parts(data, len) }
    };
    let snapshot = unsafe { &*snapshot };
    let Some(offset) = indirect_offset(data, snapshot, offset, kind, op, operand, pattern_len)
    else {
        return 0;
    };
    unsafe { result.write(offset) };
    1
}

/// # Safety
/// The rule and value must point to live storage. Nonempty DER search data
/// must be readable, and the offset pointers must be writable and disjoint
/// from the rule, value and search data. Previous may be null.
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn php_rs_magic_continuation_offset(
    rule: *const super::evaluator::Rule,
    len: usize,
    base: usize,
    current: u32,
    value: *mut [u8; 128],
    search: *const u8,
    search_len: usize,
    search_offset: usize,
    match_len: usize,
    previous: *mut i32,
    result: *mut i32,
) -> c_int {
    let rule = unsafe { &*rule };
    let string_flags = u32::from_ne_bytes(rule.operands[4..8].try_into().unwrap());
    let advance = |width| current.wrapping_add(width) as i32;
    let end = match rule.kind {
        1 => advance(1),
        2 | 7 | 10 | 53..=58 => advance(2),
        4 | 6 | 8 | 9 | 11 | 12 | 14..=16 | 21..=23 | 33..=35 => advance(4),
        24..=32 | 36..=38 => advance(8),
        5 | 13 | 18 | 19 | OCTAL => {
            if matches!(rule.relation, b'=' | b'!') {
                advance(u32::from(rule.value_len))
            } else {
                let value = unsafe { &mut *value };
                let mut length = value
                    .iter()
                    .position(|&byte| byte == 0)
                    .unwrap_or(value.len());
                if rule.operands[8] == 0
                    && let Some(index) = value[..length]
                        .iter()
                        .position(|&byte| matches!(byte, b'\r' | b'\n'))
                {
                    value[index] = 0;
                    length = index;
                }
                if rule.kind == 13 {
                    let width =
                        super::database::php_rs_magic_pstring_length_size(string_flags & 0xf80);
                    if width == 0 {
                        return -1;
                    }
                    length += width;
                }
                advance(length as u32)
            }
        }
        17 | 20 => {
            let consumed = if string_flags & 0x10 != 0 {
                0
            } else if rule.kind == 17 {
                match_len
            } else {
                usize::from(rule.value_len)
            };
            search_offset.wrapping_add(consumed).wrapping_sub(base) as i32
        }
        3 | 41 | 46 | 47 | 50 => current as i32,
        48 => {
            let (mut header, mut length) = (0, 0);
            let parsed = unsafe {
                super::der::php_rs_magic_der_span(
                    search,
                    search_len,
                    &raw mut header,
                    &raw mut length,
                )
            } != 0;
            let start =
                (current.wrapping_add(rule.offset as u32) as usize).wrapping_add(header as usize);
            let next = start.wrapping_add(length as usize);
            let end = start as i32;
            if !parsed || (!previous.is_null() && next > len) {
                unsafe { result.write(0) };
                return 0;
            }
            if !previous.is_null() {
                unsafe { previous.write(next as i32) };
            }
            if end as usize > len {
                unsafe { result.write(0) };
                return 0;
            }
            end
        }
        49 => advance(16),
        _ => 0,
    };
    if end as usize > len {
        return -1;
    }
    unsafe { result.write(end) };
    1
}

/// Shared with the C rule evaluator. The search range borrows the input.
#[repr(C)]
pub(super) struct Search {
    pub(super) start: *const u8,
    pub(super) len: usize,
    pub(super) offset: usize,
    pub(super) match_len: usize,
}

const REGEX_LINE_COUNT: u32 = 1 << 11;

fn regex_region(data: &[u8], range: usize, by_line: bool, limit: usize) -> usize {
    let requested = if by_line {
        range.wrapping_mul(80)
    } else {
        range
    };
    let limit = if requested == 0 {
        limit
    } else {
        limit.min(requested)
    };
    let data = &data[..data.len().min(limit)];
    if !by_line || range == 0 {
        return data.len();
    }

    // The original scan prefers LF, falling back to CR only when no LF
    // remains. Its endpoint includes LF unless it is the last byte.
    let mut start = 0;
    for line in 0..range {
        let rest = &data[start..];
        let Some(relative) = rest
            .iter()
            .position(|&byte| byte == b'\n')
            .or_else(|| rest.iter().position(|&byte| byte == b'\r'))
        else {
            return data.len();
        };
        let mut end = start + relative;
        if data[end] == b'\n' && end + 1 < data.len() {
            end += 1;
        }
        start = end + 1;
        if line == range - 1 {
            return end;
        }
        if start >= data.len() {
            return data.len();
        }
    }
    data.len()
}

/// # Safety
/// Search and value must point to writable rule state disjoint from the
/// input. Nonempty input must point to readable bytes and must outlive
/// subsequent searches. The 128-byte value must be initialized for string16.
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn php_rs_magic_copy_input(
    search: *mut Search,
    value: *mut [u8; 128],
    kind: u8,
    indirect: c_int,
    input: *const u8,
    len: usize,
    offset: u32,
    range: u32,
    flags: u32,
    regex_max: usize,
) {
    let offset = offset as usize;
    let range = range as usize;
    let data = if len == 0 {
        &[]
    } else {
        unsafe { std::slice::from_raw_parts(input, len) }
    };
    let mut copy_limit = 128;
    if indirect == 0 {
        match kind {
            20 | 48 => {
                let start = offset.min(len);
                unsafe {
                    (*search).start = input.wrapping_add(start);
                    (*search).len = len - start;
                    (*search).offset = start;
                }
                return;
            }
            17 => {
                let Some(rest) = data.get(offset..).filter(|_| !input.is_null()) else {
                    unsafe {
                        (*search).start = std::ptr::null();
                        (*search).len = 0;
                    }
                    return;
                };
                let len = regex_region(rest, range, flags & REGEX_LINE_COUNT != 0, regex_max);
                unsafe {
                    search.write(Search {
                        start: input.add(offset),
                        len,
                        offset,
                        match_len: 0,
                    })
                };
                return;
            }
            18 | 19 if offset < len => {
                super::database::copy_string16(&data[offset..], unsafe { &mut *value }, kind == 18);
                return;
            }
            5 | 13 if range != 0 => copy_limit = copy_limit.min(range),
            _ => {}
        }
    }

    let mut bytes = [0; 128];
    if kind == 50 {
        bytes[..8].copy_from_slice(&(offset as u64).to_ne_bytes());
    } else if let Some(rest) = data.get(offset..) {
        let count = copy_limit.min(rest.len());
        bytes[..count].copy_from_slice(&rest[..count]);
    }
    unsafe { value.write(bytes) };
}
