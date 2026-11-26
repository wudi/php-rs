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

//! Checked CDF decoding, borrowed input and owned storage.

#![forbid(unsafe_code)]

use std::ffi::{c_char, c_int};
use std::os::fd::BorrowedFd;

const MAGIC: u64 = 0xe11a_b1a1_e011_cfd0;
const HEADER_SIZE: usize = 512;
const DIRECTORY_ENTRY_SIZE: usize = 128;
pub(super) const USER_STREAM: c_int = 2;
pub(super) const ROOT_STORAGE: u8 = 5;
const END_OF_CHAIN: i32 = -2;
const LOOP_LIMIT: usize = 10_000;

pub(super) struct Info<'a> {
    pub(super) fd: Option<BorrowedFd<'a>>,
    pub(super) buffer: &'a [u8],
}

#[repr(C)]
pub(super) struct Header {
    pub(super) magic: u64,
    pub(super) uuid: [u64; 2],
    pub(super) revision: u16,
    pub(super) version: u16,
    pub(super) byte_order: u16,
    pub(super) sector_shift: u16,
    pub(super) short_sector_shift: u16,
    pub(super) reserved: [u8; 10],
    pub(super) sat_sectors: u32,
    pub(super) directory_sector: u32,
    pub(super) reserved2: [u8; 4],
    pub(super) min_standard_stream_size: u32,
    pub(super) short_sat_sector: i32,
    pub(super) short_sat_sectors: u32,
    pub(super) master_sat_sector: i32,
    pub(super) master_sat_sectors: u32,
    pub(super) master_sat: [i32; 109],
}

#[repr(C)]
#[derive(Clone, Default)]
pub(super) struct DirectoryEntry {
    pub(super) name: [u16; 32],
    pub(super) name_len: u16,
    pub(super) kind: u8,
    pub(super) color: u8,
    pub(super) left_child: i32,
    pub(super) right_child: i32,
    pub(super) storage: i32,
    pub(super) storage_uuid: [u64; 2],
    pub(super) flags: u32,
    pub(super) created: i64,
    pub(super) modified: i64,
    pub(super) first_sector: i32,
    pub(super) size: u32,
    pub(super) reserved: u32,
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

fn bytes<const N: usize>(data: &[u8], offset: usize) -> [u8; N] {
    data[offset..offset + N].try_into().unwrap()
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

pub(super) struct Stream {
    data: Vec<u8>,
    sectors: usize,
    sector_size: usize,
}

impl Stream {
    pub(super) const EMPTY: Self = Self {
        data: Vec::new(),
        sectors: 0,
        sector_size: 0,
    };

    pub(super) fn bytes(&self) -> Option<&[u8]> {
        let len = self.sectors.checked_mul(self.sector_size)?;
        (len != 0).then(|| self.data.get(..len)).flatten()
    }
}

pub(super) struct SectorTable {
    data: Vec<u8>,
    sectors: usize,
}

impl SectorTable {
    fn entries(&self, sector_size: usize) -> &[u8] {
        let Some(len) = self.sectors.checked_mul(sector_size) else {
            return &[];
        };
        self.data.get(..len / 4 * 4).unwrap_or_default()
    }
}

pub(super) struct Directory(Vec<DirectoryEntry>);

impl Directory {
    pub(super) fn entries(&self) -> &[DirectoryEntry] {
        &self.0
    }
}

fn allocation_allowed(count: usize, size: usize) -> bool {
    count
        .checked_mul(size)
        .is_some_and(|bytes| !crate::mem::overflow_pending() && !crate::mem::demand(bytes))
}

// The stride is the replaced native allocation's demand, independent of Rust-only
// representation metadata. All backing allocations remain outside PHP charges.
fn zeroed<T: Default + Clone>(count: usize, stride: usize) -> Option<Vec<T>> {
    if !allocation_allowed(count, stride) {
        return None;
    }
    let _pause = crate::mem::pause();
    let mut data = Vec::new();
    data.try_reserve_exact(count).ok()?;
    data.resize(count, T::default());
    Some(data)
}

fn read_error(error: c_int) -> c_int {
    super::cdf_native::read_error(error)
}

impl Info<'_> {
    fn read(&self, offset: usize, output: &mut [u8]) -> bool {
        let Some(end) = offset.checked_add(output.len()) else {
            read_error(libc::EINVAL);
            return false;
        };
        if let Some(input) = self.buffer.get(offset..end) {
            output.copy_from_slice(input);
            return true;
        }
        let Ok(offset) = libc::off_t::try_from(offset) else {
            read_error(libc::EINVAL);
            return false;
        };
        let Some(fd) = self.fd else {
            read_error(libc::EINVAL);
            return false;
        };
        super::buffer_native::read_tail(fd, offset, output)
    }
}

pub(super) fn read_header(info: &Info<'_>) -> Option<Header> {
    let mut bytes = [0; HEADER_SIZE];
    if !info.read(0, &mut bytes) {
        return None;
    }
    let decoded = Header::decode(&bytes);
    if decoded.magic != MAGIC || decoded.sector_shift > 20 || decoded.short_sector_shift > 20 {
        read_error(0);
        return None;
    }
    Some(decoded)
}

fn read_sector(info: &Info<'_>, output: &mut [u8], header: &Header, sector: i32) -> bool {
    let size = 1usize << header.sector_shift;
    let Some(position) = usize::try_from(sector)
        .ok()
        .and_then(|sector| sector.checked_add(1))
        .and_then(|sector| sector.checked_mul(size))
    else {
        return false;
    };
    output.len() == size && info.read(position, output)
}

fn read_short_sector(stream: &Stream, output: &mut [u8], header: &Header, sector: i32) -> bool {
    let size = 1usize << header.short_sector_shift;
    let Some(position) = usize::try_from(sector)
        .ok()
        .and_then(|sector| sector.checked_mul(size))
    else {
        return false;
    };
    let stream_size = stream.sectors.checked_mul(1usize << header.sector_shift);
    let end = position.checked_add(output.len());
    let input = end.and_then(|end| stream.data.get(position..end));
    if output.len() != size
        || !end.zip(stream_size).is_some_and(|(end, size)| end <= size)
        || input.is_none()
    {
        read_error(0);
        return false;
    }
    output.copy_from_slice(input.unwrap());
    true
}

fn next_sector(table: &[u8], sector: i32) -> Option<i32> {
    let start = usize::try_from(sector).ok()?.checked_mul(4)?;
    Some(i32::from_le_bytes(*table.get(start..)?.first_chunk::<4>()?))
}

fn chain_len(table: &[u8], mut sector: i32) -> Option<usize> {
    if sector == END_OF_CHAIN {
        return Some(0);
    }
    for visited in 1..=LOOP_LIMIT {
        sector = next_sector(table, sector)?;
        if sector < 0 {
            return Some(visited);
        }
    }
    None
}

fn read_chain(
    table: &[u8],
    mut sector: i32,
    size: usize,
    mut read_sector: impl FnMut(&mut [u8], i32) -> bool,
) -> Option<(Vec<u8>, usize)> {
    let Some(count) = chain_len(table, sector) else {
        read_error(0);
        return None;
    };
    let mut buffer = zeroed(count.checked_mul(size)?, 1)?;
    for index in 0..count {
        if !read_sector(&mut buffer[index * size..(index + 1) * size], sector) {
            return None;
        }
        sector = next_sector(table, sector)?;
    }
    Some((buffer, count))
}

pub(super) fn read_long_sector_chain(
    info: &Info<'_>,
    header: &Header,
    table: &SectorTable,
    sector: i32,
    len: usize,
) -> Option<Stream> {
    let size = 1usize << header.sector_shift;
    let result = if sector == END_OF_CHAIN || len == 0 {
        None
    } else {
        read_chain(table.entries(size), sector, size, |output, sector| {
            let result = read_sector(info, output, header, sector);
            if !result {
                read_error(0);
            }
            result
        })
    };
    finish_stream(result, size)
}

pub(super) fn read_sector_chain(
    info: &Info<'_>,
    header: &Header,
    table: &SectorTable,
    short_table: &SectorTable,
    short_stream: &Stream,
    sector: i32,
    len: usize,
) -> Option<Stream> {
    if len >= header.min_standard_stream_size as usize || short_stream.data.is_empty() {
        return read_long_sector_chain(info, header, table, sector, len);
    }
    let size = 1usize << header.short_sector_shift;
    let result = read_chain(
        short_table.entries(1usize << header.sector_shift),
        sector,
        size,
        |output, sector| read_short_sector(short_stream, output, header, sector),
    );
    finish_stream(result, size)
}

fn finish_stream(result: Option<(Vec<u8>, usize)>, sector_size: usize) -> Option<Stream> {
    let (data, sectors) = result?;
    Some(Stream {
        data,
        sectors,
        sector_size,
    })
}

pub(super) fn read_sat(info: &Info<'_>, header: &Header) -> Option<SectorTable> {
    let size = 1usize << header.sector_shift;
    let entries_per_sector = size / 4;
    let extended_entries = entries_per_sector.saturating_sub(1);
    let extended_sectors = header.master_sat_sectors as usize;
    let inline_entries = header.master_sat.iter().take_while(|&&id| id != -1).count();
    let limit = u32::MAX as usize / (64 * size);
    let extended_count = extended_entries.checked_mul(extended_sectors)?;
    if inline_entries > limit
        || extended_count > limit
        || (entries_per_sector == 0 && extended_sectors != 0)
    {
        read_error(0);
        return None;
    }
    let capacity = inline_entries + extended_count;
    let mut table = zeroed(capacity.checked_mul(size)?, 1)?;
    let mut sectors = 0;
    let mut append = |id| {
        if sectors >= capacity {
            read_error(0);
            return false;
        }
        let read = read_sector(
            info,
            &mut table[sectors * size..(sectors + 1) * size],
            header,
            id,
        );
        sectors += 1;
        read
    };
    for &id in header.master_sat.iter().take_while(|&&id| id >= 0) {
        if !append(id) {
            return None;
        }
    }
    let mut master = zeroed(size, 1)?;
    let mut next = header.master_sat_sector;
    'master: for index in 0..extended_sectors {
        if next < 0 {
            break;
        }
        if index >= LOOP_LIMIT {
            read_error(0);
            return None;
        }
        if !read_sector(info, &mut master, header, next) {
            return None;
        }
        let (link, ids) = master.as_chunks::<4>().0.split_last()?;
        for id in ids.iter().copied().map(i32::from_le_bytes) {
            if id < 0 {
                break 'master;
            }
            if !append(id) {
                return None;
            }
        }
        next = i32::from_le_bytes(*link);
    }
    Some(SectorTable {
        data: table,
        sectors,
    })
}

pub(super) fn read_ssat(
    info: &Info<'_>,
    header: &Header,
    table: &SectorTable,
) -> Option<SectorTable> {
    let size = 1usize << header.sector_shift;
    let (data, sectors) = read_chain(
        table.entries(size),
        header.short_sat_sector,
        size,
        |output, sector| read_sector(info, output, header, sector),
    )?;
    Some(SectorTable { data, sectors })
}

pub(super) fn read_directory(
    info: &Info<'_>,
    header: &Header,
    table: &SectorTable,
) -> Option<Directory> {
    let size = 1usize << header.sector_shift;
    let table = table.entries(size);
    let mut sector = header.directory_sector as i32;
    let Some(sectors) = chain_len(table, sector) else {
        read_error(0);
        return None;
    };
    let per_sector = size / DIRECTORY_ENTRY_SIZE;
    let len = sectors.checked_mul(per_sector)?;
    let mut directory = zeroed(len, size_of::<DirectoryEntry>())?;
    let mut buffer = zeroed(size, 1)?;
    for index in 0..sectors {
        if !read_sector(info, &mut buffer, header, sector) {
            read_error(0);
            return None;
        }
        for (offset, bytes) in buffer
            .as_chunks::<DIRECTORY_ENTRY_SIZE>()
            .0
            .iter()
            .enumerate()
        {
            directory[index * per_sector + offset] = DirectoryEntry::decode(bytes);
        }
        sector = next_sector(table, sector)?;
    }
    Some(Directory(directory))
}
pub(super) fn find_stream(entries: &[DirectoryEntry], name: &[u8], kind: c_int) -> Option<usize> {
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

pub(super) struct SummaryHeader {
    pub(super) byte_order: u16,
    pub(super) os_version: u16,
    pub(super) os: u16,
}

#[derive(Clone, Default)]
pub(super) struct Property<'a> {
    pub(super) id: u32,
    pub(super) kind: u32,
    pub(super) scalar: u64,
    pub(super) text: Option<&'a [u8]>,
}

// Native v19 Property was two u32s and a 16-byte, eight-aligned union.
// Keep its demand/limit stride even though the safe borrowed representation grows.
const PROPERTY_STRIDE: usize = 24;
const PROPERTY_LIMIT: usize = u32::MAX as usize / (64 * PROPERTY_STRIDE);
const VECTOR: u32 = 0x1000;
const UNSUPPORTED_FLAGS: u32 = 0xe000;
const TYPE_MASK: u32 = 0xfff;
pub(super) const STRING: u32 = 0x1e;
pub(super) const WIDE_STRING: u32 = 0x1f;

fn read_u32(data: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from_le_bytes(*data.get(offset..)?.first_chunk::<4>()?))
}

fn scalar_value(kind: u32, data: &[u8]) -> u64 {
    if kind & VECTOR == 0 {
        match kind & TYPE_MASK {
            0x02 => {
                if let Some(raw) = data.first_chunk::<2>() {
                    return u64::from(u16::from_le_bytes(*raw));
                }
            }
            0x03 | 0x04 | 0x0b | 0x13 => {
                if let Some(raw) = data.first_chunk::<4>() {
                    return u64::from(u32::from_le_bytes(*raw));
                }
            }
            0x05 | 0x14 | 0x15 | 0x40 => {
                if let Some(raw) = data.first_chunk::<8>() {
                    return u64::from_le_bytes(*raw);
                }
            }
            _ => {}
        }
    }
    0
}

fn summary_properties(data: &[u8], offset: usize) -> Option<Vec<Property<'_>>> {
    if offset > u32::MAX as usize / 4 {
        return None;
    }
    let section_len = read_u32(data, offset)? as usize;
    let count = read_u32(data, offset + 4)? as usize;
    if !(9..=u32::MAX as usize / 64).contains(&section_len) || count > PROPERTY_LIMIT {
        return None;
    }
    let section = data.get(offset..offset + section_len)?;
    // PHP bounds the index table against the stream, and values against the section.
    let index_table = data.get(offset + 8..)?;
    let mut capacity = count;
    let mut properties: Vec<Property<'_>> = zeroed(capacity, PROPERTY_STRIDE)?;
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
            properties[index] = Property {
                id,
                kind,
                scalar: if kind & UNSUPPORTED_FLAGS == 0 {
                    scalar_value(kind, value.get(payload_offset..)?)
                } else {
                    0
                },
                text: None,
            };
            index += 1;
            continue;
        }
        if elements > 1 {
            capacity += elements;
            if capacity > PROPERTY_LIMIT || !allocation_allowed(capacity, PROPERTY_STRIDE) {
                return None;
            }
            let _pause = crate::mem::pause();
            properties
                .try_reserve_exact(capacity - properties.len())
                .ok()?;
            properties.resize(capacity, Property::default());
        }
        let mut cursor = payload_offset;
        for element in 0..elements.min(count - index) {
            let len = read_u32(value, cursor)? as usize;
            let start = cursor + 4;
            let text = value.get(start..start + len)?;
            properties[index] = Property {
                id: if element == 0 { id } else { 0 },
                kind: if element == 0 { kind } else { 1 },
                scalar: 0,
                text: Some(text),
            };
            index += 1;
            cursor += len.div_ceil(2) * 4;
        }
    }
    properties.truncate(count);
    Some(properties)
}

pub(super) fn unpack_summary(data: &[u8]) -> Option<(SummaryHeader, Vec<Property<'_>>)> {
    let offset = read_u32(data, 44)? as usize;
    let properties = summary_properties(data, offset)?;
    let header = SummaryHeader {
        byte_order: u16::from_le_bytes(bytes(data, 0)),
        os_version: u16::from_le_bytes(bytes(data, 4)),
        os: u16::from_le_bytes(bytes(data, 6)),
    };
    Some((header, properties))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sector_chains_decode_wire_order_and_reject_cycles_and_missing_links() {
        let table = [1i32, -2, 0].map(i32::to_le_bytes).concat();
        assert_eq!(chain_len(&table, 0), Some(2));
        assert_eq!(chain_len(&table, 2), Some(3));
        assert_eq!(chain_len(&table, END_OF_CHAIN), Some(0));
        assert_eq!(chain_len(&table, -1), None);
        assert_eq!(chain_len(&table, 3), None);
        assert_eq!(chain_len(&[0; 4], 0), None);
        assert_eq!(chain_len(&table[..5], 0), None);
    }

    #[test]
    fn vector_strings_keep_borrowed_ranges_original_count_and_alignment() {
        let mut section = [0u8; 76];
        for (offset, value) in [
            (0, 76u32),
            (4, 3),
            (8, 18),
            (12, 32),
            (24, 14),
            (28, 64),
            (32, VECTOR | STRING),
            (36, 2),
            (40, 4),
            (48, 4),
            (64, 3),
            (68, 42),
        ] {
            section[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        }
        section[44..48].copy_from_slice(b"abc\0");
        section[52..56].copy_from_slice(b"def\0");
        let properties = summary_properties(&section, 0).unwrap();
        assert_eq!(properties.len(), 3);
        assert_eq!(
            (properties[0].id, properties[0].kind),
            (18, VECTOR | STRING)
        );
        assert_eq!(properties[0].text, Some(b"abc\0".as_slice()));
        assert_eq!((properties[1].id, properties[1].kind), (0, 1));
        assert_eq!(properties[1].text, Some(b"def\0".as_slice()));
        assert_eq!((properties[2].id, properties[2].scalar), (14, 42));
        assert_eq!(properties[0].text.unwrap().as_ptr(), section[44..].as_ptr());
        section[40..44].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(summary_properties(&section, 0).is_none());
    }

    #[test]
    fn failed_chain_releases_excluded_storage_and_success_owns_independent_bytes() {
        crate::mem::calibrate();
        let table = [1i32, -2].map(i32::to_le_bytes).concat();
        let before = crate::mem::usage_now();
        assert!(
            read_chain(&table, 0, 512, |out, sector| {
                out.fill(sector as u8 + 1);
                sector == 0
            })
            .is_none()
        );
        assert_eq!(crate::mem::usage_now(), before);
        let (bytes, sectors) = read_chain(&table, 0, 512, |out, sector| {
            out.fill(sector as u8 + 1);
            true
        })
        .unwrap();
        assert_eq!(sectors, 2);
        assert_eq!(&bytes[..512], &[1; 512]);
        assert_eq!(&bytes[512..], &[2; 512]);
        assert_eq!(crate::mem::usage_now(), before);
        drop(bytes);
        assert_eq!(crate::mem::usage_now(), before);
    }
}
