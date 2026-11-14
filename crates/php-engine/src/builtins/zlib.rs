//! ext/zlib: one-shot codecs, `InflateContext`/`DeflateContext`, the gz*
//! handle functions, `ob_gzhandler` and the `compress.zlib://` stream wrapper.
//!
//! Inflation uses zlib-rs. Compression uses the reference build's system
//! zlib to preserve its exact compressed bytes. Gzip file readers use
//! zlib-rs on a duplicate descriptor, as in `php_stream_gzopen`.

use std::rc::Rc;

use super::{BuiltinClass, arg, has_arg};
use crate::class::ClassEntry;
use crate::func::BuiltinFn;
use crate::object::{Extra, ZObj};
use crate::resource::{ResourceKind, make_resource};
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

use libz_rs_sys as inflate;
use libz_sys as z;

// PHP_ZLIB_ENCODING_* / the windowBits values zlib takes
pub const ENC_RAW: i64 = -15;
pub const ENC_GZIP: i64 = 31;
pub const ENC_DEFLATE: i64 = 15;
const ENC_ANY: i64 = 0x2f;

/// MAX_MEM_LEVEL (zconf.h): 9 unless MAXSEG_64K, which the reference build
/// does not define
pub const MAX_MEM_LEVEL: i32 = 9;

fn s(vm: &mut Vm, args: &[Zval], i: usize) -> Vec<u8> {
    match args.get(i) {
        Some(Zval::Str(s)) => s.to_vec(),
        Some(v) => vm.zval_to_bytes_silent(v),
        None => Vec::new(),
    }
}

fn input_string(vm: &Vm, args: &[Zval], i: usize) -> ZStr {
    match arg(args, i) {
        Zval::Str(s) => s,
        v => ZStr::new(vm.zval_to_bytes_silent(&v)),
    }
}

fn zs(v: Vec<u8>) -> Zval {
    Zval::Str(ZStr::new(v))
}

/// `zError()` (zutil.c): libz-sys does not bind it.
pub(crate) fn z_error(status: i32) -> &'static str {
    match status {
        2 => "need dictionary",
        1 => "stream end",
        0 => "",
        -1 => "file error",
        -2 => "stream error",
        -3 => "data error",
        -4 => "insufficient memory",
        -5 => "buffer error",
        -6 => "incompatible version",
        _ => "",
    }
}

/// PHP_ZLIB_BUFFER_SIZE_GUESS(in_len) = (in_len * 1.015) + 10 + 8 + 4 + 1
pub fn buffer_size_guess(in_len: usize) -> usize {
    (in_len as f64 * 1.015) as usize + 23
}

// ---------------------------------------------------------------- z_stream

/// Compression stream with the same lifetime as its PHP context.
pub struct ZStream {
    pub z: z::z_stream,
}

impl Drop for ZStream {
    fn drop(&mut self) {
        if !self.z.state.is_null() {
            unsafe { z::deflateEnd(&mut self.z) };
            self.z.state = std::ptr::null_mut();
        }
    }
}

/// libz-sys types `zalloc`/`zfree` as non-nullable fn pointers, so the struct
/// cannot be zero-initialized: hand zlib its default allocator explicitly
/// (zcalloc/zcfree in zutil.c).
unsafe extern "C" fn z_alloc(_opaque: z::voidpf, items: z::uInt, size: z::uInt) -> z::voidpf {
    unsafe { libc::calloc(items as usize, size as usize) }
}

unsafe extern "C" fn z_free(_opaque: z::voidpf, addr: z::voidpf) {
    unsafe { libc::free(addr) }
}

fn empty_stream() -> z::z_stream {
    z::z_stream {
        next_in: std::ptr::null_mut(),
        avail_in: 0,
        total_in: 0,
        next_out: std::ptr::null_mut(),
        avail_out: 0,
        total_out: 0,
        msg: std::ptr::null_mut(),
        state: std::ptr::null_mut(),
        zalloc: z_alloc,
        zfree: z_free,
        opaque: std::ptr::null_mut(),
        data_type: 0,
        adler: 0,
        reserved: 0,
    }
}

impl ZStream {
    pub fn new() -> ZStream {
        ZStream { z: empty_stream() }
    }

    /// `deflateEnd` before a re-init, leaving the struct reusable
    pub fn end_deflate(&mut self) {
        if !self.z.state.is_null() {
            unsafe { z::deflateEnd(&mut self.z) };
            self.z.state = std::ptr::null_mut();
        }
    }

    pub fn init_deflate(&mut self, level: i32, bits: i32, mem: i32, strategy: i32) -> i32 {
        unsafe {
            z::deflateInit2_(
                &mut self.z,
                level,
                z::Z_DEFLATED,
                bits,
                mem,
                strategy,
                z::zlibVersion(),
                std::mem::size_of::<z::z_stream>() as i32,
            )
        }
    }
}

/// A native Rust inflater shared by the PHP decoder and stream filter.
pub(super) struct InflateStream(inflate::z_stream);

impl InflateStream {
    pub(super) fn new() -> Self {
        Self(inflate::z_stream::default())
    }

    pub(super) fn init(&mut self, bits: i32) -> i32 {
        unsafe {
            inflate::inflateInit2_(
                &mut self.0,
                bits,
                inflate::zlibVersion(),
                std::mem::size_of::<inflate::z_stream>() as i32,
            )
        }
    }

    /// Advance the input slice and return the number of bytes written.
    pub(super) fn run(&mut self, input: &mut &[u8], output: &mut [u8], flush: i32) -> (i32, usize) {
        let in_len = input.len().min(u32::MAX as usize);
        let out_len = output.len().min(u32::MAX as usize);
        self.0.next_in = input.as_ptr();
        self.0.avail_in = in_len as u32;
        self.0.next_out = output.as_mut_ptr();
        self.0.avail_out = out_len as u32;
        let status = unsafe { inflate::inflate(&mut self.0, flush) };
        *input = &input[in_len - self.0.avail_in as usize..];
        let written = out_len - self.0.avail_out as usize;
        self.0.next_in = std::ptr::null();
        self.0.avail_in = 0;
        self.0.next_out = std::ptr::null_mut();
        self.0.avail_out = 0;
        (status, written)
    }

    fn reset(&mut self) {
        unsafe { inflate::inflateReset(&mut self.0) };
    }

    fn set_dictionary(&mut self, dict: &[u8]) -> i32 {
        unsafe { inflate::inflateSetDictionary(&mut self.0, dict.as_ptr(), dict.len() as u32) }
    }
}

impl Drop for InflateStream {
    fn drop(&mut self) {
        if !self.0.state.is_null() {
            unsafe { inflate::inflateEnd(&mut self.0) };
        }
    }
}

/// `php_zlib_encode` (zlib.c:384): deflateInit2 with MAX_MEM_LEVEL, one
/// Z_FINISH round into a guessed buffer.
fn zlib_encode(input: &[u8], encoding: i64, level: i64) -> Result<Vec<u8>, &'static str> {
    let mut st = ZStream::new();
    let status = st.init_deflate(
        level as i32,
        encoding as i32,
        MAX_MEM_LEVEL,
        z::Z_DEFAULT_STRATEGY,
    );
    if status != z::Z_OK {
        return Err(z_error(status));
    }
    let size = buffer_size_guess(input.len());
    if crate::mem::demand(size.saturating_add(25).next_multiple_of(8)) {
        return Err(z_error(z::Z_MEM_ERROR));
    }
    let mut out = vec![0u8; size];
    st.z.next_in = input.as_ptr() as *mut u8;
    st.z.avail_in = input.len() as u32;
    st.z.next_out = out.as_mut_ptr();
    st.z.avail_out = out.len() as u32;
    let status = unsafe { z::deflate(&mut st.z, z::Z_FINISH) };
    if status == z::Z_STREAM_END {
        out.truncate(st.z.total_out as usize);
        Ok(out)
    } else {
        Err(z_error(status))
    }
}

/// `php_zlib_inflate_rounds` + `php_zlib_decode` (zlib.c:421): one round
/// series per `inflateInit2`, with the ANY-encoding raw retry.
fn zlib_decode(input: &[u8], encoding: i64, max_len: usize) -> Result<Vec<u8>, &'static str> {
    let mut encoding = encoding;
    if input.is_empty() {
        return Err(z_error(z::Z_DATA_ERROR));
    }
    let mut inbuf = input.to_vec();
    inbuf.push(0);
    loop {
        let mut st = InflateStream::new();
        let status = st.init(encoding as i32);
        if status != z::Z_OK {
            return Err(z_error(status));
        }
        // zlib.c:461: the input must be zero terminated and counts one extra byte
        let mut remaining = inbuf.as_slice();
        let mut size = if max_len != 0 && max_len < input.len() {
            max_len
        } else {
            input.len()
        };
        let mut data: Vec<u8> = Vec::new();
        let mut used = 0usize;
        let mut round = 0;
        let mut status;
        loop {
            if (max_len != 0 && max_len <= used) || size == 0 {
                status = z::Z_MEM_ERROR;
            } else {
                data.resize(size, 0);
                let (result, written) = st.run(&mut remaining, &mut data[used..], z::Z_NO_FLUSH);
                status = result;
                used += written;
                size += (size >> 3) + 1;
            }
            round += 1;
            if !((status == z::Z_BUF_ERROR || (status == z::Z_OK && !remaining.is_empty()))
                && round < 100)
            {
                break;
            }
        }
        if status == z::Z_STREAM_END {
            data.truncate(used);
            return Ok(data);
        }
        // the "very short invalid data" hack from zlib.c:461
        if status == z::Z_OK {
            status = z::Z_DATA_ERROR;
        }
        if status == z::Z_DATA_ERROR && encoding == ENC_ANY {
            encoding = ENC_RAW;
            continue;
        }
        return Err(z_error(status));
    }
}

// ------------------------------------------------------------ one-shot API

/// A raw-deflate stream, as the phar container stores its GZ entries
/// (`zlib.deflate` with the default raw window).
pub fn deflate_raw(data: &[u8]) -> Vec<u8> {
    zlib_encode(data, ENC_RAW, -1).unwrap_or_default()
}

/// The inverse of `deflate_raw`.
pub fn inflate_raw(data: &[u8]) -> Option<Vec<u8>> {
    zlib_decode(data, ENC_RAW, 0).ok()
}

/// A gzip stream, as a whole-file-compressed phar is stored
/// (`zlib.inflate` with `window = MAX_WBITS + 32`).
pub fn gunzip_bytes(data: &[u8]) -> Option<Vec<u8>> {
    zlib_decode(data, ENC_GZIP, 0).ok()
}

/// The gzip counterpart of `gunzip_bytes`, for phar's whole-archive
/// compression.
pub fn gzip_bytes(data: &[u8]) -> Vec<u8> {
    zlib_encode(data, ENC_GZIP, -1).unwrap_or_default()
}

/// PHP_ZLIB_ENCODE_FUNC (zlib.c:703): `$data`, then either `($level,
/// $encoding)` (default-encoding functions) or `($encoding, $level)`.
fn encode_func(vm: &mut Vm, args: &mut [Zval], default_encoding: i64) -> Zval {
    let data = input_string(vm, args, 0);
    let (level, encoding) = if default_encoding != 0 {
        let level = if has_arg(args, 1) {
            crate::vm::ops::to_long(&arg(args, 1))
        } else {
            -1
        };
        let encoding = if has_arg(args, 2) {
            crate::vm::ops::to_long(&arg(args, 2))
        } else {
            default_encoding
        };
        (level, encoding)
    } else {
        let encoding = if has_arg(args, 1) {
            crate::vm::ops::to_long(&arg(args, 1))
        } else {
            0
        };
        let level = if has_arg(args, 2) {
            crate::vm::ops::to_long(&arg(args, 2))
        } else {
            -1
        };
        (level, encoding)
    };
    if !(-1..=9).contains(&level) {
        vm.arg_value_error(
            if default_encoding != 0 { 2 } else { 3 },
            "must be between -1 and 9",
        );
        return Zval::Null;
    }
    if !matches!(encoding, ENC_RAW | ENC_GZIP | ENC_DEFLATE) {
        vm.arg_value_error(
            if default_encoding != 0 { 3 } else { 2 },
            "must be one of ZLIB_ENCODING_RAW, ZLIB_ENCODING_GZIP, or ZLIB_ENCODING_DEFLATE",
        );
        return Zval::Null;
    }
    match zlib_encode(data.as_bytes(), encoding, level) {
        Ok(v) => zs(v),
        Err(_) if crate::mem::overflow_pending() => Zval::Null,
        Err(e) => {
            let fname = vm.current_function_name();
            vm.warn(format!("{fname}(): {e}"));
            Zval::Bool(false)
        }
    }
}

fn decode_func(vm: &mut Vm, args: &mut [Zval], encoding: i64) -> Zval {
    let data = s(vm, args, 0);
    let max_len = if has_arg(args, 1) {
        crate::vm::ops::to_long(&arg(args, 1))
    } else {
        0
    };
    if max_len < 0 {
        vm.arg_value_error(2, "must be greater than or equal to 0");
        return Zval::Null;
    }
    match zlib_decode(&data, encoding, max_len as usize) {
        Ok(v) => zs(v),
        Err(e) => {
            let fname = vm.current_function_name();
            vm.warn(format!("{fname}(): {e}"));
            Zval::Bool(false)
        }
    }
}

fn zlib_encode_fn(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    encode_func(vm, args, 0)
}
fn gzdeflate(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    encode_func(vm, args, ENC_RAW)
}
fn gzencode(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    encode_func(vm, args, ENC_GZIP)
}
fn gzcompress(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    encode_func(vm, args, ENC_DEFLATE)
}
fn zlib_decode_fn(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    decode_func(vm, args, ENC_ANY)
}
fn gzinflate(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    decode_func(vm, args, ENC_RAW)
}
fn gzdecode(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    decode_func(vm, args, ENC_GZIP)
}
fn gzuncompress(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    decode_func(vm, args, ENC_DEFLATE)
}

// --------------------------------------------------------- Inflate/DeflateContext

struct InflateContext {
    stream: InflateStream,
    status: i32,
    /// `ctx->inflateDict`, consumed by the first Z_NEED_DICT.
    pending_dict: Option<Vec<u8>>,
}

fn ctx_create(_vm: &mut Vm, _ce: &Rc<ClassEntry>) -> Extra {
    Extra::Native(Box::new(InflateContext {
        stream: InflateStream::new(),
        status: z::Z_OK,
        pending_dict: None,
    }))
}

fn dctx_create(_vm: &mut Vm, _ce: &Rc<ClassEntry>) -> Extra {
    Extra::Native(Box::new(ZStream::new()))
}

/// `zlib_create_dictionary_string` (zlib.c:793): a string, or the array's
/// entries joined with NULs. None means an error was raised.
fn dictionary(vm: &mut Vm, options: &Option<Zval>) -> Option<Option<Vec<u8>>> {
    let Some(Zval::Arr(a)) = options else {
        return Some(None);
    };
    let Some(v) = a.get_str(b"dictionary") else {
        return Some(None);
    };
    match v.deref() {
        Zval::Str(s) => Some(Some(s.to_vec())),
        Zval::Arr(arr) => {
            let mut out = Vec::new();
            for cur in arr.values() {
                let Some(string) = vm.to_zstr(cur) else {
                    return None;
                };
                if string.is_empty() {
                    vm.arg_value_error(2, "must not contain empty strings");
                    return None;
                }
                if string.as_bytes().contains(&0) {
                    vm.arg_value_error(2, "must not contain strings with null bytes");
                    return None;
                }
                out.extend_from_slice(string.as_bytes());
                out.push(0);
            }
            Some(if out.is_empty() { None } else { Some(out) })
        }
        other => {
            vm.arg_type_error(
                2,
                &format!(
                    "must be of type zero-terminated string or array, {} given",
                    other.value_name()
                ),
            );
            None
        }
    }
}

fn opt_long(options: &Option<Zval>, key: &[u8], default: i64) -> i64 {
    match options {
        Some(Zval::Arr(a)) => match a.get_str(key) {
            Some(v) => crate::vm::ops::to_long(&v.deref()),
            None => default,
        },
        _ => default,
    }
}

fn inflate_init(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let encoding = crate::vm::ops::to_long(&arg(args, 0));
    let options = if has_arg(args, 1) {
        Some(arg(args, 1).clone())
    } else {
        None
    };
    let window = opt_long(&options, b"window", 15);
    if !(8..=15).contains(&window) {
        vm.value_error(format!(
            "zlib window size (logarithm) ({window}) must be within 8..15"
        ));
        return Zval::Null;
    }
    if !matches!(encoding, ENC_RAW | ENC_GZIP | ENC_DEFLATE) {
        vm.value_error(
            "Encoding mode must be ZLIB_ENCODING_RAW, ZLIB_ENCODING_GZIP or ZLIB_ENCODING_DEFLATE",
        );
        return Zval::Null;
    }
    let Some(dict) = dictionary(vm, &options) else {
        return Zval::Null;
    };
    let Some(ce) = vm.find_class(b"InflateContext") else {
        return Zval::Null;
    };
    let bits = if encoding < 0 {
        encoding + 15 - window
    } else {
        encoding - (15 - window)
    };
    let ctx = vm.instantiate_raw(&ce);
    let ok = ctx.native(|c: &mut InflateContext| {
        let status = c.stream.init(bits as i32);
        c.status = z::Z_OK;
        c.pending_dict = dict.clone();
        status
    });
    if ok != Some(z::Z_OK) {
        vm.warn("inflate_init(): Failed allocating zlib.inflate context");
        return Zval::Bool(false);
    }
    if encoding == ENC_RAW
        && let Some(d) = dict
    {
        let rc = ctx.native(|c: &mut InflateContext| c.stream.set_dictionary(&d));
        if rc == Some(z::Z_DATA_ERROR) {
            vm.warn(
                "inflate_init(): Dictionary does not match expected dictionary (incorrect adler32 hash)",
            );
        }
        ctx.native(|c: &mut InflateContext| c.pending_dict = None);
    }
    Zval::Obj(ctx)
}

fn deflate_init(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let encoding = crate::vm::ops::to_long(&arg(args, 0));
    let options = if has_arg(args, 1) {
        Some(arg(args, 1).clone())
    } else {
        None
    };
    let level = opt_long(&options, b"level", -1);
    if !(-1..=9).contains(&level) {
        vm.value_error("deflate_init(): \"level\" option must be between -1 and 9");
        return Zval::Null;
    }
    let memory = opt_long(&options, b"memory", 8);
    if !(1..=9).contains(&memory) {
        vm.value_error("deflate_init(): \"memory\" option must be between 1 and 9");
        return Zval::Null;
    }
    let window = opt_long(&options, b"window", 15);
    if !(8..=15).contains(&window) {
        vm.value_error("deflate_init(): \"window\" option must be between 8 and 15");
        return Zval::Null;
    }
    let strategy = opt_long(&options, b"strategy", 0);
    if !matches!(strategy, 0..=4) {
        vm.value_error(
            "deflate_init(): \"strategy\" option must be one of ZLIB_FILTERED, ZLIB_HUFFMAN_ONLY, ZLIB_RLE, ZLIB_FIXED, or ZLIB_DEFAULT_STRATEGY",
        );
        return Zval::Null;
    }
    if !matches!(encoding, ENC_RAW | ENC_GZIP | ENC_DEFLATE) {
        vm.arg_value_error(
            1,
            "must be one of ZLIB_ENCODING_RAW, ZLIB_ENCODING_GZIP, or ZLIB_ENCODING_DEFLATE",
        );
        return Zval::Null;
    }
    let Some(dict) = dictionary(vm, &options) else {
        return Zval::Null;
    };
    let Some(ce) = vm.find_class(b"DeflateContext") else {
        return Zval::Null;
    };
    let bits = if encoding < 0 {
        encoding + 15 - window
    } else {
        encoding - (15 - window)
    };
    let ctx = vm.instantiate_raw(&ce);
    let ok = ctx.native(|c: &mut ZStream| {
        c.init_deflate(level as i32, bits as i32, memory as i32, strategy as i32)
    });
    if ok != Some(z::Z_OK) {
        vm.warn("deflate_init(): Failed allocating zlib.deflate context");
        return Zval::Bool(false);
    }
    if let Some(d) = dict {
        ctx.native(|c: &mut ZStream| unsafe {
            z::deflateSetDictionary(&mut c.z, d.as_ptr(), d.len() as u32)
        });
    }
    Zval::Obj(ctx)
}

const FLUSH_NAMES: &str = "must be one of ZLIB_NO_FLUSH, ZLIB_PARTIAL_FLUSH, ZLIB_SYNC_FLUSH, ZLIB_FULL_FLUSH, ZLIB_BLOCK, or ZLIB_FINISH";

fn ctx_arg<T: 'static>(vm: &mut Vm, args: &[Zval], class: &str) -> Option<ZObj> {
    match arg(args, 0).deref() {
        Zval::Obj(o) if o.native::<T, _>(|_| ()).is_some() => Some(o),
        v => {
            vm.arg_type_error(
                1,
                &format!("must be of type {class}, {} given", v.value_name()),
            );
            None
        }
    }
}

fn inflate_add(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(o) = ctx_arg::<InflateContext>(vm, args, "InflateContext") else {
        return Zval::Null;
    };
    let input = s(vm, args, 1);
    let flush = if has_arg(args, 2) {
        crate::vm::ops::to_long(&arg(args, 2))
    } else {
        z::Z_SYNC_FLUSH as i64
    };
    if !matches!(flush, 0..=5) {
        vm.arg_value_error(3, FLUSH_NAMES);
        return Zval::Null;
    }
    let flush = flush as i32;
    // lazy reset so ctx->total_in survives until the next call
    o.native(|c: &mut InflateContext| {
        if c.status == z::Z_STREAM_END {
            c.status = z::Z_OK;
            c.stream.reset();
        }
    });
    if input.is_empty() && flush != z::Z_FINISH {
        return zs(Vec::new());
    }
    const CHUNK: usize = 8192;
    let mut out = vec![0u8; input.len().max(CHUNK)];
    let mut used = 0usize;
    let mut remaining = input.as_slice();
    loop {
        let r = o.native(|c: &mut InflateContext| {
            let (status, written) = c.stream.run(&mut remaining, &mut out[used..], flush);
            c.status = status;
            (status, written)
        });
        let Some((status, written)) = r else {
            return Zval::Null;
        };
        used += written;
        let avail_out = out.len() - used;
        match status {
            z::Z_OK => {
                if avail_out == 0 {
                    out.resize(out.len() + CHUNK, 0);
                } else {
                    break;
                }
            }
            z::Z_STREAM_END => break,
            z::Z_BUF_ERROR => {
                if flush == z::Z_FINISH && avail_out == 0 {
                    out.resize(out.len() + CHUNK, 0);
                } else {
                    break;
                }
            }
            z::Z_NEED_DICT => {
                let dict = o
                    .native(|c: &mut InflateContext| c.pending_dict.take())
                    .flatten();
                match dict {
                    Some(d) => {
                        let rc = o.native(|c: &mut InflateContext| c.stream.set_dictionary(&d));
                        if rc == Some(z::Z_DATA_ERROR) {
                            vm.warn(
                                "inflate_add(): Dictionary does not match expected dictionary (incorrect adler32 hash)",
                            );
                            return Zval::Bool(false);
                        }
                    }
                    None => {
                        vm.warn(
                            "inflate_add(): Inflating this data requires a preset dictionary, please specify it in the options array of inflate_init()",
                        );
                        return Zval::Bool(false);
                    }
                }
            }
            _ => {
                vm.warn(format!("inflate_add(): {}", z_error(status)));
                return Zval::Bool(false);
            }
        }
    }
    out.truncate(used);
    zs(out)
}

fn deflate_add(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(o) = ctx_arg::<ZStream>(vm, args, "DeflateContext") else {
        return Zval::Null;
    };
    let data = input_string(vm, args, 1);
    let input = data.as_bytes();
    let flush = if has_arg(args, 2) {
        crate::vm::ops::to_long(&arg(args, 2))
    } else {
        z::Z_SYNC_FLUSH as i64
    };
    if !matches!(flush, 0..=5) {
        vm.arg_value_error(3, FLUSH_NAMES);
        return Zval::Null;
    }
    let flush = flush as i32;
    if input.is_empty() && flush != z::Z_FINISH {
        return zs(Vec::new());
    }
    let size = buffer_size_guess(input.len()).max(64);
    if crate::mem::demand(size.saturating_add(25).next_multiple_of(8)) {
        return Zval::Null;
    }
    let mut out = vec![0u8; size];
    let mut used = 0usize;
    o.native(|c: &mut ZStream| {
        c.z.next_in = input.as_ptr() as *mut u8;
        c.z.avail_in = input.len() as u32;
    });
    loop {
        if used == out.len() {
            out.resize(out.len() + 64, 0);
        }
        let avail_out = out.len() - used;
        let r = o.native(|c: &mut ZStream| {
            c.z.next_out = unsafe { out.as_mut_ptr().add(used) };
            c.z.avail_out = avail_out as u32;
            let status = unsafe { z::deflate(&mut c.z, flush) };
            (status, c.z.avail_out as usize)
        });
        let Some((status, avail_out)) = r else {
            return Zval::Null;
        };
        used = out.len() - avail_out;
        match status {
            z::Z_OK => {
                if avail_out == 0 {
                    continue;
                }
                out.truncate(used);
                return zs(out);
            }
            z::Z_STREAM_END => {
                o.native(|c: &mut ZStream| unsafe { z::deflateReset(&mut c.z) });
                out.truncate(used);
                return zs(out);
            }
            _ => {
                vm.warn(format!("deflate_add(): zlib error ({})", z_error(status)));
                return Zval::Bool(false);
            }
        }
    }
}

fn inflate_get_status(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(o) = ctx_arg::<InflateContext>(vm, args, "InflateContext") else {
        return Zval::Null;
    };
    match o.native(|c: &mut InflateContext| c.status) {
        Some(s) => Zval::Long(s as i64),
        None => Zval::Null,
    }
}

fn inflate_get_read_len(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(o) = ctx_arg::<InflateContext>(vm, args, "InflateContext") else {
        return Zval::Null;
    };
    match o.native(|c: &mut InflateContext| c.stream.0.total_in) {
        Some(n) => Zval::Long(n as i64),
        None => Zval::Null,
    }
}

// ------------------------------------------------------------------ gz files

enum GzipFile {
    Reader(inflate::gzFile),
    Writer(z::gzFile),
}

/// `php_gz_stream_data_t`: the gzip handle owns a duplicate descriptor
/// while the inner stream supplies the PHP stream metadata.
pub struct GzHandle {
    file: GzipFile,
    /// the php_stream the gzFile was opened over (zlib_fopen_wrapper.c:196)
    pub inner: crate::resource::Stream,
    /// `PHP_STREAM_FLAG_WAS_WRITTEN`: closing such a stream flushes it first
    /// (streams.c:469), and php_gziop_flush is gzflush(Z_SYNC_FLUSH)
    pub written: bool,
}

impl Drop for GzHandle {
    fn drop(&mut self) {
        unsafe {
            match self.file {
                GzipFile::Reader(file) => inflate::gzclose(file),
                GzipFile::Writer(file) => z::gzclose(file),
            };
        }
    }
}

impl GzHandle {
    pub(super) fn open(
        fd: std::os::fd::RawFd,
        mode: &[u8],
        inner: crate::resource::Stream,
    ) -> Option<Self> {
        let mode = std::ffi::CString::new(crate::zval::prefix_nul(mode)).unwrap_or_default();
        let duplicate = unsafe { libc::dup(fd) };
        if duplicate < 0 {
            return None;
        }
        // gzdopen uses the last direction character in the C string.
        let reader = mode
            .as_bytes()
            .iter()
            .rev()
            .find(|&&b| matches!(b, b'r' | b'w' | b'a'))
            == Some(&b'r');
        let file = if reader {
            let file = unsafe { inflate::gzdopen(duplicate, mode.as_ptr()) };
            if file.is_null() {
                unsafe { libc::close(duplicate) };
                return None;
            }
            // Match the system zlib read-ahead used by the PHP reference.
            unsafe { inflate::gzbuffer(file, 8192) };
            GzipFile::Reader(file)
        } else {
            let file = unsafe { z::gzdopen(duplicate, mode.as_ptr()) };
            if file.is_null() {
                unsafe { libc::close(duplicate) };
                return None;
            }
            GzipFile::Writer(file)
        };
        Some(Self {
            file,
            inner,
            written: false,
        })
    }

    pub(super) fn set_level(&self, level: i32) -> bool {
        let GzipFile::Writer(file) = self.file else {
            return false;
        };
        unsafe { z::gzsetparams(file, level, z::Z_DEFAULT_STRATEGY) == z::Z_OK }
    }

    /// php_gziop_read: loop over INT_MAX-sized `gzread` calls until the
    /// requested count is filled or the file ends.
    pub fn read(&mut self, n: usize, vm: &mut Vm) -> Option<Vec<u8>> {
        let GzipFile::Reader(file) = self.file else {
            return None;
        };
        let mut buf = vec![0u8; n.max(1)];
        let mut total = 0usize;
        let mut left = n;
        while left > 0 {
            let chunk = left.min(i32::MAX as usize);
            let got = unsafe {
                inflate::gzread(
                    file,
                    buf[total..].as_mut_ptr() as *mut std::ffi::c_void,
                    chunk as u32,
                )
            };
            if got < 0 {
                Self::report_read_error(file, vm, chunk);
                return None;
            }
            total += got as usize;
            left -= chunk;
            if self.eof() {
                break;
            }
        }
        buf.truncate(total);
        Some(buf)
    }

    /// php_gziop_write: `gzwrite` the whole buffer.
    pub fn write(&mut self, data: &[u8]) -> Option<usize> {
        let GzipFile::Writer(file) = self.file else {
            return Some(0);
        };
        self.written = true;
        let mut total = 0usize;
        let mut left = data.len();
        while left > 0 {
            let chunk = left.min(i32::MAX as usize);
            let n = unsafe {
                z::gzwrite(
                    file,
                    data[total..].as_ptr() as *const std::ffi::c_void,
                    chunk as u32,
                )
            };
            if n < 0 {
                return None;
            }
            total += n as usize;
            left -= chunk;
            if n == 0 {
                break;
            }
        }
        Some(total)
    }

    pub fn flush(&mut self) -> bool {
        let GzipFile::Writer(file) = self.file else {
            return false;
        };
        unsafe { z::gzflush(file, z::Z_SYNC_FLUSH) == z::Z_OK }
    }

    /// `php_gziop_seek`: SEEK_END warns and fails, otherwise `gzseek`.
    pub fn seek(&mut self, offset: i64, whence: i64, vm: &mut Vm) -> Option<i64> {
        if whence == 2 {
            vm.warn("gzseek(): SEEK_END is not supported");
            return None;
        }
        let r = unsafe {
            match self.file {
                GzipFile::Reader(file) => inflate::gzseek64(file, offset, whence as i32),
                GzipFile::Writer(file) => {
                    z::gzseek(file, offset as z::z_off_t, whence as i32) as i64
                }
            }
        };
        if r < 0 { None } else { Some(r) }
    }

    pub fn tell(&self) -> i64 {
        unsafe {
            match self.file {
                GzipFile::Reader(file) => inflate::gztell64(file),
                GzipFile::Writer(file) => z::gztell(file) as i64,
            }
        }
    }

    pub fn eof(&self) -> bool {
        let GzipFile::Reader(file) = self.file else {
            return false;
        };
        unsafe { inflate::gzeof(file) != 0 }
    }

    pub fn rewind(&mut self) -> bool {
        let GzipFile::Reader(file) = self.file else {
            return false;
        };
        unsafe { inflate::gzrewind(file) == 0 }
    }

    /// `gzerror` + the errno the libz call left behind.
    fn report_read_error(file: inflate::gzFile, vm: &mut Vm, count: usize) {
        let error = std::io::Error::last_os_error();
        let mut errnum = 0;
        unsafe { inflate::gzerror(file, &mut errnum) };
        if errnum == z::Z_ERRNO {
            let code = error.raw_os_error().unwrap_or(0);
            let fname = vm.current_function_name();
            vm.notice(format!(
                "{fname}(): Read of {count} bytes failed with errno={code} {}",
                super::streams::os_error_text(code)
            ));
        }
    }
}

/// `php_stream_gzopen` (zlib_fopen_wrapper.c:168) for the named functions:
/// `gzopen()`, and the read-only open `gzfile()`/`readgzfile()` share.
pub fn gz_open(
    vm: &mut Vm,
    path: &[u8],
    mode: &[u8],
    use_include_path: bool,
    fname: &str,
) -> Option<crate::resource::Stream> {
    if mode.contains(&b'+') {
        vm.warn("gzopen(): Cannot open a zlib stream for reading and writing at the same time!");
        return None;
    }
    let _shown = String::from_utf8_lossy(path);
    // the wrapper strips its own prefix before handing the path on
    let lower = path.to_ascii_lowercase();
    let inner: &[u8] = if lower.starts_with(b"compress.zlib://") {
        &path[16..]
    } else if lower.starts_with(b"zlib:") {
        &path[5..]
    } else {
        path
    };
    // the mode is only rejected by the inner plain-files wrapper, after the
    // MUST_SEEK checks, so gzopen() never parses it here
    let (readable, writable) = super::streams::parse_mode(mode)
        .map(|(r, w, _)| (r, w))
        .unwrap_or((false, true));
    // gzopen() passes php_stream_context_from_zval(NULL, false): the default
    let ctx = Some(super::context::default_context(vm));
    let o = super::streams::open_gz(
        vm,
        inner,
        mode,
        readable,
        writable,
        use_include_path,
        fname,
        &ctx,
    )?;
    let mut s = o.into_stream(vm, path, readable, writable, fname);
    // php_stream_alloc_rel leaves orig_path NULL: no "uri" in the meta array
    s.path = ZStr::empty();
    Some(s)
}

fn gzopen(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let path = vm.zval_to_bytes_silent(&arg(args, 0));
    let mode = if has_arg(args, 1) {
        vm.zval_to_bytes_silent(&arg(args, 1))
    } else {
        b"rb".to_vec()
    };
    let use_include_path = has_arg(args, 2) && crate::vm::ops::truthy(&arg(args, 2));
    match gz_open(vm, &path, &mode, use_include_path, "gzopen") {
        Some(s) => make_resource(vm, ResourceKind::Stream(s)),
        None => Zval::Bool(false),
    }
}

fn readgzfile(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let path = vm.zval_to_bytes_silent(&arg(args, 0));
    let use_include_path = has_arg(args, 1) && crate::vm::ops::truthy(&arg(args, 1));
    let Some(mut stream) = gz_open(vm, &path, b"rb", use_include_path, "readgzfile") else {
        return Zval::Bool(false);
    };
    let mut total = 0i64;
    while let Some(chunk) = stream.read_some(8192, vm) {
        if chunk.is_empty() || crate::mem::overflow_pending() || vm.exception.is_some() {
            break;
        }
        total += chunk.len() as i64;
        vm.output_write(&chunk);
    }
    Zval::Long(total)
}

fn gzfile(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let path = vm.zval_to_bytes_silent(&arg(args, 0));
    let use_include_path = has_arg(args, 1) && crate::vm::ops::truthy(&arg(args, 1));
    let Some(mut stream) = gz_open(vm, &path, b"rb", use_include_path, "gzfile") else {
        return Zval::Bool(false);
    };
    let mut a = crate::array::ZArray::new();
    // PHP passes sizeof(buf) - 1 to php_stream_gets and then stores a C string.
    while let Some(mut line) = stream.read_line(8191, vm) {
        if crate::mem::overflow_pending() {
            return Zval::Null;
        }
        if let Some(nul) = line.iter().position(|&byte| byte == 0) {
            line.truncate(nul);
        }
        a.push(zs(line));
    }
    Zval::arr(a)
}

/// `zlib_get_coding_type()`: the encoding `zlib.output_compression` picked.
fn zlib_get_coding_type(vm: &mut Vm, _args: &mut [Zval]) -> Zval {
    // zlib.c:592 reads ZLIBG(compression_coding) only: the getter never probes
    // HTTP_ACCEPT_ENCODING itself
    match vm.ext.compression_coding {
        ENC_GZIP => Zval::Str(ZStr::from("gzip")),
        ENC_DEFLATE => Zval::Str(ZStr::from("deflate")),
        _ => Zval::Bool(false),
    }
}

/// `ob_gzhandler()` called directly (zlib.c:523): the legacy inline form of
/// the output handler, sharing its context with the buffer handler.
fn ob_gzhandler(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let data = s(vm, args, 0);
    let flags = crate::vm::ops::to_long(&arg(args, 1));
    let Some(encoding) = super::zlib_ob::encoding(vm) else {
        return Zval::Bool(false);
    };
    if flags & crate::vm::output::OB_START != 0 {
        super::zlib_ob::add_header(vm, encoding);
    }
    match super::zlib_ob::legacy_run(vm, encoding, &data, flags) {
        Some(v) => zs(v),
        None => Zval::Bool(false),
    }
}

pub static INFLATE_CONTEXT: BuiltinClass = BuiltinClass {
    name: "inflatecontext",
    methods: &[],
    create: Some(ctx_create),
    no_new: false,
    no_clone: true,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: Some("Cannot directly construct InflateContext, use inflate_init() instead"),
};

pub static DEFLATE_CONTEXT: BuiltinClass = BuiltinClass {
    name: "deflatecontext",
    methods: &[],
    create: Some(dctx_create),
    no_new: false,
    no_clone: true,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: Some("Cannot directly construct DeflateContext, use deflate_init() instead"),
};

pub fn register(vm: &mut Vm) {
    vm.ext.compression_coding = 0;
    vm.ext.output_compression = vm.ext.output_compression_default;
}

pub const FUNCS: &[(&str, BuiltinFn)] = &[
    ("zlib_encode", zlib_encode_fn),
    ("zlib_decode", zlib_decode_fn),
    ("gzdeflate", gzdeflate),
    ("gzencode", gzencode),
    ("gzcompress", gzcompress),
    ("gzinflate", gzinflate),
    ("gzdecode", gzdecode),
    ("gzuncompress", gzuncompress),
    ("inflate_init", inflate_init),
    ("inflate_add", inflate_add),
    ("inflate_get_status", inflate_get_status),
    ("inflate_get_read_len", inflate_get_read_len),
    ("deflate_init", deflate_init),
    ("deflate_add", deflate_add),
    ("gzopen", gzopen),
    ("gzfile", gzfile),
    ("readgzfile", readgzfile),
    ("zlib_get_coding_type", zlib_get_coding_type),
    ("ob_gzhandler", ob_gzhandler),
    // every gz* handle function is the f* one under another name
    ("gzread", super::streams::fread),
    ("gzwrite", super::streams::fwrite),
    ("gzputs", super::streams::fwrite),
    ("gzgets", super::streams::fgets),
    ("gzgetc", super::streams::fgetc),
    ("gzpassthru", super::fs::fpassthru),
    ("gzeof", super::streams::feof),
    ("gzseek", super::streams::fseek),
    ("gztell", super::streams::ftell),
    ("gzrewind", super::streams::rewind),
    ("gzclose", super::streams::fclose),
];

// Owns native handles/scalars only; no collectable PHP references.
crate::native_leaf!(ZStream, ZStream { z: _ });
crate::native_leaf!(
    InflateContext,
    InflateContext {
        stream: _,
        status: _,
        pending_dict: _
    }
);
