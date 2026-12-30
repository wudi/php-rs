//! ext/bz2: `bz2.c` (the BZ2 stream, bzopen/bzread and the string helpers) and
//! `bz2_filter.c` (the `bzip2.compress`/`bzip2.decompress` stream filters).
//!
//! The Rust codec exposes the same streaming operations and error codes as
//! the reference. Keep the PHP buffer sizes and flush boundaries here.

use crate::args::Arguments as CallArgs;
use std::ffi::{c_char, c_int, c_uint};

use super::{arg, has_arg};
use crate::resource::{ResourceKind, Stream, StreamData};
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};
use libbz2_rs_sys::{
    BZ_FINISH, BZ_FINISH_OK, BZ_FLUSH, BZ_FLUSH_OK, BZ_MEM_ERROR, BZ_OK, BZ_RUN, BZ_RUN_OK,
    BZ_STREAM_END, BZ2_bzBuffToBuffCompress, BZ2_bzCompress, BZ2_bzCompressEnd, BZ2_bzCompressInit,
    BZ2_bzDecompress, BZ2_bzDecompressEnd, BZ2_bzDecompressInit, BZ2_bzReadOpen, BZ2_bzWriteOpen,
    BZ2_bzclose, BZ2_bzerror, BZ2_bzread, BZ2_bzwrite,
};
pub use libbz2_rs_sys::{BZFILE as BzFile, bz_stream};

/// The bz_stream totals are a 64-bit counter split in two halves.
fn total_out(strm: &bz_stream) -> usize {
    (((strm.total_out_hi32 as u64) << 32) + strm.total_out_lo32 as u64) as usize
}

// -------------------------------------------------------------- BZ2 streams

/// `struct php_bz2_stream_data_t` (bz2.c:60): the BZFILE, which owns a dup of
/// the descriptor it was opened on (bzlib closes it in BZ2_bzclose), plus the
/// inner stream resource the handle was layered over (freed on close).
pub struct BzHandle {
    bz: *mut BzFile,
    /// php_bz2iop_read sets stream->eof when a read stops before the count
    pub eof: bool,
    /// the inner stream this handle was opened on (bzopen on a resource);
    /// php_bz2iop_close frees it with the BZFILE
    pub inner: Option<std::rc::Rc<crate::resource::Resource>>,
}

impl Drop for BzHandle {
    fn drop(&mut self) {
        if !self.bz.is_null() {
            unsafe { BZ2_bzclose(self.bz) };
            self.bz = std::ptr::null_mut();
        }
        // php_bz2iop_close frees the inner stream with the BZFILE (bz2.c:117),
        // also when the handle dies without an explicit bzclose
        if let Some(inner) = self.inner.take()
            && let Ok(mut k) = inner.kind.try_borrow_mut()
        {
            // a GC drop has no Vm: the filter chains of the inner stream
            // (never used by bzopen's resource path) are skipped here
            *k = crate::resource::ResourceKind::Closed;
        }
    }
}

impl BzHandle {
    fn new(bz: *mut BzFile) -> BzHandle {
        BzHandle {
            bz,
            eof: false,
            inner: None,
        }
    }

    /// `php_bz2iop_read` (bz2.c:67): `BZ2_bzread` in INT_MAX-sized pieces until
    /// the count is filled. Returns the bytes and whether the hard error
    /// (nothing read) happened, which the caller reports as a failed read.
    pub fn read(&mut self, n: usize) -> (Vec<u8>, bool) {
        let mut buf = vec![0u8; n.max(1)];
        let mut total = 0usize;
        while total < n {
            let chunk = (n - total).min(c_int::MAX as usize);
            let got =
                unsafe { BZ2_bzread(self.bz, buf[total..].as_mut_ptr().cast(), chunk as c_int) };
            if got < 1 {
                // it is not safe to keep reading after an error, see #72613
                self.eof = true;
                if got < 0 {
                    buf.truncate(total);
                    return (buf, total == 0);
                }
                break;
            }
            total += got as usize;
        }
        buf.truncate(total);
        (buf, false)
    }

    /// `php_bz2iop_write` (bz2.c:97).
    pub fn write(&mut self, data: &[u8]) -> Option<usize> {
        let mut wrote = 0usize;
        while wrote < data.len() {
            let chunk = (data.len() - wrote).min(c_int::MAX as usize);
            let n = unsafe { BZ2_bzwrite(self.bz, data[wrote..].as_ptr().cast(), chunk as c_int) };
            if n < 0 {
                // BZ2_bzwrite set SEQUENCE_ERROR in the bzFile (visible to
                // BZ2_bzerror); a failed write reports nothing itself
                return if wrote == 0 { None } else { Some(wrote) };
            }
            if n == 0 {
                break;
            }
            wrote += n as usize;
        }
        Some(wrote)
    }

    /// `BZ2_bzerror`, the error string plus its number.
    fn error(&self) -> (i64, Vec<u8>) {
        let mut errnum: c_int = 0;
        let msg = unsafe { BZ2_bzerror(self.bz, &mut errnum) };
        let msg = if msg.is_null() {
            Vec::new()
        } else {
            unsafe { std::ffi::CStr::from_ptr(msg) }.to_bytes().to_vec()
        };
        (errnum as i64, msg)
    }
}

/// `php_bz2_bzdopen` (bz2.c:170): bzlib closes the descriptor it is given, so
/// it gets a duplicate and the closed original stays with the inner stream.
fn bz_dopen(fd: std::os::fd::RawFd, mode: &[u8]) -> *mut BzFile {
    // Open the FILE separately so each failure has one unambiguous owner.
    // bzdopen can fail either before or after it takes ownership of the fd.
    let mut writing = false;
    let mut small = false;
    let mut blocks = 9;
    for &c in mode {
        match c {
            0 => break,
            b'w' => writing = true,
            b'r' => writing = false,
            b's' => small = true,
            b'0'..=b'9' => blocks = i32::from(c - b'0').max(1),
            _ => {}
        }
    }
    let access = if writing { c"wb" } else { c"rb" };
    // SAFETY: only the duplicate is transferred to stdio. A successful
    // BZFILE owns the FILE until BZ2_bzclose. A failed open leaves it here.
    unsafe {
        let dup_fd = libc::dup(fd);
        if dup_fd == -1 {
            return std::ptr::null_mut();
        }
        let file = libc::fdopen(dup_fd, access.as_ptr());
        if file.is_null() {
            libc::close(dup_fd);
            return std::ptr::null_mut();
        }
        let mut error = 0;
        let bz = if writing {
            BZ2_bzWriteOpen(&mut error, file, blocks, 0, 30)
        } else {
            BZ2_bzReadOpen(
                &mut error,
                file,
                0,
                i32::from(small),
                std::ptr::null_mut(),
                0,
            )
        };
        if bz.is_null() {
            libc::fclose(file);
        }
        bz
    }
}

/// The mode check `_php_stream_bz2open` does before anything (bz2.c:216): an
/// empty mode, or a multi-byte mode not starting with r or w, is rejected
/// before anything is opened.
pub(crate) fn bz2_mode_rejected(mode: &[u8]) -> bool {
    mode.is_empty() || (mode[0] != b'w' && mode[0] != b'r' && mode.len() > 1)
}

/// `_php_stream_bz2open` (bz2.c:202) for `bzopen()` and the
/// `compress.bzip2://` wrapper: open the path under the wrapper machinery and
/// hand a dup of its descriptor to bzlib.
#[allow(clippy::too_many_arguments)]
pub(crate) fn bz_open(
    vm: &mut Vm,
    path: &[u8],
    mode: &[u8],
    readable: bool,
    writable: bool,
    fname: &str,
    ctx: &Option<Zval>,
    report_errors: bool,
) -> Option<super::streams::Opened> {
    let lower = path.to_ascii_lowercase();
    let inner: &[u8] = if lower.starts_with(b"compress.bzip2://") {
        &path[17..]
    } else {
        path
    };
    // bz2.c:216: an empty mode, or one that is neither "r" nor "w" alone, is
    // rejected before anything is opened
    if bz2_mode_rejected(mode) {
        return None;
    }
    // REPORT_ERRORS: bzopen() forwards it to the inner wrapper, while the
    // compress.bzip2:// stream wrapper invokes its opener without REPORT_ERRORS
    // so the outer wrapper reports "operation failed" on the full URL.
    let o = super::streams::open_wrapper_ex(
        vm,
        inner,
        mode,
        readable,
        writable,
        fname,
        ctx,
        report_errors,
        false,
    )?;
    vm.next_resource_id += 1;
    let s = o.into_stream(vm, inner, readable, writable, fname);
    let Some(fd) = s.as_raw_fd() else {
        vm.warn(format!(
            "{fname}(): Cannot represent a stream of type {} as a File Descriptor",
            s.stream_type
        ));
        return None;
    };
    let bz = bz_dopen(fd, mode);
    if bz.is_null() {
        return None;
    }
    let mut o = super::streams::Opened::new(
        StreamData::Bz(Box::new(BzHandle::new(bz))),
        None,
        "BZip2",
        mode,
    );
    o.context = ctx.clone();
    Some(o)
}

/// `_php_stream_bz2open_from_BZFILE` (bz2.c:185): the stream has no orig_path.
fn bz_stream(vm: &mut Vm, handle: BzHandle, mode: &[u8], fname: &str) -> Stream {
    let (readable, writable) = super::streams::parse_mode(mode)
        .map(|(r, w, _)| (r, w))
        .unwrap_or((false, true));
    let mut s = super::streams::Opened::new(StreamData::Bz(Box::new(handle)), None, "BZip2", mode)
        .into_stream(vm, b"", readable, writable, fname);
    s.path = ZStr::empty();
    s
}

// ------------------------------------------------------------------ bzopen()

fn bzopen(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    // parse_parameters "zs": the mode is checked before the file argument
    let mode = if has_arg(args, 1) {
        vm.zval_to_bytes_silent(&arg(args, 1))
    } else {
        Vec::new()
    };
    if mode.len() != 1 || (mode[0] != b'r' && mode[0] != b'w') {
        vm.arg_value_error(2, "must be either \"r\" or \"w\"");
        return Zval::Null;
    }
    match arg(args, 0).deref() {
        Zval::Str(s) => {
            if s.is_empty() {
                vm.arg_value_error(1, "must not be empty");
                return Zval::Null;
            }
            if s.as_bytes().contains(&0) {
                vm.arg_type_error(1, "must not contain null bytes");
                return Zval::Null;
            }
            let path = s.as_bytes().to_vec();
            let (readable, writable) = (mode[0] == b'r', mode[0] == b'w');
            let ctx = Some(super::context::default_context(vm));
            match bz_open(vm, &path, &mode, readable, writable, "bzopen", &ctx, true) {
                Some(o) => {
                    let mut st = o.into_stream(vm, &path, readable, writable, "bzopen");
                    st.path = ZStr::empty();
                    crate::resource::make_resource(vm, ResourceKind::Stream(st))
                }
                None => Zval::Bool(false),
            }
        }
        Zval::Resource(r) => {
            let r = r.clone();
            // php_stream_from_zval: a closed stream is the macro's own
            // TypeError, which fires before every other check
            if r.is_closed() {
                vm.throw_error(
                    "TypeError",
                    "bzopen(): supplied resource is not a valid stream resource",
                );
                return Zval::Null;
            }
            let Some(stream) = crate::resource::stream_of_resource(vm, &r) else {
                vm.arg_type_error(1, "must be a stream resource");
                return Zval::Null;
            };
            // bz2.c:392: the inner stream's own mode decides whether it can be
            // read from or written through
            let inner_mode = stream.mode.as_bytes().to_vec();
            let primary;
            if inner_mode.len() == 1 {
                primary = inner_mode[0];
            } else if inner_mode.len() == 2 {
                let (p, secondary) = if inner_mode[0] != b'b' {
                    (inner_mode[0], inner_mode[1])
                } else {
                    (inner_mode[1], inner_mode[0])
                };
                primary = p;
                if secondary != b'b' {
                    drop(stream);
                    vm.warn(format!(
                        "bzopen(): Cannot use stream opened in mode '{}'",
                        String::from_utf8_lossy(&inner_mode)
                    ));
                    return Zval::Bool(false);
                }
            } else {
                drop(stream);
                vm.warn(format!(
                    "bzopen(): Cannot use stream opened in mode '{}'",
                    String::from_utf8_lossy(&inner_mode)
                ));
                return Zval::Bool(false);
            }
            match mode[0] {
                b'r' if primary != b'r' => {
                    drop(stream);
                    vm.warn("bzopen(): Cannot read from a stream opened in write only mode");
                    return Zval::Bool(false);
                }
                b'w' if !b"wax".contains(&primary) => {
                    drop(stream);
                    vm.warn("bzopen(): cannot write to a stream opened in read only mode");
                    return Zval::Bool(false);
                }
                _ => {}
            }
            let Some(fd) = stream.as_raw_fd() else {
                let ty = stream.stream_type;
                drop(stream);
                // php_stream_cast(PHP_STREAM_AS_FD, REPORT_ERRORS)
                vm.warn(format!(
                    "bzopen(): Cannot represent a stream of type {ty} as a File Descriptor"
                ));
                return Zval::Bool(false);
            };
            drop(stream);
            let bz = bz_dopen(fd, &mode);
            if bz.is_null() {
                return Zval::Bool(false);
            }
            let mut handle = BzHandle::new(bz);
            // php_bz2iop_close frees the inner stream with the BZFILE
            handle.inner = Some(r);
            let st = bz_stream(vm, handle, &mode, "bzopen");
            crate::resource::make_resource(vm, ResourceKind::Stream(st))
        }
        other => {
            vm.arg_type_error(
                1,
                &format!(
                    "must be of type string or file-resource, {} given",
                    other.value_name()
                ),
            );
            Zval::Null
        }
    }
}

// ------------------------------------------------------- bzread() and errors

fn bzread(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let len = if has_arg(args, 1) {
        crate::vm::ops::to_long(&arg(args, 1))
    } else {
        1024
    };
    let v = arg(args, 0);
    let Some(mut s) = crate::resource::stream_of(vm, &v) else {
        return Zval::Null;
    };
    if len < 0 {
        drop(s);
        vm.arg_value_error(2, "must be greater than or equal to 0");
        return Zval::Null;
    }
    // php_stream_read_to_str: NULL (a failed read) is false
    if len == 0 {
        return Zval::Str(ZStr::empty());
    }
    match s.read_some(len as usize, vm) {
        Some(b) => Zval::Str(ZStr::from(b)),
        None => Zval::Bool(false),
    }
}

const BZ_ERRNO: u8 = 0;
const BZ_ERRSTR: u8 = 1;
const BZ_ERRBOTH: u8 = 2;

/// `php_bz2_error` (bz2.c:600) behind bzerrno/bzerrstr/bzerror.
fn bz_error(vm: &mut Vm, args: &mut CallArgs, opt: u8) -> Zval {
    let v = arg(args, 0);
    let Some(mut s) = crate::resource::stream_of(vm, &v) else {
        return Zval::Null;
    };
    let StreamData::Bz(b) = &mut s.data else {
        drop(s);
        vm.arg_type_error(1, "must be a bz2 stream");
        return Zval::Null;
    };
    let (errno, errstr) = b.error();
    match opt {
        BZ_ERRNO => Zval::Long(errno),
        BZ_ERRSTR => Zval::Str(ZStr::from(errstr)),
        _ => {
            let mut a = crate::array::ZArray::new();
            a.set(crate::array::Key::from_bytes(b"errno"), Zval::Long(errno));
            a.set(
                crate::array::Key::from_bytes(b"errstr"),
                Zval::Str(ZStr::from(errstr)),
            );
            Zval::arr(a)
        }
    }
}

fn bzerrno(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    bz_error(vm, args, BZ_ERRNO)
}

fn bzerrstr(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    bz_error(vm, args, BZ_ERRSTR)
}

fn bzerror(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    bz_error(vm, args, BZ_ERRBOTH)
}

// ---------------------------------------------- bzcompress()/bzdecompress()

fn bzcompress(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let source = vm.zval_to_bytes_silent(&arg(args, 0));
    let block_size = if has_arg(args, 1) {
        crate::vm::ops::to_long(&arg(args, 1))
    } else {
        4
    };
    if !(1..=9).contains(&block_size) {
        vm.arg_value_error(2, "must be between 1 and 9");
        return Zval::Null;
    }
    let work_factor = if has_arg(args, 2) {
        crate::vm::ops::to_long(&arg(args, 2))
    } else {
        0
    };
    if !(0..=250).contains(&work_factor) {
        vm.arg_value_error(3, "must be between 0 and 250");
        return Zval::Null;
    }
    // the destination is sized for the worst case the codec promises
    let chunk_len = source.len() + source.len() / 100 + 600;
    // MIN(ZSTR_MAX_LEN, UINT_MAX) (string.h:108)
    let min = u32::MAX as u64;
    if (chunk_len as u64) < source.len() as u64 || chunk_len as u64 > min {
        vm.arg_value_error(
            1,
            &format!("must have a length less than or equal to {min}"),
        );
        return Zval::Null;
    }
    if crate::mem::demand_string_bytes(chunk_len) {
        return Zval::Null;
    }
    let mut dest = vec![0u8; chunk_len];
    let mut dest_len = chunk_len as c_uint;
    let error = unsafe {
        BZ2_bzBuffToBuffCompress(
            dest.as_mut_ptr() as *mut c_char,
            &mut dest_len,
            source.as_ptr() as *mut c_char,
            source.len() as c_uint,
            block_size as c_int,
            0,
            work_factor as c_int,
        )
    };
    if error != BZ_OK {
        return Zval::Long(error as i64);
    }
    dest.truncate(dest_len as usize);
    Zval::Str(ZStr::from(dest))
}

/// `bzip2.decompress` / `bzip2.compress` as ext/phar's entry payloads use
/// them: a raw bzip2 stream, no PHP-facing warnings.
pub fn bzip_bytes(data: &[u8]) -> Vec<u8> {
    let chunk_len = data.len() + data.len() / 100 + 600;
    if crate::mem::demand_string_bytes(chunk_len) {
        return Vec::new();
    }
    let mut dest = vec![0u8; chunk_len];
    let mut dest_len = chunk_len as c_uint;
    let error = unsafe {
        BZ2_bzBuffToBuffCompress(
            dest.as_mut_ptr() as *mut c_char,
            &mut dest_len,
            data.as_ptr() as *mut c_char,
            data.len() as c_uint,
            DEFAULT_BLOCKSIZE as c_int,
            0,
            DEFAULT_WORKFACTOR as c_int,
        )
    };
    if error != BZ_OK {
        return Vec::new();
    }
    dest.truncate(dest_len as usize);
    dest
}

pub fn bunzip_bytes(data: &[u8]) -> Option<Vec<u8>> {
    let src_len = data.len();
    let mut bzs = bz_stream::zeroed();
    if unsafe { BZ2_bzDecompressInit(&mut bzs, 0, 0) } != BZ_OK {
        return None;
    }
    bzs.next_in = data.as_ptr().cast();
    bzs.avail_in = src_len as c_uint;
    let mut dest = vec![0u8; src_len * 2 + 1];
    bzs.next_out = dest.as_mut_ptr() as *mut c_char;
    bzs.avail_out = (src_len * 2) as c_uint;
    let error = loop {
        let e = unsafe { BZ2_bzDecompress(&mut bzs) };
        if e != BZ_OK || bzs.avail_in == 0 {
            break e;
        }
        let size = total_out(&bzs);
        bzs.avail_out = src_len as c_uint;
        dest.resize(size + src_len + 1, 0);
        bzs.next_out = unsafe { dest.as_mut_ptr().add(size) } as *mut c_char;
    };
    let ok = error == BZ_STREAM_END || error == BZ_OK;
    let size = total_out(&bzs);
    unsafe { BZ2_bzDecompressEnd(&mut bzs) };
    if !ok {
        return None;
    }
    dest.truncate(size);
    Some(dest)
}

fn bzdecompress(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let source = vm.zval_to_bytes_silent(&arg(args, 0));
    let small = has_arg(args, 1) && crate::vm::ops::truthy(&arg(args, 1));
    let src_len = source.len();
    let mut bzs = bz_stream::zeroed();
    if unsafe { BZ2_bzDecompressInit(&mut bzs, 0, small as c_int) } != BZ_OK {
        return Zval::Bool(false);
    }
    bzs.next_in = source.as_ptr().cast();
    bzs.avail_in = src_len as c_uint;
    // bzip2 usually offers at least 2:1, so that is the first guess
    let initial = src_len.saturating_mul(2).saturating_add(1);
    if crate::mem::demand_string_bytes(initial) {
        unsafe { BZ2_bzDecompressEnd(&mut bzs) };
        return Zval::Null;
    }
    let mut dest = vec![0u8; initial];
    bzs.next_out = dest.as_mut_ptr() as *mut c_char;
    bzs.avail_out = (src_len * 2) as c_uint;
    let error = loop {
        let e = unsafe { BZ2_bzDecompress(&mut bzs) };
        if e != BZ_OK || bzs.avail_in == 0 {
            break e;
        }
        // better than 2:1, so make room and carry on where we left off
        let size = total_out(&bzs);
        let next = size.saturating_add(src_len).saturating_add(1);
        if crate::mem::demand_string_bytes(next) {
            unsafe { BZ2_bzDecompressEnd(&mut bzs) };
            return Zval::Null;
        }
        bzs.avail_out = src_len as c_uint;
        dest.resize(next, 0);
        bzs.next_out = unsafe { dest.as_mut_ptr().add(size) } as *mut c_char;
    };
    let out = if error == BZ_STREAM_END || error == BZ_OK {
        let size = total_out(&bzs);
        dest.truncate(size);
        Zval::Str(ZStr::from(dest))
    } else if total_out(&bzs) > isize::MAX as usize {
        vm.warn(format!(
            "bzdecompress(): Decompressed size too big, max is {}",
            isize::MAX
        ));
        Zval::Long(BZ_MEM_ERROR as i64)
    } else {
        Zval::Long(error as i64)
    };
    unsafe { BZ2_bzDecompressEnd(&mut bzs) };
    out
}

// ------------------------------------------------------- stream filters

const FILTER_BUF: usize = 2048;
const DEFAULT_BLOCKSIZE: i64 = 4;
const DEFAULT_WORKFACTOR: i64 = 0;

const UNINITIALIZED: u8 = 0;
const RUNNING: u8 = 1;
const FINISHED: u8 = 2;

/// `php_bz2_filter_data` (bz2_filter.c:32).
pub struct Bz2Filter {
    strm: bz_stream,
    inbuf: Vec<u8>,
    outbuf: Vec<u8>,
    status: u8,
    compress: bool,
    /// decompress: BZ2_bzDecompressInit's `small`
    small: bool,
    /// decompress: a following stream is decoded too
    concatenated: bool,
    /// compress: the last call was a BZ_FLUSH/BZ_FINISH
    is_flushed: bool,
    /// compress: BZ2_bzCompressInit's parameters, applied lazily
    blocks: c_int,
    work: c_int,
    /// compress: BZ_FINISH already completed
    finished: bool,
    /// the "bzip2 decompression failed" notice is owed
    pub notice: bool,
}

impl Drop for Bz2Filter {
    fn drop(&mut self) {
        // Lazy initialization may never have run. End also clears state
        // between members of a concatenated input.
        if self.strm.state.is_null() {
            return;
        }
        if self.compress {
            unsafe { BZ2_bzCompressEnd(&mut self.strm) };
        } else {
            unsafe { BZ2_bzDecompressEnd(&mut self.strm) };
        }
    }
}

impl Bz2Filter {
    fn base(compress: bool) -> Bz2Filter {
        let mut strm = bz_stream::zeroed();
        let mut inbuf = vec![0u8; FILTER_BUF];
        let mut outbuf = vec![0u8; FILTER_BUF];
        strm.next_in = inbuf.as_mut_ptr() as *mut c_char;
        strm.next_out = outbuf.as_mut_ptr() as *mut c_char;
        strm.avail_out = FILTER_BUF as c_uint;
        Bz2Filter {
            strm,
            inbuf,
            outbuf,
            status: if compress { RUNNING } else { UNINITIALIZED },
            compress,
            blocks: 0,
            work: 0,
            small: false,
            concatenated: false,
            is_flushed: true,
            finished: false,
            notice: false,
        }
    }

    /// Init lazily in run_compress, not at factory time like bz2_filter.c:391:
    /// CompressInit stores &strm inside the codec state, so it must not move
    /// afterwards (the filter is boxed after the factory returns).
    fn compress_filter(blocks: c_int, work: c_int) -> Option<Bz2Filter> {
        let mut f = Bz2Filter::base(true);
        f.blocks = blocks;
        f.work = work;
        Some(f)
    }

    fn decompress_filter(small: bool, concatenated: bool) -> Bz2Filter {
        let mut f = Bz2Filter::base(false);
        f.small = small;
        f.concatenated = concatenated;
        f
    }

    /// Hand the filter one round of buckets; the second value is the status.
    pub fn run(&mut self, input: &[u8], flags: i64) -> (i64, Vec<u8>) {
        if self.compress {
            self.run_compress(input, flags)
        } else {
            self.run_decompress(input, flags)
        }
    }

    /// `php_bz2_decompress_filter` (bz2_filter.c:64).
    fn run_decompress(&mut self, input: &[u8], flags: i64) -> (i64, Vec<u8>) {
        let mut out = Vec::new();
        let mut status = super::filters::PSFS_FEED_ME;
        let mut bin = 0usize;
        while bin < input.len() {
            if self.status == UNINITIALIZED {
                let strm = &mut self.strm;
                // End leaves the Rust allocator markers in the stream. A new
                // Init would treat those markers as custom callbacks. Start
                // each member with fresh state and an empty output buffer.
                *strm = bz_stream::zeroed();
                strm.avail_out = FILTER_BUF as c_uint;
                if unsafe { BZ2_bzDecompressInit(strm, 0, self.small as c_int) } != BZ_OK {
                    return (super::filters::PSFS_ERR_FATAL, out);
                }
                self.status = RUNNING;
            }
            // a finished stream swallows the rest of the bucket
            if self.status != RUNNING {
                break;
            }
            let desired = (input.len() - bin).min(FILTER_BUF);
            self.inbuf[..desired].copy_from_slice(&input[bin..bin + desired]);
            let strm = &mut self.strm;
            strm.next_in = self.inbuf.as_mut_ptr() as *mut c_char;
            strm.next_out = self.outbuf.as_mut_ptr() as *mut c_char;
            strm.avail_in = desired as c_uint;
            let st = unsafe { BZ2_bzDecompress(strm) };
            if st == BZ_STREAM_END {
                unsafe { BZ2_bzDecompressEnd(&mut self.strm) };
                self.status = if self.concatenated {
                    UNINITIALIZED
                } else {
                    FINISHED
                };
            } else if st != BZ_OK {
                // "Something bad happened"
                self.notice = true;
                return (super::filters::PSFS_ERR_FATAL, out);
            }
            let consumed = desired - self.strm.avail_in as usize;
            self.strm.next_in = self.inbuf.as_mut_ptr() as *mut c_char;
            self.strm.avail_in = 0;
            bin += consumed;
            if spit(&mut out, &self.outbuf, &mut self.strm) {
                status = super::filters::PSFS_PASS_ON;
            } else if st == BZ_STREAM_END {
                // no more data to decompress, and nothing was spat out
                return (super::filters::PSFS_PASS_ON, out);
            }
        }
        if self.status == RUNNING && flags & super::filters::PSFS_FLAG_FLUSH_CLOSE != 0 {
            // Spit it out!
            let mut st = BZ_OK;
            while st == BZ_OK {
                let strm = &mut self.strm;
                strm.next_in = self.inbuf.as_mut_ptr() as *mut c_char;
                strm.next_out = self.outbuf.as_mut_ptr() as *mut c_char;
                st = unsafe { BZ2_bzDecompress(strm) };
                if spit(&mut out, &self.outbuf, &mut self.strm) {
                    status = super::filters::PSFS_PASS_ON;
                } else if st == BZ_OK {
                    break;
                }
            }
        }
        (status, out)
    }

    /// `php_bz2_compress_filter` (bz2_filter.c:203).
    fn run_compress(&mut self, input: &[u8], flags: i64) -> (i64, Vec<u8>) {
        let mut out = Vec::new();
        if self.blocks != 0 {
            // first run after the move into the filter brigade is safe now
            let (blocks, work) = (self.blocks, self.work);
            self.blocks = 0;
            if unsafe { BZ2_bzCompressInit(&mut self.strm, blocks, 0, work) } != BZ_OK {
                return (super::filters::PSFS_ERR_FATAL, out);
            }
        }
        let mut status = super::filters::PSFS_FEED_ME;
        let mut bin = 0usize;
        while bin < input.len() {
            let desired = (input.len() - bin).min(FILTER_BUF);
            self.inbuf[..desired].copy_from_slice(&input[bin..bin + desired]);
            let flush_mode = if flags & super::filters::PSFS_FLAG_FLUSH_CLOSE != 0 {
                BZ_FINISH
            } else if flags & super::filters::PSFS_FLAG_FLUSH_INC != 0 {
                BZ_FLUSH
            } else {
                BZ_RUN
            };
            let strm = &mut self.strm;
            strm.next_in = self.inbuf.as_mut_ptr() as *mut c_char;
            strm.next_out = self.outbuf.as_mut_ptr() as *mut c_char;
            strm.avail_in = desired as c_uint;
            let st = unsafe { BZ2_bzCompress(strm, flush_mode) };
            self.is_flushed = flush_mode != BZ_RUN;
            if st != BZ_RUN_OK && st != BZ_FLUSH_OK && st != BZ_FINISH_OK {
                // "Something bad happened"
                return (super::filters::PSFS_ERR_FATAL, out);
            }
            let consumed = desired - self.strm.avail_in as usize;
            self.strm.next_in = self.inbuf.as_mut_ptr() as *mut c_char;
            self.strm.avail_in = 0;
            bin += consumed;
            if spit(&mut out, &self.outbuf, &mut self.strm) {
                status = super::filters::PSFS_PASS_ON;
            }
        }
        let closing = flags & super::filters::PSFS_FLAG_FLUSH_CLOSE != 0;

        // a stream that already saw BZ_FINISH cannot take another call
        if !self.finished
            && (closing || (flags & super::filters::PSFS_FLAG_FLUSH_INC != 0 && !self.is_flushed))
        {
            // Spit it out!
            loop {
                let strm = &mut self.strm;
                strm.next_in = self.inbuf.as_mut_ptr() as *mut c_char;
                strm.next_out = self.outbuf.as_mut_ptr() as *mut c_char;
                let st =
                    unsafe { BZ2_bzCompress(strm, if closing { BZ_FINISH } else { BZ_FLUSH }) };
                self.is_flushed = true;
                if spit(&mut out, &self.outbuf, &mut self.strm) {
                    status = super::filters::PSFS_PASS_ON;
                }
                if st != if closing { BZ_FINISH_OK } else { BZ_FLUSH_OK } {
                    self.finished = st == BZ_STREAM_END;
                    break;
                }
            }
        }
        (status, out)
    }
}

/// Take whatever the last codec call produced out of the 2048-byte outbuf.
fn spit(out: &mut Vec<u8>, outbuf: &[u8], strm: &mut bz_stream) -> bool {
    let avail = strm.avail_out as usize;
    if avail < outbuf.len() {
        out.extend_from_slice(&outbuf[..outbuf.len() - avail]);
        strm.avail_out = outbuf.len() as c_uint;
        true
    } else {
        false
    }
}

/// `php_bz2_filter_create` (bz2_filter.c:312).
pub fn create_filter(vm: &mut Vm, name: &str, params: &Zval) -> Option<Bz2Filter> {
    fn docref(vm: &mut Vm, msg: String) {
        let fname = vm.current_function_name();
        vm.warn(format!("{fname}(): {msg}"));
    }
    // HASH_OF(params), so an object's properties count too
    let params = &match params {
        Zval::Obj(o) => {
            let mut a = crate::array::ZArray::new();
            for (k, v) in crate::builtins::serialize::object_props(o) {
                a.set(k, v);
            }
            Zval::arr(a)
        }
        other => other.clone(),
    };
    if name.eq_ignore_ascii_case("bzip2.decompress") {
        let mut small = false;
        let mut concatenated = false;
        match params {
            Zval::Arr(a) => {
                if let Some(v) = a.get_str(b"concatenated") {
                    concatenated = crate::vm::ops::truthy(&v.deref());
                }
                if let Some(v) = a.get_str(b"small") {
                    small = crate::vm::ops::truthy(&v.deref());
                }
            }
            // anything else is the `small` flag itself
            Zval::Null => {}
            other => small = crate::vm::ops::truthy(&other.deref()),
        }
        return Some(Bz2Filter::decompress_filter(small, concatenated));
    }
    if name.eq_ignore_ascii_case("bzip2.compress") {
        let mut blocks = DEFAULT_BLOCKSIZE;
        let mut work = DEFAULT_WORKFACTOR;
        if let Zval::Arr(a) = params {
            if let Some(v) = a.get_str(b"blocks") {
                let t = crate::vm::ops::to_long(&v.deref());
                if !(1..=9).contains(&t) {
                    docref(
                        vm,
                        format!("Invalid parameter given for number of blocks to allocate ({t})"),
                    );
                } else {
                    blocks = t;
                }
            }
            if let Some(v) = a.get_str(b"work") {
                let t = crate::vm::ops::to_long(&v.deref());
                if !(0..=250).contains(&t) {
                    docref(vm, format!("Invalid parameter given for work factor ({t})"));
                } else {
                    work = t;
                }
            }
        }
        return Bz2Filter::compress_filter(blocks as c_int, work as c_int);
    }
    None
}

pub static FUNCS: &[crate::builtins::signatures::Function] = &[
    php_function!("bz2", bzopen(php_param!(file: none), php_param!(mode: string)) -> none),
    php_function!("bz2", bzread(php_param!(bz: none), php_param!(length: int = php_default!(1024))) -> (false|string)),
    php_function!("bz2", bzerrno(php_param!(bz: none)) -> int),
    php_function!("bz2", bzerrstr(php_param!(bz: none)) -> string),
    php_function!("bz2", bzerror(php_param!(bz: none)) -> array),
    php_function!("bz2", bzcompress(
        php_param!(data: string),
        php_param!(block_size: int = php_default!(4)),
        php_param!(work_factor: int = php_default!(0))
    ) -> (int|string)),
    php_function!("bz2", bzdecompress(
        php_param!(data: string),
        php_param!(use_less_memory: bool = php_default!(false))
    ) -> (false|int|string)),
    // the handle functions are the f* ones under another name
    crate::builtins::signatures::Function {
        name: "bzwrite",
        module: "bz2",
        handler: super::streams::fwrite,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"bz"),
                    ty: None,
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"data"),
                    ty: Some(crate::types::TypeDecl::simple(32)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"length"),
                    ty: Some(crate::types::TypeDecl::simple(9)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(crate::zval::Zval::Null)),
                    default_text: Some("null".to_owned()),
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(10)),
            flags: 4096,
            required: Some(2),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "bzflush",
        module: "bz2",
        handler: super::streams::fflush,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![crate::func::ParamInfo {
                name: crate::zval::ZStr::from_slice(b"bz"),
                ty: None,
                by_ref: false,
                variadic: false,
                default: None,
                default_text: None,
                attrs: vec![],
                promoted: 0,
                prefer_ref: false,
            }],
            return_type: Some(crate::types::TypeDecl::simple(6)),
            flags: 4096,
            required: Some(1),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "bzclose",
        module: "bz2",
        handler: super::streams::fclose,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![crate::func::ParamInfo {
                name: crate::zval::ZStr::from_slice(b"bz"),
                ty: None,
                by_ref: false,
                variadic: false,
                default: None,
                default_text: None,
                attrs: vec![],
                promoted: 0,
                prefer_ref: false,
            }],
            return_type: Some(crate::types::TypeDecl::simple(6)),
            flags: 4096,
            required: Some(1),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
];
