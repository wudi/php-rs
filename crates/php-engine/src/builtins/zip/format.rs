//! Parse the central directory with zip-rs. Keep both sets of extra fields
//! and raw names, so a metadata edit can copy the compressed data verbatim.
use std::fs::File;
use std::io::{self, BufReader, Seek, SeekFrom, Write};
use std::os::unix::fs::FileExt;
use std::rc::Rc;

use super::backend::{Entry, Result, Slot, Source, system};
use super::codec;
use crate::zip_writer::{dos_timestamp, finish};

const LIMIT: u64 = u32::MAX as u64;

fn word(bytes: &[u8], pos: usize) -> u16 {
    u16::from_le_bytes([bytes[pos], bytes[pos + 1]])
}

fn unix_time(dos: u32) -> i64 {
    // SAFETY: tm contains only integers and a pointer. mktime reads the
    // calendar fields below and fills in the local time zone and DST.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    tm.tm_year = 80 + (dos >> 25) as i32;
    tm.tm_mon = ((dos >> 21) & 15) as i32 - 1;
    tm.tm_mday = ((dos >> 16) & 31) as i32;
    tm.tm_hour = ((dos >> 11) & 31) as i32;
    tm.tm_min = ((dos >> 5) & 63) as i32;
    tm.tm_sec = ((dos & 31) * 2) as i32;
    tm.tm_isdst = -1;
    unsafe { libc::mktime(&mut tm) }
}

fn extra(file: &File, pos: u64, len: u16, entry: &mut Entry, central: bool) -> Result<Vec<u8>> {
    let mut data = vec![0; len as usize];
    file.read_exact_at(&mut data, pos).map_err(|_| (21, 0))?;
    let mut keep = Vec::new();
    let mut rest = &data[..];
    while rest.len() >= 4 {
        let tag = word(rest, 0);
        let size = 4 + word(rest, 2) as usize;
        let field = rest.get(..size).ok_or((21, 0))?;
        match tag {
            1 => {} // regenerate ZIP64 with the new offsets
            0x9901 => {
                if central && entry.method == 99 {
                    if field.len() != 11 || &field[6..8] != b"AE" || !(1..=3).contains(&field[8]) {
                        return Err((21, 0));
                    }
                    entry.ae2 = word(field, 4) == 2;
                    entry.encryption = 256 + u16::from(field[8]);
                    entry.method = i32::from(word(field, 9));
                }
            }
            0x7075 | 0x6375 if field.len() >= 9 && field[4] == 1 => {
                // Info-ZIP Unicode path/comment fields override the legacy bytes.
                let target = if tag == 0x7075 {
                    &mut entry.name
                } else {
                    &mut entry.comment
                };
                if central
                    && crc32fast::hash(target).to_le_bytes() == field[5..9]
                    && std::str::from_utf8(&field[9..]).is_ok()
                {
                    *target = field[9..].to_vec();
                    entry.utf8 = true;
                }
            }
            _ => keep.extend_from_slice(field),
        }
        rest = &rest[size..];
    }
    if rest.iter().any(|&b| b != 0) {
        return Err((21, 0));
    }
    Ok(keep)
}

pub(super) fn open(file: File, check: bool) -> Result<(Vec<Entry>, Vec<u8>, bool)> {
    let file = Rc::new(file);
    let archive = zip::ZipArchive::new(BufReader::new(&*file)).map_err(|err| {
        // PHP distinguishes an incomplete end record from a missing
        // end record following a local file header.
        let mut signature = [0; 4];
        let mut end = [0; 22];
        let size = file.metadata().map_or(0, |m| m.len());
        let partial_end = file
            .read_at(&mut end, size.saturating_sub(22))
            .is_ok_and(|n| end[..n].windows(4).any(|s| s == b"PK\x05\x06") && size > 4);
        match err {
            zip::result::ZipError::UnsupportedArchive(s) if s.contains("multi-disk") => (1, 0),
            _ if partial_end => (21, 0),
            _ if file.read_exact_at(&mut signature, 0).is_ok() && &signature == b"PK\x03\x04" => {
                (35, 0)
            }
            _ => (19, 0),
        }
    })?;
    let mut result = Vec::new();
    let file_size = file.metadata().map_err(system(5))?.len();
    let mut directory_end = archive.central_directory_start();
    let mut record = |member: zip::read::ZipFileEntry<'_>| -> Result<()> {
        let pos = member.central_header_start();
        let mut h = [0; 46];
        file.read_exact_at(&mut h, pos).map_err(|_| (21, 0))?;
        directory_end =
            pos + 46 + u64::from(word(&h, 28)) + u64::from(word(&h, 30)) + u64::from(word(&h, 32));
        let local = member.header_start();
        let mut l = [0; 30];
        file.read_exact_at(&mut l, local).map_err(|_| (21, 0))?;
        if &l[..4] != b"PK\x03\x04" {
            return Err((21, 0));
        }
        let data = local + 30 + u64::from(word(&l, 26)) + u64::from(word(&l, 28));
        let size = member.compressed_size();
        if data > file_size || size > file_size - data {
            return Err((21, 0));
        }
        if check {
            let mut name = vec![0; word(&l, 26) as usize];
            file.read_exact_at(&mut name, local + 30)
                .map_err(|_| (21, 0))?;
            if name != member.name_raw()
                || l[8..10] != h[10..12]
                || (l[6] & 8 == 0
                    && (l[14..18] != h[16..20]
                        || (l[18..22] != [255; 4] && l[18..22] != h[20..24])
                        || (l[22..26] != [255; 4] && l[22..26] != h[24..28])))
            {
                return Err((21, 0));
            }
        }
        let flags = word(&h, 8);
        let stamp = u32::from_le_bytes(h[12..16].try_into().unwrap());
        let mut entry = Entry {
            name: member.name_raw().to_vec(),
            comment: member.comment_raw().to_vec(),
            utf8: flags & 2048 != 0,
            source: Source::Packed {
                file: file.clone(),
                offset: data,
            },
            size: member.size(),
            compressed: size,
            crc: member.crc32(),
            method: i32::from(word(&h, 10)),
            level: 0,
            encryption: flags & 1,
            password: None,
            cp437: false,
            dos_time: Some(stamp),
            mtime: unix_time(stamp),
            opsys: h[5],
            attributes: member.external_attributes(),
            internal: word(&h, 36),
            flags,
            version: word(&h, 6),
            made_by: h[4],
            ae2: false,
            recode: false,
            compression_set: false,
            encryption_set: false,
            attributes_set: false,
            local_extra: vec![],
            central_extra: vec![],
        };
        entry.central_extra = extra(
            &file,
            pos + 46 + u64::from(word(&h, 28)),
            word(&h, 30),
            &mut entry,
            true,
        )?;
        entry.local_extra = extra(
            &file,
            local + 30 + u64::from(word(&l, 26)),
            word(&l, 28),
            &mut entry,
            false,
        )?;
        for b in &mut entry.name {
            if *b == 0 {
                *b = b' ';
            }
        }
        result.push(entry);
        Ok(())
    };
    // The normal index coalesces entries by name. PHP also exposes every
    // physical slot by index, and CHECKCONS rejects duplicate names.
    if archive.has_duplicate_names() {
        if check {
            return Err((10, 0));
        }
        let mut duplicates =
            zip::unstable::read::ZipIterable::try_new(BufReader::new(&*file), Default::default())
                .map_err(|_| (21, 0))?;
        for member in duplicates.files().map_err(|_| (21, 0))? {
            record(member.map_err(|_| (21, 0))?)?;
        }
    } else {
        for i in 0..archive.len() {
            record(archive.by_index_data(i).map_err(|_| (21, 0))?)?;
        }
    }
    let comment = archive.comment();
    let torrent = if comment.len() == 22 && comment.starts_with(b"TORRENTZIPPED-") {
        let mut pos = archive.central_directory_start();
        let mut hash = crc32fast::Hasher::new();
        let mut buf = [0; 8192];
        while pos < directory_end {
            let n = (directory_end - pos).min(buf.len() as u64) as usize;
            file.read_exact_at(&mut buf[..n], pos).map_err(system(5))?;
            hash.update(&buf[..n]);
            pos += n as u64;
        }
        format!("{:08X}", hash.finalize()).as_bytes() == &comment[14..]
    } else {
        false
    };
    Ok((result, comment.to_vec(), torrent))
}

impl Entry {
    pub(super) fn timestamp(&self) -> Result<u32> {
        if let Some(stamp) = self.dos_time {
            return Ok(stamp);
        }
        dos_timestamp(self.mtime).map_err(system(18))
    }

    pub(super) fn header(&self, offset: u64, central: bool, local64: bool) -> Result<Vec<u8>> {
        let mut extra = Vec::new();
        if central {
            for n in [self.size, self.compressed, offset] {
                if n >= LIMIT {
                    extra.extend_from_slice(&n.to_le_bytes());
                }
            }
        } else if local64 {
            extra.extend_from_slice(&self.size.to_le_bytes());
            extra.extend_from_slice(&self.compressed.to_le_bytes());
        }
        let mut version = self.version;
        if !extra.is_empty() {
            version = version.max(45);
            extra.splice(..0, [1, 0, extra.len() as u8, 0]);
        }
        let mut method = self.method.max(0) as u16;
        if (257..=259).contains(&self.encryption) {
            extra.extend_from_slice(&[
                1,
                0x99,
                7,
                0,
                if self.ae2 { 2 } else { 1 },
                0,
                b'A',
                b'E',
                self.encryption as u8,
            ]);
            extra.extend_from_slice(&method.to_le_bytes());
            method = 99;
        }
        extra.extend_from_slice(if central {
            &self.central_extra
        } else {
            &self.local_extra
        });
        let mut h = Vec::with_capacity(46 + self.name.len() + extra.len());
        if central {
            h.extend_from_slice(b"PK\x01\x02");
            h.extend_from_slice(&[self.made_by, self.opsys]);
        } else {
            h.extend_from_slice(b"PK\x03\x04");
        }
        for value in [version, self.flags, method] {
            h.extend_from_slice(&value.to_le_bytes());
        }
        h.extend_from_slice(&self.timestamp()?.to_le_bytes());
        let descriptor = !central && self.flags & 8 != 0;
        h.extend_from_slice(&if descriptor || self.ae2 { 0 } else { self.crc }.to_le_bytes());
        for n in [self.compressed, self.size] {
            let v = if !central && local64 {
                u32::MAX
            } else if descriptor {
                0
            } else {
                n.min(LIMIT) as u32
            };
            h.extend_from_slice(&v.to_le_bytes());
        }
        for size in [self.name.len(), extra.len()] {
            h.extend_from_slice(&u16::try_from(size).map_err(|_| (18, 0))?.to_le_bytes());
        }
        if central {
            h.extend_from_slice(&(self.comment.len() as u16).to_le_bytes());
            h.extend_from_slice(&[0, 0]);
            h.extend_from_slice(&self.internal.to_le_bytes());
            h.extend_from_slice(&self.attributes.to_le_bytes());
            h.extend_from_slice(&(offset.min(LIMIT) as u32).to_le_bytes());
        }
        h.extend_from_slice(&self.name);
        h.extend_from_slice(&extra);
        if central {
            h.extend_from_slice(&self.comment);
        }
        Ok(h)
    }
}

pub(super) fn write(
    out: &mut File,
    slots: &[Slot],
    comment: &[u8],
    password: Option<&[u8]>,
    torrent: bool,
    mut progress: impl FnMut(f64) -> bool,
) -> Result<()> {
    let mut members: Vec<_> = slots.iter().filter(|slot| !slot.deleted).collect();
    if torrent {
        members
            .sort_by_cached_key(|slot| slot.current.as_ref().map(|e| e.name.to_ascii_lowercase()));
    }
    let mut directory = Vec::new();
    let count = members.len();
    if !progress(0.0) {
        return Err((32, 0));
    }
    for (i, slot) in members.into_iter().enumerate() {
        if !progress(i as f64 / count as f64) {
            return Err((32, 0));
        }
        let entry = slot.current.as_deref().ok_or((20, 0))?;
        let original = slot.original.as_deref();
        let mut e = entry.clone();
        // A new source supplies its own compression and Unix mode at close
        // unless the caller explicitly chose them for this transaction.
        if !e.compression_set && !matches!(e.source, Source::Packed { .. }) {
            e.method = -1;
        }
        if !e.attributes_set
            && let Source::Path { mode, .. } = &e.source
        {
            e.opsys = 3;
            e.attributes = *mode << 16;
        }
        if torrent {
            e.recode = true;
            e.method = 8;
            e.level = 9;
            e.made_by = 0;
            e.opsys = 0;
            e.attributes = 0;
            e.internal = 0;
            e.dos_time = Some(0x2198bc00); // 1996-12-24 23:32:00
            e.local_extra.clear();
            e.central_extra.clear();
            e.comment.clear();
            e.encryption = 0;
        }
        if e.recode {
            e.flags = match e.encryption {
                0 => 0,
                1 => 9,
                _ => 1,
            };
            e.ae2 = e.encryption >= 257 && e.size < 20;
        }
        if e.utf8 || (!e.comment.is_ascii() && std::str::from_utf8(&e.comment).is_ok()) {
            e.flags |= 2048;
        } else {
            e.flags &= !2048;
        }
        let offset = out.stream_position().map_err(system(4))?;
        let local64 =
            e.size >= LIMIT || e.compressed >= LIMIT || (e.recode && e.size > LIMIT - LIMIT / 50);
        let data = offset + e.header(offset, false, local64)?.len() as u64;
        out.seek(SeekFrom::Start(data)).map_err(system(4))?;
        if e.recode {
            let source = if matches!(e.source, Source::Packed { .. }) {
                original.ok_or((18, 0))?
            } else {
                entry
            };
            let mut reader = codec::Reader::open(source, 0, password)?;
            codec::encode(&mut e, &mut reader, out, password)?;
            if e.method == 14 || (e.method == 8 && matches!(e.level, 0 | 8 | 9)) {
                e.flags |= 2;
            }
            e.version = match e.method {
                0 if entry.method == 0 => 10,
                12 => 46,
                14 => 63,
                _ => 20,
            };
            if e.encryption >= 257 {
                e.version = e.version.max(51);
            }
            if e.encryption == 1 {
                e.version = e.version.max(20);
            }
        } else {
            let mut reader = codec::Reader::open(&e, 32, None)?;
            if io::copy(&mut reader, out).map_err(system(5))? != e.compressed {
                return Err((17, 0));
            }
        }
        let end = out.stream_position().map_err(system(4))?;
        e.compressed = end - data;
        if !local64 && e.compressed >= LIMIT {
            return Err((33, 0));
        }
        out.seek(SeekFrom::Start(offset)).map_err(system(4))?;
        let h = e.header(offset, false, local64)?;
        if offset + h.len() as u64 != data {
            return Err((20, 0));
        }
        out.write_all(&h).map_err(system(6))?;
        out.seek(SeekFrom::Start(end)).map_err(system(4))?;
        if e.flags & 8 != 0 {
            out.write_all(b"PK\x07\x08").map_err(system(6))?;
            out.write_all(&e.crc.to_le_bytes()).map_err(system(6))?;
            for n in [e.compressed, e.size] {
                out.write_all(&n.to_le_bytes()[..if local64 { 8 } else { 4 }])
                    .map_err(system(6))?;
            }
        }
        directory.extend_from_slice(&e.header(offset, true, local64)?);
    }
    let offset = out.stream_position().map_err(system(4))?;
    out.write_all(&directory).map_err(system(6))?;
    let trailer;
    let comment = if torrent {
        trailer = format!("TORRENTZIPPED-{:08X}", crc32fast::hash(&directory));
        trailer.as_bytes()
    } else {
        comment
    };
    finish(out, count as u64, offset, directory.len() as u64, comment).map_err(system(6))?;
    Ok(())
}
