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

#![forbid(unsafe_code)]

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

pub(super) fn indirect_offset(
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
        let value = super::offset_native::parse_octal(snapshot);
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

/// Compute the next continuation offset without retaining any state borrows.
#[allow(
    clippy::too_many_arguments,
    reason = "The libmagic port keeps rule inputs and evaluation state explicit"
)]
pub(super) fn continuation_offset(
    rule: &super::evaluator::Rule,
    len: usize,
    base: usize,
    current: u32,
    value: &mut [u8; 128],
    search: &[u8],
    search_offset: usize,
    match_len: usize,
    previous: Option<&mut i32>,
    result: &mut i32,
) -> c_int {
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
                    let width = super::operand::pstring_width(string_flags & 0xf80);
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
            let Some((header, length)) = super::der::span(search) else {
                *result = 0;
                return 0;
            };
            let start =
                (current.wrapping_add(rule.offset as u32) as usize).wrapping_add(header as usize);
            let next = start.wrapping_add(length as usize);
            let end = start as i32;
            if previous.is_some() && next > len {
                *result = 0;
                return 0;
            }
            if let Some(previous) = previous {
                *previous = next as i32;
            }
            if end as usize > len {
                *result = 0;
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
    *result = end;
    1
}

/// Current-rule offsets into the evaluator's borrowed input. No input pointer
/// or input owner persists in the magic state. Consumers supply the current view.
#[derive(Default)]
pub(super) struct Search {
    start: Option<usize>,
    len: usize,
    pub(super) offset: usize,
    pub(super) match_len: usize,
}

impl Search {
    pub(super) fn region<'a>(&self, input: &'a [u8]) -> Option<&'a [u8]> {
        let start = self.start?;
        input.get(start..start.checked_add(self.len)?)
    }
    pub(super) fn matched<'a>(&self, input: &'a [u8]) -> Option<&'a [u8]> {
        let start = self.start?;
        input.get(start..start.checked_add(self.match_len)?)
    }
    pub(super) fn found_string(&mut self, index: usize) {
        self.offset = self.offset.wrapping_add(index);
        self.match_len = self.len - index;
    }
    pub(super) fn found_regex(&mut self, index: usize, length: usize) {
        self.start = self.start.and_then(|start| start.checked_add(index));
        self.offset = self.offset.wrapping_add(index);
        self.match_len = length;
    }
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

#[allow(
    clippy::too_many_arguments,
    reason = "The libmagic port keeps rule inputs and evaluation state explicit"
)]
pub(super) fn copy_input(
    search: &mut Search,
    value: &mut [u8; 128],
    kind: u8,
    indirect: c_int,
    input: Option<&[u8]>,
    offset: u32,
    range: u32,
    flags: u32,
    regex_max: usize,
) {
    let offset = offset as usize;
    let range = range as usize;
    let data = input.unwrap_or_default();
    let len = data.len();
    let mut copy_limit = 128;
    if indirect == 0 {
        match kind {
            20 | 48 => {
                let start = offset.min(len);
                search.start = input.map(|_| start);
                search.len = len - start;
                search.offset = start;
                return;
            }
            17 => {
                let Some(rest) = input.and_then(|data| data.get(offset..)) else {
                    search.start = None;
                    search.len = 0;
                    return;
                };
                let len = regex_region(rest, range, flags & REGEX_LINE_COUNT != 0, regex_max);
                *search = Search {
                    start: Some(offset),
                    len,
                    offset,
                    match_len: 0,
                };
                return;
            }
            18 | 19 if offset < len => {
                super::operand::copy_string16(&data[offset..], value, kind == 18);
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
    *value = bytes;
}

#[cfg(test)]
mod view_tests {
    use super::*;

    #[test]
    fn null_and_empty_inputs_have_distinct_search_state() {
        let mut search = Search::default();
        let mut value = [0; 128];
        search.offset = 9;
        search.match_len = 5;
        copy_input(&mut search, &mut value, 17, 0, None, 0, 0, 0, 8192);
        assert!(search.region(&[]).is_none());
        assert_eq!((search.offset, search.match_len), (9, 5));
        copy_input(&mut search, &mut value, 17, 0, Some(&[]), 0, 0, 0, 8192);
        assert_eq!(search.region(&[]), Some([].as_slice()));
        assert_eq!((search.offset, search.match_len), (0, 0));
        copy_input(&mut search, &mut value, 20, 0, None, 0, 0, 0, 8192);
        assert!(search.region(&[]).is_none());
    }

    #[test]
    fn regex_match_bounds_are_separate_from_the_original_region_length() {
        let data = b"xxABCtail";
        let mut search = Search::default();
        let mut value = [0; 128];
        copy_input(&mut search, &mut value, 17, 0, Some(data), 0, 0, 0, 8192);
        assert_eq!(search.region(data), Some(data.as_slice()));
        search.found_regex(2, 3);
        assert_eq!(search.len, data.len());
        assert_eq!(search.matched(data), Some(b"ABC".as_slice()));
        assert!(search.region(data).is_none());
        assert!(search.matched(b"new").is_none());
        copy_input(
            &mut search,
            &mut value,
            48,
            0,
            Some(b"\x02\x01\x2a"),
            0,
            0,
            0,
            8192,
        );
        assert_eq!(
            search.region(b"\x02\x01\x2a"),
            Some(b"\x02\x01\x2a".as_slice())
        );
    }

    #[test]
    fn string16_preserves_untouched_snapshot_bytes_but_plain_copy_zero_fills() {
        let mut search = Search::default();
        let mut value = [0xaa; 128];
        copy_input(
            &mut search,
            &mut value,
            18,
            0,
            Some(b"\0A\0\0"),
            0,
            0,
            0,
            8192,
        );
        assert_eq!(&value[..4], &[b'A', 0, 0, 0xaa]);
        assert_eq!(value[127], 0);
        copy_input(
            &mut search,
            &mut value,
            4,
            0,
            Some(b"abcdef"),
            2,
            0,
            0,
            8192,
        );
        assert_eq!(&value[..4], b"cdef");
        assert!(value[4..].iter().all(|&b| b == 0));
    }
}
