//! Creation of single-disk ZIP archives from regular files and empty directories.
//! Only the central directory and a bounded compression buffer stay in memory.
//! Phar uses its own header and signature layout.

use std::collections::HashSet;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};
use zlib_historic::{EncoderWriter, Level, Params};

const BLOCK: usize = 8192;
const LIMIT: u64 = u32::MAX as u64;

struct Member<'a> {
    name: &'a [u8],
    offset: u64,
    attributes: u32,
    timestamp: u32,
    crc: u32,
    size: u64,
    compressed: u64,
    deflated: bool,
}

pub(crate) fn dos_timestamp(time: libc::time_t) -> io::Result<u32> {
    let mut tm = std::mem::MaybeUninit::uninit();
    // SAFETY: localtime_r initializes the caller's tm on success.
    let tm = unsafe {
        if libc::localtime_r(&time, tm.as_mut_ptr()).is_null() {
            return Err(io::Error::last_os_error());
        }
        tm.assume_init()
    };
    // DOS time has two-second granularity. Only the year is clamped for
    // dates before 1980, and only its low seven bits fit in the field.
    let year = (tm.tm_year.max(80) - 80) as u32;
    Ok((year << 25)
        | ((tm.tm_mon + 1) as u32) << 21
        | (tm.tm_mday as u32) << 16
        | (tm.tm_hour as u32) << 11
        | (tm.tm_min as u32) << 5
        | (tm.tm_sec as u32) >> 1)
}

impl Member<'_> {
    fn local_zip64(&self) -> bool {
        // Reserve space before streaming deflate, including its worst-case
        // expansion for incompressible input.
        self.size >= LIMIT || self.size + self.size.div_ceil(16384) * 5 + 6 > LIMIT
    }

    fn header(&self, central: bool) -> Vec<u8> {
        let mut extra = Vec::new();
        let large = self.size >= LIMIT || self.compressed >= LIMIT;
        if central {
            for n in [self.size, self.compressed, self.offset] {
                if n >= LIMIT {
                    extra.extend_from_slice(&n.to_le_bytes());
                }
            }
        } else if self.local_zip64() {
            // A local ZIP64 field always has both sizes, even if only
            // one of the corresponding central fields needs 64 bits.
            extra.extend_from_slice(&self.size.to_le_bytes());
            extra.extend_from_slice(&self.compressed.to_le_bytes());
        }
        let mut header = Vec::with_capacity(46 + self.name.len() + 28);
        if central {
            header.extend_from_slice(b"PK\x01\x02");
            header.extend_from_slice(&[63, 3]); // Unix, ZIP 6.3
        } else {
            header.extend_from_slice(b"PK\x03\x04");
        }
        let version: u16 = if !extra.is_empty() { 45 } else { 20 };
        let mut flags: u16 = if self.deflated { 2 } else { 0 };
        if !self.name.is_ascii() && std::str::from_utf8(self.name).is_ok() {
            flags |= 1 << 11;
        }
        let method: u16 = if self.deflated { 8 } else { 0 };
        header.extend_from_slice(&version.to_le_bytes());
        header.extend_from_slice(&flags.to_le_bytes());
        header.extend_from_slice(&method.to_le_bytes());
        header.extend_from_slice(&self.timestamp.to_le_bytes());
        header.extend_from_slice(&self.crc.to_le_bytes());
        for n in [self.compressed, self.size] {
            let field = if !central && large {
                LIMIT
            } else {
                n.min(LIMIT)
            };
            header.extend_from_slice(&(field as u32).to_le_bytes());
        }
        header.extend_from_slice(&(self.name.len() as u16).to_le_bytes());
        let extra_len = if extra.is_empty() { 0 } else { extra.len() + 4 };
        header.extend_from_slice(&(extra_len as u16).to_le_bytes());
        if central {
            header.extend_from_slice(&[0; 6]); // comment length, disk, internal attributes
            header.extend_from_slice(&self.attributes.to_le_bytes());
            header.extend_from_slice(&(self.offset.min(LIMIT) as u32).to_le_bytes());
        }
        header.extend_from_slice(self.name);
        if !extra.is_empty() {
            header.extend_from_slice(&1u16.to_le_bytes()); // ZIP64 extended information
            header.extend_from_slice(&(extra.len() as u16).to_le_bytes());
            header.extend_from_slice(&extra);
        }
        header
    }

    fn payload(&mut self, mut file: File, out: &mut File) -> io::Result<()> {
        if self.size == 0 {
            return Ok(());
        }
        let params = Params::raw(Level::L9).mem_level(9);
        let mut buf = [0; BLOCK];
        if self.size <= BLOCK as u64 {
            let input = &mut buf[..self.size as usize];
            file.read_exact(input)?;
            self.crc = crc32fast::hash(input);
            let mut encoder = EncoderWriter::new(Vec::new(), params).map_err(io::Error::other)?;
            encoder.write_all(input)?;
            let compressed = encoder.finish()?;
            // The original bytes are available only until the second input
            // block is read or the first output block has been delivered.
            self.deflated = compressed.len() < input.len() || compressed.len() >= BLOCK;
            return out.write_all(if self.deflated { &compressed } else { input });
        }
        self.deflated = true;
        let mut encoder = EncoderWriter::new(out, params).map_err(io::Error::other)?;
        let mut crc = crc32fast::Hasher::new();
        let mut left = self.size;
        while left > 0 {
            let input = &mut buf[..left.min(BLOCK as u64) as usize];
            file.read_exact(input)?;
            crc.update(input);
            encoder.write_all(input)?;
            left -= input.len() as u64;
        }
        encoder.finish()?;
        self.crc = crc.finalize();
        Ok(())
    }
}

pub(crate) fn finish(
    out: &mut impl Write,
    count: u64,
    offset: u64,
    size: u64,
    comment: &[u8],
) -> io::Result<()> {
    if count > u16::MAX as u64 || size > LIMIT || offset > LIMIT {
        out.write_all(b"PK\x06\x06")?;
        out.write_all(&44u64.to_le_bytes())?;
        out.write_all(&[45, 0, 45, 0])?;
        out.write_all(&[0; 8])?;
        for n in [count, count, size, offset] {
            out.write_all(&n.to_le_bytes())?;
        }
        out.write_all(b"PK\x06\x07")?;
        out.write_all(&0u32.to_le_bytes())?;
        out.write_all(&(offset + size).to_le_bytes())?;
        out.write_all(&1u32.to_le_bytes())?;
    }
    out.write_all(b"PK\x05\x06")?;
    out.write_all(&[0; 4])?;
    let count = count.min(u16::MAX as u64) as u16;
    out.write_all(&count.to_le_bytes())?;
    out.write_all(&count.to_le_bytes())?;
    out.write_all(&(size.min(LIMIT) as u32).to_le_bytes())?;
    out.write_all(&(offset.min(LIMIT) as u32).to_le_bytes())?;
    let len = u16::try_from(comment.len()).map_err(io::Error::other)?;
    out.write_all(&len.to_le_bytes())?;
    out.write_all(comment)
}

/// Write a new ZIP to an empty staging file. Each item supplies an archive
/// path and either a source file with its Unix mode or an empty directory.
/// The caller owns the staging file and publishes it only on success.
pub fn write_to<'a>(
    out: &mut File,
    entries: impl IntoIterator<Item = (&'a Path, Option<(&'a Path, u32)>)>,
) -> io::Result<()> {
    let mut directory = Vec::new();
    let mut names = HashSet::new();
    for (path, source) in entries {
        let mut name = path.as_os_str().as_encoded_bytes().to_vec();
        if source.is_none() && !name.ends_with(b"/") {
            name.push(b'/');
        }
        if name.is_empty() || name.len() > u16::MAX as usize || name.contains(&0) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Invalid ZIP entry name",
            ));
        }
        if !names.insert(name.clone()) {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "File already exists",
            ));
        }
        let (file, size, mode, mtime) = if let Some((source, mode)) = source {
            let file = File::open(source)?;
            let metadata = file.metadata()?;
            let mtime = std::os::unix::fs::MetadataExt::mtime(&metadata);
            (Some(file), metadata.len(), mode, mtime as libc::time_t)
        } else {
            // zip_dir_add creates an empty directory at archive creation time.
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default();
            (None, 0, 0o40777, now.as_secs() as libc::time_t)
        };
        let mut member = Member {
            name: &name,
            offset: out.stream_position()?,
            attributes: mode << 16,
            timestamp: dos_timestamp(mtime)?,
            crc: 0,
            size,
            compressed: 0,
            deflated: false,
        };
        // Reserve the local header and backpatch the final CRC and sizes.
        // This avoids data descriptors and keeps large files streaming.
        let data =
            member.offset + 30 + name.len() as u64 + if member.local_zip64() { 20 } else { 0 };
        out.seek(SeekFrom::Start(data))?;
        if let Some(file) = file {
            member.payload(file, out)?;
        }
        let end = out.stream_position()?;
        member.compressed = end - data;
        out.seek(SeekFrom::Start(member.offset))?;
        let header = member.header(false);
        debug_assert_eq!(member.offset + header.len() as u64, data);
        out.write_all(&header)?;
        out.seek(SeekFrom::Start(end))?;
        directory.extend_from_slice(&member.header(true));
    }
    let offset = out.stream_position()?;
    out.write_all(&directory)?;
    finish(out, names.len() as u64, offset, directory.len() as u64, &[])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zip64_entry_fields_use_size_then_compressed_size_then_offset() {
        let mut member = Member {
            name: b"a",
            offset: LIMIT + 100,
            attributes: 0,
            timestamp: 0,
            crc: 7,
            size: LIMIT + 10,
            compressed: 200,
            deflated: true,
        };
        let local = member.header(false);
        assert_eq!(&local[18..26], &[0xff; 8]);
        assert_eq!(&local[31..35], &[1, 0, 16, 0]);
        assert_eq!(&local[35..43], &member.size.to_le_bytes());
        assert_eq!(&local[43..], &member.compressed.to_le_bytes());
        let central = member.header(true);
        assert_eq!(&central[20..24], &200u32.to_le_bytes());
        assert_eq!(&central[24..28], &[0xff; 4]);
        assert_eq!(&central[42..46], &[0xff; 4]);
        assert_eq!(&central[47..51], &[1, 0, 16, 0]);
        assert_eq!(&central[51..59], &member.size.to_le_bytes());
        assert_eq!(&central[59..], &member.offset.to_le_bytes());

        member.size = 500;
        assert_eq!(member.header(false).len(), 31);
        assert_eq!(&member.header(true)[47..51], &[1, 0, 8, 0]);
    }

    #[test]
    fn end_records_cover_empty_archives_and_large_entry_counts() {
        let mut end = vec![];
        finish(&mut end, 0, 0, 0, &[]).unwrap();
        assert_eq!(&end[..4], b"PK\x05\x06");
        assert_eq!(&end[4..], &[0; 18]);
        end.clear();
        finish(&mut end, 65536, 100, 300, &[]).unwrap();
        assert_eq!(&end[..4], b"PK\x06\x06");
        assert_eq!(&end[32..40], &65536u64.to_le_bytes());
        assert_eq!(&end[56..60], b"PK\x06\x07");
        assert_eq!(&end[64..72], &400u64.to_le_bytes());
        assert_eq!(&end[76..80], b"PK\x05\x06");
        assert_eq!(&end[84..88], &[0xff; 4]);
    }
}
