//! PHP resources: streams and processes.

#![deny(unsafe_code)]

use std::cell::{Cell, RefCell, RefMut};
use std::io::{Read, Seek, SeekFrom, Write};
use std::ops::{Deref, DerefMut};
use std::rc::Rc;

use crate::byte_buffer::ByteBuffer;
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

#[derive(Default)]
pub enum StreamData {
    /// placeholder while a builtin moves the socket out of a stream
    #[default]
    None,
    File(std::fs::File),
    #[cfg(all(unix, feature = "ext-ev"))]
    EvFd {
        fd: crate::builtins::ev::fd::WatcherFd,
        seekable: bool,
        read_unbuffered: bool,
        stdio: crate::builtins::ev::fd::StdioCast,
    },
    Stdin,
    Stdout,
    Stderr,
    /// php://output (php_fopen_wrapper.c:52): write to the output buffer,
    /// reading it just sets eof and fails
    Output,
    /// pipe end taken out of a `std::process::Child` at proc_open time
    PipeRead(std::fs::File),
    PipeWrite(std::fs::File),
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
    #[cfg(not(target_os = "wasi"))]
    Popen {
        file: std::fs::File,
        fp: PopenFp,
    },
    /// A tokio-owned socket (`net.rs`): tcp/udp/unix/udg, or TLS over TCP.
    #[cfg(not(target_os = "wasi"))]
    Net(crate::net::NetSocket),
    /// A `stream_wrapper_register()` class instance (main/streams/userspace.c).
    User(Box<crate::builtins::userstream::UserStream>),
    /// `dir_opendir()`: a user-space directory handle (userspace.c:1475).
    UserDir(Box<crate::builtins::userstream::UserStream>),
    /// The gzip codec uses a duplicate of the inner stream's descriptor.
    /// Readers copy non-gzip input through unchanged.
    #[cfg(feature = "ext-zlib")]
    Gz(Box<crate::builtins::zlib::GzHandle>),
    /// zip:// and ZipArchive::getStream (ext/zip/zip_stream.c)
    #[cfg(feature = "ext-zip")]
    Zip(Box<crate::builtins::zip::ZipStream>),
    /// `php_stream_bz2io_ops` (ext/bz2/bz2.c): a BZFILE over a dup of
    /// the descriptor it was opened on.
    #[cfg(feature = "ext-bz2")]
    Bz(Box<crate::builtins::bz2::BzHandle>),
    /// Incremental `compress.zstd://` / `compress.brotli://` handle.
    #[cfg(all(
        not(target_os = "wasi"),
        any(feature = "ext-zstd", feature = "ext-brotli")
    ))]
    Comp(Box<crate::builtins::compression::wrappers::CompHandle>),
    /// `php_stream_sqlite3_ops` (ext/sqlite3/sqlite3.c): a blob handle from
    /// SQLite3::openBlob().
    #[cfg(any(feature = "ext-sqlite3", feature = "ext-pdo-sqlite"))]
    SqliteBlob(Box<crate::builtins::sqlite3::BlobStream>),
    /// `pdo_pgsql_lob_stream_ops` (ext/pdo_pgsql/pgsql_driver.c): a large
    /// object handle from Pdo\Pgsql::lobOpen() or an OID-bound column.
    #[cfg(feature = "ext-pdo-pgsql")]
    PgsqlLob(Box<crate::builtins::pdo_pgsql::LobStream>),
    /// `php_stream_pgsql_fd_ops` (ext/pgsql/pgsql.c): pg_socket()'s read-only
    /// handle. Only the descriptor and the blocking flag do anything.
    #[cfg(feature = "ext-pgsql")]
    PgsqlLink(Box<crate::builtins::pgsql::PgsqlLinkStream>),
    /// `phar_ops` (ext/phar/stream.c): one entry of a phar archive
    Phar(Box<crate::builtins::phar::stream::PharStream>),
}

/// popen()'s libc FILE*, whose close has to go through pclose() so the child
/// is reaped (plain_wrapper.c:535 is_process_pipe).
#[cfg(not(target_os = "wasi"))]
pub struct PopenFp(Option<std::ptr::NonNull<libc::FILE>>);

#[cfg(not(target_os = "wasi"))]
impl PopenFp {
    pub(crate) fn open(command: &std::ffi::CStr, mode: &std::ffi::CStr) -> std::io::Result<Self> {
        #[allow(unsafe_code)] // Both byte strings are NUL-terminated for libc.
        let fp = unsafe { libc::popen(command.as_ptr(), mode.as_ptr()) };
        std::ptr::NonNull::new(fp)
            .map(|fp| Self(Some(fp)))
            .ok_or_else(std::io::Error::last_os_error)
    }

    pub(crate) fn duplicate_file(&self) -> std::io::Result<std::fs::File> {
        use std::os::fd::FromRawFd;

        let fp = self
            .0
            .ok_or_else(|| std::io::Error::from_raw_os_error(libc::EBADF))?;
        #[allow(unsafe_code)] // This owner keeps the foreign FILE live.
        let fd = unsafe { libc::dup(libc::fileno(fp.as_ptr())) };
        if fd < 0 {
            return Err(std::io::Error::last_os_error());
        }
        #[allow(unsafe_code)] // dup returned a new descriptor owned here.
        let file = unsafe { std::fs::File::from_raw_fd(fd) };
        Ok(file)
    }

    /// pclose(): WEXITSTATUS for a clean exit, else the raw wait status
    /// (plain_wrapper.c:535), -1 if it was closed already or the wait failed.
    pub fn close(&mut self) -> i64 {
        let Some(fp) = self.0.take() else {
            return -1;
        };
        #[allow(unsafe_code)] // Close the foreign FILE exactly once.
        let st = unsafe { libc::pclose(fp.as_ptr()) };
        if libc::WIFEXITED(st) {
            libc::WEXITSTATUS(st) as i64
        } else {
            st as i64
        }
    }
}

#[cfg(not(target_os = "wasi"))]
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
    /// Borrow the process descriptor through a duplicate that owns its lifetime.
    #[cfg(not(target_os = "wasi"))]
    pub(crate) fn standard_file(&self) -> Option<std::io::Result<std::fs::File>> {
        use std::os::fd::AsFd;

        let duplicate = match self {
            Self::Stdin => std::io::stdin().as_fd().try_clone_to_owned(),
            Self::Stdout => std::io::stdout().as_fd().try_clone_to_owned(),
            Self::Stderr => std::io::stderr().as_fd().try_clone_to_owned(),
            _ => return None,
        };
        Some(duplicate.map(std::fs::File::from))
    }

    pub(crate) fn is_popen(&self) -> bool {
        #[cfg(not(target_os = "wasi"))]
        {
            matches!(self, Self::Popen { .. })
        }
        #[cfg(target_os = "wasi")]
        {
            false
        }
    }

    pub(crate) fn is_network(&self) -> bool {
        #[cfg(not(target_os = "wasi"))]
        {
            matches!(self, Self::Net(_))
        }
        #[cfg(target_os = "wasi")]
        {
            false
        }
    }

    pub(crate) fn is_gzip(&self) -> bool {
        match self {
            #[cfg(feature = "ext-zlib")]
            Self::Gz(_) => true,
            _ => false,
        }
    }

    // PECL's Brotli reader returns zero or -1 without marking the stream EOF.
    fn is_brotli_reader(&self) -> bool {
        #[cfg(all(feature = "ext-brotli", not(target_os = "wasi")))]
        if let Self::Comp(handle) = self {
            return handle.is_brotli_reader();
        }
        false
    }

    fn eof_on_read_error(&self, code: i32) -> bool {
        code != libc::EBADF && !self.is_gzip() && !self.is_brotli_reader()
    }

    pub(crate) fn is_bzip2(&self) -> bool {
        match self {
            #[cfg(feature = "ext-bz2")]
            Self::Bz(_) => true,
            _ => false,
        }
    }

    /// The absolute target of a failed seek, exposed for ftell (streams.c:1448
    /// updates stream->position even when the ops->seek call fails).
    fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
        #[cfg(not(target_os = "wasi"))]
        if let Some(file) = self.standard_file() {
            return file?.seek(pos);
        }
        match self {
            StreamData::File(f) => f.seek(pos),
            #[cfg(all(unix, feature = "ext-ev"))]
            StreamData::EvFd {
                fd,
                seekable: true,
                stdio,
                ..
            } => match stdio.file_mut() {
                Some(stdio) => stdio.seek(pos),
                None => fd.file()?.seek(pos),
            },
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
                    SeekFrom::Current(o) => match (*fpos as i64).checked_add(o) {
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
            #[cfg(any(feature = "ext-sqlite3", feature = "ext-pdo-sqlite"))]
            StreamData::SqliteBlob(b) => b.seek(pos),
            #[cfg(feature = "ext-pdo-pgsql")]
            StreamData::PgsqlLob(b) => b.seek(pos),
            _ => Err(std::io::Error::from_raw_os_error(libc::ESPIPE)),
        }
    }
    fn stream_position(&mut self) -> std::io::Result<u64> {
        #[cfg(not(target_os = "wasi"))]
        if let Some(file) = self.standard_file() {
            return file?.stream_position();
        }
        match self {
            StreamData::File(f) => f.stream_position(),
            #[cfg(all(unix, feature = "ext-ev"))]
            StreamData::EvFd { fd, stdio, .. } => match stdio.file_mut() {
                Some(stdio) => stdio.position(),
                None => fd.file()?.stream_position(),
            },
            StreamData::Memory { pos, spill, .. } => match spill {
                Some(f) => f.stream_position(),
                None => Ok(*pos as u64),
            },
            #[cfg(any(feature = "ext-sqlite3", feature = "ext-pdo-sqlite"))]
            StreamData::SqliteBlob(b) => Ok(b.position().max(0) as u64),
            #[cfg(feature = "ext-pdo-pgsql")]
            StreamData::PgsqlLob(b) => Ok(b.position()),
            _ => Err(std::io::Error::from_raw_os_error(libc::ESPIPE)),
        }
    }
}

/// The `wrapper_data` array a `data://` stream carries (memory.c:658).
pub type WrapperData = std::rc::Rc<Vec<(ZStr, Zval)>>;

/// A named temporary stream keeps its path until the stream is closed.
pub struct TemporaryStreamPath(pub(crate) std::path::PathBuf);

impl Drop for TemporaryStreamPath {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

#[derive(Default)]
pub struct Stream {
    pub data: StreamData,
    pub temporary_path: Option<TemporaryStreamPath>,
    pub path: ZStr,
    pub mode: ZStr,
    pub readable: bool,
    pub writable: bool,
    /// set once a read returned 0 bytes (PHP feof semantics)
    pub eof: bool,
    /// stream->ops->label for stream_get_meta_data (memory.c:602, plain_wrapper.c:1053)
    pub stream_type: &'static str,
    /// stream->wrapper->wops->label; None when the stream has no wrapper
    pub wrapper_type: Option<&'static str>,
    /// stream->wrapperdata, only the data:// wrapper sets it
    pub wrapper_data: Option<WrapperData>,
    /// streams.c's `stream->position`: the VM-level offset, which can drift
    /// from the memory stream's fpos (e.g. a failing seek resets fpos to 0 in
    /// memory.c while this keeps the computed target; ftruncate only clamps
    /// fpos). ftell reports this, reads/writes go through fpos.
    pub position: i64,
    /// streams.c `stream->readbuf`: bytes read from the OS but not yet handed
    /// to the caller. `readpos`/`writepos` index it; the difference is what
    /// stream_get_meta_data reports as `unread_bytes`.
    pub rbuf: Vec<u8>,
    /// streams.c's `stream->readbuflen`: the allocated buffer size, which the
    /// fill grows one chunk at a time and a read error quotes
    pub readbuflen: usize,
    pub readpos: usize,
    pub writepos: usize,
    /// the bytes the last `ops_read` produced; moved into `rbuf` on success
    pub pending_read: Option<Vec<u8>>,
    /// `stream->has_buffered_data` (streams.c): a socket only waits for data
    /// when this is set and the read buffer is empty.
    pub buffered: bool,
    /// the `dechunk` read filter a chunked http response appended
    pub dechunk: Option<crate::builtins::http::Dechunk>,
    /// `stream->ctx`: the context resource the opener was given, if any.
    pub context: Option<Zval>,
    /// `stream->is_persistent`: `STREAM_CLIENT_PERSISTENT` / `pfsockopen`
    pub persistent: bool,
    /// `stream->readfilters` (main/streams/filter.c): run over the data
    /// `ops->read` produced, in order.
    pub read_filters: Vec<Rc<RefCell<crate::builtins::filters::Filter>>>,
    /// `stream->writefilters`: run over the data before `ops->write`.
    pub write_filters: Vec<Rc<RefCell<crate::builtins::filters::Filter>>>,
    /// `stream->chunk_size`: how much one `ops->read` asks for, and the write
    /// chunk for a user-space stream (stream_set_chunk_size).
    pub chunk_size: usize,
}

/// The chunk size streams.c uses for its read buffer (`FG(def_chunk_size)`),
/// which is also the size an OS-level read failure reports.
pub const CHUNK_SIZE: usize = 8192;

fn read_plain_file(
    file: &mut std::fs::File,
    vm: &mut Vm,
    buffer: &mut [u8],
) -> std::io::Result<usize> {
    let limit = if cfg!(target_vendor = "apple") {
        libc::c_int::MAX as usize
    } else {
        libc::ssize_t::MAX as usize
    };
    let capacity = buffer.len().min(limit);
    let count = file.read(&mut buffer[..capacity])?;
    // plain_wrapper.c:502: a plain-file read clears the stat cache.
    vm.ext.stat_cache.clear();
    Ok(count)
}

/// Label of a socket stream lent by the AMQP extension for readiness checks.
#[cfg(all(not(target_os = "wasi"), feature = "ext-amqp"))]
pub(crate) const SELECT_ONLY_STREAM: &str = "amqp_socket";

impl Stream {
    /// Whether the descriptor belongs to another owner and this stream may
    /// only be used for readiness checks and address lookups.
    #[inline]
    pub(crate) fn is_select_only(&self) -> bool {
        #[cfg(all(not(target_os = "wasi"), feature = "ext-amqp"))]
        {
            self.stream_type == SELECT_ONLY_STREAM
        }
        #[cfg(not(all(not(target_os = "wasi"), feature = "ext-amqp")))]
        {
            false
        }
    }

    /// Warn and return true when `self` is select-only.
    #[inline]
    pub(crate) fn refuse_select_only(&self, vm: &mut Vm, what: &str) -> bool {
        if !self.is_select_only() {
            return false;
        }
        let fname = vm.current_function_name();
        let message = format!("{what} the AMQP connection stream is not allowed");
        vm.docref_warning(&fname, message.as_bytes());
        true
    }

    pub(crate) fn is_ev_descriptor(&self) -> bool {
        #[cfg(all(unix, feature = "ext-ev"))]
        {
            matches!(self.data, StreamData::EvFd { .. })
        }
        #[cfg(not(all(unix, feature = "ext-ev")))]
        {
            false
        }
    }

    pub fn unread_bytes(&self) -> i64 {
        self.writepos as i64 - self.readpos as i64
    }

    /// `_php_stream_eof` (streams.c:837): buffered bytes mean "not EOF" no
    /// matter what the read op flagged.
    pub fn at_eof(&self) -> bool {
        self.unread_bytes() <= 0 && self.eof
    }

    /// Take up to `n` bytes out of the read buffer (streams.c:743).
    fn buffered_take(&mut self, n: usize) -> Vec<u8> {
        let out = self.consume_read_buffer(n);
        self.position = self.position.saturating_add(out.len() as i64);
        out
    }

    fn consume_read_buffer(&mut self, n: usize) -> Vec<u8> {
        let k = n.min(self.writepos - self.readpos);
        let out = self.rbuf[self.readpos..self.readpos + k].to_vec();
        self.readpos += k;
        out
    }

    /// True for the streams `_php_stream_read` keeps reading after a short
    /// read (streams.c:802): the plain-files wrapper and the memory/temp ops.
    fn greedy(&self) -> bool {
        self.wrapper_type == Some("plainfile") || matches!(self.stream_type, "MEMORY" | "TEMP")
    }

    /// the ops sets that flag themselves PHP_STREAM_FLAG_NO_BUFFER
    fn direct_read(&self) -> bool {
        // streams.c:763: NO_BUFFER streams (memory/temp/rfc2397) and any
        // stream whose chunk size is 1 skip the read buffer
        self.read_buffer_disabled()
            || self.chunk_size == 1
            || matches!(self.stream_type, "MEMORY" | "TEMP" | "RFC2397" | "ZLIB")
    }

    fn read_buffer_disabled(&self) -> bool {
        #[cfg(all(unix, feature = "ext-ev"))]
        if let StreamData::EvFd {
            read_unbuffered, ..
        } = self.data
        {
            return read_unbuffered;
        }
        false
    }

    fn take_pending(&mut self) -> Vec<u8> {
        self.pending_read.take().unwrap_or_default()
    }

    /// One `stream->ops->read` call: the raw read plus PHP's error reporting
    /// (plain_wrapper.c:457). Returns None on a hard error; the caller raises
    /// the notice with the byte count the C layer would have printed.
    fn ops_read(&mut self, n: usize, vm: &mut Vm) -> std::io::Result<usize> {
        let n = n.max(1);
        if self.refuse_select_only(vm, "Reading from") {
            return Err(std::io::Error::other("select-only stream"));
        }
        #[cfg(not(target_os = "wasi"))]
        if let StreamData::Net(sock) = &mut self.data {
            // Nonblocking sockets can return no bytes without reaching EOF.
            // Feed user filters through the common path, including HTTP's
            // dechunk stage, without treating EAGAIN as a closing flush.
            loop {
                sock.buffered = self.buffered;
                // A failed SSL_read still has to honor a renegotiation limit
                // that tripped inside it (xp_ssl.c checks should_close after
                // SSL_read, then reports EOF instead of the error).
                let raw = sock.read(n);
                #[cfg(feature = "native-openssl")]
                let reneg = match &sock.sock {
                    crate::net::Sock::Tls(session) => Some((
                        crate::builtins::openssl_reneg::key(session.ssl()),
                        sock.owner_id,
                    )),
                    _ => None,
                };
                #[cfg(feature = "native-openssl")]
                if let Some((key, owner)) = reneg
                    && crate::builtins::openssl_reneg::after_read(vm, owner, key)
                {
                    sock.shutdown(2);
                    sock.eof = true;
                    self.eof = true;
                    self.pending_read = Some(Vec::new());
                    return Ok(0);
                }
                let raw = raw.map_err(|_| std::io::Error::from_raw_os_error(libc::EAGAIN))?;
                self.eof |= sock.eof;
                let empty = raw.is_empty();
                let out = match &mut self.dechunk {
                    Some(f) => f.feed(&raw),
                    None => raw,
                };
                if !out.is_empty() || empty || self.eof {
                    let k = out.len();
                    self.pending_read = Some(out);
                    return Ok(k);
                }
            }
        }
        if let StreamData::File(file) = &mut self.data {
            let mut bytes = vec![0; n];
            let count = read_plain_file(file, vm, &mut bytes)?;
            if count == 0 {
                self.eof = true;
            } else {
                self.pending_read = Some(if count == n {
                    bytes
                } else {
                    bytes[..count].to_vec()
                });
            }
            return Ok(count);
        }
        let mut buf = vec![0u8; n];
        let got = match &mut self.data {
            StreamData::Stdin => std::io::stdin().read(&mut buf),
            #[cfg(not(target_os = "wasi"))]
            StreamData::Stdout | StreamData::Stderr => {
                read_plain_file(&mut self.data.standard_file().unwrap()?, vm, &mut buf)
            }
            #[cfg(all(unix, feature = "ext-ev"))]
            StreamData::EvFd {
                fd,
                seekable,
                stdio,
                ..
            } => {
                if let Some(stdio) = stdio.file_mut() {
                    let (count, eof) = stdio.read(&mut buf, *seekable);
                    self.eof = eof;
                    if count != 0 {
                        buf.truncate(count);
                        self.pending_read = Some(buf);
                    }
                    vm.ext.stat_cache.clear();
                    return Ok(count);
                }
                fd.watch_readiness(false)?;
                read_plain_file(&mut fd.file()?, vm, &mut buf)
            }
            StreamData::PipeRead(p) => p.read(&mut buf),
            StreamData::Duplex(f) => f.read(&mut buf),
            #[cfg(not(target_os = "wasi"))]
            StreamData::Popen { file, .. } => file.read(&mut buf),
            #[cfg(not(target_os = "wasi"))]
            StreamData::Net(_) => unreachable!(),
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
            // php://output has no read: it sets eof and returns -1 without a
            // notice (php_fopen_wrapper.c:39)
            StreamData::Output => {
                self.eof = true;
                return Err(std::io::Error::from_raw_os_error(libc::EBADF));
            }
            #[cfg(feature = "ext-zlib")]
            StreamData::Gz(g) => {
                let data = g.read(n, vm);
                self.eof |= g.eof();
                match data {
                    Some(bytes) => {
                        buf[..bytes.len()].copy_from_slice(&bytes);
                        Ok(bytes.len())
                    }
                    None => Err(std::io::Error::from_raw_os_error(libc::EIO)),
                }
            }
            #[cfg(feature = "ext-zip")]
            StreamData::Zip(z) => match z.read(n, vm) {
                Some(b) => {
                    // php_zip_ops_read: a short read or 0 sets stream->eof
                    if b.is_empty() || b.len() < n {
                        self.eof = true;
                    }
                    let k = b.len();
                    buf[..k].copy_from_slice(&b);
                    Ok(k)
                }
                // the op warned and returns -1: not a hard error, the read
                // just ends here (streams.c:795 with php_zip_ops_read's -1)
                None => {
                    self.eof = true;
                    Ok(0)
                }
            },
            #[cfg(feature = "ext-bz2")]
            StreamData::Bz(b) => {
                let (bytes, failed) = b.read(n);
                if bytes.is_empty() || b.eof {
                    self.eof = true;
                }
                if failed {
                    return Err(std::io::Error::from_raw_os_error(libc::EIO));
                }
                let k = bytes.len();
                buf[..k].copy_from_slice(&bytes);
                Ok(k)
            }
            #[cfg(all(
                not(target_os = "wasi"),
                any(feature = "ext-zstd", feature = "ext-brotli")
            ))]
            StreamData::Comp(h) => match h.read(n, vm) {
                Some(bytes) => {
                    if h.eof() {
                        self.eof = true;
                    }
                    let k = bytes.len();
                    buf[..k].copy_from_slice(&bytes);
                    Ok(k)
                }
                None => Err(std::io::Error::from_raw_os_error(libc::EIO)),
            },
            StreamData::User(us) => match us.read(vm, n) {
                Some(b) => {
                    let k = b.len();
                    buf[..k].copy_from_slice(&b);
                    self.eof |= us.eof;
                    Ok(k)
                }
                None => {
                    self.eof |= us.eof;
                    Err(std::io::Error::from_raw_os_error(libc::EIO))
                }
            },
            // php_sqlite3_stream_read flags eof as soon as the request reaches
            // the end of the blob, even when it also returns bytes
            #[cfg(any(feature = "ext-sqlite3", feature = "ext-pdo-sqlite"))]
            StreamData::SqliteBlob(b) => match b.read_into(&mut buf) {
                Ok((k, at_end)) => {
                    self.eof |= at_end;
                    Ok(k)
                }
                Err(e) => Err(e),
            },
            #[cfg(feature = "ext-pdo-pgsql")]
            StreamData::PgsqlLob(b) => match b.read_into(&mut buf) {
                Ok((k, at_end)) => {
                    self.eof |= at_end;
                    Ok(k)
                }
                Err(e) => Err(e),
            },
            // phar_stream_read: stop at the entry's end and set eof there;
            // a deleted entry fails the read so fread() returns false
            StreamData::Phar(p) => match p.read_into(&mut buf) {
                Some((k, at_end)) => {
                    self.eof |= k == 0 || at_end;
                    Ok(k)
                }
                None => Err(std::io::Error::other("phar entry deleted")),
            },
            // the stdio ops read through a real read(2): a plain file opened
            // "w" gives EBADF
            _ => Err(std::io::Error::from_raw_os_error(libc::EBADF)),
        }?;
        match got {
            // a userspace read reports EOF through stream_eof only (userspace.c:664),
            // never through a zero-length stream_read
            0 if !matches!(self.data, StreamData::User(_)) && !self.data.is_brotli_reader() => {
                self.eof = true
            }
            0 => {}
            k => {
                // php_stream_temp_read propagates the inner memory stream's
                // eof, and that inner read is greedy (memory.c:392): a short
                // read probes once more and hits the end. shortcut: only the
                // in-memory backing; a spilled temp file keeps plain-file eof.
                if k < n
                    && self.stream_type == "TEMP"
                    && let StreamData::Memory { spill: None, .. } = self.data
                {
                    self.eof = true;
                }
                self.pending_read = Some(buf[..k].to_vec());
            }
        }
        Ok(got)
    }

    /// `_php_stream_read` (streams.c:733): drain the buffer, refill it, and
    /// keep going for the greedy streams. On failure returns Err(0) with the
    /// notice already raised (the C layer logs inside the read op).
    fn read_impl(&mut self, n: usize, vm: &mut Vm) -> std::io::Result<Vec<u8>> {
        // streams.c:738 drains the read buffer first: a buffered stream can be
        // switched to unbuffered (a removed filter chain, stream_set_chunk_size)
        if self.direct_read() && self.read_filters.is_empty() {
            // PHP_STREAM_FLAG_NO_BUFFER streams read straight into the
            // caller's buffer, so unread_bytes stays 0 (streams.c:763).
            // Only memory/temp keep reading after a short read (streams.c:802);
            // RFC2397 and Input stop after one. A read filter chain turns the
            // NO_BUFFER fast path off (streams.c:763 checks readfilters), so
            // the data goes through the buffered branch instead.
            let mut out = self.buffered_take(n);
            while out.len() < n {
                let want = n - out.len();
                let got = match self.ops_read(want, vm) {
                    Ok(k) => k,
                    Err(e) => {
                        self.note_direct_read_error(vm, want, &e);
                        if out.is_empty() {
                            return Err(e);
                        }
                        break;
                    }
                };
                self.position = self.position.saturating_add(got as i64);
                let bytes = self.take_pending();
                if out.is_empty() {
                    out = bytes;
                } else {
                    out.extend_from_slice(&bytes);
                }
                if got == 0 || out.len() >= n || !matches!(self.stream_type, "MEMORY" | "TEMP") {
                    break;
                }
            }
            return Ok(out);
        }
        let mut out = Vec::new();
        while out.len() < n {
            if self.writepos > self.readpos {
                out.extend_from_slice(&self.consume_read_buffer(n - out.len()));
                if out.len() >= n {
                    break;
                }
            }
            // streams.c:800: bytes already copied out of the read buffer mean
            // the next socket read must not wait for more (php_sockop_read
            // polls with a zero timeout when has_buffered_data is set)
            self.buffered = !out.is_empty();
            // fill the buffer with one chunk-sized OS read. With a filter
            // chain the return value counts filtered bytes, so an empty buffer
            // is what means end of data (streams.c:790 `toread > 0`).
            match self.fill_read_buffer(n - out.len(), vm) {
                Ok(0) => {
                    self.buffered = false;
                    break; // EOF or temporary end of data
                }
                Ok(_) => {}
                Err(_) if out.is_empty() => return Err(std::io::Error::last_os_error()),
                Err(_) => break,
            }
            if self.writepos == self.readpos {
                self.buffered = false;
                break; // a filter held the bytes: no data yet this round
            }
            if self.writepos > self.readpos {
                out.extend_from_slice(&self.consume_read_buffer(n - out.len()));
            }
            if !self.greedy() {
                // just break anyway, to avoid greedy reads on pipes/sockets
                break;
            }
        }
        // Count bytes delivered by this call after any seek or I/O performed
        // in a filter callback has updated the stream's logical position.
        self.position = self.position.saturating_add(out.len() as i64);
        Ok(out)
    }

    /// `_php_stream_fill_read_buffer` for an unfiltered stream (streams.c:690):
    /// move the live bytes down and read one chunk into the tail.
    ///
    /// A socket has no `plain_wrapper` error reporting: `php_sockop_read`
    /// reports a timeout through `timed_out` and a hard error through `eof`,
    /// never through a notice.  Ticking `buffered` also keeps the
    /// "has buffered data" branch of `php_sockop_read` fed.
    fn fill_read_buffer(&mut self, size: usize, vm: &mut Vm) -> std::io::Result<usize> {
        // streams.c:747: a read that turns `eof` on reports STREAM_NOTIFY_COMPLETED
        let old_eof = self.eof;
        #[cfg(not(target_os = "wasi"))]
        if let StreamData::Net(socket) = &self.data
            && self.read_filters.is_empty()
        {
            let tls = socket.sock.is_tls();
            if !tls || self.readbuflen.saturating_sub(self.writepos) < self.chunk_size {
                self.compact_read_buffer();
            }
            // A readiness cast uses the available space in the existing TLS
            // buffer, even if stream_set_chunk_size() has since reduced the
            // minimum amount of space requested for a refill.
            let want = if tls {
                self.buffered_read_size()?
            } else {
                self.chunk_size
            };
            let got = self.ops_read(want, vm)?;
            if let Some(bytes) = self.pending_read.take() {
                self.rbuf.extend_from_slice(&bytes);
            }
            self.writepos += got;
            if self.eof && !old_eof {
                self.notify_completed(vm);
            }
            return Ok(got);
        }
        self.compact_read_buffer();
        // streams.c:553: a filtered stream reads one chunk per round and feeds
        // it through the chain. The round whose read returned nothing still
        // runs the chain (with eof set that is FLUSH_CLOSE), which is what
        // flushes a stateful filter's tail and runs a user filter one last
        // time with $closing = true.
        if !self.read_filters.is_empty() {
            // streams.c:575: femalloc(chunk_size) before the first filter
            // round, a plain raw allocation (no string header). Only the
            // huge-mapping path checks the limit up front.
            if self.chunk_size > 2 * 1024 * 1024 - 4096 && crate::mem::demand_raw(self.chunk_size) {
                return Err(std::io::Error::from_raw_os_error(libc::ENOMEM));
            }
            let filters = self.read_filters.clone();
            let to_read_now = size.min(self.chunk_size);
            while !self.eof && self.writepos - self.readpos < to_read_now {
                // only the freshly read bytes are fed to the chain; what the
                // chain emitted stays in the read buffer (streams.c:568)
                // php://temp reads through its inner stream (memory.c:392), and
                // php_stream_read loops until the count is filled, so a short
                // chunk leaves eof set (streams.c:770)
                let greedy = matches!(self.stream_type, "TEMP" | "RFC2397");
                let mut chunk = Vec::new();
                // plain_wrapper.c prints the count it was asked for. A greedy
                // refill shrinks that count, so remember the original request.
                let asked = self.chunk_size;
                let mut want = self.chunk_size;
                loop {
                    match self.ops_read(want, vm) {
                        Ok(0) => break,
                        Ok(k) => {
                            chunk.extend_from_slice(&self.take_pending());
                            want -= k;
                            if want == 0 || !greedy {
                                break;
                            }
                        }
                        Err(e) => {
                            // plain_wrapper.c:466: the ops-read notice is the
                            // same one the buffered path prints below
                            let code = e.raw_os_error().unwrap_or(0);
                            if code == libc::EAGAIN || code == libc::EWOULDBLOCK {
                                break;
                            }
                            if code != libc::EINTR && !suppress_read_notice(&self.data) {
                                let fname = vm.current_function_name();
                                vm.notice(format!(
                                    "{fname}(): Read of {asked} bytes failed with errno={code} {}",
                                    super::builtins::streams::os_error_text(code)
                                ));
                            }
                            if self.data.eof_on_read_error(code) {
                                self.eof = true;
                            }
                            // a failed read with nothing buffered is fatal;
                            // with data pending the chain still runs once
                            // (streams.c:575)
                            if chunk.is_empty() && self.writepos == self.readpos {
                                return Err(e);
                            }
                            break;
                        }
                    }
                }
                let justread = chunk.len();
                let flags = if self.eof {
                    crate::builtins::filters::PSFS_FLAG_FLUSH_CLOSE
                } else if justread > 0 {
                    crate::builtins::filters::PSFS_FLAG_NORMAL
                } else {
                    crate::builtins::filters::PSFS_FLAG_FLUSH_INC
                };
                let result = self.with_filter_state(&filters, || {
                    crate::builtins::filters::run_chain_status(vm, &filters, chunk, flags)
                });
                match result {
                    Some((out, _)) => {
                        self.rbuf.extend_from_slice(&out);
                        self.writepos = self.rbuf.len();
                    }
                    None => {
                        // PSFS_ERR_FATAL borks the stream (streams.c:659)
                        self.eof = true;
                        return Err(std::io::Error::from_raw_os_error(libc::EIO));
                    }
                }
                if justread == 0 {
                    break;
                }
            }
            return Ok(self.writepos - self.readpos);
        }
        let want = self.buffered_read_size()?;
        let got = match self.ops_read(want, vm) {
            Ok(k) => k,
            Err(e) => {
                // plain_wrapper.c:466: EINTR is retried once, transient errors
                // are not errors, anything else notices unless suppressed
                let code = e.raw_os_error().unwrap_or(0);
                // plain_wrapper.c:463: a transient error (EAGAIN/EWOULDBLOCK on
                // a non-blocking pipe) is not an error at all
                if code == libc::EAGAIN || code == libc::EWOULDBLOCK {
                    return Ok(0);
                }
                if code != libc::EINTR && !suppress_read_notice(&self.data) {
                    let fname = vm.current_function_name();
                    vm.notice(format!(
                        "{fname}(): Read of {want} bytes failed with errno={code} {}",
                        super::builtins::streams::os_error_text(code)
                    ));
                }
                // plain_wrapper.c:480: every errno but EBADF sets eof
                if self.data.eof_on_read_error(code) {
                    self.eof = true;
                }
                return Err(e);
            }
        };
        if let Some(b) = self.pending_read.take() {
            self.rbuf.extend_from_slice(&b);
        }
        self.writepos += got;
        // php_sockop_read reports every byte it recv'd (xp_socket.c:205);
        // a filter chain's output is not a socket read and reports nothing
        if got > 0
            && self.data.is_network()
            && let Some(c) = &self.context
        {
            let c = Some(c.clone());
            crate::builtins::context::notify_progress_increment(vm, &c, got as i64, 0);
        }
        if self.eof && !old_eof {
            self.notify_completed(vm);
        }
        Ok(got)
    }

    fn compact_read_buffer(&mut self) {
        if self.writepos > self.readpos {
            self.rbuf.drain(..self.readpos);
            self.writepos -= self.readpos;
        } else {
            self.rbuf.clear();
            self.writepos = 0;
        }
        self.readpos = 0;
    }

    // streams.c:703: grow by one chunk if needed, then read into the whole tail.
    fn buffered_read_size(&mut self) -> std::io::Result<usize> {
        if self.readbuflen.saturating_sub(self.writepos) < self.chunk_size {
            let newlen = self.readbuflen.saturating_add(self.chunk_size);
            // Only a huge mapping checks the limit before the allocation.
            if newlen > 2 * 1024 * 1024 - 4096 && crate::mem::demand_raw(newlen) {
                return Err(std::io::Error::from_raw_os_error(libc::ENOMEM));
            }
            self.readbuflen = newlen;
        }
        Ok(self.readbuflen.saturating_sub(self.writepos).max(1))
    }

    /// `php_stream_notify_completed(PHP_STREAM_CONTEXT(stream))`.
    fn notify_completed(&self, vm: &mut Vm) {
        if let Some(c) = &self.context {
            let c = Some(c.clone());
            crate::builtins::context::notify_completed(vm, &c);
        }
    }

    /// `_php_stream_eof` (streams.c:838): buffered data means not EOF, and an
    /// unbuffered stream asks its ops for liveness (CHECK_LIVENESS), which for
    /// a user-space stream runs the wrapper's `stream_eof`.
    pub fn eof(&mut self, vm: &mut Vm) -> bool {
        if self.writepos > self.readpos {
            return false;
        }
        if !self.eof {
            #[cfg(not(target_os = "wasi"))]
            if let StreamData::Net(socket) = &mut self.data {
                self.eof = socket.check_eof();
            }
            if let StreamData::User(us) = &mut self.data
                && us.check_eof(vm)
            {
                self.eof = true;
            }
        }
        self.eof
    }

    /// `php_userstreamop_readdir`: one entry name, None at the end.
    pub fn user_dir_read(&mut self, vm: &mut Vm) -> Option<Vec<u8>> {
        match &mut self.data {
            StreamData::UserDir(us) => us.readdir(vm),
            _ => None,
        }
    }

    /// `php_userstreamop_rewinddir`.
    pub fn user_dir_rewind(&mut self, vm: &mut Vm) {
        if let StreamData::UserDir(us) = &mut self.data {
            us.rewinddir(vm);
        }
    }

    /// `php_userstreamop_closedir`.
    pub fn user_dir_closedir(&mut self, vm: &mut Vm) {
        if let StreamData::UserDir(us) = &mut self.data {
            us.closedir(vm);
        }
    }

    /// Read up to `n` bytes. Returns None on a hard error.
    pub fn read_some(&mut self, n: usize, vm: &mut Vm) -> Option<Vec<u8>> {
        self.read_impl(n.max(1), vm).ok()
    }

    /// Like `read_some`, with explicit ownership for direct plain-file reads.
    pub(crate) fn read_some_owned(&mut self, n: usize, vm: &mut Vm) -> Option<ByteBuffer> {
        if self.direct_read()
            && self.read_filters.is_empty()
            && self.writepos == self.readpos
            && self.pending_read.is_none()
            && self.wrapper_type == Some("plainfile")
            && let StreamData::File(file) = &mut self.data
        {
            let n = n.max(1);
            let mut bytes = ByteBuffer::zeroed(n);
            let count = match read_plain_file(file, vm, &mut bytes) {
                Ok(count) => count,
                Err(error) => {
                    drop(bytes);
                    self.note_direct_read_error(vm, n, &error);
                    return None;
                }
            };
            let chunk = if count == n {
                bytes
            } else if count == 0 {
                self.eof = true;
                ByteBuffer::new()
            } else {
                ByteBuffer::from_slice(&bytes[..count])
            };
            self.position = self.position.saturating_add(count as i64);
            return Some(chunk);
        }
        self.read_some(n, vm).map(ByteBuffer::from)
    }

    fn note_direct_read_error(&mut self, vm: &mut Vm, want: usize, e: &std::io::Error) {
        if self.is_select_only() {
            return;
        }
        // plain_wrapper.c:466: the notice quotes the count the
        // read op was given, which here is the caller's size
        let code = e.raw_os_error().unwrap_or(0);
        if code != libc::EINTR
            && code != libc::EAGAIN
            && code != libc::EWOULDBLOCK
            && !suppress_read_notice(&self.data)
        {
            let fname = vm.current_function_name();
            vm.notice(format!(
                "{fname}(): Read of {want} bytes failed with errno={code} {}",
                super::builtins::streams::os_error_text(code)
            ));
        }
        if self.data.eof_on_read_error(code) {
            self.eof = true;
        }
    }

    /// Read exactly up to `n` bytes, looping like `fread`.
    pub fn read_exact_up_to(&mut self, n: usize, vm: &mut Vm) -> Option<Vec<u8>> {
        let mut out = Vec::new();
        while out.len() < n {
            match self.read_some(n - out.len(), vm) {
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
    pub fn read_line(&mut self, len: usize, vm: &mut Vm) -> Option<Vec<u8>> {
        self.get_line(len, vm)
    }

    /// `_php_stream_get_line` (streams.c:948): at most `maxlen - 1` bytes,
    /// stopping after an inclusive `\n`. The read-ahead stays in `rbuf`, which
    /// is what `unread_bytes` reports.
    pub fn get_line(&mut self, maxlen: usize, vm: &mut Vm) -> Option<Vec<u8>> {
        // PHP_STREAM_FLAG_DETECT_EOL (streams.c:323, php_stream_locate_eol).
        // shortcut: re-detected per call instead of latching on the stream.
        let detect = vm
            .ini
            .get(b"auto_detect_line_endings".as_slice())
            .is_some_and(|v| {
                !matches!(
                    v.as_bytes(),
                    b"" | b"0" | b"off" | b"Off" | b"false" | b"no" | b"None" | b"none"
                )
            });
        let mut out = Vec::new();
        loop {
            if crate::mem::overflow_pending() {
                return None;
            }
            let avail = self.writepos - self.readpos;
            if avail > 0 {
                let hay = &self.rbuf[self.readpos..self.writepos];
                let eol = if detect {
                    let cr = hay.iter().position(|&b| b == b'\r');
                    let lf = hay.iter().position(|&b| b == b'\n');
                    match (cr, lf) {
                        // a lone CR (not part of CRLF, no earlier LF) is the EOL
                        (Some(c), Some(l)) if l != c + 1 && l >= c => Some(c),
                        (_, Some(l)) => Some(l),
                        (Some(c), None) => Some(c),
                        (None, None) => None,
                    }
                } else {
                    hay.iter().position(|&b| b == b'\n')
                };
                let (mut cpysz, mut done) = match eol {
                    Some(i) => (i + 1, true),
                    None => (avail, false),
                };
                if cpysz >= maxlen - 1 - out.len() {
                    cpysz = maxlen - 1 - out.len();
                    done = true;
                }
                if crate::mem::demand_string_bytes(out.len().saturating_add(cpysz)) {
                    return None;
                }
                let chunk = self.buffered_take(cpysz);
                out.extend_from_slice(&chunk);
                if done {
                    break;
                }
            } else if self.eof {
                break;
            } else {
                let toread = (maxlen - 1 - out.len()).min(self.chunk_size);
                if toread == 0 {
                    break;
                }
                if self.fill_read_buffer(toread, vm).is_err() {
                    // the error is fatal for the stream (streams.c:664), so a
                    // line read reports it instead of an empty result
                    return None;
                }
                if self.writepos == self.readpos {
                    break;
                }
            }
        }
        if out.is_empty() && maxlen != 0 {
            return None;
        }
        Some(out)
    }

    /// `php_stream_get_record` (streams.c:1095): up to `maxlen` bytes, stopping
    /// before `delim`.  None means "no complete record yet" (a non-blocking
    /// stream without enough data, or EOF with nothing buffered).
    pub fn get_record(&mut self, maxlen: usize, delim: &[u8], vm: &mut Vm) -> Option<Vec<u8>> {
        if maxlen == 0 {
            return None;
        }
        let search = |s: &Stream| -> Option<usize> {
            let avail = (s.writepos - s.readpos).min(maxlen);
            let hay = &s.rbuf[s.readpos..s.readpos + avail];
            if delim.len() == 1 {
                hay.iter().position(|&b| b == delim[0])
            } else {
                hay.windows(delim.len()).position(|w| w == delim)
            }
        };
        let has_delim = !delim.is_empty();
        let mut found = if has_delim { search(self) } else { None };
        let mut buffered = self.writepos - self.readpos;
        while found.is_none() && buffered < maxlen {
            let to_read = (maxlen - buffered).min(self.chunk_size);
            // streams.c:1129: one ops->read per round, not a top-up loop
            let _ = to_read;
            if self.fill_read_buffer(to_read, vm).is_err() && self.eof {
                return None;
            }
            let now = self.writepos - self.readpos;
            if now == buffered {
                break;
            }
            if has_delim {
                found = search(self);
                if found.is_some() {
                    break;
                }
            }
            buffered = now;
        }
        let take = match found {
            Some(i) => i,
            None if !has_delim && self.writepos - self.readpos >= maxlen => maxlen,
            None => {
                let avail = self.writepos - self.readpos;
                if avail < maxlen && !self.eof {
                    return None;
                }
                if avail == 0 && self.eof {
                    return None;
                }
                avail.min(maxlen)
            }
        };
        // the bytes are guaranteed buffered, so no ops->read runs here
        let out = self.buffered_take(take);
        if found.is_some() {
            self.readpos += delim.len();
            self.position = self.position.saturating_add(delim.len() as i64);
        }
        Some(out)
    }

    /// filter.c:452: bytes a flushed filter chain emitted go to the read
    /// buffer (read chain) or straight to the stream's write ops (write chain).
    pub fn absorb_flush(
        &mut self,
        chain: crate::builtins::filters::Chain,
        out: &[u8],
        vm: &mut Vm,
    ) {
        match chain {
            crate::builtins::filters::Chain::Read => {
                if self.readpos > 0 {
                    self.rbuf.drain(..self.readpos);
                    self.writepos -= self.readpos;
                    self.readpos = 0;
                }
                self.rbuf.extend_from_slice(out);
                self.writepos = self.rbuf.len();
            }
            crate::builtins::filters::Chain::Write => {
                let n = self.chunk_size.max(1);
                for chunk in out.chunks(n) {
                    if self.write_raw(chunk, vm).is_none() {
                        break;
                    }
                }
            }
        }
    }

    pub fn write(&mut self, data: &[u8], vm: &mut Vm) -> Option<usize> {
        // streams.c:1344: with a write filter chain the data lands in the
        // chain, whose output the underlying ops then writes
        if !self.write_filters.is_empty() {
            let filters = self.write_filters.clone();
            let _guard = crate::builtins::filters::lock_chain(&filters);
            // streams.c:1322: PSFS_ERR_FATAL sets consumed to -1, which
            // fwrite() reports as false
            let (out, consumed) = self.with_filter_state(&filters, || {
                crate::builtins::filters::run_chain_status(vm, &filters, data.to_vec(), 0)
            })?;
            for chunk in out.chunks(self.chunk_size.max(1)) {
                let n = self.write_raw(chunk, vm)?;
                if n < chunk.len() {
                    break;
                }
            }
            return Some(consumed);
        }
        // streams.c:1204: a user-space stream writes one chunk_size piece at
        // a time (each one a separate stream_write call)
        if matches!(self.data, StreamData::User(_)) {
            let mut done = 0;
            while done < data.len() {
                let end = (done + self.chunk_size.max(1)).min(data.len());
                match self.write_raw(&data[done..end], vm) {
                    // streams.c:1213: a `<= 0` write stops the loop with the
                    // bytes written so far
                    Some(n) if n > 0 => done += n,
                    Some(_) if done == 0 => return Some(0),
                    _ if done == 0 => return None,
                    _ => break,
                }
            }
            return Some(done);
        }
        self.write_raw(data, vm)
    }

    fn write_raw(&mut self, data: &[u8], vm: &mut Vm) -> Option<usize> {
        // streams.c:1194: a seekable stream writes at stream->position, so
        // the fd is rewound over any unread read-ahead bytes first
        if self.readpos != self.writepos
            && self
                .data
                .seek(SeekFrom::Start(self.position as u64))
                .is_ok()
        {
            self.rbuf.clear();
            self.readpos = 0;
            self.writepos = 0;
        }
        let n = self.write_1(data, vm)?;
        self.position = self.position.saturating_add(n as i64);
        Some(n)
    }

    fn write_1(&mut self, data: &[u8], vm: &mut Vm) -> Option<usize> {
        if self.refuse_select_only(vm, "Writing to") {
            return None;
        }
        // the OS-backed ops report their own failures (plain_wrapper.c:387);
        // memory/temp streams stay silent and just return -1
        let data_len = data.len();
        let silent = suppress_write_notice(&self.data);
        let os_write = |r: std::io::Result<()>, vm: &mut Vm| match r {
            Ok(()) => Some(data_len),
            Err(e) => {
                let code = e.raw_os_error().unwrap_or(0);
                if code != libc::EINTR && !silent {
                    let fname = vm.current_function_name();
                    vm.notice(format!(
                        "{fname}(): Write of {data_len} bytes failed with errno={code} {}",
                        super::builtins::streams::os_error_text(code)
                    ));
                }
                None
            }
        };
        match &mut self.data {
            #[cfg(feature = "ext-zlib")]
            StreamData::Gz(g) => match g.write(data) {
                Ok(n) => Some(n),
                Err(e) => os_write(Err(e), vm),
            },
            #[cfg(any(feature = "ext-sqlite3", feature = "ext-pdo-sqlite"))]
            StreamData::SqliteBlob(b) => b.write(data, vm),
            #[cfg(feature = "ext-pdo-pgsql")]
            StreamData::PgsqlLob(b) => b.write(data),
            StreamData::Phar(p) => p.write(data),
            // a failed BZ2_bzwrite (-1) is a 0-byte write, not a notice: the
            // error surfaces through bzerror (SEQUENCE_ERROR after bzflush)
            #[cfg(feature = "ext-bz2")]
            StreamData::Bz(b) => b.write(data).or(Some(0)),
            #[cfg(all(
                not(target_os = "wasi"),
                any(feature = "ext-zstd", feature = "ext-brotli")
            ))]
            StreamData::Comp(h) => h.write(data, vm),
            StreamData::User(us) => us.write(vm, data),
            StreamData::File(f) => {
                // plain_wrapper.c:1209: mtime and ctime got changed
                let r = os_write(f.write_all(data), vm);
                vm.ext.stat_cache.clear();
                r
            }
            #[cfg(all(unix, feature = "ext-ev"))]
            StreamData::EvFd {
                fd,
                seekable,
                stdio,
                ..
            } => match stdio.file_mut() {
                Some(stdio) => {
                    stdio.write(*seekable);
                    vm.ext.stat_cache.clear();
                    Some(0)
                }
                None => fd.write(vm, data),
            },
            StreamData::Stdout | StreamData::Output => {
                // `php://stdout` is a real fd 1 under FPM: its bytes go into
                // the master's pipe, not into the response body
                if let Some(pipe) = &vm.fpm_pipe {
                    super::builtins::errfuncs::fpm_pipe_stdout(pipe, data);
                    return Some(data.len());
                }
                // plain_wrapper's write(2) on fd 1: it bypasses the output
                // layers, so ob_start() never captures it. php://output (the
                // "Output" op set) goes through php_output_write instead.
                if matches!(self.data, StreamData::Stdout) {
                    vm.sapi_write_unbuffered(data);
                } else {
                    vm.output_write(data);
                }
                Some(data.len())
            }
            StreamData::Stderr => {
                // FPM's worker writes into the pipe its master reads, not into
                // the process stderr (fpm_stdio_child_use_pipes). The bytes go
                // in exactly as the script wrote them; only `error_log()` adds
                // the `NOTICE: PHP message:` decoration.
                if let Some(pipe) = &vm.fpm_pipe {
                    super::builtins::errfuncs::fpm_pipe_stderr(pipe, data);
                    return Some(data.len());
                }
                // php's stderr stream is unbuffered (plain_wrapper flush);
                // routed through the request's capture buffer like error_log
                super::vm::output::stderr_write(data);
                Some(data.len())
            }
            StreamData::PipeWrite(p) => os_write(p.write_all(data), vm),
            StreamData::Duplex(f) => os_write(f.write_all(data), vm),
            #[cfg(not(target_os = "wasi"))]
            StreamData::Popen { file, .. } => os_write(file.write_all(data), vm),
            // streams.c:1209 loops until the op has taken everything; a
            // failed op with nothing written makes fwrite return false
            #[cfg(not(target_os = "wasi"))]
            StreamData::Net(s) => {
                let mut done = 0;
                let mut failed = false;
                while done < data.len() {
                    match s.write(&data[done..]) {
                        Ok(0) => break,
                        Ok(k) => done += k,
                        Err(code) => {
                            failed = true;
                            // php_sockop_write's E_NOTICE; EAGAIN/EINTR on a
                            // non-blocking stream is a 0-byte write
                            if code != libc::EAGAIN && code != libc::EINTR {
                                let fname = vm.current_function_name();
                                vm.notice(format!(
                                    "{fname}(): Send of {} bytes failed with errno={code} {}",
                                    data.len() - done,
                                    super::builtins::streams::os_error_text(code)
                                ));
                            }
                            break;
                        }
                    }
                }
                // streams.c:1215 returns the op's own 0/negative result when
                // nothing was written, so a 0-byte send is a 0-byte fwrite
                if failed && done == 0 {
                    None
                } else {
                    Some(done)
                }
            }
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
    pub fn seek(&mut self, offset: i64, whence: i64, vm: &mut Vm) -> bool {
        match self.seek_with_status(offset, whence, vm) {
            Some(ok) => ok,
            None => {
                let fname = vm.current_function_name();
                vm.warn(format!("{fname}(): Stream does not support seeking"));
                false
            }
        }
    }

    /// `None` reports an unsupported seek so callers can release the stream
    /// borrow before an error handler runs.
    pub(crate) fn seek_with_status(
        &mut self,
        offset: i64,
        whence: i64,
        vm: &mut Vm,
    ) -> Option<bool> {
        // streams.c:1395: a SEEK_CUR/SEEK_SET inside the read buffer just moves
        // readpos.
        if !self.read_buffer_disabled() {
            match whence {
                1 if offset > 0 && offset as u64 <= (self.writepos - self.readpos) as u64 => {
                    self.readpos += offset as usize;
                    self.position += offset;
                    self.eof = false;
                    return Some(true);
                }
                0 if offset > self.position
                    && offset <= self.position + (self.writepos - self.readpos) as i64 =>
                {
                    self.readpos += (offset - self.position) as usize;
                    self.position = offset;
                    self.eof = false;
                    return Some(true);
                }
                _ => {}
            }
        }
        // Plain streams marked NO_SEEK emulate a forward relative seek by
        // reading. Other seeks leave their read buffer and position intact.
        if crate::builtins::streams::plain_stdio_seek(self)
            && crate::builtins::streams::no_seek(self)
        {
            if whence == 1 && offset >= 0 {
                let mut left = offset;
                while left > 0 {
                    match self.read_impl(left.min(1024) as usize, vm) {
                        Ok(b) if !b.is_empty() => left -= b.len() as i64,
                        _ => return Some(false),
                    }
                }
                self.eof = false;
                return Some(true);
            }
            return None;
        }
        Some(self.seek_impl(offset, whence, vm))
    }

    fn seek_impl(&mut self, offset: i64, whence: i64, vm: &mut Vm) -> bool {
        // streams.c:1424: a write filter chain is flushed before the seek, so
        // data the filters hold lands at the old position
        if !self.write_filters.is_empty() {
            let filters = self.write_filters.clone();
            let _guard = crate::builtins::filters::lock_chain(&filters);
            self.flush_write_filters(vm, &filters);
        }
        // a socket has no seek op, so the emulation sees the original whence
        let orig_whence = whence;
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
                    // lseek fails and leaves stream->position alone. A
                    // TEMP/RFC2397 stream delegates to its inner memory stream
                    // with SEEK_SET, which streams.c:1438 rejects before the
                    // op, so that position stays put too.
                    if let StreamData::Memory { pos, .. } = &mut self.data
                        && !matches!(self.stream_type, "TEMP" | "RFC2397")
                    {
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
        #[cfg(feature = "ext-zlib")]
        if let StreamData::Gz(g) = &mut self.data {
            // php_gziop_seek: SEEK_END warns and fails; the gzFile's own
            // offset is the new stream position
            return match g.seek(abs, whence, vm) {
                Some(p) => {
                    self.position = p;
                    self.eof = false;
                    self.rbuf.clear();
                    self.readpos = 0;
                    self.writepos = 0;
                    true
                }
                None => false,
            };
        }
        if let StreamData::User(us) = &mut self.data {
            // userspace.c:731: stream_seek + stream_tell give the new offset;
            // a missing stream_seek sets PHP_STREAM_FLAG_NO_SEEK
            if us.no_seek {
                return false;
            }
            // streams.c:1428: a relative seek became absolute before the op
            return match us.seek(vm, abs, whence) {
                Some(p) => {
                    self.position = p;
                    self.eof = false;
                    // streams.c:1451: the successful seek clears eof, ours
                    // caches the wrapper's answer on the data too
                    us.eof = false;
                    // streams.c:1451: a successful seek drops the read buffer
                    self.rbuf.clear();
                    self.readpos = 0;
                    self.writepos = 0;
                    true
                }
                None => {
                    self.position = -1;
                    false
                }
            };
        }
        // the socket and BZip2 op sets have no seek (xp_socket.c, bz2.c); a
        // forward SEEK_CUR is emulated with reads (streams.c:1460)
        if self.data.is_network() || self.data.is_bzip2() {
            if orig_whence == 1 && offset >= 0 {
                let mut left = offset;
                while left > 0 {
                    match self.read_impl(left.min(1024) as usize, vm) {
                        Ok(b) if !b.is_empty() => left -= b.len() as i64,
                        _ => return false,
                    }
                }
                self.eof = false;
                return true;
            }
            return false;
        }
        // read-ahead bytes belong to the old position (streams.c:1451)
        self.rbuf.clear();
        self.readpos = 0;
        self.writepos = 0;
        // php_sqlite3_stream_seek writes -1 through *newoffs on a failed seek,
        // so stream->position becomes -1 rather than staying put
        #[cfg(any(feature = "ext-sqlite3", feature = "ext-pdo-sqlite"))]
        if let StreamData::SqliteBlob(b) = &mut self.data {
            let ok = match whence {
                0 => b.seek(SeekFrom::Start(abs as u64)).is_ok(),
                _ => b.seek(SeekFrom::End(abs)).is_ok(),
            };
            self.position = if ok { b.position() } else { -1 };
            if ok {
                self.eof = false;
            }
            return ok;
        }
        #[cfg(feature = "ext-pdo-pgsql")]
        if let StreamData::PgsqlLob(b) = &mut self.data {
            if b.seek(SeekFrom::Start(abs as u64)).is_err() {
                return false;
            }
            self.eof = false;
            return true;
        }
        // phar_stream_seek: the entry's own position, bounded by its size
        if let StreamData::Phar(p) = &mut self.data {
            // the read buffer was cleared above, so the op sees the absolute
            // target (SEEK_END arrives as a relative offset)
            let ok = p.seek(abs, whence).is_some();
            if ok {
                self.position = p.pos as i64;
                self.eof = false;
                self.rbuf.clear();
                self.readpos = 0;
                self.writepos = 0;
            }
            return ok;
        }
        // php_zip_ops_seek: zip_fseek + zip_ftell report the new offset. The
        // non-seekable ops set has seek == NULL, so _php_stream_seek fails
        // before ever touching the zip_file_t (a failed zip_fseek would poison
        // it: the following zip_fread returns -1).
        #[cfg(feature = "ext-zip")]
        if let StreamData::Zip(z) = &mut self.data {
            if !z.seekable {
                return false;
            }
            let ok = z.seek(abs, whence);
            self.position = z.tell().unwrap_or(self.position);
            if ok {
                self.eof = false;
            }
            return ok;
        }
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
    pub fn seek_sync(&mut self, offset: i64, whence: i64, vm: &mut Vm) -> bool {
        self.seek(offset, whence, vm)
    }

    pub fn tell(&mut self) -> Option<u64> {
        if self.position < 0 {
            return None; // the last seek failed: php reports -1/false
        }
        // `_php_stream_tell` (streams.c:1379) returns stream->position, which
        // read-ahead already excludes and which only moves by bytes handed
        // back. It diverges from the fd offset for an O_APPEND write, where
        // the kernel writes at EOF while position keeps counting.
        Some(self.position as u64)
    }

    /// The OS descriptor backing the stream, even when its PHP stream ops
    /// cannot return it to a caller as a descriptor.
    pub fn as_raw_fd(&self) -> Option<std::os::fd::RawFd> {
        use std::os::fd::AsRawFd;
        match &self.data {
            StreamData::File(f) | StreamData::Duplex(f) => Some(f.as_raw_fd()),
            #[cfg(all(unix, feature = "ext-ev"))]
            StreamData::EvFd { fd, .. } => Some(fd.number()),
            StreamData::PipeRead(f) | StreamData::PipeWrite(f) => Some(f.as_raw_fd()),
            #[cfg(not(target_os = "wasi"))]
            StreamData::Popen { file, .. } => Some(file.as_raw_fd()),
            #[cfg(feature = "ext-zlib")]
            StreamData::Gz(g) => g.inner.as_raw_fd(),
            // the BZFILE owns a dup of the descriptor it was opened on
            #[cfg(feature = "ext-bz2")]
            StreamData::Bz(_) => None,
            StreamData::Stdin => Some(0),
            StreamData::Stdout => Some(1),
            StreamData::Stderr => Some(2),
            // xp_socket.c stream cast: proc_open dups the listening socket
            // onto the child's descriptor (sapi/cli 022.phpt).
            #[cfg(not(target_os = "wasi"))]
            StreamData::Net(s) => Some(s.raw_fd()),
            // php_pgsql_fd_cast: the connection's socket, for stream_select
            #[cfg(feature = "ext-pgsql")]
            StreamData::PgsqlLink(l) => Some(l.fd()),
            _ => None,
        }
    }

    /// The PHP stream's descriptor cast. A probe must leave an in-memory
    /// temporary stream alone, while a real cast can spill it to a file.
    pub(crate) fn descriptor_for_cast(
        &mut self,
        vm: &mut Vm,
        for_select: bool,
        request_descriptor: bool,
    ) -> Option<std::os::fd::RawFd> {
        #[cfg(not(all(not(target_os = "wasi"), feature = "native-openssl")))]
        let _ = (vm, for_select);
        if !for_select && self.is_select_only() {
            return None;
        }
        #[cfg(all(not(target_os = "wasi"), feature = "native-openssl"))]
        if let StreamData::Net(socket) = &self.data
            && let crate::net::Sock::Tls(tls) = &socket.sock
        {
            if !for_select {
                return None;
            }
            // xp_ssl.c only drains pending plaintext on an actual select cast
            // and only when PHP's own read buffer is empty.
            if request_descriptor && self.readpos == self.writepos {
                let pending = tls.pending();
                if pending != 0 {
                    let _ = self.fill_read_buffer(pending.min(self.chunk_size), vm);
                }
            }
            return self.as_raw_fd();
        }
        match &self.data {
            #[cfg(feature = "ext-zlib")]
            StreamData::Gz(_) => None,
            #[cfg(feature = "ext-pgsql")]
            StreamData::PgsqlLink(link) => {
                let fd = link.fd();
                (fd >= 0).then_some(fd)
            }
            StreamData::Memory { spill, .. }
                if matches!(self.stream_type, "TEMP" | "RFC2397")
                    && (request_descriptor || spill.is_some()) =>
            {
                self.spill_for_select()
            }
            _ => self.as_raw_fd(),
        }
    }

    /// A stdio cast spills php://temp, but php://memory has no FILE backing.
    #[cfg(feature = "ext-curl")]
    pub(crate) fn stdio_fd(&mut self) -> Option<std::os::fd::RawFd> {
        match &self.data {
            StreamData::Memory { smax, .. } if *smax == usize::MAX => None,
            _ => self.spill_for_select(),
        }
    }

    /// `php_stream_temp_cast(PHP_STREAM_AS_FD_FOR_SELECT)`: a temp stream
    /// turns its memory backing into a tmpfile so it has a descriptor
    /// (memory.c:460).  php://memory's own cast always fails.
    pub fn spill_for_select(&mut self) -> Option<std::os::fd::RawFd> {
        use std::os::fd::AsRawFd;
        let StreamData::Memory {
            buf, pos, spill, ..
        } = &mut self.data
        else {
            return self.as_raw_fd();
        };
        if spill.is_none() {
            let mut f = tempfile_in()?;
            f.write_all(buf).ok()?;
            f.seek(SeekFrom::Start(*pos as u64)).ok()?;
            *spill = Some(f);
        }
        spill.as_ref().map(|f| f.as_raw_fd())
    }

    fn flush_write_filters(
        &mut self,
        vm: &mut Vm,
        filters: &[Rc<RefCell<crate::builtins::filters::Filter>>],
    ) -> bool {
        let out = self.with_filter_state(filters, || {
            crate::builtins::filters::flush_chain(
                vm,
                filters,
                crate::builtins::filters::PSFS_FLAG_FLUSH_INC,
                false,
            )
        });
        let Some(out) = out else {
            return false;
        };
        self.absorb_flush(crate::builtins::filters::Chain::Write, &out, vm);
        true
    }

    fn with_filter_state<T>(
        &mut self,
        filters: &[Rc<RefCell<crate::builtins::filters::Filter>>],
        run: impl FnOnce() -> T,
    ) -> T {
        let Some(resource) = filters
            .iter()
            .find_map(|f| f.borrow().stream.as_ref().and_then(|w| w.upgrade()))
        else {
            return run();
        };
        let _state = FilterCallbackGuard {
            resource: &resource,
            previous_position: resource.filter_position.replace(Some(self.position)),
            previous_eof: resource.nested_eof.replace(self.at_eof()),
            previous_chunk_size: resource.filter_chunk_size.replace(Some(self.chunk_size)),
        };
        #[cfg(all(unix, feature = "ext-ev"))]
        if matches!(self.data, StreamData::EvFd { .. }) {
            let _stream = FilterStreamGuard::new(&resource, self);
            return run();
        }
        let out = run();
        if let Some(cs) = resource.filter_chunk_size.get() {
            self.chunk_size = cs;
        }
        out
    }

    pub fn flush(&mut self, vm: &mut Vm) -> bool {
        // streams.c:1313: a write filter chain first pushes the flush through
        // the chain; the bytes the last filter emits go to the stream
        if !self.write_filters.is_empty() {
            let filters = self.write_filters.clone();
            let _guard = crate::builtins::filters::lock_chain(&filters);
            let flushed = self.flush_write_filters(vm, &filters);
            // The descriptor stream reports its underlying flush result.
            if !self.is_ev_descriptor() {
                return flushed
                    && match &mut self.data {
                        StreamData::User(us) => us.flush(vm),
                        _ => true,
                    };
            }
        }
        match &mut self.data {
            StreamData::User(us) => us.flush(vm),
            StreamData::File(f) => f.flush().is_ok(),
            #[cfg(all(unix, feature = "ext-ev"))]
            StreamData::EvFd { stdio, .. } => stdio.file_mut().is_none_or(|stdio| stdio.flush()),
            StreamData::PipeWrite(p) => p.flush().is_ok(),
            StreamData::Duplex(f) => f.flush().is_ok(),
            // php_sockop_flush: a socket is unbuffered, so it always succeeds
            #[cfg(not(target_os = "wasi"))]
            StreamData::Net(_) => true,
            #[cfg(not(target_os = "wasi"))]
            StreamData::Popen { file, .. } => file.flush().is_ok(),
            StreamData::Stdout | StreamData::Stderr => true,
            StreamData::Memory { spill, .. } => match spill {
                Some(f) => f.flush().is_ok(),
                None => true, // memory.c: flush is a no-op
            },
            // php_gziop_flush: gzflush(Z_SYNC_FLUSH)
            #[cfg(feature = "ext-zlib")]
            StreamData::Gz(g) => g.flush(),
            // php_zip_ops_flush: success without doing anything
            #[cfg(feature = "ext-zip")]
            StreamData::Zip(_) => true,
            // php_bz2iop_flush: BZ2_bzflush is a stub that just returns 0
            #[cfg(feature = "ext-bz2")]
            StreamData::Bz(_) => true,
            #[cfg(all(
                not(target_os = "wasi"),
                any(feature = "ext-zstd", feature = "ext-brotli")
            ))]
            StreamData::Comp(h) => h.flush(vm),
            // phar_stream_flush: writes the archive back when it changed
            StreamData::Phar(p) => {
                let had = p.dirty;
                p.flush(vm);
                let _ = had;
                true
            }
            _ => false,
        }
    }

    /// A descriptor cast (other than for select) flushes the stream and
    /// reconciles its raw offset before checking whether the cast is supported.
    pub(crate) fn synchronize_stdio_cast(&mut self, vm: &mut Vm) {
        self.flush(vm);
        if vm.exception.is_some() {
            return;
        }
        match &mut self.data {
            StreamData::User(wrapper) if !wrapper.no_seek => {
                wrapper.seek(vm, self.position, 0);
            }
            StreamData::File(_) | StreamData::Memory { .. } => {
                let _ = self.data.seek(SeekFrom::Start(self.position as u64));
            }
            #[cfg(all(unix, feature = "ext-ev"))]
            StreamData::EvFd { seekable: true, .. } => {
                let _ = self.data.seek(SeekFrom::Start(self.position as u64));
            }
            _ => return,
        }
        self.rbuf.clear();
        self.readpos = 0;
        self.writepos = 0;
    }

    /// Before syncing, PHP casts the borrowed descriptor to a read-only FILE.
    #[cfg(all(unix, feature = "ext-ev"))]
    pub(crate) fn prepare_ev_sync(&mut self, vm: &mut Vm) -> (std::os::fd::RawFd, i64, bool, bool) {
        self.synchronize_stdio_cast(vm);
        let unread = self.unread_bytes();
        let filtered = !self.read_filters.is_empty() || !self.write_filters.is_empty();
        let StreamData::EvFd { fd, stdio, .. } = &mut self.data else {
            unreachable!("only EvIo descriptor streams use this path");
        };
        let initialize_stream_cast = stdio.prepare(fd, filtered);
        let (warn, flushed) = match stdio.file_mut() {
            Some(stdio) => (unread, stdio.flush()),
            None => (0, true),
        };
        (fd.number(), warn, flushed, initialize_stream_cast)
    }

    #[cfg(all(target_os = "linux", feature = "ext-ev"))]
    pub(crate) fn write_only_cast_read_size(&mut self, requested: usize) -> usize {
        // A write-only read fails before adding any data. Simulate the size
        // sent to its read op, including growth of an empty PHP read buffer.
        if !self.read_filters.is_empty() {
            return self.chunk_size;
        }
        if self.direct_read() {
            return requested;
        }
        self.readbuflen = self.readbuflen.max(self.chunk_size);
        self.readbuflen
    }

    /// `php_stream_truncate_supported` (streams.c:1039): the ops answer
    /// PHP_STREAM_TRUNCATE_SUPPORTED. plain_wrapper refuses fd == -1; memory.c
    /// refuses a read-only buffer.
    pub fn truncate_supported(&self) -> bool {
        match &self.data {
            StreamData::File(_) => true,
            #[cfg(all(unix, feature = "ext-ev"))]
            StreamData::EvFd { .. } => true,
            StreamData::Memory { spill, .. } => spill.is_some() || self.mode.as_bytes() != b"rb",
            _ => false,
        }
    }

    pub fn truncate(&mut self, size: u64) -> bool {
        match &mut self.data {
            StreamData::File(f) => f.set_len(size).is_ok(),
            #[cfg(all(unix, feature = "ext-ev"))]
            StreamData::EvFd { fd, .. } => fd.truncate(size),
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

/// `PHP_STREAM_FLAG_SUPPRESS_ERRORS` is set on the memory and temp ops
/// (memory.c:305, 566), so their EBADF failures stay silent.
fn suppress_read_notice(d: &StreamData) -> bool {
    // php_zip_ops_read warns "Zip stream error:" itself.
    #[cfg(feature = "ext-zip")]
    if matches!(d, StreamData::Zip(_)) {
        return true;
    }
    d.is_gzip()
        || d.is_brotli_reader()
        || d.is_bzip2()
        || matches!(
            d,
            StreamData::Memory { .. }
            | StreamData::Stdout
            | StreamData::Stderr
            | StreamData::Output
            // the user-space ops report nothing themselves (userspace.c:573)
            | StreamData::User(_)
            | StreamData::Phar(_)
        )
}

fn suppress_write_notice(d: &StreamData) -> bool {
    d.is_bzip2()
        || matches!(
            d,
            StreamData::Memory { .. } | StreamData::User(_) | StreamData::Phar(_)
        )
}

/// Create an anonymous temp file (like php_stream_fopen_tmporary_file):
/// unlinked immediately so it only lives as an open fd.
pub(crate) fn tempfile_in() -> Option<std::fs::File> {
    let mut n = 0u32;
    loop {
        let name = std::env::temp_dir().join(format!("php{}", crate::platform::process_id() ^ n));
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

/// A stream context: the options table and its params.
pub struct ContextData {
    pub options: crate::array::ZArray,
    pub params: crate::array::ZArray,
    /// `context->notifier->progress` / `progress_max` and
    /// `PHP_STREAM_NOTIFIER_PROGRESS` (php_stream_context.h)
    pub progress: i64,
    pub progress_max: i64,
    pub progress_on: bool,
}

pub struct ProcessData {
    pub child: std::process::Child,
    pub command: Vec<u8>,
    /// `proc->pipes`: proc_close closes them before waiting, or the child
    /// never sees EOF on its stdin (proc_open.c:288)
    pub pipes: Vec<std::rc::Rc<Resource>>,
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
    /// `stream_context_create` (main/streams/streams.c): a nested
    /// `options[wrapper][name] = value` array plus a params array.
    Context(ContextData),
    /// a `le_bucket` resource (`StreamBucket::$bucket`, user_filters.c:363)
    Bucket(Rc<RefCell<crate::builtins::filters::Bucket>>),
    /// a `le_bucket_brigade` resource handed to a filter callback
    Brigade(Rc<RefCell<crate::builtins::filters::Brigade>>),
    /// a `le_stream_filter` resource `stream_filter_append()` returned
    Filter(Rc<RefCell<crate::builtins::filters::Filter>>),
    /// zip_open()'s handle ("Zip Directory")
    #[cfg(feature = "ext-zip")]
    ZipDir(Box<crate::builtins::zip::ZipDir>),
    /// zip_read()'s handle ("Zip Entry")
    #[cfg(feature = "ext-zip")]
    ZipEntry(Box<crate::builtins::zip::ZipEntry>),
    /// sqlsrv_connect()'s handle ("SQL Server Connection")
    #[cfg(all(not(target_os = "wasi"), feature = "ext-sqlsrv"))]
    SqlsrvConnection(Rc<RefCell<crate::builtins::sqlsrv::api::SqlsrvConnectionHandle>>),
    /// sqlsrv_query()/sqlsrv_prepare()'s handle ("SQL Server Statement")
    #[cfg(all(not(target_os = "wasi"), feature = "ext-sqlsrv"))]
    SqlsrvStatement(Rc<RefCell<crate::builtins::sqlsrv::api::SqlsrvStatementHandle>>),
    Closed,
}

pub struct Resource {
    pub id: i64,
    pub kind: RefCell<ResourceKind>,
    /// the eof a filter callback sees through `feof($this->stream)`: the
    /// stream is borrowed by the read that is running the callback
    pub nested_eof: Cell<bool>,
    filter_position: Cell<Option<i64>>,
    pub filter_chunk_size: Cell<Option<usize>>,
    /// The live EvIo stream is available here while its filter is running.
    #[cfg(all(unix, feature = "ext-ev"))]
    filter_stream: RefCell<Option<Box<Stream>>>,
    /// a close() that arrived while an op held the stream (userspace.c's
    /// flush/close ops run without PHP_STREAM_FLAG_NO_FCLOSE)
    pub pending_close: std::cell::Cell<bool>,
    /// PHP_STREAM_FLAG_NO_FCLOSE, set while a user wrapper's method runs
    /// (userspace.c:569) or while an SPL object owns the stream: closing it
    /// only warns
    pub no_fclose: std::cell::Cell<bool>,
    /// PHP_STREAM_FLAG_NO_{READ,WRITE}_FILTER_REMOVE (bits 0 and 1).
    pub no_filter_remove: std::cell::Cell<u8>,
}

struct FilterCallbackGuard<'a> {
    resource: &'a Resource,
    previous_position: Option<i64>,
    previous_eof: bool,
    previous_chunk_size: Option<usize>,
}

impl Drop for FilterCallbackGuard<'_> {
    fn drop(&mut self) {
        self.resource.filter_position.set(self.previous_position);
        self.resource.nested_eof.set(self.previous_eof);
        self.resource
            .filter_chunk_size
            .set(self.previous_chunk_size);
    }
}

#[cfg(all(unix, feature = "ext-ev"))]
struct FilterStreamGuard<'a> {
    resource: &'a Resource,
    stream: &'a mut Stream,
}

#[cfg(all(unix, feature = "ext-ev"))]
impl<'a> FilterStreamGuard<'a> {
    fn new(resource: &'a Resource, stream: &'a mut Stream) -> Self {
        let previous = resource
            .filter_stream
            .replace(Some(Box::new(std::mem::take(stream))));
        debug_assert!(previous.is_none());
        Self { resource, stream }
    }
}

#[cfg(all(unix, feature = "ext-ev"))]
impl Drop for FilterStreamGuard<'_> {
    fn drop(&mut self) {
        *self.stream = *self.resource.filter_stream.take().unwrap();
    }
}

pub struct StreamBorrow<'a>(StreamBorrowInner<'a>);

enum StreamBorrowInner<'a> {
    Direct(RefMut<'a, Stream>),
    #[cfg(all(unix, feature = "ext-ev"))]
    Filter {
        resource: &'a Resource,
        stream: Option<Box<Stream>>,
    },
}

impl Deref for StreamBorrow<'_> {
    type Target = Stream;

    fn deref(&self) -> &Stream {
        match &self.0 {
            StreamBorrowInner::Direct(stream) => stream,
            #[cfg(all(unix, feature = "ext-ev"))]
            StreamBorrowInner::Filter { stream, .. } => stream.as_deref().unwrap(),
        }
    }
}

impl DerefMut for StreamBorrow<'_> {
    fn deref_mut(&mut self) -> &mut Stream {
        match &mut self.0 {
            StreamBorrowInner::Direct(stream) => stream,
            #[cfg(all(unix, feature = "ext-ev"))]
            StreamBorrowInner::Filter { stream, .. } => stream.as_deref_mut().unwrap(),
        }
    }
}

#[cfg(all(unix, feature = "ext-ev"))]
impl Drop for StreamBorrowInner<'_> {
    fn drop(&mut self) {
        if let Self::Filter { resource, stream } = self {
            let previous = resource.filter_stream.replace(stream.take());
            debug_assert!(previous.is_none());
        }
    }
}

impl Resource {
    pub(crate) fn new(id: i64, kind: ResourceKind) -> Self {
        Self {
            id,
            kind: RefCell::new(kind),
            nested_eof: Cell::new(false),
            filter_position: Cell::new(None),
            filter_chunk_size: Cell::new(None),
            #[cfg(all(unix, feature = "ext-ev"))]
            filter_stream: RefCell::new(None),
            pending_close: std::cell::Cell::new(false),
            no_fclose: std::cell::Cell::new(false),
            no_filter_remove: std::cell::Cell::new(0),
        }
    }

    pub(crate) fn filter_callback_position(&self) -> Option<i64> {
        if self.kind.try_borrow().is_ok() {
            return None;
        }
        #[cfg(all(unix, feature = "ext-ev"))]
        if self.filter_stream.borrow().is_some() {
            return None;
        }
        self.filter_position.get()
    }

    pub(crate) fn borrow_stream(&self) -> Option<StreamBorrow<'_>> {
        let kind = match self.kind.try_borrow_mut() {
            Ok(kind) => kind,
            Err(_) => {
                #[cfg(all(unix, feature = "ext-ev"))]
                {
                    // A nested I/O operation can run more filters. Give it the
                    // stream without holding a borrow on the callback slot.
                    let stream = self.filter_stream.take()?;
                    return Some(StreamBorrow(StreamBorrowInner::Filter {
                        resource: self,
                        stream: Some(stream),
                    }));
                }
                #[cfg(not(all(unix, feature = "ext-ev")))]
                return None;
            }
        };
        RefMut::filter_map(kind, |kind| match kind {
            ResourceKind::Stream(stream) => Some(stream),
            _ => None,
        })
        .ok()
        .map(|stream| StreamBorrow(StreamBorrowInner::Direct(stream)))
    }

    pub fn is_closed(&self) -> bool {
        matches!(self.kind.try_borrow().as_deref(), Ok(ResourceKind::Closed))
    }
    pub fn type_name(&self) -> &'static str {
        // a filter callback can ask for the type of the stream whose read is
        // running it, which still holds the borrow: it is a plain stream
        let Ok(k) = self.kind.try_borrow() else {
            return "stream";
        };
        match &*k {
            ResourceKind::Stream(s) => {
                if s.persistent {
                    "persistent stream"
                } else {
                    "stream"
                }
            }
            ResourceKind::Process(_) => "process",
            ResourceKind::Context(_) => "stream-context",
            ResourceKind::Bucket(_) => "userfilter.bucket",
            ResourceKind::Brigade(_) => "userfilter.bucket brigade",
            ResourceKind::Filter(_) => "stream filter",
            #[cfg(feature = "ext-zip")]
            ResourceKind::ZipDir(_) => "Zip Directory",
            #[cfg(feature = "ext-zip")]
            ResourceKind::ZipEntry(_) => "Zip Entry",
            #[cfg(all(not(target_os = "wasi"), feature = "ext-sqlsrv"))]
            ResourceKind::SqlsrvConnection(_) => "SQL Server Connection",
            #[cfg(all(not(target_os = "wasi"), feature = "ext-sqlsrv"))]
            ResourceKind::SqlsrvStatement(_) => "SQL Server Statement",
            ResourceKind::Closed => "Unknown",
        }
    }
}

thread_local! {
    /// Streams freed without an explicit `fclose()`: PHP's resource
    /// destructor still runs the write chain's closing flush and the
    /// wrapper's `stream_close`, which need `&mut Vm`. The kind is moved here
    /// and closed at the next safepoint.
    static STREAM_DTORS: std::cell::RefCell<Vec<(i64, ResourceKind)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

impl Drop for Resource {
    fn drop(&mut self) {
        // only a stream that runs userland code needs the VM: everything else
        // closes through its own Rust Drop (the fd, the socket)
        let needs = match &*self.kind.get_mut() {
            ResourceKind::Stream(s) => {
                #[cfg(not(feature = "ext-zip"))]
                let zip_callback = false;
                #[cfg(feature = "ext-zip")]
                let zip_callback =
                    matches!(&s.data, StreamData::Zip(zip) if zip.needs_vm_to_close());
                zip_callback
                    || matches!(s.data, StreamData::User(_) | StreamData::UserDir(_))
                    || matches!(&s.data, StreamData::Phar(phar) if phar.dirty)
                    || s.read_filters.iter().chain(&s.write_filters).any(|f| {
                        matches!(f.borrow().kind, crate::builtins::filters::Kind::User { .. })
                    })
            }
            ResourceKind::Process(_) => true,
            _ => false,
        };
        if !needs || crate::object::no_dtors() {
            return;
        }
        let kind = std::mem::replace(self.kind.get_mut(), ResourceKind::Closed);
        let pushed = STREAM_DTORS
            .try_with(|q| q.borrow_mut().push((self.id, kind)))
            .is_ok();
        if pushed {
            crate::object::request_safepoint();
        }
    }
}

pub fn take_stream_dtors() -> Vec<(i64, ResourceKind)> {
    STREAM_DTORS.with(|q| std::mem::take(&mut *q.borrow_mut()))
}

pub fn reset_stream_dtors() {
    STREAM_DTORS.with(|q| q.borrow_mut().clear());
}

/// Take the next resource id without keeping it: PHP's `list_insert`
/// bumps `nNextFreeElement` even for a stream that is closed before PHP ever
/// sees it, so every internal open burns one id (list.c:36).
pub fn burn_resource_id(vm: &mut Vm) {
    vm.next_resource_id += 1;
}

/// Allocate a resource id and wrap it as a zval.
pub fn make_resource(vm: &mut Vm, kind: ResourceKind) -> Zval {
    let id = vm.next_resource_id;
    vm.next_resource_id += 1;
    // A Weak keeps the Rc allocation's control block alive after the PHP
    // resource itself dies. PHP removes destroyed resources from its list,
    // so discard those dead entries before adding another one.
    vm.resources.retain(|w| w.strong_count() != 0);
    let r = Rc::new(Resource::new(id, kind));
    vm.resources.push(Rc::downgrade(&r));
    Zval::Resource(r)
}

/// Borrow the stream a filter is attached to, without error reporting: the
/// filter chain runs under a stream callback, not a builtin argument check.
pub fn stream_of_resource<'a>(_vm: &mut Vm, r: &'a Resource) -> Option<StreamBorrow<'a>> {
    r.borrow_stream()
}

/// Borrow the stream inside a resource zval, or raise the PHP error.
pub fn stream_of<'a>(vm: &mut Vm, v: &'a Zval) -> Option<StreamBorrow<'a>> {
    stream_of_arg(vm, v, 1)
}

pub(crate) fn stream_of_arg<'a>(
    vm: &mut Vm,
    v: &'a Zval,
    index: usize,
) -> Option<StreamBorrow<'a>> {
    let Zval::Resource(r) = v else {
        vm.arg_type_error(
            index,
            &format!("must be of type resource, {} given", v.value_name()),
        );
        return None;
    };
    let stream = r.borrow_stream();
    if stream.is_none() {
        vm.arg_type_error(index, "must be an open stream resource");
    }
    stream
}
