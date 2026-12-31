//! Independent cursors for PHP streams. A bounded range reads by offset so
//! seeking one member cannot disturb another member or a pending rewrite.
use std::fs::File;
use std::io::{self, Cursor, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::FileExt;
use std::rc::Rc;

use lzma_rust2::{LzmaOptions, LzmaReader, LzmaWriter, XzOptions, XzReader, XzWriter};
use zip::unstable::write::FileOptionsExt;
use zlib_historic::{EncoderWriter, Level, Params};

use super::backend::{Entry, Result, Source, system};

struct Range {
    file: Rc<File>,
    start: u64,
    len: u64,
    pos: u64,
}
impl Read for Range {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = (self.len - self.pos).min(buf.len() as u64) as usize;
        if n == 0 {
            return Ok(0);
        }
        let got = self.file.read_at(&mut buf[..n], self.start + self.pos)?;
        if got == 0 && self.len != u64::MAX {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        self.pos += got as u64;
        Ok(got)
    }
}
impl Seek for Range {
    fn seek(&mut self, offset: SeekFrom) -> io::Result<u64> {
        let pos = match offset {
            SeekFrom::Start(n) => Some(n),
            SeekFrom::Current(n) => self.pos.checked_add_signed(n),
            SeekFrom::End(n) => self.len.checked_add_signed(n),
        }
        .filter(|&n| n <= self.len)
        .ok_or(io::ErrorKind::InvalidInput)?;
        self.pos = pos;
        Ok(pos)
    }
}

trait ReadSeek: Read + Seek {}
impl<T: Read + Seek> ReadSeek for T {}
enum Input {
    Direct(Box<dyn ReadSeek>),
    Decoder(Box<dyn Read>),
}

pub(super) struct Reader {
    input: Input,
    pub pos: u64,
    length: u64,
    checksum: Option<u32>,
    crc: crc32fast::Hasher,
}

impl Reader {
    pub fn open(entry: &Entry, flags: u32, password: Option<&[u8]>) -> Result<Self> {
        let mut length = entry.size;
        let mut checksum = None;
        let input = match &entry.source {
            Source::Bytes(data) => Input::Direct(Box::new(Cursor::new(data.clone()))),
            Source::Path {
                path,
                file,
                start,
                unchecked,
                ..
            } => {
                let file = match file {
                    Some(f) => f.clone(),
                    None => Rc::new(File::open(path).map_err(system(11))?),
                };
                if *unchecked {
                    // LENGTH_UNCHECKED reads to EOF, including procfs files
                    // whose stat size is zero.
                    length = u64::MAX;
                }
                Input::Direct(Box::new(Range {
                    file,
                    start: *start,
                    len: length,
                    pos: 0,
                }))
            }
            Source::Packed { file, offset } => {
                let range = Range {
                    file: file.clone(),
                    start: *offset,
                    len: entry.compressed,
                    pos: 0,
                };
                if flags & 32 != 0 {
                    length = entry.compressed;
                    Input::Direct(Box::new(range))
                } else {
                    let mut raw: Box<dyn ReadSeek> = Box::new(range);
                    let mut packed = entry.compressed;
                    if entry.encryption != 0 {
                        let (file, size) = decrypt(entry, raw, password.ok_or((26, 0))?)?;
                        raw = Box::new(file);
                        packed = size;
                    }
                    if flags & 4 != 0 {
                        length = packed;
                        Input::Direct(raw)
                    } else {
                        if !entry.ae2 {
                            checksum = Some(entry.crc);
                        }
                        match entry.method {
                            0 if entry.encryption == 0 => Input::Direct(raw),
                            0 => Input::Decoder(Box::new(raw)),
                            8 => Input::Decoder(Box::new(flate2::read::DeflateDecoder::new(raw))),
                            12 => Input::Decoder(Box::new(bzip2::read::BzDecoder::new(raw))),
                            14 => {
                                let mut h = [0; 9];
                                raw.read_exact(&mut h).map_err(|_| (31, 0))?;
                                let dict = u32::from_le_bytes(h[5..].try_into().unwrap());
                                if h[2..4] != [5, 0] || dict > 128 << 20 {
                                    return Err((31, 0));
                                }
                                let r = LzmaReader::new_with_props(raw, length, h[4], dict, None)
                                    .map_err(|_| (31, 0))?;
                                Input::Decoder(Box::new(r))
                            }
                            93 => Input::Decoder(Box::new(
                                ruzstd::decoding::StreamingDecoder::new(raw)
                                    .map_err(|_| (31, 0))?,
                            )),
                            95 => Input::Decoder(Box::new(XzReader::new_mem_limit(
                                raw,
                                true,
                                128 * 1024,
                            ))),
                            _ => return Err((16, 0)),
                        }
                    }
                }
            }
        };
        Ok(Self {
            input,
            pos: 0,
            length,
            checksum,
            crc: crc32fast::Hasher::new(),
        })
    }
    pub fn seekable(&self) -> bool {
        matches!(self.input, Input::Direct(_))
    }
    pub fn seek(&mut self, offset: i64, whence: i64) -> bool {
        let Input::Direct(reader) = &mut self.input else {
            return false;
        };
        let base = match whence {
            0 => 0,
            1 => self.pos,
            2 => self.length,
            _ => return false,
        };
        let Some(pos) = base
            .checked_add_signed(offset)
            .filter(|&n| n <= self.length)
        else {
            return false;
        };
        if reader.seek(SeekFrom::Start(pos)).is_err() {
            return false;
        }
        self.pos = pos;
        self.checksum = None;
        true
    }
    pub fn read_bytes(&mut self, len: u64) -> io::Result<Vec<u8>> {
        let mut bytes = Vec::new();
        self.take(len).read_to_end(&mut bytes)?;
        Ok(bytes)
    }
}
const BAD_LENGTH: &str =
    "Zip archive inconsistent: file length in header doesn't match actual file length";
impl Read for Reader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let n = (self.length - self.pos).min(buf.len() as u64) as usize;
        if n == 0 {
            if let Some(expected) = self.checksum
                && self.crc.clone().finalize() != expected
            {
                return Err(io::Error::other("CRC error"));
            }
            if let Input::Decoder(r) = &mut self.input
                && r.read(&mut [0])? != 0
            {
                return Err(io::Error::other(BAD_LENGTH));
            }
            return Ok(0);
        }
        let got = match &mut self.input {
            Input::Direct(r) => r.read(&mut buf[..n])?,
            Input::Decoder(r) => r
                .read(&mut buf[..n])
                .map_err(|_| io::Error::other("Compressed data invalid"))?,
        };
        if got == 0 && self.length != u64::MAX {
            return Err(io::Error::other(BAD_LENGTH));
        }
        self.pos += got as u64;
        self.crc.update(&buf[..got]);
        Ok(got)
    }
}

// zip-rs lends its decrypted reader from a ZIP file. Present the encrypted
// payload as a stored member so FL_COMPRESSED and all our codecs can share
// its password verification. Authenticate to EOF before exposing any bytes.
fn decrypt(e: &Entry, raw: Box<dyn ReadSeek>, password: &[u8]) -> Result<(File, u64)> {
    let overhead = match e.encryption {
        1 => 12,
        257 => 20,
        258 => 24,
        259 => 28,
        _ => return Err((24, 0)),
    };
    let mut view = e.clone();
    view.method = 0;
    view.size = e.compressed.checked_sub(overhead).ok_or((21, 0))?;
    view.local_extra.clear();
    let h = view.header(0, false, e.compressed >= u32::MAX as u64)?;
    let mut source = Cursor::new(h).chain(raw);
    let options = zip::ZipReadOptions::new()
        .password(Some(password))
        .ignore_crc32(true)
        .override_compressed_size(e.compressed)
        .override_uncompressed_size(view.size);
    let mut member = zip::read::read_zipfile_from_stream_with_options(&mut source, options)
        .map_err(|err| match err {
            zip::result::ZipError::InvalidPassword => (27, 0),
            _ => (21, 0),
        })?
        .ok_or((21, 0))?;
    let mut file = tempfile::tempfile().map_err(system(12))?;
    let size = io::copy(&mut member, &mut file).map_err(|_| (7, 0))?;
    if size != view.size {
        return Err((33, 0));
    }
    file.rewind().map_err(system(4))?;
    Ok((file, size))
}

pub(super) fn encode(
    entry: &mut Entry,
    input: &mut Reader,
    out: &mut File,
    password: Option<&[u8]>,
) -> Result<()> {
    entry.size = input.length;
    if entry.encryption == 0 {
        compress(entry, input, out).map_err(system(6))?;
    } else {
        // Have zip-rs encrypt the already compressed stream as stored data.
        // Its encryption header and authentication tag are part of the raw
        // payload. The enclosing directory carries the actual compression ID.
        let password = entry
            .password
            .as_deref()
            .or(password)
            .ok_or((18, 0))?
            .to_vec();
        let time = entry.timestamp()?;
        let stamp =
            zip::DateTime::try_from_msdos((time >> 16) as u16, time as u16).map_err(|_| (18, 0))?;
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored)
            .last_modified_time(stamp)
            .large_file(entry.size >= (1 << 31));
        let options = match entry.encryption {
            1 => options
                .with_deprecated_encryption(&password)
                .map_err(|_| (18, 0))?,
            257 => options.with_aes_encryption_bytes(zip::AesMode::Aes128, &password),
            258 => options.with_aes_encryption_bytes(zip::AesMode::Aes192, &password),
            259 => options.with_aes_encryption_bytes(zip::AesMode::Aes256, &password),
            _ => return Err((24, 0)),
        };
        let mut zip = zip::ZipWriter::new(tempfile::tempfile().map_err(system(12))?);
        zip.start_file("data", options).map_err(|_| (6, 0))?;
        compress(entry, input, &mut zip).map_err(system(6))?;
        let tmp = zip.finish().map_err(|_| (6, 0))?;
        let mut zip = zip::ZipArchive::new(tmp).map_err(|_| (21, 0))?;
        let mut raw = zip.by_index_raw(0).map_err(|_| (21, 0))?;
        io::copy(&mut raw, out).map_err(system(6))?;
    }
    entry.size = input.pos;
    entry.crc = if entry.ae2 {
        0
    } else {
        input.crc.clone().finalize()
    };
    Ok(())
}

fn compress(entry: &mut Entry, input: &mut Reader, out: &mut dyn Write) -> io::Result<()> {
    let level = match entry.level {
        1..=9 => entry.level,
        _ => 9,
    };
    let params = Params::raw(Level::ALL[level as usize]).mem_level(9);
    if entry.method == -1 && entry.size <= 8192 {
        let data = input.read_bytes(8193)?;
        let mut encoder = EncoderWriter::new(Vec::new(), params).map_err(io::Error::other)?;
        encoder.write_all(&data)?;
        let compressed = encoder.finish()?;
        if compressed.len() < data.len() || compressed.len() >= 8192 {
            entry.method = 8;
            return out.write_all(&compressed);
        }
        entry.method = 0;
        return out.write_all(&data);
    }
    match entry.method {
        0 => {
            io::copy(input, out)?;
        }
        -1 | 8 => {
            entry.method = 8;
            let mut w = EncoderWriter::new(out, params).map_err(io::Error::other)?;
            io::copy(input, &mut w)?;
            w.finish()?;
        }
        12 => {
            let mut w = bzip2::write::BzEncoder::new(out, bzip2::Compression::new(level));
            io::copy(input, &mut w)?;
            w.finish()?;
        }
        14 => {
            let opts = LzmaOptions::with_preset(level);
            out.write_all(&[9, 4, 5, 0, opts.get_props()])?;
            out.write_all(&opts.dict_size.to_le_bytes())?;
            let mut w = LzmaWriter::new_no_header(out, &opts, true)?;
            io::copy(input, &mut w)?;
            w.finish()?;
        }
        93 => zstd(input, out)?,
        95 => {
            let mut w = XzWriter::new(out, XzOptions::with_preset(level))?;
            io::copy(input, &mut w)?;
            w.finish()?;
        }
        _ => return Err(io::ErrorKind::Unsupported.into()),
    }
    Ok(())
}

// ruzstd's encoder expects infallible I/O. Capture errors and signal EOF
// instead of letting a missing source or a full disk panic inside it.
fn zstd(input: &mut Reader, out: &mut dyn Write) -> io::Result<()> {
    struct Source<'a>(&'a mut Reader, Option<io::Error>);
    impl Read for Source<'_> {
        fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
            if self.1.is_some() {
                return Ok(0);
            }
            match self.0.read(b) {
                Ok(n) => Ok(n),
                Err(e) => {
                    self.1 = Some(e);
                    Ok(0)
                }
            }
        }
    }
    struct Sink<'a>(&'a mut dyn Write, Option<io::Error>);
    impl Write for Sink<'_> {
        fn write(&mut self, b: &[u8]) -> io::Result<usize> {
            if self.1.is_none() {
                self.1 = self.0.write_all(b).err();
            }
            Ok(b.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let mut src = Source(input, None);
    let mut dst = Sink(out, None);
    ruzstd::encoding::compress(
        &mut src,
        &mut dst,
        ruzstd::encoding::CompressionLevel::Fastest,
    );
    src.1.or(dst.1).map_or(Ok(()), Err)
}
