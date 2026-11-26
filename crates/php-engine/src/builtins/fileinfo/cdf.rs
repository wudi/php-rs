/*-
 * Copyright (c) 2008 Christos Zoulas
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

//! Parsing and classification of Composite Document Files.

use super::output::file_printf;
use std::ffi::{CStr, c_char, c_int};
use std::io::Write;

use super::{
    buffer::Buffer,
    cdf_decode::*,
    cdf_time::{ctime, timestamp_seconds},
    detectors::{APPLE, EXTENSION, MIME_ENCODING, MIME_TYPE},
    magic_set,
};

fn write_text(output: &mut [c_char], text: &[u8]) {
    if output.is_empty() {
        return;
    }
    let len = text.len().min(output.len() - 1);
    for (out, &byte) in output[..len].iter_mut().zip(text) {
        *out = byte as c_char;
    }
    output[len] = 0;
}

fn cdf_print_property_name(output: &mut [c_char], id: u32) {
    const NAMES: [&[u8]; 19] = [
        b"Code page",
        b"Title",
        b"Subject",
        b"Author",
        b"Keywords",
        b"Comments",
        b"Template",
        b"Last Saved By",
        b"Revision Number",
        b"Total Editing Time",
        b"Last Printed",
        b"Create Time/Date",
        b"Last Saved Time/Date",
        b"Number of Pages",
        b"Number of Words",
        b"Number of Characters",
        b"Thumbnail",
        b"Name of Creating Application",
        b"Security",
    ];
    let mut formatted = [0u8; 10];
    let text = match id {
        0 => b"0".as_slice(),
        1..=19 => NAMES[id as usize - 1],
        0x8000_0000 => b"Locale ID",
        _ => {
            let mut writer = std::io::Cursor::new(&mut formatted[..]);
            let _ = write!(writer, "{id:#x}");
            let len = writer.position() as usize;
            &formatted[..len]
        }
    };
    write_text(output, text);
}

fn cdf_print_elapsed_time(output: &mut [c_char], ticks: i64) {
    let seconds = ticks / 10_000_000;
    let days = seconds / 86_400;
    let hours = seconds / 3_600 % 24;
    let minutes = seconds / 60 % 60;
    let seconds = seconds % 60;
    let mut formatted = [0u8; 32];
    let mut writer = std::io::Cursor::new(&mut formatted[..]);
    if days != 0 {
        let _ = write!(writer, "{days}d+");
    }
    // C's %.2d pads the magnitude to two digits, independently of the sign.
    for value in [hours, minutes, seconds]
        .into_iter()
        .skip(usize::from(days == 0 && hours == 0))
    {
        if value < 0 {
            let _ = write!(writer, "-");
        }
        let _ = write!(writer, "{:02}:", value.unsigned_abs());
    }
    let len = writer.position() as usize - 1;
    write_text(output, &formatted[..len]);
}

// Document identification and output adapted from libmagic readcdf.c
// Copyright (c) 2008, 2016 Christos Zoulas.

const DOCUMENT: &CStr = c"Composite Document File V2 Document";
const MSI_UUID: [u64; 2] = [0x0000_0000_000c_1084, 0x4600_0000_0000_00c0];

const APPLICATIONS: &[(&[u8], &CStr)] = &[
    (b"Word", c"msword"),
    (b"Excel", c"vnd.ms-excel"),
    (b"Powerpoint", c"vnd.ms-powerpoint"),
    (b"Crystal Reports", c"x-rpt"),
    (b"Advanced Installer", c"vnd.ms-msi"),
    (b"InstallShield", c"vnd.ms-msi"),
    (b"Microsoft Patch Compiler", c"vnd.ms-msi"),
    (b"NAnt", c"vnd.ms-msi"),
    (b"Windows Installer", c"vnd.ms-msi"),
];

const STREAM_APPLICATIONS: &[(&[u8], &CStr)] = &[
    (b"Book", c"vnd.ms-excel"),
    (b"Workbook", c"vnd.ms-excel"),
    (b"WordDocument", c"msword"),
    (b"PowerPoint", c"vnd.ms-powerpoint"),
    (b"DigitalSignature", c"vnd.ms-msi"),
];

fn application_mime(name: &[u8], patterns: &[(&[u8], &'static CStr)]) -> Option<&'static CStr> {
    let name = name.split(|&byte| byte == 0).next().unwrap_or_default();
    patterns.iter().find_map(|(pattern, mime)| {
        name.windows(pattern.len())
            .any(|part| part.eq_ignore_ascii_case(pattern))
            .then_some(*mime)
    })
}

struct Output<'a> {
    ms: &'a mut magic_set,
    flags: c_int,
}

impl Output<'_> {
    fn description(&self) -> bool {
        self.flags & (MIME_TYPE | MIME_ENCODING) == 0
    }

    fn classify(&mut self, description: &CStr, mime: &CStr) -> c_int {
        let result = unsafe {
            if self.description() {
                file_printf!(self.ms, c"%s".as_ptr(), description.as_ptr())
            } else if self.flags & MIME_TYPE != 0 {
                file_printf!(self.ms, c"%s".as_ptr(), mime.as_ptr())
            } else {
                0
            }
        };
        if result < 0 { -1 } else { 1 }
    }

    fn fallback(&mut self, reason: &CStr) -> c_int {
        let status = self.classify(DOCUMENT, c"application/x-ole-storage");
        if status > 0
            && self.description()
            && unsafe { file_printf!(self.ms, c", %s".as_ptr(), reason.as_ptr()) } < 0
        {
            return -1;
        }
        status
    }

    fn property(&mut self, property: &Property<'_>, mime: &mut Option<&'static CStr>) -> c_int {
        let description = self.description();
        let mut name = [0; 64];
        if description {
            cdf_print_property_name(&mut name, property.id);
        }
        let name = name.as_ptr();
        let ms = &mut *self.ms;
        match property.kind {
            1 | 0x47 => 0,
            2 | 3 | 4 | 5 | 0x13 if !description => 0,
            2 => unsafe {
                file_printf!(
                    ms,
                    c", %s: %hd".as_ptr(),
                    name,
                    property.scalar as u16 as i16 as c_int,
                )
            },
            3 => unsafe {
                file_printf!(
                    ms,
                    c", %s: %d".as_ptr(),
                    name,
                    property.scalar as u32 as i32
                )
            },
            0x13 => unsafe { file_printf!(ms, c", %s: %u".as_ptr(), name, property.scalar as u32) },
            4 => unsafe {
                file_printf!(
                    ms,
                    c", %s: %g".as_ptr(),
                    name,
                    f64::from(f32::from_bits(property.scalar as u32)),
                )
            },
            5 => unsafe {
                file_printf!(
                    ms,
                    c", %s: %g".as_ptr(),
                    name,
                    f64::from_bits(property.scalar),
                )
            },
            STRING | WIDE_STRING => {
                let text = property.text.unwrap_or_default();
                if text.len() <= 1 {
                    return 0;
                }
                let mut printable = [0u8; 1024];
                let stride = if property.kind == WIDE_STRING { 2 } else { 1 };
                let mut len = 0;
                for byte in text
                    .iter()
                    .copied()
                    .step_by(stride)
                    .take_while(|&byte| byte != 0)
                {
                    if unsafe { libc::isprint(c_int::from(byte)) } != 0 {
                        printable[len] = byte;
                        len += 1;
                        if len == printable.len() - 1 {
                            break;
                        }
                    }
                }
                if description && len != 0 {
                    return unsafe {
                        file_printf!(
                            ms,
                            c", %s: %s".as_ptr(),
                            name,
                            printable.as_ptr().cast::<c_char>(),
                        )
                    };
                }
                if !description && mime.is_none() && property.id == 18 {
                    *mime = application_mime(&printable[..len], APPLICATIONS);
                }
                0
            }
            0x40 => {
                let ticks = property.scalar as i64;
                if !description || ticks == 0 {
                    return 0;
                }
                let mut time = [0; 128];
                unsafe {
                    if ticks < 1_000_000_000_000_000 {
                        cdf_print_elapsed_time(&mut time, ticks);
                    } else {
                        let seconds = timestamp_seconds(ticks);
                        let bytes = ctime(seconds);
                        for (out, byte) in time.iter_mut().zip(bytes) {
                            *out = byte as c_char;
                        }
                        if let Some(newline) =
                            time.iter_mut().find(|byte| **byte == b'\n' as c_char)
                        {
                            *newline = 0;
                        }
                    }
                    file_printf!(ms, c", %s: %s".as_ptr(), name, time.as_ptr())
                }
            }
            _ => -1,
        }
    }

    fn summary(&mut self, doc: &Document, stream: &Stream) -> c_int {
        let Some((summary, properties)) = stream.bytes().and_then(unpack_summary) else {
            return -1;
        };
        let msi = doc.root.is_some_and(|entry| entry.storage_uuid == MSI_UUID);
        if self.description() {
            let endian = if summary.byte_order == 0xfffe {
                c"Little"
            } else {
                c"Big"
            };
            let low = c_int::from(summary.os_version & 255);
            let high = c_int::from(summary.os_version >> 8);
            let ms = &mut *self.ms;
            if unsafe {
                file_printf!(
                    ms,
                    c"%s, %s Endian".as_ptr(),
                    DOCUMENT.as_ptr(),
                    endian.as_ptr(),
                )
            } < 0
            {
                return -2;
            }
            let status = unsafe {
                match summary.os {
                    2 => file_printf!(ms, c", Os: Windows, Version %d.%d".as_ptr(), low, high),
                    1 => file_printf!(ms, c", Os: MacOS, Version %d.%d".as_ptr(), high, low),
                    os => file_printf!(
                        ms,
                        c", Os %d, Version: %d.%d".as_ptr(),
                        c_int::from(os),
                        low,
                        high,
                    ),
                }
            };
            if status < 0 || (msi && unsafe { file_printf!(ms, c", MSI Installer".as_ptr()) } < 0) {
                return -2;
            }
        }
        let mut mime = (!self.description() && msi).then_some(c"x-msi");
        for property in &properties {
            if self.property(property, &mut mime) < 0 {
                return -2;
            }
        }
        if self.flags & MIME_TYPE != 0 {
            let mime = mime
                .or_else(|| {
                    doc.entries.iter().find_map(|entry| {
                        let name = entry.name.map(|unit| unit as u8);
                        application_mime(&name, STREAM_APPLICATIONS)
                    })
                })
                .unwrap_or(c"vnd.ms-office");
            if unsafe { file_printf!(self.ms, c"application/%s".as_ptr(), mime.as_ptr()) } < 0 {
                return -2;
            }
        }
        1
    }

    fn directory(&mut self, entries: &[DirectoryEntry]) -> c_int {
        const TYPES: &[(&CStr, &CStr, &[(&CStr, c_int)])] = &[
            (
                c"CDFV2 Encrypted",
                c"application/encrypted",
                &[(c"EncryptedPackage", 2), (c"EncryptedSummary", 2)],
            ),
            (
                c"CDFV2 QuickBooks",
                c"application/quickbooks",
                &[(c"mfbu_header", 2)],
            ),
            (
                c"CDFV2 Microsoft Excel",
                c"application/vnd.ms-excel",
                &[(c"Book", 2), (c"Workbook", 2)],
            ),
            (
                c"CDFV2 Microsoft Word",
                c"application/msword",
                &[(c"WordDocument", 2)],
            ),
            (
                c"CDFV2 Microsoft PowerPoint",
                c"application/vnd.ms-powerpoint",
                &[(c"PowerPoint", 2)],
            ),
            (
                c"CDFV2 Microsoft Outlook Message",
                c"application/vnd.ms-outlook",
                &[
                    (c"__properties_version1.0", 2),
                    (c"__recip_version1.0_#00000000", 1),
                ],
            ),
        ];
        for (description, mime, names) in TYPES {
            if names
                .iter()
                .any(|(name, kind)| find_stream(entries, name.to_bytes_with_nul(), *kind).is_some())
            {
                let status = self.classify(description, mime);
                if status > 0 {
                    return status;
                }
                break;
            }
        }
        self.fallback(c"Cannot read section info")
    }
}

struct Document<'a> {
    info: &'a Info<'a>,
    header: &'a Header,
    table: &'a SectorTable,
    short_table: &'a SectorTable,
    short_stream: &'a Stream,
    entries: &'a [DirectoryEntry],
    root: Option<&'a DirectoryEntry>,
}

impl Document<'_> {
    fn stream(&self, name: &CStr) -> Option<Stream> {
        let entry =
            &self.entries[find_stream(self.entries, name.to_bytes_with_nul(), USER_STREAM)?];
        read_sector_chain(
            self.info,
            self.header,
            self.table,
            self.short_table,
            self.short_stream,
            entry.first_sector,
            entry.size as usize,
        )
    }
}

pub(super) fn detect(ms: &mut magic_set, buffer: &Buffer<'_>, flags: c_int) -> c_int {
    if flags & (APPLE | EXTENSION) != 0 {
        return 0;
    }
    let input = buffer.input().unwrap_or_default();
    let info = Info {
        fd: buffer.descriptor(),
        buffer: input,
    };
    let mut output = Output { ms, flags };
    let Some(header) = read_header(&info) else {
        return 0;
    };
    let Some(table) = read_sat(&info, &header) else {
        return output.fallback(c"Can't read SAT");
    };
    let Some(short_table) = read_ssat(&info, &header, &table) else {
        return output.fallback(c"Can't read SSAT");
    };
    let Some(directory) = read_directory(&info, &header, &table) else {
        return output.fallback(c"Can't read directory");
    };
    let entries = directory.entries();
    let root = entries.iter().find(|entry| entry.kind == ROOT_STORAGE);
    let short_stream = if let Some(root) = root.filter(|entry| entry.first_sector >= 0) {
        let Some(stream) = read_long_sector_chain(
            &info,
            &header,
            &table,
            root.first_sector,
            root.size as usize,
        ) else {
            return output.fallback(c"Cannot read short stream");
        };
        stream
    } else {
        Stream::EMPTY
    };
    let doc = Document {
        info: &info,
        header: &header,
        table: &table,
        short_table: &short_table,
        short_stream: &short_stream,
        entries,
        root,
    };
    if let Some(stream) = doc.stream(c"FileHeader") {
        if stream
            .bytes()
            .is_some_and(|data| data.starts_with(b"HWP Document File"))
        {
            return output.classify(
                c"Hancom HWP (Hangul Word Processor) file, version 5.0",
                c"application/x-hwp",
            );
        }
    }
    for name in [c"\x05SummaryInformation", c"\x05DocumentSummaryInformation"] {
        if let Some(stream) = doc.stream(name) {
            let status = output.summary(&doc, &stream);
            if status > 0 {
                return status;
            }
        }
    }
    output.directory(entries)
}
