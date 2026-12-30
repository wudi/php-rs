//! ext/zlib: one-shot codecs, `InflateContext`/`DeflateContext`, the gz*
//! handle functions, `ob_gzhandler` and the `compress.zlib://` stream wrapper.
//!
//! Stock deflate block boundaries and gzip headers are observable from PHP.
//! Use the Rust port of the stock encoder and zlib-rs for incremental inflate.

mod gzip;
pub use gzip::GzHandle;

use crate::args::Arguments as CallArgs;
use std::cell::RefCell;
use std::rc::Rc;

use super::{BuiltinClass, arg, has_arg};
use crate::class::ClassEntry;
use crate::object::{Extra, ZObj};
use crate::resource::{ResourceKind, make_resource};
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

use libz_rs_sys as z;
use zlib_historic::{Container, Encoder, Flush, GzHeader, Level, Params, Strategy};

// PHP_ZLIB_ENCODING_* / the windowBits values zlib takes
pub const ENC_RAW: i64 = -15;
pub const ENC_GZIP: i64 = 31;
pub const ENC_DEFLATE: i64 = 15;
const ENC_ANY: i64 = 0x2f;

/// MAX_MEM_LEVEL (zconf.h): 9 unless MAXSEG_64K, which the reference build
/// does not define
pub const MAX_MEM_LEVEL: i32 = 9;

fn s(vm: &mut Vm, args: &CallArgs, i: usize) -> Vec<u8> {
    match args.get(i).as_deref() {
        Some(Zval::Str(s)) => s.to_vec(),
        Some(v) => vm.zval_to_bytes_silent(v),
        None => Vec::new(),
    }
}

fn input_string(vm: &Vm, args: &CallArgs, i: usize) -> ZStr {
    match arg(args, i) {
        Zval::Str(s) => s,
        v => ZStr::new(vm.zval_to_bytes_silent(&v)),
    }
}

fn zs(v: Vec<u8>) -> Zval {
    Zval::Str(ZStr::new(v))
}

/// The status strings used by the PHP extension (zutil.c).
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

/// The decoder owns the state created by inflateInit2. The input and output
/// buffers belong to the caller and are borrowed only during inflate calls.
#[derive(Default)]
pub(super) struct InflateStream {
    pub(super) z: z::z_stream,
}

impl Drop for InflateStream {
    fn drop(&mut self) {
        if !self.z.state.is_null() {
            // SAFETY: the initialized decoder has a single owner.
            unsafe { z::inflateEnd(&mut self.z) };
        }
    }
}

impl InflateStream {
    pub(super) fn init_inflate(&mut self, bits: i32) -> i32 {
        unsafe {
            z::inflateInit2_(
                &mut self.z,
                bits,
                z::zlibVersion(),
                std::mem::size_of::<z::z_stream>() as i32,
            )
        }
    }
}

/// PHP passes a negative window for raw streams and adds 16 for gzip.
/// Darwin's gzip OS byte is 19. The Unix default on Linux is 3.
pub(super) fn deflate_params(level: i64, bits: i64, memory: i64, strategy: i64) -> Option<Params> {
    let level = if level == -1 {
        Level::DEFAULT
    } else {
        Level::new(level.try_into().ok()?)?
    };
    let (container, window) = match bits {
        -15..=-9 => (Container::Raw, -bits),
        8..=15 => (Container::Zlib, bits),
        25..=31 => {
            let os = if cfg!(target_os = "macos") { 19 } else { 3 };
            (Container::Gzip(GzHeader::ZlibDefaultOs(os)), bits - 16)
        }
        _ => return None,
    };
    Some(
        Params::new(container, level)
            .window(window as u8)
            .mem_level(memory.try_into().ok()?)
            .strategy(Strategy::from_zlib(strategy.try_into().ok()?)?),
    )
}

fn zlib_encode(input: &[u8], encoding: i64, level: i64) -> Result<Vec<u8>, &'static str> {
    let params = deflate_params(level, encoding, MAX_MEM_LEVEL as i64, 0).ok_or("stream error")?;
    let size = buffer_size_guess(input.len());
    if crate::mem::demand(size.saturating_add(25).next_multiple_of(8)) {
        return Err(z_error(z::Z_MEM_ERROR));
    }
    zlib_historic::deflate(input, &params).map_err(|_| z_error(z::Z_STREAM_ERROR))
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
        let mut st = InflateStream::default();
        let status = st.init_inflate(encoding as i32);
        if status != z::Z_OK {
            return Err(z_error(status));
        }
        // zlib.c:461: the input must be zero terminated and counts one extra byte
        st.z.next_in = inbuf.as_ptr();
        st.z.avail_in = inbuf.len() as u32;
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
                if crate::mem::demand_string_bytes(size) {
                    return Err(z_error(z::Z_MEM_ERROR));
                }
                data.resize(size, 0);
                st.z.avail_out = (size - used) as u32;
                st.z.next_out = unsafe { data.as_mut_ptr().add(used) };
                status = unsafe { z::inflate(&mut st.z, z::Z_NO_FLUSH) };
                used += (size - used) - st.z.avail_out as usize;
                size += (size >> 3) + 1;
            }
            round += 1;
            if !((status == z::Z_BUF_ERROR || (status == z::Z_OK && st.z.avail_in > 0))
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
fn encode_func(vm: &mut Vm, args: &mut CallArgs, default_encoding: i64) -> Zval {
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

fn decode_func(vm: &mut Vm, args: &mut CallArgs, encoding: i64) -> Zval {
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
        Err(_) if crate::mem::overflow_pending() => Zval::Null,
        Err(e) => {
            let fname = vm.current_function_name();
            vm.warn(format!("{fname}(): {e}"));
            Zval::Bool(false)
        }
    }
}

fn zlib_encode_fn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    encode_func(vm, args, 0)
}
fn gzdeflate(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    encode_func(vm, args, ENC_RAW)
}
fn gzencode(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    encode_func(vm, args, ENC_GZIP)
}
fn gzcompress(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    encode_func(vm, args, ENC_DEFLATE)
}
fn zlib_decode_fn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    decode_func(vm, args, ENC_ANY)
}
fn gzinflate(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    decode_func(vm, args, ENC_RAW)
}
fn gzdecode(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    decode_func(vm, args, ENC_GZIP)
}
fn gzuncompress(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    decode_func(vm, args, ENC_DEFLATE)
}

// --------------------------------------------------------- Inflate/DeflateContext

pub struct Ctx {
    st: InflateStream,
    pub status: i32,
    /// `ctx->inflateDict`, consumed by the first Z_NEED_DICT
    pending_dict: Option<Vec<u8>>,
}

fn ctx_create(_vm: &mut Vm, _ce: &Rc<ClassEntry>) -> Extra {
    Extra::Native(Box::new(RefCell::new(Ctx {
        st: InflateStream::default(),
        status: z::Z_OK,
        pending_dict: None,
    })))
}

#[derive(Default)]
struct DeflateCtx {
    encoder: Option<Encoder>,
    // Z_FINISH resets the stream with the same parameters, without reapplying
    // the initial dictionary.
    reset: Option<Params>,
}

fn dctx_create(_vm: &mut Vm, _ce: &Rc<ClassEntry>) -> Extra {
    Extra::Native(Box::new(RefCell::new(DeflateCtx::default())))
}

fn with_ctx<R>(o: &ZObj, f: impl FnOnce(&mut Ctx) -> R) -> Option<R> {
    o.native::<RefCell<Ctx>, R>(|c| f(&mut c.borrow_mut()))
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
                let string = vm.to_zstr(&cur)?;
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

fn inflate_init(vm: &mut Vm, args: &mut CallArgs) -> Zval {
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
    let ok = with_ctx(&ctx, |c| {
        let status = c.st.init_inflate(bits as i32);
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
        let rc = with_ctx(&ctx, |c| unsafe {
            z::inflateSetDictionary(&mut c.st.z, d.as_ptr(), d.len() as u32)
        });
        if rc == Some(z::Z_DATA_ERROR) {
            vm.warn(
                "inflate_init(): Dictionary does not match expected dictionary (incorrect adler32 hash)",
            );
        }
        with_ctx(&ctx, |c| c.pending_dict = None);
    }
    Zval::Obj(ctx)
}

fn deflate_init(vm: &mut Vm, args: &mut CallArgs) -> Zval {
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
    let Some(params) = deflate_params(level, bits, memory, strategy) else {
        vm.warn("deflate_init(): Failed allocating zlib.deflate context");
        return Zval::Bool(false);
    };
    // deflateSetDictionary rejects gzip and PHP ignores that return code.
    let initial = match dict {
        Some(dict) if encoding != ENC_GZIP => params.clone().dictionary(&dict),
        _ => params.clone(),
    };
    let Ok(encoder) = incremental_encoder(initial) else {
        vm.warn("deflate_init(): Failed allocating zlib.deflate context");
        return Zval::Bool(false);
    };
    let ctx = vm.instantiate_raw(&ce);
    ctx.native::<RefCell<DeflateCtx>, _>(|c| {
        *c.borrow_mut() = DeflateCtx {
            encoder: Some(encoder),
            reset: Some(params),
        };
    });
    Zval::Obj(ctx)
}

const FLUSH_NAMES: &str = "must be one of ZLIB_NO_FLUSH, ZLIB_PARTIAL_FLUSH, ZLIB_SYNC_FLUSH, ZLIB_FULL_FLUSH, ZLIB_BLOCK, or ZLIB_FINISH";

fn ctx_arg(vm: &mut Vm, args: &CallArgs, class: &str) -> Option<ZObj> {
    match arg(args, 0).deref() {
        Zval::Obj(o)
            if match class {
                "DeflateContext" => o.native::<RefCell<DeflateCtx>, _>(|_| ()).is_some(),
                _ => with_ctx(&o, |_| ()).is_some(),
            } =>
        {
            Some(o)
        }
        v => {
            vm.arg_type_error(
                1,
                &format!("must be of type {class}, {} given", v.value_name()),
            );
            None
        }
    }
}

fn inflate_add(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = ctx_arg(vm, args, "InflateContext") else {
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
    with_ctx(&o, |c| {
        if c.status == z::Z_STREAM_END {
            c.status = z::Z_OK;
            unsafe { z::inflateReset(&mut c.st.z) };
        }
    });
    if input.is_empty() && flush != z::Z_FINISH {
        return zs(Vec::new());
    }
    const CHUNK: usize = 8192;
    let initial = input.len().max(CHUNK);
    if crate::mem::demand_string_bytes(initial) {
        return Zval::Null;
    }
    let mut out = vec![0u8; initial];
    let mut used = 0usize;
    with_ctx(&o, |c| {
        c.st.z.next_in = input.as_ptr();
        c.st.z.avail_in = input.len() as u32;
    });
    loop {
        let avail_out = out.len() - used;
        let r = with_ctx(&o, |c| {
            c.st.z.next_out = unsafe { out.as_mut_ptr().add(used) };
            c.st.z.avail_out = avail_out as u32;
            let before = c.st.z.total_in;
            let status = unsafe { z::inflate(&mut c.st.z, flush) };
            // PHP's decoder returns early on NEED_DICT before accounting for
            // this call's input. Bytes from earlier calls still count.
            if status == z::Z_NEED_DICT {
                c.st.z.total_in = before;
            }
            c.status = status;
            (status, c.st.z.avail_out as usize)
        });
        let Some((status, avail_out)) = r else {
            return Zval::Null;
        };
        used = out.len() - avail_out;
        match status {
            z::Z_OK => {
                if avail_out == 0 {
                    let next = out.len().saturating_add(CHUNK);
                    if crate::mem::demand_string_bytes(next) {
                        return Zval::Null;
                    }
                    out.resize(next, 0);
                } else {
                    break;
                }
            }
            z::Z_STREAM_END => break,
            z::Z_BUF_ERROR => {
                if flush == z::Z_FINISH && avail_out == 0 {
                    let next = out.len().saturating_add(CHUNK);
                    if crate::mem::demand_string_bytes(next) {
                        return Zval::Null;
                    }
                    out.resize(next, 0);
                } else {
                    break;
                }
            }
            z::Z_NEED_DICT => {
                let dict = with_ctx(&o, |c| c.pending_dict.take()).flatten();
                match dict {
                    Some(d) => {
                        let rc = with_ctx(&o, |c| unsafe {
                            z::inflateSetDictionary(&mut c.st.z, d.as_ptr(), d.len() as u32)
                        });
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

fn incremental_encoder(params: Params) -> Result<Encoder, zlib_historic::Error> {
    Encoder::with_engine_from(params, false, |cfg| {
        zlib_historic::engine::buffered_engine(cfg, |len| buffer_size_guess(len).max(64))
    })
}

fn deflate_add(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = ctx_arg(vm, args, "DeflateContext") else {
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
    let result = o.native::<RefCell<DeflateCtx>, _>(|cell| {
        let mut ctx = cell.borrow_mut();
        if ctx.encoder.is_none() {
            ctx.encoder = Some(incremental_encoder(ctx.reset.clone()?).ok()?);
        }
        let encoder = ctx.encoder.as_mut()?;
        encoder.deflate(input, Flush::from_zlib(flush)?).ok()?;
        let mut out = encoder.take_output();
        // deflate_add grows its buffer by 64 bytes. When the sync marker
        // fills that buffer, retrying the flush emits another empty block.
        if matches!(flush, z::Z_SYNC_FLUSH | z::Z_FULL_FLUSH)
            && out.len() >= size
            && (out.len() - size) % 64 < 5
        {
            out.extend_from_slice(&[0, 0, 0, 0xff, 0xff]);
        }
        if encoder.is_finished() {
            ctx.encoder = None;
        }
        Some(out)
    });
    match result.flatten() {
        Some(out) => zs(out),
        None => {
            vm.warn("deflate_add(): zlib error (stream error)");
            Zval::Bool(false)
        }
    }
}

fn inflate_get_status(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = ctx_arg(vm, args, "InflateContext") else {
        return Zval::Null;
    };
    match with_ctx(&o, |c| c.status) {
        Some(s) => Zval::Long(s as i64),
        None => Zval::Null,
    }
}

fn inflate_get_read_len(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = ctx_arg(vm, args, "InflateContext") else {
        return Zval::Null;
    };
    match with_ctx(&o, |c| c.st.z.total_in) {
        Some(n) => Zval::Long(n as i64),
        None => Zval::Null,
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

fn gzopen(vm: &mut Vm, args: &mut CallArgs) -> Zval {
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

fn readgzfile(vm: &mut Vm, args: &mut CallArgs) -> Zval {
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

fn gzfile(vm: &mut Vm, args: &mut CallArgs) -> Zval {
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
fn zlib_get_coding_type(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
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
fn ob_gzhandler(vm: &mut Vm, args: &mut CallArgs) -> Zval {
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

pub static FUNCS: &[crate::builtins::signatures::Function] = &[
    php_function!("zlib", "zlib_encode" => zlib_encode_fn(
        php_param!(data: string),
        php_param!(encoding: int),
        php_param!(level: int = ("-1", crate::constexpr::CExpr::Lit(crate::zval::Zval::Long(-1))))
    ) -> (false|string)),
    php_function!("zlib", "zlib_decode" => zlib_decode_fn(
        php_param!(data: string),
        php_param!(max_length: int = php_default!(0))
    ) -> (false|string)),
    php_function!("zlib", gzdeflate(
        php_param!(data: string),
        php_param!(level: int = ("-1", crate::constexpr::CExpr::Lit(crate::zval::Zval::Long(-1)))),
        php_param!(encoding: int = php_constant_default!(ZLIB_ENCODING_RAW))
    ) -> (false|string)),
    php_function!("zlib", gzencode(
        php_param!(data: string),
        php_param!(level: int = ("-1", crate::constexpr::CExpr::Lit(crate::zval::Zval::Long(-1)))),
        php_param!(encoding: int = php_constant_default!(ZLIB_ENCODING_GZIP))
    ) -> (false|string)),
    php_function!("zlib", gzcompress(
        php_param!(data: string),
        php_param!(level: int = ("-1", crate::constexpr::CExpr::Lit(crate::zval::Zval::Long(-1)))),
        php_param!(encoding: int = php_constant_default!(ZLIB_ENCODING_DEFLATE))
    ) -> (false|string)),
    php_function!("zlib", gzinflate(
        php_param!(data: string),
        php_param!(max_length: int = php_default!(0))
    ) -> (false|string)),
    php_function!("zlib", gzdecode(
        php_param!(data: string),
        php_param!(max_length: int = php_default!(0))
    ) -> (false|string)),
    php_function!("zlib", gzuncompress(
        php_param!(data: string),
        php_param!(max_length: int = php_default!(0))
    ) -> (false|string)),
    php_function!("zlib", inflate_init(
        php_param!(encoding: int),
        php_param!(options: (array|object) = ("[]", crate::constexpr::CExpr::Lit(crate::builtins::signatures::empty_array_default())))
    ) -> [crate::types::TypeDecl { mask: 2, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"InflateContext"))] }]),
    php_function!("zlib", inflate_add(
        php_param!(context: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"InflateContext"))] }]),
        php_param!(data: string),
        php_param!(flush_mode: int = php_constant_default!(ZLIB_SYNC_FLUSH))
    ) -> (false|string)),
    php_function!("zlib", inflate_get_status(
        php_param!(context: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"InflateContext"))] }])
    ) -> int),
    php_function!("zlib", inflate_get_read_len(
        php_param!(context: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"InflateContext"))] }])
    ) -> int),
    php_function!("zlib", deflate_init(
        php_param!(encoding: int),
        php_param!(options: (array|object) = ("[]", crate::constexpr::CExpr::Lit(crate::builtins::signatures::empty_array_default())))
    ) -> [crate::types::TypeDecl { mask: 2, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"DeflateContext"))] }]),
    php_function!("zlib", deflate_add(
        php_param!(context: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"DeflateContext"))] }]),
        php_param!(data: string),
        php_param!(flush_mode: int = php_constant_default!(ZLIB_SYNC_FLUSH))
    ) -> (false|string)),
    php_function!("zlib", gzopen(
        php_param!(filename: string),
        php_param!(mode: string),
        php_param!(use_include_path: bool = php_default!(false))
    ) -> none),
    php_function!("zlib", gzfile(
        php_param!(filename: string),
        php_param!(use_include_path: bool = php_default!(false))
    ) -> (false|array)),
    php_function!("zlib", readgzfile(
        php_param!(filename: string),
        php_param!(use_include_path: bool = php_default!(false))
    ) -> (false|int)),
    php_function!("zlib", zlib_get_coding_type() -> (false|string)),
    php_function!("zlib", ob_gzhandler(php_param!(data: string), php_param!(flags: int)) -> (false|string)),
    // every gz* handle function is the f* one under another name
    crate::builtins::signatures::Function {
        name: "gzread",
        module: "zlib",
        handler: super::streams::fread,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"stream"),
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
                    name: crate::zval::ZStr::from_slice(b"length"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(34)),
            flags: 4096,
            required: Some(2),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "gzwrite",
        module: "zlib",
        handler: super::streams::fwrite,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"stream"),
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
        name: "gzputs",
        module: "zlib",
        handler: super::streams::fwrite,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"stream"),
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
        name: "gzgets",
        module: "zlib",
        handler: super::streams::fgets,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"stream"),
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
            return_type: Some(crate::types::TypeDecl::simple(34)),
            flags: 4096,
            required: Some(1),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "gzgetc",
        module: "zlib",
        handler: super::streams::fgetc,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![crate::func::ParamInfo {
                name: crate::zval::ZStr::from_slice(b"stream"),
                ty: None,
                by_ref: false,
                variadic: false,
                default: None,
                default_text: None,
                attrs: vec![],
                promoted: 0,
                prefer_ref: false,
            }],
            return_type: Some(crate::types::TypeDecl::simple(34)),
            flags: 4096,
            required: Some(1),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "gzpassthru",
        module: "zlib",
        handler: super::fs::fpassthru,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![crate::func::ParamInfo {
                name: crate::zval::ZStr::from_slice(b"stream"),
                ty: None,
                by_ref: false,
                variadic: false,
                default: None,
                default_text: None,
                attrs: vec![],
                promoted: 0,
                prefer_ref: false,
            }],
            return_type: Some(crate::types::TypeDecl::simple(8)),
            flags: 4096,
            required: Some(1),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "gzeof",
        module: "zlib",
        handler: super::streams::feof,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![crate::func::ParamInfo {
                name: crate::zval::ZStr::from_slice(b"stream"),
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
        name: "gzseek",
        module: "zlib",
        handler: super::streams::fseek,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"stream"),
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
                    name: crate::zval::ZStr::from_slice(b"offset"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"whence"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Const {
                        name: crate::zval::ZStr::from_slice(b"SEEK_SET"),
                        fallback: None,
                        line: 1,
                    }),
                    default_text: Some("SEEK_SET".to_owned()),
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(8)),
            flags: 4096,
            required: Some(2),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "gztell",
        module: "zlib",
        handler: super::streams::ftell,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![crate::func::ParamInfo {
                name: crate::zval::ZStr::from_slice(b"stream"),
                ty: None,
                by_ref: false,
                variadic: false,
                default: None,
                default_text: None,
                attrs: vec![],
                promoted: 0,
                prefer_ref: false,
            }],
            return_type: Some(crate::types::TypeDecl::simple(10)),
            flags: 4096,
            required: Some(1),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "gzrewind",
        module: "zlib",
        handler: super::streams::rewind,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![crate::func::ParamInfo {
                name: crate::zval::ZStr::from_slice(b"stream"),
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
        name: "gzclose",
        module: "zlib",
        handler: super::streams::fclose,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![crate::func::ParamInfo {
                name: crate::zval::ZStr::from_slice(b"stream"),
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

// Owns native handles/scalars only; no collectable PHP references.
crate::native_leaf!(
    Ctx,
    Ctx {
        st: _,
        status: _,
        pending_dict: _
    }
);

// The encoder and its reset parameters own only Rust codec data.
crate::native_leaf!(
    DeflateCtx,
    DeflateCtx {
        encoder: _,
        reset: _
    }
);
