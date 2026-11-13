/*-
 * Copyright (c) 2019 Christos Zoulas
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
// Tar header recognition was adapted from John Gilmore's public domain tar
// program by Ian Darwin.

//! Format detection and output for the early fileinfo probes.

use std::ffi::{CStr, c_char, c_int};

use super::{buffer::Buffer, groups::file_softmagic, magic_set};

const DEBUG: c_int = 0x1;
pub(super) const MIME_TYPE: c_int = 0x10;
pub(super) const CONTINUE: c_int = 0x20;
pub(super) const MIME_ENCODING: c_int = 0x400;
pub(super) const APPLE: c_int = 0x800;
const NO_CHECK_TAR: c_int = 0x2000;
pub(super) const NO_CHECK_SOFT: c_int = 0x4000;
const NO_CHECK_TEXT: c_int = 0x20000;
const BINARY_RULE: c_int = 0x20;
const NO_CHECK_CDF: c_int = 0x40000;
const NO_CHECK_CSV: c_int = 0x80000;
const NO_CHECK_JSON: c_int = 0x400000;
const NO_CHECK_SIMH: c_int = 0x800000;
pub(super) const EXTENSION: c_int = 0x1000000;

unsafe extern "C" {
    pub(super) fn file_printf(ms: *mut magic_set, format: *const c_char, ...) -> c_int;
    fn file_trycdf(ms: *mut magic_set, buffer: *const Buffer) -> c_int;
    pub(super) fn file_separator(ms: *mut magic_set) -> c_int;
    fn file_probe_debug(name: *const c_char, status: c_int);
}

enum Detector {
    Tar,
    Json,
    Csv,
    Simh,
    Cdf,
}

impl Detector {
    fn detect(
        &self,
        flags: c_int,
        input: &[u8],
        looks_text: bool,
    ) -> Option<(&'static CStr, &'static CStr)> {
        if flags & (APPLE | EXTENSION) != 0 {
            return None;
        }
        Some(match self {
            Self::Tar => (tar_description(input)?, c"application/x-tar"),
            Self::Json => match super::json::json_type(input) {
                1 => (c"JSON text data", c"application/json"),
                2 => (
                    c"New Line Delimited JSON text data",
                    c"application/x-ndjson",
                ),
                _ => return None,
            },
            Self::Csv if looks_text && is_csv(input) => (c"CSV text", c"text/csv"),
            Self::Simh if super::simh::is_simh(input) => {
                (c"SIMH tape data", c"application/SIMH-tape-data")
            }
            _ => return None,
        })
    }
}

/// # Safety
/// The magic set must be valid and exclusively accessible. Buffer must
/// point to the live C libmagic buffer for this probe. Nonempty input must
/// point to `len` readable bytes, and non-null code must be a C string.
/// Both result pointers must point to disjoint writable integers.
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn php_rs_fileinfo_probe(
    ms: *mut magic_set,
    buffer: *const Buffer,
    input: *const u8,
    len: usize,
    looks_text: c_int,
    code: *const c_char,
    matched: *mut c_int,
    result: *mut c_int,
) -> c_int {
    let flags = unsafe { super::magic_getflags(ms) };
    let input = if len == 0 {
        &[]
    } else {
        unsafe { std::slice::from_raw_parts(input, len) }
    };
    for (detector, skip, name) in [
        (Detector::Tar, NO_CHECK_TAR, c"tar"),
        (Detector::Json, NO_CHECK_JSON, c"json"),
        (Detector::Csv, NO_CHECK_CSV, c"csv"),
        (Detector::Simh, NO_CHECK_SIMH, c"simh"),
        (Detector::Cdf, NO_CHECK_CDF, c"cdf"),
    ] {
        if flags & skip != 0 {
            continue;
        }
        let status = if matches!(detector, Detector::Cdf) {
            unsafe { file_trycdf(ms, buffer) }
        } else if let Some((description, mime)) = detector.detect(flags, input, looks_text != 0) {
            let written = unsafe {
                if flags & MIME_TYPE != 0 {
                    file_printf(ms, c"%s".as_ptr(), mime.as_ptr())
                } else if flags & MIME_ENCODING != 0 {
                    0
                } else if matches!(detector, Detector::Csv) && !code.is_null() {
                    file_printf(ms, c"CSV %s text".as_ptr(), code)
                } else {
                    file_printf(ms, c"%s".as_ptr(), description.as_ptr())
                }
            };
            if written == -1 { -1 } else { 1 }
        } else {
            0
        };
        if flags & DEBUG != 0 {
            unsafe { file_probe_debug(name.as_ptr(), status) };
        }
        unsafe { matched.write(status) };
        if status != 0 && unsafe { stop_after_match(ms, flags, result) } {
            return 1;
        }
    }
    0
}

unsafe fn stop_after_match(ms: *mut magic_set, flags: c_int, result: *mut c_int) -> bool {
    if flags & CONTINUE == 0 {
        return true;
    }
    if unsafe { file_separator(ms) } == -1 {
        unsafe { result.write(-1) };
    }
    false
}

/// # Safety
/// The magic set must be valid and exclusively accessible. Buffer must
/// point to the live libmagic buffer. If non-null, extra must point to a
/// C string. Input must point to `len` readable bytes. Both result pointers
/// must point to disjoint writable integers.
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn php_rs_fileinfo_rule_probe(
    ms: *mut magic_set,
    buffer: *const Buffer,
    input: *const u8,
    len: usize,
    encoding_max: usize,
    looks_text: c_int,
    extra: *const c_char,
    matched: *mut c_int,
    result: *mut c_int,
) -> c_int {
    let flags = unsafe { super::magic_getflags(ms) };
    if flags & NO_CHECK_SOFT == 0 {
        let status = unsafe {
            file_softmagic(
                ms,
                buffer,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                BINARY_RULE,
                looks_text,
            )
        };
        unsafe { matched.write(status) };
        if flags & DEBUG != 0 {
            unsafe { file_probe_debug(c"softmagic".as_ptr(), status) };
        }
        if status == 1
            && !extra.is_null()
            && unsafe { file_printf(ms, c"%s".as_ptr(), extra) } == -1
        {
            return 1;
        }
        if status != 0 && unsafe { stop_after_match(ms, flags, result) } {
            return 1;
        }
    }
    if flags & NO_CHECK_TEXT == 0 {
        let input = unsafe { std::slice::from_raw_parts(input, len) };
        let status =
            unsafe { super::text::probe(ms, buffer, input, encoding_max, looks_text, flags) };
        unsafe { matched.write(status) };
        if flags & DEBUG != 0 {
            unsafe { file_probe_debug(c"ascmagic".as_ptr(), status) };
        }
        return c_int::from(status != 0);
    }
    0
}

/// # Safety
/// The magic set must be valid and exclusively accessible.
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn php_rs_fileinfo_default(ms: *mut magic_set, len: usize) -> c_int {
    let flags = unsafe { super::magic_getflags(ms) };
    let description = if flags & MIME_TYPE != 0 {
        if len == 0 {
            c"application/x-empty"
        } else {
            c"application/octet-stream"
        }
    } else if flags & MIME_ENCODING != 0 {
        return 1;
    } else if flags & APPLE != 0 {
        c"UNKNUNKN"
    } else if flags & EXTENSION != 0 {
        c"???"
    } else {
        return unsafe {
            file_printf(
                ms,
                c"%s".as_ptr(),
                match len {
                    0 => c"empty",
                    1 => c"very short file (no magic)",
                    _ => c"data",
                }
                .as_ptr(),
            )
        };
    };
    if unsafe { file_printf(ms, c"%s".as_ptr(), description.as_ptr()) } == -1 {
        -1
    } else {
        1
    }
}

/// # Safety
/// The magic set must be valid and exclusively accessible. Charset must be
/// a valid C string.
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn php_rs_fileinfo_append_charset(
    ms: *mut magic_set,
    charset: *const c_char,
    mut result: c_int,
) -> c_int {
    let flags = unsafe { super::magic_getflags(ms) };
    if flags & MIME_ENCODING != 0 {
        if flags & MIME_TYPE != 0 && unsafe { file_printf(ms, c"; charset=".as_ptr()) } == -1 {
            result = -1;
        }
        if unsafe { file_printf(ms, c"%s".as_ptr(), charset) } == -1 {
            result = -1;
        }
    }
    result
}

fn is_csv(bytes: &[u8]) -> bool {
    let mut bytes = bytes.iter().copied().peekable();
    let mut fields = 0;
    let mut expected = 0;
    let mut lines = 0;
    while let Some(byte) = bytes.next() {
        match byte {
            b'"' => {
                while let Some(byte) = bytes.next() {
                    if byte == b'"' && bytes.next_if_eq(&b'"').is_none() {
                        break;
                    }
                }
            }
            b',' => fields += 1,
            b'\n' => {
                lines += 1;
                if lines == 10 {
                    return expected > 1 && fields == expected;
                }
                if fields == 0 || (expected != 0 && fields != expected) {
                    return false;
                }
                expected = fields;
                fields = 0;
            }
            _ => {}
        }
    }
    // A partial last row is ignored, and one comma alone is insufficient.
    expected > 1 && lines >= 2
}

fn tar_description(input: &[u8]) -> Option<&'static CStr> {
    let header = input.get(..512)?;
    let name = &header[..100];
    if let Some(end) = name.iter().position(|&byte| byte == 0)
        && end >= 8
        && name[..end].ends_with(b"/gpkg-1")
    {
        return None;
    }

    let checksum = &header[148..156];
    let is_space = |byte: u8| matches!(byte, b' ' | b'\t'..=b'\r');
    let mut field = checksum
        .iter()
        .copied()
        .skip_while(|&byte| is_space(byte))
        .peekable();
    let mut recorded = 0;
    while let Some(&byte @ b'0'..=b'7') = field.peek() {
        recorded = recorded * 8 + u32::from(byte - b'0');
        field.next();
    }
    if field
        .peek()
        .is_some_and(|&byte| byte != 0 && !is_space(byte))
    {
        return None;
    }
    let sum = header[..148]
        .iter()
        .chain(&header[156..])
        .map(|&byte| u32::from(byte))
        .sum::<u32>()
        + 8 * u32::from(b' ');
    if recorded != sum {
        return None;
    }
    Some(match &header[257..265] {
        b"ustar  \0" => c"POSIX tar archive (GNU)",
        field if field.starts_with(b"ustar\0") => c"POSIX tar archive",
        _ => c"tar archive",
    })
}
