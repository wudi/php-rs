//! PHP gzip stream operations. A duplicate of the underlying descriptor keeps
//! its file position shared with the stream that was cast to an fd.

use super::{ENC_GZIP, deflate_params};
use crate::resource::Stream;
use crate::vm::Vm;
use libz_rs_sys as z;
use std::fs::File;
use std::io::{self, Write};
use std::os::fd::{FromRawFd, IntoRawFd};
use zlib_historic::{Encoder, Flush};

pub struct GzHandle {
    codec: Codec,
    pub inner: Stream,
    /// The stream layer performs a sync flush before closing a written stream.
    pub written: bool,
}

enum Codec {
    Read(Reader),
    Write(Box<Writer>),
    // gzopen accepts the level before initializing the encoder on first use.
    InvalidWriter,
}

struct Reader(z::gzFile);

impl Drop for Reader {
    fn drop(&mut self) {
        // SAFETY: only a successful gzdopen constructs a reader. It owns the fd.
        unsafe { z::gzclose(self.0) };
    }
}

impl GzHandle {
    pub(crate) fn open(
        inner: Stream,
        fd: i32,
        mode: &[u8],
        level: Option<i32>,
        vm: &mut Vm,
    ) -> Option<Self> {
        let mode = mode.split(|&b| b == 0).next()?;
        if mode.contains(&b'+') {
            return None;
        }
        let fd = unsafe { libc::dup(fd) };
        if fd < 0 {
            return None;
        }
        // SAFETY: dup returned a fresh owned descriptor.
        let file = unsafe { File::from_raw_fd(fd) };
        let codec = match mode
            .iter()
            .rev()
            .find(|b| matches!(b, b'r' | b'w' | b'a'))?
        {
            b'r' => {
                let mode = std::ffi::CString::new(mode).ok()?;
                // SAFETY: the mode is NUL terminated. gzdopen takes ownership
                // of the descriptor on success only.
                let handle = unsafe { z::gzdopen(fd, mode.as_ptr()) };
                if handle.is_null() {
                    return None;
                }
                let _ = file.into_raw_fd();
                let reader = Reader(handle);
                // Buffer size determines when a read reaches a bad trailer.
                if unsafe { z::gzbuffer(reader.0, BUFFER as u32) } != 0 {
                    return None;
                }
                if level.is_some() {
                    vm.warn("failed setting compression level");
                }
                Codec::Read(reader)
            }
            _ if level.is_some_and(|l| !(-1..=9).contains(&l)) && !mode.contains(&b'T') => {
                Codec::InvalidWriter
            }
            _ => Codec::Write(Box::new(Writer::new(file, mode, level)?)),
        };
        Some(Self {
            codec,
            inner,
            written: false,
        })
    }

    pub fn read(&mut self, n: usize, vm: &mut Vm) -> Option<Vec<u8>> {
        let Codec::Read(Reader(handle)) = self.codec else {
            return None;
        };
        let mut buf = vec![0; n];
        let mut total = 0;
        while total < n {
            let chunk = (n - total).min(i32::MAX as usize);
            // SAFETY: handle is open and the output slice holds at least chunk bytes.
            let got = unsafe { z::gzread(handle, buf[total..].as_mut_ptr().cast(), chunk as u32) };
            if got < 0 {
                let mut errnum = 0;
                unsafe { z::gzerror(handle, &mut errnum) };
                if errnum == z::Z_ERRNO {
                    let code = io::Error::last_os_error().raw_os_error().unwrap_or(0);
                    let fname = vm.current_function_name();
                    vm.notice(format!(
                        "{fname}(): Read of {chunk} bytes failed with errno={code} {}",
                        super::super::streams::os_error_text(code)
                    ));
                }
                return None;
            }
            total += got as usize;
            if (got as usize) < chunk {
                break;
            }
        }
        buf.truncate(total);
        Some(buf)
    }

    pub fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let Codec::Write(writer) = &mut self.codec else {
            return Ok(0);
        };
        self.written = true;
        writer.pad()?;
        writer.write(data)?;
        Ok(data.len())
    }

    pub fn flush(&mut self) -> bool {
        match &mut self.codec {
            Codec::Read(_) | Codec::InvalidWriter => false,
            Codec::Write(writer) => writer.flush(Flush::Sync).is_ok(),
        }
    }

    pub fn seek(&mut self, offset: i64, whence: i64, vm: &mut Vm) -> Option<i64> {
        if whence == 2 {
            vm.warn("gzseek(): SEEK_END is not supported");
            return None;
        }
        match &mut self.codec {
            Codec::Read(Reader(handle)) => {
                let pos = unsafe { z::gzseek64(*handle, offset, whence as i32) };
                (pos >= 0).then_some(pos)
            }
            Codec::InvalidWriter => None,
            Codec::Write(writer) => {
                let pos = match whence {
                    0 => offset,
                    1 => writer.target.checked_add(offset)?,
                    _ => return None,
                };
                if pos < writer.position {
                    return None;
                }
                writer.target = pos;
                Some(pos)
            }
        }
    }

    pub fn tell(&self) -> i64 {
        match &self.codec {
            Codec::Read(Reader(handle)) => unsafe { z::gztell64(*handle) },
            Codec::Write(writer) => writer.target,
            Codec::InvalidWriter => 0,
        }
    }

    pub fn eof(&self) -> bool {
        matches!(self.codec, Codec::Read(Reader(handle)) if unsafe { z::gzeof(handle) } != 0)
    }

    pub fn rewind(&mut self) -> bool {
        matches!(self.codec, Codec::Read(Reader(handle)) if unsafe { z::gzrewind(handle) } == 0)
    }
}

// gzwrite buffers small writes and implements forward seeks by inserting zeros
// on the next write, flush or close. A second seek may replace a pending skip.
const BUFFER: usize = 8192;
struct Writer {
    file: File,
    encoder: Option<Encoder>,
    input: Vec<u8>,
    output: Vec<u8>,
    position: i64,
    target: i64,
}

impl Writer {
    fn new(file: File, mode: &[u8], level: Option<i32>) -> Option<Self> {
        let mut compression = -1;
        let mut strategy = 0;
        for &b in mode {
            match b {
                b'0'..=b'9' => compression = i64::from(b - b'0'),
                b'f' => strategy = z::Z_FILTERED,
                b'h' => strategy = z::Z_HUFFMAN_ONLY,
                b'R' => strategy = z::Z_RLE,
                b'F' => strategy = z::Z_FIXED,
                _ => {}
            }
        }
        if let Some(level) = level {
            compression = i64::from(level);
            strategy = z::Z_DEFAULT_STRATEGY;
        }
        let encoder = if mode.contains(&b'T') {
            None
        } else {
            let params = deflate_params(compression, ENC_GZIP, 8, strategy.into())?;
            Some(
                Encoder::with_engine_from(params, false, |cfg| {
                    zlib_historic::engine::buffered_engine(cfg, |_| BUFFER)
                })
                .ok()?,
            )
        };
        Some(Self {
            file,
            encoder,
            input: Vec::new(),
            output: Vec::new(),
            position: 0,
            target: 0,
        })
    }

    fn pad(&mut self) -> io::Result<()> {
        if self.position < self.target && !self.input.is_empty() {
            self.drain(Flush::None)?;
        }
        while self.position < self.target {
            let n = (self.target - self.position).min(BUFFER as i64) as usize;
            self.encode(&[0; BUFFER][..n], Flush::None)?;
            self.position += n as i64;
        }
        Ok(())
    }

    fn write(&mut self, data: &[u8]) -> io::Result<()> {
        if data.len() >= BUFFER {
            if !self.input.is_empty() {
                self.drain(Flush::None)?;
            }
            self.encode(data, Flush::None)?;
        } else {
            let take = data.len().min(BUFFER - self.input.len());
            self.input.extend_from_slice(&data[..take]);
            if take < data.len() {
                self.drain(Flush::None)?;
                self.input.extend_from_slice(&data[take..]);
            }
        }
        self.position += data.len() as i64;
        self.target = self.position;
        Ok(())
    }

    fn drain(&mut self, flush: Flush) -> io::Result<()> {
        let mut input = std::mem::take(&mut self.input);
        let result = self.encode(&input, flush);
        input.clear();
        self.input = input;
        result
    }

    fn encode(&mut self, data: &[u8], flush: Flush) -> io::Result<()> {
        if let Some(enc) = &mut self.encoder {
            enc.deflate(data, flush).map_err(io::Error::other)?;
            self.output.append(&mut enc.take_output());
            let n = if flush == Flush::None {
                self.output.len() / BUFFER * BUFFER
            } else {
                self.output.len()
            };
            self.file.write_all(&self.output[..n])?;
            self.output.drain(..n);
            Ok(())
        } else {
            self.file.write_all(data)
        }
    }

    fn flush(&mut self, flush: Flush) -> io::Result<()> {
        self.pad()?;
        self.drain(flush)
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        let _ = self.flush(Flush::Finish);
    }
}
