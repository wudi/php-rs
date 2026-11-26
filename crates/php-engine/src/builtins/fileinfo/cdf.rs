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
use std::mem::MaybeUninit;
use std::ptr::{self, NonNull};

use super::{
    buffer::Buffer,
    cdf_time::{php_rs_cdf_ctime, php_rs_cdf_timestamp_seconds},
    detectors::{APPLE, EXTENSION, MIME_ENCODING, MIME_TYPE},
    magic_set,
};

const MAGIC: u64 = 0xe11a_b1a1_e011_cfd0;
const HEADER_SIZE: usize = 512;
const DIRECTORY_ENTRY_SIZE: usize = 128;
const USER_STREAM: c_int = 2;
const ROOT_STORAGE: u8 = 5;
const END_OF_CHAIN: i32 = -2;
const LOOP_LIMIT: usize = 10_000;

#[repr(C)]
struct Info {
    fd: c_int,
    buffer: *const u8,
    len: usize,
}

#[repr(C)]
struct Header {
    magic: u64,
    uuid: [u64; 2],
    revision: u16,
    version: u16,
    byte_order: u16,
    sector_shift: u16,
    short_sector_shift: u16,
    reserved: [u8; 10],
    sat_sectors: u32,
    directory_sector: u32,
    reserved2: [u8; 4],
    min_standard_stream_size: u32,
    short_sat_sector: i32,
    short_sat_sectors: u32,
    master_sat_sector: i32,
    master_sat_sectors: u32,
    master_sat: [i32; 109],
}

#[repr(C)]
struct Stream {
    data: *mut u8,
    sectors: usize,
    directory_len: usize,
    sector_size: usize,
}

impl Drop for Stream {
    fn drop(&mut self) {
        unsafe { libc::free(self.data.cast()) };
    }
}

impl Stream {
    const EMPTY: Self = Self {
        data: ptr::null_mut(),
        sectors: 0,
        directory_len: 0,
        sector_size: 0,
    };

    // The parser only constructs streams whose allocations cover whole sectors.
    unsafe fn bytes(&self) -> Option<&[u8]> {
        let len = self.sectors.checked_mul(self.sector_size)?;
        if len == 0 || len > isize::MAX as usize || self.data.is_null() {
            return None;
        }
        Some(unsafe { std::slice::from_raw_parts(self.data, len) })
    }
}

#[repr(C)]
struct SectorTable {
    data: *mut i32,
    sectors: usize,
}

impl Drop for SectorTable {
    fn drop(&mut self) {
        unsafe { libc::free(self.data.cast()) };
    }
}

impl SectorTable {
    // Table lengths are recorded in units of full sectors.
    unsafe fn entries(&self, sector_size: usize) -> &[i32] {
        let Some(len) = self.sectors.checked_mul(sector_size) else {
            return &[];
        };
        let entries = len / size_of::<i32>();
        if entries == 0 || self.data.is_null() || len > isize::MAX as usize {
            return &[];
        }
        unsafe { std::slice::from_raw_parts(self.data, entries) }
    }
}

#[repr(C)]
struct DirectoryEntry {
    name: [u16; 32],
    name_len: u16,
    kind: u8,
    color: u8,
    left_child: i32,
    right_child: i32,
    storage: i32,
    storage_uuid: [u64; 2],
    flags: u32,
    created: i64,
    modified: i64,
    first_sector: i32,
    size: u32,
    reserved: u32,
}

impl DirectoryEntry {
    fn decode(data: &[u8; DIRECTORY_ENTRY_SIZE]) -> Self {
        Self {
            name: std::array::from_fn(|index| u16::from_le_bytes(bytes(data, 2 * index))),
            name_len: u16::from_le_bytes(bytes(data, 64)),
            kind: data[66],
            color: data[67],
            left_child: i32::from_le_bytes(bytes(data, 68)),
            right_child: i32::from_le_bytes(bytes(data, 72)),
            storage: i32::from_le_bytes(bytes(data, 76)),
            storage_uuid: [
                u64::from_le_bytes(bytes(data, 80)),
                u64::from_le_bytes(bytes(data, 88)),
            ],
            flags: u32::from_le_bytes(bytes(data, 96)),
            created: i64::from_le_bytes(bytes(data, 100)),
            modified: i64::from_le_bytes(bytes(data, 108)),
            first_sector: i32::from_le_bytes(bytes(data, 116)),
            size: u32::from_le_bytes(bytes(data, 120)),
            reserved: u32::from_ne_bytes(bytes(data, 124)),
        }
    }
}

#[repr(C)]
struct Directory {
    data: *mut DirectoryEntry,
    len: usize,
}

impl Drop for Directory {
    fn drop(&mut self) {
        unsafe { libc::free(self.data.cast()) };
    }
}

impl Directory {
    unsafe fn entries(&self) -> &[DirectoryEntry] {
        if self.len == 0 {
            return &[];
        }
        unsafe { std::slice::from_raw_parts(self.data, self.len) }
    }
}

fn bytes<const N: usize>(data: &[u8], offset: usize) -> [u8; N] {
    data[offset..offset + N].try_into().unwrap()
}

// Fallible allocations honor the PHP memory limit and release partial results.
struct SectorBuffer(NonNull<u8>);

impl SectorBuffer {
    fn zeroed(count: usize, size: usize) -> Option<Self> {
        if !allocation_allowed(count, size) {
            return None;
        }
        NonNull::new(unsafe { libc::calloc(count, size) }.cast()).map(Self)
    }

    fn resize(&mut self, size: usize) -> bool {
        if !allocation_allowed(1, size) {
            return false;
        }
        let Some(data) =
            NonNull::new(unsafe { libc::realloc(self.0.as_ptr().cast(), size) }.cast())
        else {
            return false;
        };
        self.0 = data;
        true
    }

    fn into_raw(self) -> *mut u8 {
        let data = self.0.as_ptr();
        std::mem::forget(self);
        data
    }
}

impl Drop for SectorBuffer {
    fn drop(&mut self) {
        unsafe { libc::free(self.0.as_ptr().cast()) };
    }
}

impl Header {
    fn decode(data: &[u8; HEADER_SIZE]) -> Self {
        let read_u16 = |offset| u16::from_le_bytes(bytes(data, offset));
        let read_u32 = |offset| u32::from_le_bytes(bytes(data, offset));
        let read_u64 = |offset| u64::from_le_bytes(bytes(data, offset));
        let read_i32 = |offset| i32::from_le_bytes(bytes(data, offset));

        Self {
            magic: read_u64(0),
            uuid: [read_u64(8), read_u64(16)],
            revision: read_u16(24),
            version: read_u16(26),
            byte_order: read_u16(28),
            sector_shift: read_u16(30),
            short_sector_shift: read_u16(32),
            reserved: bytes(data, 34),
            sat_sectors: read_u32(44),
            directory_sector: read_u32(48),
            reserved2: bytes(data, 52),
            min_standard_stream_size: read_u32(56),
            short_sat_sector: read_i32(60),
            short_sat_sectors: read_u32(64),
            master_sat_sector: read_i32(68),
            master_sat_sectors: read_u32(72),
            master_sat: std::array::from_fn(|index| read_i32(76 + 4 * index)),
        }
    }
}

fn read_error(error: c_int) -> c_int {
    #[cfg(target_os = "macos")]
    let (errno, invalid_format) = (unsafe { libc::__error() }, libc::EFTYPE);
    #[cfg(target_os = "linux")]
    let (errno, invalid_format) = (unsafe { libc::__errno_location() }, libc::EINVAL);
    unsafe { errno.write(if error == 0 { invalid_format } else { error }) };
    -1
}

impl Info {
    // The C caller provides an output allocation with room for len bytes.
    unsafe fn read(&self, offset: usize, output: *mut u8, len: usize) -> isize {
        let Some(end) = offset.checked_add(len) else {
            return read_error(libc::EINVAL) as isize;
        };
        if !self.buffer.is_null() && end <= self.len {
            unsafe { std::ptr::copy_nonoverlapping(self.buffer.add(offset), output, len) };
            return len as isize;
        }
        let Ok(offset) = libc::off_t::try_from(offset) else {
            return read_error(libc::EINVAL) as isize;
        };
        if self.fd == -1 {
            return read_error(libc::EINVAL) as isize;
        }
        if unsafe { libc::lseek(self.fd, offset, libc::SEEK_SET) } == -1 {
            return -1;
        }
        if unsafe { libc::read(self.fd, output.cast(), len) } != len as isize {
            return -1;
        }
        len as isize
    }
}

unsafe fn cdf_read_header(info: &Info, header: *mut Header) -> c_int {
    let mut bytes = [0; HEADER_SIZE];
    if unsafe { info.read(0, bytes.as_mut_ptr(), bytes.len()) } == -1 {
        return -1;
    }
    let decoded = Header::decode(&bytes);
    if decoded.magic != MAGIC || decoded.sector_shift > 20 || decoded.short_sector_shift > 20 {
        return read_error(0);
    }
    unsafe { header.write(decoded) };
    0
}

unsafe fn read_sector(
    info: &Info,
    output: *mut u8,
    offset: usize,
    len: usize,
    header: &Header,
    sector: i32,
) -> isize {
    let size = 1usize << header.sector_shift;
    let Some(position) = usize::try_from(sector)
        .ok()
        .and_then(|sector| sector.checked_add(1))
        .and_then(|sector| sector.checked_mul(size))
    else {
        return -1;
    };
    if len != size {
        return -1;
    }
    unsafe { info.read(position, output.add(offset), len) }
}

unsafe fn read_short_sector(
    stream: &Stream,
    output: *mut u8,
    offset: usize,
    len: usize,
    header: &Header,
    sector: i32,
) -> isize {
    let size = 1usize << header.short_sector_shift;
    let Some(position) = usize::try_from(sector)
        .ok()
        .and_then(|sector| sector.checked_mul(size))
    else {
        return -1;
    };
    let stream_size = stream.sectors.checked_mul(1usize << header.sector_shift);
    let end = position.checked_add(len);
    if stream.data.is_null()
        || len != size
        || !end.zip(stream_size).is_some_and(|(end, size)| end <= size)
    {
        return read_error(0) as isize;
    }
    unsafe { std::ptr::copy_nonoverlapping(stream.data.add(position), output.add(offset), len) };
    len as isize
}

fn chain_len(table: &[i32], mut sector: i32) -> Option<usize> {
    if sector == END_OF_CHAIN {
        return Some(0);
    }
    for visited in 1..=LOOP_LIMIT {
        let next = table.get(usize::try_from(sector).ok()?)?;
        sector = i32::from_le(*next);
        if sector < 0 {
            return Some(visited);
        }
    }
    None
}

fn read_chain(
    table: &[i32],
    mut sector: i32,
    size: usize,
    mut read_sector: impl FnMut(*mut u8, usize, i32) -> isize,
) -> Option<(SectorBuffer, usize)> {
    let Some(count) = chain_len(table, sector) else {
        read_error(0);
        return None;
    };
    let buffer = SectorBuffer::zeroed(count, size)?;
    for index in 0..count {
        if read_sector(buffer.0.as_ptr(), index * size, sector) != size as isize {
            return None;
        }
        // chain_len has already verified this sequence against the table.
        sector = i32::from_le(table[sector as usize]);
    }
    Some((buffer, count))
}

unsafe fn read_long_sector_chain(
    info: &Info,
    header: &Header,
    table: &SectorTable,
    sector: i32,
    len: usize,
    output: *mut Stream,
) -> c_int {
    let size = 1usize << header.sector_shift;
    let result = if sector == END_OF_CHAIN || len == 0 {
        None
    } else {
        let entries = unsafe { table.entries(size) };
        read_chain(entries, sector, size, |output, offset, sector| {
            let result = unsafe { read_sector(info, output, offset, size, header, sector) };
            if result < 0 {
                read_error(0);
            }
            result
        })
    };
    unsafe {
        finish_stream(
            output,
            result,
            len.max(header.min_standard_stream_size as usize),
            size,
        )
    }
}

unsafe fn read_sector_chain(
    info: &Info,
    header: &Header,
    table: &SectorTable,
    short_table: &SectorTable,
    short_stream: &Stream,
    sector: i32,
    len: usize,
    output: *mut Stream,
) -> c_int {
    if len >= header.min_standard_stream_size as usize || short_stream.data.is_null() {
        return unsafe { read_long_sector_chain(info, header, table, sector, len, output) };
    }

    let size = 1usize << header.short_sector_shift;
    let entries = unsafe { short_table.entries(1usize << header.sector_shift) };
    let result = read_chain(entries, sector, size, |output, offset, sector| unsafe {
        read_short_sector(short_stream, output, offset, size, header, sector)
    });
    unsafe { finish_stream(output, result, len, size) }
}

unsafe fn finish_stream(
    output: *mut Stream,
    result: Option<(SectorBuffer, usize)>,
    directory_len: usize,
    sector_size: usize,
) -> c_int {
    let (stream, status) = match result {
        Some((buffer, sectors)) => (
            Stream {
                data: buffer.into_raw(),
                sectors,
                directory_len,
                sector_size,
            },
            0,
        ),
        None => (Stream::EMPTY, -1),
    };
    unsafe { output.write(stream) };
    status
}

unsafe fn cdf_read_sat(info: &Info, header: &Header, output: *mut SectorTable) -> c_int {
    let size = 1usize << header.sector_shift;
    let entries_per_sector = size / size_of::<i32>();
    let extended_entries = entries_per_sector.saturating_sub(1);
    let extended_sectors = header.master_sat_sectors as usize;
    let inline_entries = header.master_sat.iter().take_while(|&&id| id != -1).count();
    let limit = u32::MAX as usize / (64 * size);
    let Some(extended_count) = extended_entries.checked_mul(extended_sectors) else {
        return read_error(0);
    };
    if inline_entries > limit
        || extended_count > limit
        || (entries_per_sector == 0 && extended_sectors != 0)
    {
        return read_error(0);
    }
    let capacity = inline_entries + extended_count;
    let Some(table) = SectorBuffer::zeroed(capacity, size) else {
        return -1;
    };
    let mut sectors = 0;
    let mut append = |id| {
        if sectors >= capacity {
            return read_error(0) as isize;
        }
        let read = unsafe { read_sector(info, table.0.as_ptr(), sectors * size, size, header, id) };
        sectors += 1;
        read
    };
    for &id in header.master_sat.iter().take_while(|&&id| id >= 0) {
        if append(id) < 0 {
            return -1;
        }
    }

    let Some(master) = SectorBuffer::zeroed(1, size) else {
        return -1;
    };
    let mut next = header.master_sat_sector;
    'master: for index in 0..extended_sectors {
        if next < 0 {
            break;
        }
        if index >= LOOP_LIMIT {
            return read_error(0);
        }
        if unsafe { read_sector(info, master.0.as_ptr(), 0, size, header, next) } < 0 {
            return -1;
        }
        let entries = unsafe {
            std::slice::from_raw_parts(master.0.as_ptr().cast::<i32>(), entries_per_sector)
        };
        let (link, ids) = entries.split_last().unwrap();
        for id in ids.iter().copied().map(i32::from_le) {
            if id < 0 {
                break 'master;
            }
            if append(id) < 0 {
                return -1;
            }
        }
        next = i32::from_le(*link);
    }

    unsafe {
        output.write(SectorTable {
            data: table.into_raw().cast(),
            sectors,
        })
    };
    0
}

unsafe fn cdf_read_ssat(
    info: &Info,
    header: &Header,
    table: &SectorTable,
    output: *mut SectorTable,
) -> c_int {
    let size = 1usize << header.sector_shift;
    let entries = unsafe { table.entries(size) };
    let result = read_chain(
        entries,
        header.short_sat_sector,
        size,
        |output, offset, sector| unsafe { read_sector(info, output, offset, size, header, sector) },
    );
    let Some((buffer, sectors)) = result else {
        return -1;
    };
    unsafe {
        output.write(SectorTable {
            data: buffer.into_raw().cast(),
            sectors,
        })
    };
    0
}

unsafe fn cdf_read_dir(
    info: &Info,
    header: &Header,
    table: &SectorTable,
    output: *mut Directory,
) -> c_int {
    let size = 1usize << header.sector_shift;
    let table = unsafe { table.entries(size) };
    let mut sector = header.directory_sector as i32;
    let Some(sectors) = chain_len(table, sector) else {
        return read_error(0);
    };
    let per_sector = size / DIRECTORY_ENTRY_SIZE;
    let len = sectors * per_sector;
    let Some(directory) = SectorBuffer::zeroed(len, size_of::<DirectoryEntry>()) else {
        return -1;
    };
    let Some(buffer) = SectorBuffer::zeroed(1, size) else {
        return -1;
    };
    let entries = directory.0.as_ptr().cast::<DirectoryEntry>();
    for index in 0..sectors {
        if unsafe { read_sector(info, buffer.0.as_ptr(), 0, size, header, sector) } < 0 {
            return read_error(0);
        }
        let data = unsafe { std::slice::from_raw_parts(buffer.0.as_ptr(), size) };
        for (offset, bytes) in data
            .as_chunks::<DIRECTORY_ENTRY_SIZE>()
            .0
            .iter()
            .enumerate()
        {
            let entry = DirectoryEntry::decode(bytes);
            unsafe { entries.add(index * per_sector + offset).write(entry) };
        }
        sector = i32::from_le(table[sector as usize]);
    }
    unsafe {
        output.write(Directory {
            data: directory.into_raw().cast(),
            len,
        })
    };
    0
}

fn find_stream(entries: &[DirectoryEntry], name: &[u8], kind: c_int) -> Option<usize> {
    entries.iter().rposition(|entry| {
        c_int::from(entry.kind) == kind
            && entry.name.get(..name.len()).is_some_and(|prefix| {
                prefix
                    .iter()
                    .zip(name)
                    .all(|(&unit, &byte)| i32::from(unit) == i32::from(byte as c_char))
            })
    })
}

struct SummaryHeader {
    byte_order: u16,
    os_version: u16,
    os: u16,
}

#[repr(C)]
struct PropertyString {
    len: u32,
    data: *const u8,
}

#[repr(C)]
union PropertyValue {
    short: u16,
    word: u32,
    long: u64,
    string: std::mem::ManuallyDrop<PropertyString>,
}

#[repr(C)]
struct Property {
    id: u32,
    kind: u32,
    value: PropertyValue,
}

const PROPERTY_LIMIT: usize = u32::MAX as usize / (64 * size_of::<Property>());
const VECTOR: u32 = 0x1000;
const UNSUPPORTED_FLAGS: u32 = 0xe000;
const TYPE_MASK: u32 = 0xfff;
const STRING: u32 = 0x1e;
const WIDE_STRING: u32 = 0x1f;

fn read_u32(data: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        data.get(offset..)?.first_chunk::<4>().copied()?,
    ))
}

fn scalar_value(kind: u32, data: &[u8]) -> PropertyValue {
    if kind & VECTOR == 0 {
        match kind & TYPE_MASK {
            0x02 => {
                if let Some(raw) = data.first_chunk::<2>() {
                    return PropertyValue {
                        short: u16::from_le_bytes(*raw),
                    };
                }
            }
            0x03 | 0x04 | 0x0b | 0x13 => {
                if let Some(raw) = data.first_chunk::<4>() {
                    return PropertyValue {
                        word: u32::from_le_bytes(*raw),
                    };
                }
            }
            0x05 | 0x14 | 0x15 | 0x40 => {
                if let Some(raw) = data.first_chunk::<8>() {
                    return PropertyValue {
                        long: u64::from_le_bytes(*raw),
                    };
                }
            }
            _ => {}
        }
    }
    PropertyValue { long: 0 }
}

fn summary_properties(data: &[u8], offset: usize) -> Option<(SectorBuffer, usize)> {
    if offset > u32::MAX as usize / 4 {
        return None;
    }
    let section_len = read_u32(data, offset)? as usize;
    let count = read_u32(data, offset + 4)? as usize;
    if !(9..=u32::MAX as usize / 64).contains(&section_len) || count > PROPERTY_LIMIT {
        return None;
    }
    let section = data.get(offset..offset + section_len)?;
    // PHP bounds the index table against the stream, and the values against the section.
    let index_table = data.get(offset + 8..)?;
    let mut capacity = count;
    let mut buffer = SectorBuffer::zeroed(capacity, size_of::<Property>())?;
    let mut index = 0;
    while index < count {
        let id = read_u32(index_table, index * 8)?;
        let position = read_u32(index_table, index * 8 + 4)? as usize;
        let value = section.get(position..).filter(|_| position >= 8)?;
        let kind = read_u32(value, 0)?;
        let (elements, payload_offset) = if kind & VECTOR == 0 {
            (1, 4)
        } else {
            let elements = read_u32(value, 4)? as usize;
            if !(1..=100_000).contains(&elements) {
                return None;
            }
            (elements, 8)
        };
        let base_kind = kind & TYPE_MASK;
        if kind & UNSUPPORTED_FLAGS != 0 || !matches!(base_kind, STRING | WIDE_STRING) {
            let property = Property {
                id,
                kind,
                value: if kind & UNSUPPORTED_FLAGS == 0 {
                    scalar_value(kind, value.get(payload_offset..)?)
                } else {
                    PropertyValue { long: 0 }
                },
            };
            unsafe {
                buffer
                    .0
                    .as_ptr()
                    .cast::<Property>()
                    .add(index)
                    .write(property)
            };
            index += 1;
            continue;
        }

        if elements > 1 {
            capacity += elements;
            if capacity > PROPERTY_LIMIT || !buffer.resize(capacity * size_of::<Property>()) {
                return None;
            }
        }
        let mut cursor = payload_offset;
        for element in 0..elements.min(count - index) {
            let len = read_u32(value, cursor)?;
            let start = cursor + 4;
            let text = value.get(start..start + len as usize)?;
            let property = Property {
                id: if element == 0 { id } else { 0 },
                kind: if element == 0 { kind } else { 1 },
                value: PropertyValue {
                    string: std::mem::ManuallyDrop::new(PropertyString {
                        len,
                        data: text.as_ptr(),
                    }),
                },
            };
            unsafe {
                buffer
                    .0
                    .as_ptr()
                    .cast::<Property>()
                    .add(index)
                    .write(property)
            };
            index += 1;
            // Preserve libmagic's vector stride, including the word alignment.
            cursor += (len as usize).div_ceil(2) * 4;
        }
    }
    Some((buffer, count))
}

fn unpack_summary(data: &[u8]) -> Option<(SummaryHeader, SectorBuffer, usize)> {
    let offset = read_u32(data, 44)? as usize;
    let (properties, count) = summary_properties(data, offset)?;
    let header = SummaryHeader {
        byte_order: u16::from_le_bytes(bytes(data, 0)),
        os_version: u16::from_le_bytes(bytes(data, 4)),
        os: u16::from_le_bytes(bytes(data, 6)),
    };
    Some((header, properties, count))
}

unsafe fn cdf_print_property_name(output: *mut c_char, capacity: usize, id: u32) {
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
    unsafe { super::format::write_bytes(output, capacity, text) };
}

unsafe fn cdf_print_elapsed_time(output: *mut c_char, capacity: usize, ticks: i64) {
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
    unsafe { super::format::write_bytes(output, capacity, &formatted[..len]) };
}

fn allocation_allowed(count: usize, size: usize) -> bool {
    count
        .checked_mul(size)
        .is_some_and(|bytes| !crate::mem::overflow_pending() && !crate::mem::demand(bytes))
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

struct Output {
    ms: *mut magic_set,
    flags: c_int,
}

impl Output {
    fn description(&self) -> bool {
        self.flags & (MIME_TYPE | MIME_ENCODING) == 0
    }

    fn classify(&self, description: &CStr, mime: &CStr) -> c_int {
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

    fn fallback(&self, reason: &CStr) -> c_int {
        let status = self.classify(DOCUMENT, c"application/x-ole-storage");
        if status > 0
            && self.description()
            && unsafe { file_printf!(self.ms, c", %s".as_ptr(), reason.as_ptr()) } < 0
        {
            return -1;
        }
        status
    }

    fn property(&self, property: &Property, mime: &mut Option<&'static CStr>) -> c_int {
        let mut name = [0; 64];
        if self.description() {
            unsafe { cdf_print_property_name(name.as_mut_ptr(), name.len(), property.id) };
        }
        let name = name.as_ptr();
        let ms = self.ms;
        match property.kind {
            1 | 0x47 => 0,
            2 | 3 | 4 | 5 | 0x13 if !self.description() => 0,
            2 => unsafe {
                file_printf!(
                    ms,
                    c", %s: %hd".as_ptr(),
                    name,
                    property.value.short as i16 as c_int,
                )
            },
            3 => unsafe {
                file_printf!(ms, c", %s: %d".as_ptr(), name, property.value.word as i32)
            },
            0x13 => unsafe { file_printf!(ms, c", %s: %u".as_ptr(), name, property.value.word) },
            4 => unsafe {
                file_printf!(
                    ms,
                    c", %s: %g".as_ptr(),
                    name,
                    f64::from(f32::from_bits(property.value.word)),
                )
            },
            5 => unsafe {
                file_printf!(
                    ms,
                    c", %s: %g".as_ptr(),
                    name,
                    f64::from_bits(property.value.long),
                )
            },
            STRING | WIDE_STRING => {
                let value = unsafe { &property.value.string };
                if value.len <= 1 {
                    return 0;
                }
                // The property parser bounds this range against the live summary stream.
                let text = unsafe { std::slice::from_raw_parts(value.data, value.len as usize) };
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
                if self.description() && len != 0 {
                    return unsafe {
                        file_printf!(
                            ms,
                            c", %s: %s".as_ptr(),
                            name,
                            printable.as_ptr().cast::<c_char>(),
                        )
                    };
                }
                if !self.description() && mime.is_none() && property.id == 18 {
                    *mime = application_mime(&printable[..len], APPLICATIONS);
                }
                0
            }
            0x40 => {
                let ticks = unsafe { property.value.long } as i64;
                if !self.description() || ticks == 0 {
                    return 0;
                }
                let mut time = [0; 64];
                unsafe {
                    if ticks < 1_000_000_000_000_000 {
                        cdf_print_elapsed_time(time.as_mut_ptr(), time.len(), ticks);
                    } else {
                        let seconds = php_rs_cdf_timestamp_seconds(ticks);
                        php_rs_cdf_ctime(&seconds, time.as_mut_ptr());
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

    fn summary(&self, doc: &Document, stream: &Stream) -> c_int {
        let Some((summary, properties, count)) = unsafe { stream.bytes() }.and_then(unpack_summary)
        else {
            return -1;
        };
        let values =
            unsafe { std::slice::from_raw_parts(properties.0.as_ptr().cast::<Property>(), count) };
        let msi = doc.root.is_some_and(|entry| entry.storage_uuid == MSI_UUID);
        if self.description() {
            let endian = if summary.byte_order == 0xfffe {
                c"Little"
            } else {
                c"Big"
            };
            let low = c_int::from(summary.os_version & 255);
            let high = c_int::from(summary.os_version >> 8);
            let ms = self.ms;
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
        for property in values {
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

    fn directory(&self, entries: &[DirectoryEntry]) -> c_int {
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
    info: &'a Info,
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
        let mut stream = MaybeUninit::uninit();
        let status = unsafe {
            read_sector_chain(
                self.info,
                self.header,
                self.table,
                self.short_table,
                self.short_stream,
                entry.first_sector,
                entry.size as usize,
                stream.as_mut_ptr(),
            )
        };
        (status == 0).then(|| unsafe { stream.assume_init() })
    }
}

pub(super) unsafe fn detect(ms: *mut magic_set, buffer: &Buffer<'_>, flags: c_int) -> c_int {
    if flags & (APPLE | EXTENSION) != 0 {
        return 0;
    }
    let input = buffer.input().unwrap_or_default();
    let info = Info {
        fd: buffer.fd(),
        buffer: input.as_ptr(),
        len: input.len(),
    };
    let output = Output { ms, flags };
    let mut header = MaybeUninit::uninit();
    if unsafe { cdf_read_header(&info, header.as_mut_ptr()) } < 0 {
        return 0;
    }
    let header = unsafe { header.assume_init() };
    let mut table = MaybeUninit::uninit();
    if unsafe { cdf_read_sat(&info, &header, table.as_mut_ptr()) } < 0 {
        return output.fallback(c"Can't read SAT");
    }
    let table = unsafe { table.assume_init() };
    let mut short_table = MaybeUninit::uninit();
    if unsafe { cdf_read_ssat(&info, &header, &table, short_table.as_mut_ptr()) } < 0 {
        return output.fallback(c"Can't read SSAT");
    }
    let short_table = unsafe { short_table.assume_init() };
    let mut directory = MaybeUninit::uninit();
    if unsafe { cdf_read_dir(&info, &header, &table, directory.as_mut_ptr()) } < 0 {
        return output.fallback(c"Can't read directory");
    }
    let directory = unsafe { directory.assume_init() };
    let entries = unsafe { directory.entries() };
    let root = entries.iter().find(|entry| entry.kind == ROOT_STORAGE);
    let short_stream = if let Some(root) = root.filter(|entry| entry.first_sector >= 0) {
        let mut stream = MaybeUninit::uninit();
        if unsafe {
            read_long_sector_chain(
                &info,
                &header,
                &table,
                root.first_sector,
                root.size as usize,
                stream.as_mut_ptr(),
            )
        } < 0
        {
            return output.fallback(c"Cannot read short stream");
        }
        unsafe { stream.assume_init() }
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
        if unsafe { stream.bytes() }.is_some_and(|data| data.starts_with(b"HWP Document File")) {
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
