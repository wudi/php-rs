//! PHP resources (`zend_resource`): streams and processes.

use std::cell::RefCell;
use std::io::{Read, Seek, SeekFrom, Write};
use std::rc::Rc;

use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

pub enum StreamData {
    File(std::fs::File),
    Stdin,
    Stdout,
    Stderr,
    /// pipe end taken out of a `std::process::Child` at proc_open time
    PipeRead(Box<dyn Read + Send>),
    PipeWrite(Box<dyn Write + Send>),
    /// bidirectional fd: proc_open socketpair parent end or pty master
    /// (proc_open.c DESCRIPTOR_TYPE_SOCKET / pty O_RDWR parentend)
    Duplex(std::fs::File),
    /// php://memory (main/streams/memory.c) and data:// contents; `smax` is
    /// the php://temp spill threshold (usize::MAX means never spill).
    Memory {
        buf: Vec<u8>,
        pos: usize,
        smax: usize,
        spill: Option<std::fs::File>,
    },
    /// popen(): our dup of the pipe fd plus the libc FILE*. Closing drops the
    /// dup first (so the child sees EOF) and then pcloses the child.
    Popen {
        file: std::fs::File,
        fp: PopenFp,
    },
}

/// popen()'s libc FILE*, whose close has to go through pclose() so the child
/// is reaped (plain_wrapper.c:535 is_process_pipe).
pub struct PopenFp(pub *mut libc::FILE);

impl PopenFp {
    /// pclose(): WEXITSTATUS for a clean exit, else the raw wait status
    /// (plain_wrapper.c:535), -1 if it was closed already or the wait failed.
    pub fn close(&mut self) -> i64 {
        let fp = std::mem::replace(&mut self.0, std::ptr::null_mut());
        if fp.is_null() {
            return -1;
        }
        let st = unsafe { libc::pclose(fp) };
        if libc::WIFEXITED(st) {
            libc::WEXITSTATUS(st) as i64
        } else {
            st as i64
        }
    }
}

impl Drop for PopenFp {
    fn drop(&mut self) {
        self.close();
    }
}

/// A failed seek (memory.c SEEK past the buffer end); the message is unused
/// because fopen-family failures report through fseek's return value.
#[derive(Debug)]
struct StreamSeekError;
impl std::fmt::Display for StreamSeekError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "invalid seek")
    }
}
impl std::error::Error for StreamSeekError {}

impl StreamData {
    /// The absolute target of a failed seek, exposed for ftell (streams.c:1448
    /// updates stream->position even when the ops->seek call fails).
    fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
        match self {
            StreamData::File(f) => f.seek(pos),
            StreamData::Memory {
                buf,
                pos: fpos,
                smax,
                spill,
            } => {
                // memory.c:php_stream_memory_seek, forwarding through temp ops
                if let Some(f) = spill {
                    return f.seek(pos);
                }
                let _ = smax;
                let len = buf.len() as u64;
                let (ok, new) = match pos {
                    SeekFrom::Start(o) => (true, o),
                    SeekFrom::Current(o) => match ((*fpos as i64).checked_add(o)) {
                        Some(n) if n >= 0 => (true, n as u64),
                        _ => (false, 0),
                    },
                    SeekFrom::End(o) => {
                        if o >= 0 {
                            (true, len + o as u64)
                        } else if len >= o.unsigned_abs() {
                            (true, len - o.unsigned_abs())
                        } else {
                            (false, 0)
                        }
                    }
                };
                if !ok {
                    // memory.c: the failed op resets fpos to 0 and reports
                    // newoffs = -1, which streams.c stores as stream->position
                    *fpos = 0;
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidInput,
                        StreamSeekError,
                    ));
                }
                *fpos = new.min(usize::MAX as u64) as usize;
                Ok(new)
            }
            _ => Err(std::io::Error::from_raw_os_error(libc::ESPIPE)),
        }
    }
    fn stream_position(&mut self) -> std::io::Result<u64> {
        match self {
            StreamData::File(f) => f.stream_position(),
            StreamData::Memory { pos, spill, .. } => match spill {
                Some(f) => f.stream_position(),
                None => Ok(*pos as u64),
            },
            _ => Err(std::io::Error::from_raw_os_error(libc::ESPIPE)),
        }
    }
}

pub struct Stream {
    pub data: StreamData,
    pub path: ZStr,
    pub mode: ZStr,
    pub readable: bool,
    pub writable: bool,
    /// set once a read returned 0 bytes (PHP feof semantics)
    pub eof: bool,
    /// streams.c's `stream->position`: the VM-level offset, which can drift
    /// from the memory stream's fpos (e.g. a failing seek resets fpos to 0 in
    /// memory.c while this keeps the computed target; ftruncate only clamps
    /// fpos). ftell reports this, reads/writes go through fpos.
    pub position: i64,
    /// bytes read ahead by `read_line` on a stream that cannot seek back
    pub pushback: Vec<u8>,
}

impl Stream {
    /// Read up to `n` bytes. Returns None on a hard error.
    pub fn read_some(&mut self, n: usize) -> Option<Vec<u8>> {
        let n = n.max(1);
        if !self.pushback.is_empty() {
            let k = n.min(self.pushback.len());
            let r: Vec<u8> = self.pushback.drain(..k).collect();
            self.position = self.position.saturating_add(r.len() as i64);
            return Some(r);
        }
        let r = self.read_1(n)?;
        self.position = self.position.saturating_add(r.len() as i64);
        Some(r)
    }

    fn read_1(&mut self, n: usize) -> Option<Vec<u8>> {
        let n = n.max(1);
        let mut buf = vec![0u8; n];
        let got = match &mut self.data {
            StreamData::File(f) => f.read(&mut buf),
            StreamData::Stdin => std::io::stdin().read(&mut buf),
            StreamData::PipeRead(p) => p.read(&mut buf),
            StreamData::Duplex(f) => f.read(&mut buf),
            StreamData::Popen { file, .. } => file.read(&mut buf),
            StreamData::Memory {
                buf: m, pos, spill, ..
            } => {
                if let Some(f) = spill {
                    f.read(&mut buf)
                } else if *pos >= m.len() {
                    // memory.c: fpos at end-of-buffer sets eof, returns 0
                    Ok(0)
                } else {
                    let k = n.min(m.len() - *pos);
                    buf.truncate(k);
                    buf.copy_from_slice(&m[*pos..*pos + k]);
                    *pos += k;
                    Ok(k)
                }
            }
            _ => return None,
        };
        match got {
            Ok(0) => {
                self.eof = true;
                Some(Vec::new())
            }
            Ok(k) => {
                buf.truncate(k);
                Some(buf)
            }
            Err(_) => None,
        }
    }

    /// Read exactly up to `n` bytes, looping like `fread`.
    pub fn read_exact_up_to(&mut self, n: usize) -> Option<Vec<u8>> {
        let mut out = Vec::new();
        while out.len() < n {
            match self.read_some(n - out.len()) {
                Some(b) if b.is_empty() => break,
                Some(b) => out.extend_from_slice(&b),
                None => return None,
            }
        }
        Some(out)
    }

    /// `fgets`-style line read: up to `len - 1` bytes, stopping after an
    /// inclusive `\n`. Returns None only on a hard error; an empty Vec means
    /// EOF (no bytes read).
    pub fn read_line(&mut self, len: usize) -> Option<Vec<u8>> {
        let mut out = Vec::new();
        // Fill a buffer once and serve the following lines from it: a
        // per-byte read went through the whole stream machinery, and table
        // readers call this tens of thousands of times.
        while out.len() + 1 < len {
            let want = (len - 1 - out.len()).min(8192);
            if !self.pushback.is_empty() {
                let k = want.min(self.pushback.len());
                let chunk: Vec<u8> = self.pushback.drain(..k).collect();
                self.position = self.position.saturating_add(chunk.len() as i64);
                match chunk.iter().position(|&c| c == b'\n') {
                    Some(i) => {
                        out.extend_from_slice(&chunk[..=i]);
                        self.pushback.splice(..0, chunk[i + 1..].iter().copied());
                        self.position = self.position.saturating_sub((chunk.len() - i - 1) as i64);
                        break;
                    }
                    None => out.extend_from_slice(&chunk),
                }
                continue;
            }
            match self.read_some(want) {
                Some(b) if b.is_empty() => break,
                Some(b) => match b.iter().position(|&c| c == b'\n') {
                    Some(i) => {
                        out.extend_from_slice(&b[..=i]);
                        // the rest of the chunk stays buffered for the next call
                        self.unread(&b[i + 1..]);
                        break;
                    }
                    None => out.extend_from_slice(&b),
                },
                None => return None,
            }
        }
        Some(out)
    }

    /// Keep read-ahead bytes for the next read. The file position is not
    /// rewound (a seek per line is a syscall); `position` is decremented so
    /// ftell still reports the logical offset.
    fn unread(&mut self, b: &[u8]) {
        if b.is_empty() {
            return;
        }
        self.position = self.position.saturating_sub(b.len() as i64);
        self.pushback.extend_from_slice(b);
    }

    /// `_php_stream_get_line` (streams.c:948) for the non-grow case: at most
    /// `maxlen - 1` bytes, stopping after an inclusive `\n`.
    pub fn get_line(&mut self, maxlen: usize) -> Option<Vec<u8>> {
        let mut out = Vec::new();
        loop {
            let want = (maxlen - 1).min(8192);
            let Some(chunk) = self.read_some(want) else {
                if out.is_empty() {
                    return None;
                }
                break;
            };
            if chunk.is_empty() {
                if out.is_empty() {
                    return None;
                }
                break;
            }
            if let Some(nl) = chunk.iter().position(|&b| b == b'\n') {
                let taken = out.len() + nl + 1;
                out.extend_from_slice(&chunk);
                // rewind the stream back to just after the newline
                let over = out.len() - taken;
                let _ = self.seek(-(over as i64), 1);
                out.truncate(taken);
                break;
            }
            out.extend_from_slice(&chunk);
            if out.len() + 1 >= maxlen {
                break;
            }
        }
        Some(out)
    }

    pub fn write(&mut self, data: &[u8], vm: &mut Vm) -> Option<usize> {
        let n = self.write_1(data, vm)?;
        self.position = self.position.saturating_add(n as i64);
        Some(n)
    }

    fn write_1(&mut self, data: &[u8], vm: &mut Vm) -> Option<usize> {
        match &mut self.data {
            StreamData::File(f) => f.write_all(data).ok().map(|_| data.len()),
            StreamData::Stdout => {
                vm.output_write(data);
                Some(data.len())
            }
            StreamData::Stderr => {
                // php's stderr stream is unbuffered (plain_wrapper flush)
                let mut err = std::io::stderr().lock();
                let _ = err.write_all(data);
                let _ = err.flush();
                Some(data.len())
            }
            StreamData::PipeWrite(p) => p.write_all(data).ok().map(|_| data.len()),
            StreamData::Duplex(f) => f.write_all(data).ok().map(|_| data.len()),
            StreamData::Popen { file, .. } => file.write_all(data).ok().map(|_| data.len()),
            StreamData::Memory {
                buf,
                pos,
                smax,
                spill,
            } => {
                // memory.c: TEMP_STREAM_READONLY rejects writes with EBADF
                if !self.writable {
                    return None;
                }
                // memory.c: TEMP_STREAM_APPEND sets fpos to data_len on write
                if self.mode.contains(&b'a') {
                    *pos = buf.len();
                }
                // temp stream spills to a real file once pos+count >= smax
                // (memory.c:php_stream_temp_write)
                if spill.is_none()
                    && *smax != usize::MAX
                    && (*pos as u64 + data.len() as u64) >= *smax as u64
                {
                    let mut f = match tempfile_in() {
                        Some(f) => f,
                        None => return Some(0), // memory.c: warns and returns 0
                    };
                    let _ = f.write_all(buf);
                    let _ = f.seek(SeekFrom::Start(*pos as u64));
                    *spill = Some(f);
                }
                if let Some(f) = spill {
                    return f.write_all(data).ok().map(|_| data.len());
                }
                // memory.c:php_stream_memory_write: zero-fill a seek past end
                if *pos > buf.len() {
                    buf.resize(*pos, 0);
                }
                if *pos + data.len() > buf.len() {
                    buf.resize(*pos + data.len(), 0);
                }
                buf[*pos..*pos + data.len()].copy_from_slice(data);
                *pos += data.len();
                Some(data.len())
            }
            _ => None,
        }
    }

    /// `php_stream_seek` (streams.c:1382). `self.position` is the VM-level
    /// `stream->position`: SEEK_CUR is converted to an absolute SEEK_SET
    /// target first (with C's wrapping clamp to LONG_MAX), a directly
    /// negative SEEK_SET fails before the op runs, and the op reports the
    /// new offset through the position — -1 on memory failure, unchanged
    /// on plain-file failure (plain_wrapper.c:632 leaves *newoffset alone).
    pub fn seek(&mut self, offset: i64, whence: i64) -> bool {
        let (abs, whence) = match whence {
            0 => {
                if offset < 0 {
                    return false; // streams.c:1438, before the op runs
                }
                (offset, 0)
            }
            1 => {
                // streams.c:1430: the subtraction wraps, so a position of -1
                // (previous failed seek) clamps almost anything to LONG_MAX.
                // A negative result still reaches the op: only a directly
                // negative SEEK_SET is rejected before the op runs.
                let limit = i64::MAX.wrapping_sub(self.position);
                let abs = if offset > limit {
                    i64::MAX
                } else {
                    self.position.wrapping_add(offset)
                };
                if abs < 0 {
                    // memory.c SEEK_SET<0: fpos=0, newoffs=-1; a plain file's
                    // lseek fails and leaves stream->position alone
                    if let StreamData::Memory { pos, .. } = &mut self.data {
                        *pos = 0;
                        self.position = -1;
                    }
                    return false;
                }
                (abs, 0)
            }
            2 => (offset, 2),
            _ => return false,
        };
        // read-ahead bytes belong to the old position
        self.pushback.clear();
        let ok = match whence {
            0 => self.data.seek(SeekFrom::Start(abs as u64)).is_ok(),
            _ => self.data.seek(SeekFrom::End(abs)).is_ok(),
        };
        self.position = if ok {
            self.data.stream_position().map(|p| p as i64).unwrap_or(0)
        } else if let StreamData::Memory { .. } = self.data {
            -1 // memory.c reports *newoffs = -1 on failure
        } else {
            self.position // plain_wrapper.c leaves the fd offset untouched
        };
        if ok {
            self.eof = false;
        }
        ok
    }

    /// Old name for `seek`.
    pub fn seek_sync(&mut self, offset: i64, whence: i64) -> bool {
        self.seek(offset, whence)
    }

    pub fn tell(&mut self) -> Option<u64> {
        if self.position < 0 {
            return None; // the last seek failed: php reports -1/false
        }
        if let StreamData::Memory {
            pos, spill: None, ..
        } = &self.data
        {
            // streams.c tracks position separately from memory.c's fpos
            return Some(self.position as u64);
        }
        // read-ahead bytes are logically still unread
        let pushback = self.pushback.len() as u64;
        self.data
            .stream_position()
            .ok()
            .map(|p| p.saturating_sub(pushback))
    }

    pub fn flush(&mut self) -> bool {
        match &mut self.data {
            StreamData::File(f) => f.flush().is_ok(),
            StreamData::PipeWrite(p) => p.flush().is_ok(),
            StreamData::Duplex(f) => f.flush().is_ok(),
            StreamData::Popen { file, .. } => file.flush().is_ok(),
            StreamData::Stdout | StreamData::Stderr => true,
            StreamData::Memory { spill, .. } => match spill {
                Some(f) => f.flush().is_ok(),
                None => true, // memory.c: flush is a no-op
            },
            _ => false,
        }
    }

    pub fn truncate(&mut self, size: u64) -> bool {
        match &mut self.data {
            StreamData::File(f) => f.set_len(size).is_ok(),
            StreamData::Memory {
                buf,
                pos: fpos,
                spill,
                ..
            } => {
                // memory.c:PHP_STREAM_TRUNCATE_SET_SIZE
                let Some(s) = usize::try_from(size).ok() else {
                    return false;
                };
                if let Some(f) = spill {
                    return f.set_len(size).is_ok();
                }
                if s <= buf.len() {
                    buf.truncate(s);
                } else {
                    buf.resize(s, 0);
                }
                // memory.c:236 only clamps fpos when shrinking (and only
                // strictly below); stream->position is untouched, so ftell
                // keeps reporting the old position and a later write seeks
                // there first (_php_stream_write_buffer), re-extending.
                if *fpos > s {
                    *fpos = s;
                }
                true
            }
            _ => false,
        }
    }
}

/// Create an anonymous temp file (like php_stream_fopen_tmporary_file):
/// unlinked immediately so it only lives as an open fd.
fn tempfile_in() -> Option<std::fs::File> {
    let mut n = 0u32;
    loop {
        let name = std::env::temp_dir().join(format!("php{}", std::process::id() ^ n));
        let mut opts = std::fs::OpenOptions::new();
        opts.read(true).write(true).create_new(true);
        match opts.open(&name) {
            Ok(f) => {
                let _ = std::fs::remove_file(&name);
                return Some(f);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => n += 1,
            Err(_) => return None,
        }
    }
}

pub struct ProcessData {
    pub child: std::process::Child,
    pub command: Vec<u8>,
    pub cached: bool,
    pub running: bool,
    pub signaled: bool,
    pub stopped: bool,
    pub exitcode: i64,
    pub termsig: i64,
    pub stopsig: i64,
}

pub enum ResourceKind {
    Stream(Stream),
    Process(ProcessData),
    Closed,
}

pub struct Resource {
    pub id: i64,
    pub kind: RefCell<ResourceKind>,
}

impl Resource {
    pub fn is_closed(&self) -> bool {
        matches!(*self.kind.borrow(), ResourceKind::Closed)
    }
    pub fn type_name(&self) -> &'static str {
        match &*self.kind.borrow() {
            ResourceKind::Stream(_) => "stream",
            ResourceKind::Process(_) => "process",
            ResourceKind::Closed => "Unknown",
        }
    }
}

/// Allocate a resource id and wrap it as a zval.
pub fn make_resource(vm: &mut Vm, kind: ResourceKind) -> Zval {
    let id = vm.next_resource_id;
    vm.next_resource_id += 1;
    Zval::Resource(Rc::new(Resource {
        id,
        kind: RefCell::new(kind),
    }))
}

/// Borrow the stream inside a resource zval, or raise the PHP error.
pub fn stream_of<'a>(vm: &mut Vm, v: &'a Zval) -> Option<std::cell::RefMut<'a, Stream>> {
    let Zval::Resource(r) = v else {
        vm.arg_type_error(
            1,
            &format!("must be of type resource, {} given", v.value_name()),
        );
        return None;
    };
    if !matches!(*r.kind.borrow(), ResourceKind::Stream(_)) {
        vm.arg_type_error(1, "must be an open stream resource");
        return None;
    }
    Some(std::cell::RefMut::map(r.kind.borrow_mut(), |k| match k {
        ResourceKind::Stream(s) => s,
        _ => unreachable!(),
    }))
}
