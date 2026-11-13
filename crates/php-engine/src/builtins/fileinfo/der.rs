/*-
 * Copyright (c) 2016 Christos Zoulas
 * All rights reserved.
 *
 * Redistribution and use in source and binary forms, with or without
 * modification, are permitted provided that the following conditions
 * are met:
 * 1. Redistributions of source code must retain the above copyright
 *    notice, this list of conditions and the following disclaimer.
 * 2. Redistributions in binary form must reproduce the above copyright
 *    notice, this list of conditions and the following disclaimer in the
 *    documentation and/or other materials provided with the distribution.
 *
 * THIS SOFTWARE IS PROVIDED BY THE NETBSD FOUNDATION, INC. AND CONTRIBUTORS
 * ``AS IS'' AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED
 * TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR
 * PURPOSE ARE DISCLAIMED.  IN NO EVENT SHALL THE FOUNDATION OR CONTRIBUTORS
 * BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR
 * CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF
 * SUBSTITUTE GOODS OR SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS
 * INTERRUPTION) HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN
 * CONTRACT, STRICT LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE)
 * ARISING IN ANY WAY OUT OF THE USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE
 * POSSIBILITY OF SUCH DAMAGE.
 */

//! ASN.1 tag and value matching for fileinfo's DER magic rules.

use std::ffi::c_int;
use std::io::Write;

const TAG_NAMES: [&str; 37] = [
    "eoc",
    "bool",
    "int",
    "bit_str",
    "octet_str",
    "null",
    "obj_id",
    "obj_desc",
    "ext",
    "real",
    "enum",
    "embed",
    "utf8_str",
    "rel_oid",
    "time",
    "res2",
    "seq",
    "set",
    "num_str",
    "prt_str",
    "t61_str",
    "vid_str",
    "ia5_str",
    "utc_time",
    "gen_time",
    "gr_str",
    "vis_str",
    "gen_str",
    "univ_str",
    "char_str",
    "bmp_str",
    "date",
    "tod",
    "datetime",
    "duration",
    "oid-iri",
    "rel-oid-iri",
];

fn parse(input: &[u8]) -> Option<(u32, usize, &[u8])> {
    let mut tag = u32::from(input.first()? & 0x1f);
    let mut offset = 1;
    if tag == 31 {
        // Libmagic uses the first non-continuation byte as the length byte.
        while *input.get(offset)? >= 0x80 {
            tag = tag
                .wrapping_mul(128)
                .wrapping_add(u32::from(input[offset] & 0x7f));
            offset += 1;
        }
        if tag == u32::MAX {
            return None;
        }
    }
    let length_byte = *input.get(offset)?;
    offset += 1;
    let digits = usize::from(length_byte & 0x7f);
    // Keep the strict boundary check for the short length and the long
    // length's digit count, including its handling of zero-length values.
    if digits >= input.len() - offset {
        return None;
    }
    let len = if length_byte < 0x80 {
        digits
    } else {
        let len = input[offset..offset + digits]
            .iter()
            .fold(0usize, |len, &byte| (len << 8) | usize::from(byte));
        offset += digits;
        len
    };
    let end = offset.checked_add(len)?;
    if end > u32::MAX as usize {
        return None;
    }
    Some((tag, offset, input.get(offset..end)?))
}

fn before_nul(bytes: &[u8]) -> &[u8] {
    bytes.split(|&byte| byte == 0).next().unwrap_or_default()
}

fn format_value(tag: u32, data: &[u8], output: &mut [u8; 128]) {
    match tag {
        12 | 19 | 22 => {
            let data = before_nul(data);
            let len = data.len().min(output.len() - 1);
            output[..len].copy_from_slice(&data[..len]);
        }
        23 if data.len() >= 12 => {
            let mut date = *b"20YY-MM-DD HH:MM:SS GMT";
            for (offset, pair) in [2, 5, 8, 11, 14, 17].into_iter().zip(data.chunks_exact(2)) {
                date[offset..offset + 2].copy_from_slice(pair);
            }
            output[..date.len()].copy_from_slice(&date);
        }
        _ => {
            const HEX: &[u8; 16] = b"0123456789abcdef";
            for (pair, &byte) in output[..126].chunks_exact_mut(2).zip(data) {
                pair[0] = HEX[usize::from(byte >> 4)];
                pair[1] = HEX[usize::from(byte & 15)];
            }
        }
    }
}

fn match_rule(input: &[u8], pattern: &[u8], output: &mut [u8; 128]) -> Option<bool> {
    let (tag, _, data) = parse(input)?;
    let mut tag_buffer = [0; 10];
    let name = if let Some(name) = TAG_NAMES.get(tag as usize) {
        name.as_bytes()
    } else {
        write!(tag_buffer.as_mut_slice(), "{tag:#x}").ok()?;
        before_nul(&tag_buffer)
    };
    let Some(mut suffix) = before_nul(pattern).strip_prefix(name) else {
        return Some(false);
    };
    let digits = suffix
        .iter()
        .take_while(|byte| byte.is_ascii_digit())
        .count();
    if digits != 0 {
        let len = suffix[..digits].iter().fold(0usize, |len, &byte| {
            len.wrapping_mul(10).wrapping_add(usize::from(byte - b'0'))
        });
        if len != data.len() {
            return Some(false);
        }
        suffix = &suffix[digits..];
    }
    if suffix.is_empty() {
        return Some(true);
    }
    let Some(expected) = suffix.strip_prefix(b"=") else {
        return Some(false);
    };
    let mut formatted = [0; 128];
    format_value(tag, data, &mut formatted);
    let value = before_nul(&formatted);
    if expected != b"x" && expected != value {
        return Some(false);
    }
    output[..value.len()].copy_from_slice(value);
    output[value.len()] = 0;
    Some(true)
}

/// # Safety
/// Nonempty input must point to `len` readable bytes. Pattern and output
/// must point to separate initialized 128-byte rule value fields. The
/// writable output must not overlap input.
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn php_rs_magic_der_match(
    input: *const u8,
    len: usize,
    pattern: *const [u8; 128],
    output: *mut [u8; 128],
) -> c_int {
    if len == 0 {
        return -1;
    }
    let input = unsafe { std::slice::from_raw_parts(input, len) };
    match_rule(input, unsafe { &*pattern }, unsafe { &mut *output }).map_or(-1, c_int::from)
}

/// # Safety
/// Nonempty input must point to `len` readable bytes. Both output pointers
/// must be writable and disjoint from each other and the input.
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn php_rs_magic_der_span(
    input: *const u8,
    len: usize,
    header: *mut u32,
    length: *mut u32,
) -> c_int {
    if len == 0 {
        return 0;
    }
    let input = unsafe { std::slice::from_raw_parts(input, len) };
    let Some((_, offset, data)) = parse(input) else {
        return 0;
    };
    unsafe {
        header.write(offset as u32);
        length.write(data.len() as u32);
    }
    1
}
