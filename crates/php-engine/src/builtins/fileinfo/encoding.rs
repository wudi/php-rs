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

//! Fileinfo text recognition and decoding.

use std::ffi::{CStr, c_char, c_int, c_ulong};

// EBCDIC to extended ASCII mapping from the POSIX dd rationale.
const EBCDIC: [u8; 256] = [
    0, 1, 2, 3, 156, 9, 134, 127, 151, 141, 142, 11, 12, 13, 14, 15, 16, 17, 18, 19, 157, 133, 8,
    135, 24, 25, 146, 143, 28, 29, 30, 31, 128, 129, 130, 131, 132, 10, 23, 27, 136, 137, 138, 139,
    140, 5, 6, 7, 144, 145, 22, 147, 148, 149, 150, 4, 152, 153, 154, 155, 20, 21, 158, 26, 32,
    160, 161, 162, 163, 164, 165, 166, 167, 168, 213, 46, 60, 40, 43, 124, 38, 169, 170, 171, 172,
    173, 174, 175, 176, 177, 33, 36, 42, 41, 59, 126, 45, 47, 178, 179, 180, 181, 182, 183, 184,
    185, 203, 44, 37, 95, 62, 63, 186, 187, 188, 189, 190, 191, 192, 193, 194, 96, 58, 35, 64, 39,
    61, 34, 195, 97, 98, 99, 100, 101, 102, 103, 104, 105, 196, 197, 198, 199, 200, 201, 202, 106,
    107, 108, 109, 110, 111, 112, 113, 114, 94, 204, 205, 206, 207, 208, 209, 229, 115, 116, 117,
    118, 119, 120, 121, 122, 210, 211, 212, 91, 214, 215, 216, 217, 218, 219, 220, 221, 222, 223,
    224, 225, 226, 227, 228, 93, 230, 231, 123, 65, 66, 67, 68, 69, 70, 71, 72, 73, 232, 233, 234,
    235, 236, 237, 125, 74, 75, 76, 77, 78, 79, 80, 81, 82, 238, 239, 240, 241, 242, 243, 92, 159,
    83, 84, 85, 86, 87, 88, 89, 90, 244, 245, 246, 247, 248, 249, 48, 49, 50, 51, 52, 53, 54, 55,
    56, 57, 250, 251, 252, 253, 254, 255,
];

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
enum ByteClass {
    Ascii,
    Latin1,
    Extended,
    Binary,
}

fn byte_class(byte: u8) -> ByteClass {
    match byte {
        0x07..=0x0d | 0x1b | 0x20..=0x7e | 0x85 => ByteClass::Ascii,
        0xa0..=0xff => ByteClass::Latin1,
        0x80..=0x9f => ByteClass::Extended,
        _ => ByteClass::Binary,
    }
}

#[derive(Clone, Copy, PartialEq)]
#[repr(i32)]
enum Utf8Kind {
    Invalid = -1,
    Control = 0,
    Ascii = 1,
    Unicode = 2,
}

fn utf8_prefix(bytes: &[u8]) -> (Utf8Kind, &str) {
    let (text, invalid) = match std::str::from_utf8(bytes) {
        Ok(text) => (text, false),
        Err(error) => {
            // The encoding probe accepts a final incomplete sequence, such
            // as one truncated by the encoding scan limit.
            let text = std::str::from_utf8(&bytes[..error.valid_up_to()]).unwrap_or_default();
            (text, error.error_len().is_some())
        }
    };
    let kind = if invalid {
        Utf8Kind::Invalid
    } else if text
        .bytes()
        .any(|b| b.is_ascii() && byte_class(b) != ByteClass::Ascii)
    {
        Utf8Kind::Control
    } else if text.is_ascii() {
        Utf8Kind::Ascii
    } else {
        Utf8Kind::Unicode
    };
    (kind, text)
}

struct Decoded<'a> {
    output: Option<&'a mut [c_ulong]>,
    len: usize,
}

impl Decoded<'_> {
    fn push(&mut self, unit: u32) {
        if let Some(output) = self.output.as_deref_mut() {
            output[self.len] = unit.into();
        }
        self.len += 1;
    }

    fn write(&mut self, units: impl Iterator<Item = u32>) {
        self.len = 0;
        if self.output.is_some() {
            for unit in units {
                self.push(unit);
            }
        }
    }
}

fn is_text_unit(unit: u32) -> bool {
    unit >= 128 || byte_class(unit as u8) == ByteClass::Ascii
}

fn decode_utf16(bytes: &[u8], big_endian: bool, decoded: &mut Decoded<'_>) -> bool {
    decoded.len = 0;
    let mut high_surrogate: Option<u32> = None;
    for pair in bytes.chunks_exact(2) {
        let pair = [pair[0], pair[1]];
        let unit = u32::from(if big_endian {
            u16::from_be_bytes(pair)
        } else {
            u16::from_le_bytes(pair)
        });
        if !is_text_unit(unit) || matches!(unit, 0xfdd0..=0xfdef | 0xfffe | 0xffff) {
            return false;
        }
        if let Some(high) = high_surrogate.take() {
            if !(0xdc00..=0xdfff).contains(&unit) {
                return false;
            }
            decoded.push(0x10000 + ((high - 0xd800) << 10) + (unit - 0xdc00));
        } else {
            match unit {
                0xd800..=0xdbff => high_surrogate = Some(unit),
                0xdc00..=0xdfff => return false,
                _ => {}
            }
            // Fileinfo retains the high surrogate in the decoded buffer
            // in addition to the combined code point.
            decoded.push(unit);
        }
    }
    true
}

fn decode_utf32(bytes: &[u8], big_endian: bool, decoded: &mut Decoded<'_>) -> bool {
    decoded.len = 0;
    for word in bytes.chunks_exact(4) {
        let word = [word[0], word[1], word[2], word[3]];
        let unit = if big_endian {
            u32::from_be_bytes(word)
        } else {
            u32::from_le_bytes(word)
        };
        if unit == 0xfffe || !is_text_unit(unit) {
            return false;
        }
        decoded.push(unit);
    }
    true
}

fn classify(bytes: &[u8], decoded: &mut Decoded<'_>) -> Option<(&'static CStr, &'static CStr)> {
    let class = bytes
        .iter()
        .map(|&byte| byte_class(byte))
        .max()
        .unwrap_or(ByteClass::Ascii);
    if class == ByteClass::Ascii {
        if matches!(bytes, [b'+', b'/', b'v', b'8' | b'9' | b'+' | b'/', _, ..]) {
            return Some((c"Unicode text, UTF-7", c"utf-7"));
        }
        decoded.write(bytes.iter().copied().map(u32::from));
        return Some((c"ASCII", c"us-ascii"));
    }
    if let Some(rest) = bytes
        .strip_prefix(b"\xef\xbb\xbf")
        .filter(|rest| !rest.is_empty())
    {
        let (kind, text) = utf8_prefix(rest);
        if matches!(kind, Utf8Kind::Ascii | Utf8Kind::Unicode) {
            decoded.write(text.chars().map(u32::from));
            return Some((c"Unicode text, UTF-8 (with BOM)", c"utf-8"));
        }
    }
    let (kind, text) = utf8_prefix(bytes);
    if kind == Utf8Kind::Unicode {
        decoded.write(text.chars().map(u32::from));
        return Some((c"Unicode text, UTF-8", c"utf-8"));
    }

    match bytes {
        [0xff, 0xfe, 0, 0, rest @ ..] if decode_utf32(rest, false, decoded) => {
            return Some((c"Unicode text, UTF-32, little-endian", c"utf-32le"));
        }
        [0, 0, 0xfe, 0xff, rest @ ..] if decode_utf32(rest, true, decoded) => {
            return Some((c"Unicode text, UTF-32, big-endian", c"utf-32be"));
        }
        _ => {}
    }
    match bytes {
        [0xff, 0xfe, rest @ ..] if decode_utf16(rest, false, decoded) => {
            return Some((c"Unicode text, UTF-16, little-endian", c"utf-16le"));
        }
        [0xfe, 0xff, rest @ ..] if decode_utf16(rest, true, decoded) => {
            return Some((c"Unicode text, UTF-16, big-endian", c"utf-16be"));
        }
        _ => {}
    }
    if class <= ByteClass::Extended {
        decoded.write(bytes.iter().copied().map(u32::from));
        return Some(match class {
            ByteClass::Latin1 => (c"ISO-8859", c"iso-8859-1"),
            _ => (c"Non-ISO extended-ASCII", c"unknown-8bit"),
        });
    }

    let translated = bytes.iter().map(|&byte| EBCDIC[usize::from(byte)]);
    let class = translated.clone().map(byte_class).max()?;
    if class <= ByteClass::Latin1 {
        decoded.write(translated.map(u32::from));
        return Some(match class {
            ByteClass::Ascii => (c"EBCDIC", c"ebcdic"),
            _ => (c"International EBCDIC", c"ebcdic"),
        });
    }
    None
}

pub(super) fn decode(input: &[u8], output: &mut [c_ulong]) -> Option<(&'static CStr, usize)> {
    let mut decoded = Decoded {
        output: Some(output),
        len: 0,
    };
    let (name, _) = classify(input, &mut decoded)?;
    Some((name, decoded.len))
}

/// # Safety
/// Nonempty input must contain `len` readable bytes. Both output pointers
/// must point to writable storage disjoint from the input and each other.
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn php_rs_fileinfo_classify(
    input: *const u8,
    len: usize,
    code: *mut *const c_char,
    mime: *mut *const c_char,
) -> c_int {
    let input = if len == 0 {
        &[]
    } else {
        unsafe { std::slice::from_raw_parts(input, len) }
    };
    let mut decoded = Decoded {
        output: None,
        len: 0,
    };
    let (is_text, name, charset) = match classify(input, &mut decoded) {
        Some((name, charset)) => (1, name, charset),
        None => (0, c"unknown", c"binary"),
    };
    unsafe {
        code.write(name.as_ptr());
        mime.write(charset.as_ptr());
    }
    is_text
}

/// # Safety
/// Nonempty input must contain `len` readable bytes.
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn php_rs_fileinfo_utf8_kind(input: *const u8, len: usize) -> c_int {
    if len == 0 {
        return Utf8Kind::Ascii as c_int;
    }
    let bytes = unsafe { std::slice::from_raw_parts(input, len) };
    utf8_prefix(bytes).0 as c_int
}
