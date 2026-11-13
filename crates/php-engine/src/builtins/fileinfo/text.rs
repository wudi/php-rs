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
/*
 * ASCII magic -- try to detect text encoding.
 *
 * Extensively modified by Eric Fischer <enf@pobox.com> in July, 2000,
 * to handle character codes other than ASCII on a unified basis.
 */

//! Text details and the encoding used by fileinfo's soft magic rules.

use std::ffi::{c_char, c_int, c_ulong};
use std::io::{self, Write};

use super::detectors::{
    APPLE, CONTINUE, EXTENSION, MIME_ENCODING, MIME_TYPE, NO_CHECK_SOFT, file_printf,
    file_separator,
};
use super::{buffer::Buffer, groups::file_softmagic, magic_set};

unsafe extern "C" {
    fn file_printedlen(ms: *const magic_set) -> usize;
    fn php_rs_magic_output(ms: *mut magic_set) -> *mut c_char;
    fn file_oomem(ms: *mut magic_set, len: usize);
}

// PCRE2's multiline end anchor also matches just before each LF.
unsafe fn replace_text_suffix(ms: *mut magic_set, suffix: &[u8]) -> c_int {
    let buffer = unsafe { php_rs_magic_output(ms) };
    if buffer.is_null() {
        return -1;
    }
    let len = unsafe { libc::strlen(buffer) };
    let bytes = unsafe { std::slice::from_raw_parts_mut(buffer.cast::<u8>(), len + 1) };
    let mut read = 0;
    let mut written = 0;
    let mut count = 0;
    while read < len {
        let end = bytes[read..len]
            .iter()
            .position(|&byte| byte == b'\n')
            .map_or(len, |relative| read + relative);
        let line = &bytes[read..end];
        if line.ends_with(suffix) {
            let text_end = end - suffix.len();
            bytes.copy_within(read..text_end, written);
            written += text_end - read;
            bytes[written..written + 2].copy_from_slice(b", ");
            written += 2;
            count += 1;
        } else {
            bytes.copy_within(read..end, written);
            written += end - read;
        }
        if end < len {
            bytes[written] = b'\n';
            written += 1;
        }
        read = end + 1;
    }
    bytes[written] = 0;
    count
}

fn encode_text(input: &[c_ulong], output: &mut Vec<u8>) -> Option<()> {
    for &unit in input {
        // The magic rule stream preserves surrogate units and the historical
        // five- and six-byte encodings accepted by libmagic.
        let (width, prefix) = match unit {
            0..=0x7f => (1, 0),
            0x80..=0x7ff => (2, 0xc0),
            0x800..=0xffff => (3, 0xe0),
            0x10000..=0x1fffff => (4, 0xf0),
            0x200000..=0x3ffffff => (5, 0xf8),
            0x4000000..=0x7fffffff => (6, 0xfc),
            _ => return None,
        };
        let shift = (width - 1) * 6;
        output.push(prefix | (unit >> shift) as u8);
        for index in 1..width {
            output.push(0x80 | ((unit >> (shift - index * 6)) as u8 & 0x3f));
        }
    }
    Some(())
}

const CRLF: u8 = 1;
const CR: u8 = 2;
const LF: u8 = 4;
const NEL: u8 = 8;
const MAX_LINE_LENGTH: usize = 300;

fn write_details(input: &[c_ulong], output: &mut impl Write) -> io::Result<()> {
    let mut endings = 0;
    let mut previous_cr = false;
    let mut last_line_end = usize::MAX;
    let mut longest = 0;
    let mut escapes = false;
    let mut backspaces = false;
    for (index, &unit) in input.iter().enumerate() {
        if unit == 10 {
            endings |= if previous_cr { CRLF } else { LF };
            last_line_end = index;
        } else if previous_cr {
            endings |= CR;
        }
        // A final CR is counted only when followed by another code unit.
        previous_cr = unit == 13;
        if previous_cr || unit == 0x85 {
            last_line_end = index;
        }
        if unit == 0x85 {
            endings |= NEL;
        }
        if index > last_line_end.wrapping_add(MAX_LINE_LENGTH) {
            longest = longest.max(index.wrapping_sub(last_line_end));
        }
        escapes |= unit == 0x1b;
        backspaces |= unit == 8;
    }

    if longest != 0 {
        write!(output, ", with very long lines ({longest})")?;
    }
    if endings != LF {
        output.write_all(b", with ")?;
        if endings == 0 {
            output.write_all(b"no")?;
        } else {
            let mut separator: &[u8] = b"";
            for (flag, label) in [
                (CRLF, b"CRLF".as_slice()),
                (CR, b"CR"),
                (LF, b"LF"),
                (NEL, b"NEL"),
            ] {
                if endings & flag != 0 {
                    output.write_all(separator)?;
                    output.write_all(label)?;
                    separator = b", ";
                }
            }
        }
        output.write_all(b" line terminators")?;
    }
    if escapes {
        output.write_all(b", with escape sequences")?;
    }
    if backspaces {
        output.write_all(b", with overstriking")?;
    }
    Ok(())
}

/// # Safety
/// The magic set and buffer must be live and valid for the duration of
/// this call. The input is the readable contents of that buffer.
pub(super) unsafe fn probe(
    ms: *mut magic_set,
    buffer: *const Buffer,
    input: &[u8],
    encoding_max: usize,
    looks_text: c_int,
    flags: c_int,
) -> c_int {
    let trimmed = input
        .iter()
        .rposition(|&byte| byte != 0)
        .map_or(0, |i| i + 1);
    if trimmed <= 1 {
        return 0;
    }
    // Keep the last UTF-16 LE code unit intact when trimming padding.
    let len = trimmed + usize::from(trimmed % 2 != 0 && input.len() % 2 == 0);
    let input = &input[..len.min(encoding_max)];
    let mut decoded = Vec::new();
    if decoded.try_reserve_exact(input.len()).is_err() {
        unsafe { file_oomem(ms, input.len().saturating_mul(size_of::<c_ulong>())) };
        return -1;
    }
    decoded.resize(input.len(), 0);
    let Some((code, decoded_len)) = super::encoding::decode(input, &mut decoded) else {
        return 0;
    };
    let decoded = &decoded[..decoded_len];
    let annotation = flags & (APPLE | EXTENSION) != 0;
    let mut rule_result = -1;
    let mut need_separator = false;
    if !decoded.is_empty() && flags & NO_CHECK_SOFT == 0 {
        let mut encoded = Vec::new();
        let capacity = decoded.len().saturating_mul(6);
        if encoded.try_reserve_exact(capacity).is_err() {
            unsafe { file_oomem(ms, capacity) };
            return -1;
        }
        if encode_text(decoded, &mut encoded).is_none() {
            return 0;
        }
        const TEXT_RULE: c_int = 0x40;
        let mut decoded_buffer = unsafe { Buffer::with_contents(buffer, &encoded) };
        let result = unsafe {
            file_softmagic(
                ms,
                &raw mut decoded_buffer,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                TEXT_RULE,
                looks_text,
            )
        };
        unsafe { super::buffer::buffer_fini(&raw mut decoded_buffer) };
        need_separator = result != 0;
        if need_separator {
            rule_result = result;
        }
        if annotation {
            return c_int::from(rule_result != -1);
        }
    }
    if annotation {
        return 0;
    }

    let printed = unsafe { file_printedlen(ms) } != 0;
    if flags & (MIME_TYPE | MIME_ENCODING) != 0 {
        if flags & MIME_TYPE != 0 {
            if printed {
                if flags & CONTINUE == 0 {
                    return 1;
                }
                if need_separator && unsafe { file_separator(ms) } == -1 {
                    return rule_result;
                }
            }
            if unsafe { file_printf(ms, c"text/plain".as_ptr()) } == -1 {
                return rule_result;
            }
        }
        return 1;
    }

    let mut executable = false;
    if printed {
        match unsafe { replace_text_suffix(ms, b" text") } {
            0 => match unsafe { replace_text_suffix(ms, b" text executable") } {
                0 => {
                    if unsafe { file_printf(ms, c", ".as_ptr()) } == -1 {
                        return rule_result;
                    }
                }
                -1 => return rule_result,
                _ => executable = true,
            },
            -1 => return rule_result,
            _ => {}
        }
    }
    if unsafe { file_printf(ms, c"%s".as_ptr(), code.as_ptr()) } == -1
        || unsafe { file_printf(ms, c" text".as_ptr()) } == -1
        || (executable && unsafe { file_printf(ms, c" executable".as_ptr()) } == -1)
    {
        return rule_result;
    }
    let mut details = [0u8; 192];
    let mut output = &mut details[..191];
    if write_details(decoded, &mut output).is_err() {
        return rule_result;
    }
    if details[0] != 0
        && unsafe { file_printf(ms, c"%s".as_ptr(), details.as_ptr().cast::<c_char>()) } == -1
    {
        return rule_result;
    }
    1
}
