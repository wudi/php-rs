//! Incremental `compress.zstd://` and `compress.brotli://` stream wrappers.
//!
//! The inner path is opened first, then compressed or decompressed on the
//! fly, matching the PECL stream ops.

use crate::builtins::streams::{self, Opened};
use crate::resource::{Stream, StreamData};
use crate::vm::Vm;
use crate::zval::Zval;
#[cfg(feature = "ext-brotli")]
use brotli::BrotliResult;
#[cfg(feature = "ext-zstd")]
use std::collections::VecDeque;

use super::common::allow_bytes;

#[cfg(feature = "ext-zstd")]
use zstd::stream::raw::{InBuffer, OutBuffer};
#[cfg(feature = "ext-zstd")]
use zstd::zstd_safe::{CCtx, DCtx};

#[cfg(feature = "ext-zstd")]
const IN_CHUNK: usize = 32 * 1024;
#[cfg(feature = "ext-zstd")]
const OUT_CHUNK: usize = 16 * 1024;

#[derive(Clone, Copy)]
pub(super) enum Codec {
    #[cfg(feature = "ext-zstd")]
    Zstd,
    #[cfg(feature = "ext-brotli")]
    Brotli,
}

impl Codec {
    fn prefix(self) -> &'static [u8] {
        match self {
            #[cfg(feature = "ext-zstd")]
            Self::Zstd => b"compress.zstd://",
            #[cfg(feature = "ext-brotli")]
            Self::Brotli => b"compress.brotli://",
        }
    }

    fn wrapper(self) -> &'static str {
        match self {
            #[cfg(feature = "ext-zstd")]
            Self::Zstd => "ZSTD",
            #[cfg(feature = "ext-brotli")]
            Self::Brotli => "Brotli",
        }
    }

    fn stream_type(self) -> &'static str {
        match self {
            #[cfg(feature = "ext-zstd")]
            Self::Zstd => "ZSTD",
            #[cfg(feature = "ext-brotli")]
            Self::Brotli => "BROTLI",
        }
    }

    fn option_ns(self) -> &'static str {
        match self {
            #[cfg(feature = "ext-zstd")]
            Self::Zstd => "zstd",
            #[cfg(feature = "ext-brotli")]
            Self::Brotli => "brotli",
        }
    }

    fn default_level(self) -> i64 {
        match self {
            #[cfg(feature = "ext-zstd")]
            Self::Zstd => 3,
            #[cfg(feature = "ext-brotli")]
            Self::Brotli => 11,
        }
    }
}

fn context_level(ctx: &Option<Zval>, codec: Codec) -> i64 {
    ctx.as_ref()
        .and_then(|c| crate::builtins::context::get_option_deref(c, codec.option_ns(), "level"))
        .map(|v| crate::vm::ops::to_long(&v))
        .unwrap_or_else(|| codec.default_level())
}

fn context_dict(ctx: &Option<Zval>, codec: Codec) -> Option<Vec<u8>> {
    ctx.as_ref()
        .and_then(|c| crate::builtins::context::get_option_deref(c, codec.option_ns(), "dict"))
        .map(|v| match v {
            Zval::Str(s) => s.to_vec(),
            other => crate::vm::ops::to_long(&other).to_string().into_bytes(),
        })
}

enum Encoder {
    #[cfg(feature = "ext-zstd")]
    Zstd(CCtx<'static>),
    #[cfg(feature = "ext-brotli")]
    Brotli(super::brotli_codec::Encoder),
}

enum Decoder {
    #[cfg(feature = "ext-zstd")]
    Zstd(ZstdReader),
    #[cfg(feature = "ext-brotli")]
    Brotli(BrotliReader),
}

/// One open `compress.zstd` / `compress.brotli` handle.
pub struct CompHandle {
    writable: bool,
    inner: Stream,
    encoder: Option<Encoder>,
    decoder: Option<Decoder>,
    finished: bool,
}

impl CompHandle {
    fn new(
        codec: Codec,
        writable: bool,
        inner: Stream,
        level: i64,
        dict: Option<Vec<u8>>,
    ) -> Option<Self> {
        let (encoder, decoder) = if writable {
            (Some(make_encoder(codec, level, dict.as_deref())?), None)
        } else {
            (None, Some(make_decoder(codec, dict.as_deref())?))
        };
        Some(Self {
            writable,
            inner,
            encoder,
            decoder,
            finished: false,
        })
    }

    #[cfg(feature = "ext-brotli")]
    pub(crate) fn is_brotli_reader(&self) -> bool {
        matches!(self.decoder, Some(Decoder::Brotli(_)))
    }

    pub fn eof(&self) -> bool {
        #[cfg(feature = "ext-zstd")]
        if let Some(Decoder::Zstd(reader)) = &self.decoder {
            return reader.eof && reader.pending.is_empty();
        }
        false
    }

    pub fn read(&mut self, n: usize, vm: &mut Vm) -> Option<Vec<u8>> {
        match &mut self.decoder {
            #[cfg(feature = "ext-zstd")]
            Some(Decoder::Zstd(reader)) => reader.read(&mut self.inner, n, vm),
            #[cfg(feature = "ext-brotli")]
            Some(Decoder::Brotli(reader)) => reader.read(&mut self.inner, n, vm),
            None => Some(Vec::new()),
        }
    }

    pub fn write(&mut self, data: &[u8], vm: &mut Vm) -> Option<usize> {
        if !self.writable {
            return None;
        }
        let packed = encode_chunk(self.encoder.as_mut().unwrap(), data, false).ok()?;
        if !packed.is_empty() && self.inner.write(&packed, vm).is_none() {
            return None;
        }
        Some(data.len())
    }

    pub fn flush(&mut self, vm: &mut Vm) -> bool {
        if !self.writable {
            return true;
        }
        let Ok(packed) = encode_chunk(self.encoder.as_mut().unwrap(), &[], true) else {
            return false;
        };
        if !packed.is_empty() && self.inner.write(&packed, vm).is_none() {
            return false;
        }
        self.inner.flush(vm)
    }

    pub fn finish(&mut self, vm: &mut Vm) {
        if self.finished {
            return;
        }
        self.finished = true;
        if self.writable {
            if let Ok(packed) = encode_chunk(self.encoder.as_mut().unwrap(), &[], true)
                && !packed.is_empty()
            {
                let _ = self.inner.write(&packed, vm);
            }
            if let Ok(packed) = encode_end(self.encoder.as_mut().unwrap())
                && !packed.is_empty()
            {
                let _ = self.inner.write(&packed, vm);
            }
            let _ = self.inner.flush(vm);
        }
    }
}

#[cfg(feature = "ext-zstd")]
fn zstd_encoder(level: i32, dict: Option<&[u8]>) -> Option<CCtx<'static>> {
    let mut context = CCtx::create();
    context
        .reset(zstd::zstd_safe::ResetDirective::SessionAndParameters)
        .ok()?;
    context
        .set_parameter(zstd::zstd_safe::CParameter::CompressionLevel(level))
        .ok()?;
    if let Some(dict) = dict {
        context.load_dictionary(dict).ok()?;
    } else {
        context.disable_dictionary().ok()?;
    }
    Some(context)
}

#[cfg(feature = "ext-zstd")]
fn zstd_decoder(dict: Option<&[u8]>) -> Option<DCtx<'static>> {
    let mut context = DCtx::create();
    if let Some(dict) = dict {
        context.load_dictionary(dict).ok()?;
    }
    Some(context)
}

fn make_encoder(codec: Codec, level: i64, dict: Option<&[u8]>) -> Option<Encoder> {
    match codec {
        #[cfg(feature = "ext-zstd")]
        Codec::Zstd => Some(Encoder::Zstd(zstd_encoder(level as i32, dict)?)),
        #[cfg(feature = "ext-brotli")]
        Codec::Brotli => Some(Encoder::Brotli(super::brotli_codec::Encoder::new(
            level, 0, dict,
        )?)),
    }
}

fn make_decoder(codec: Codec, dict: Option<&[u8]>) -> Option<Decoder> {
    match codec {
        #[cfg(feature = "ext-zstd")]
        Codec::Zstd => Some(Decoder::Zstd(ZstdReader {
            decoder: zstd_decoder(dict)?,
            pending: VecDeque::new(),
            leftover: Vec::new(),
            eof: false,
        })),
        #[cfg(feature = "ext-brotli")]
        Codec::Brotli => Some(Decoder::Brotli(BrotliReader {
            decoder: super::brotli_codec::Decoder::new(dict)?,
            input: Vec::new(),
            offset: 0,
            result: BrotliResult::NeedsMoreInput,
        })),
    }
}

fn encode_chunk(encoder: &mut Encoder, input: &[u8], flush: bool) -> Result<Vec<u8>, ()> {
    match encoder {
        #[cfg(feature = "ext-zstd")]
        Encoder::Zstd(encoder) => zstd_encode(encoder, input, flush, false),
        #[cfg(feature = "ext-brotli")]
        Encoder::Brotli(state) => state.compress(input, if flush { 1 } else { 0 }).ok_or(()),
    }
}

fn encode_end(encoder: &mut Encoder) -> Result<Vec<u8>, ()> {
    match encoder {
        #[cfg(feature = "ext-zstd")]
        Encoder::Zstd(encoder) => zstd_encode(encoder, &[], true, true),
        #[cfg(feature = "ext-brotli")]
        Encoder::Brotli(state) => state.compress(&[], 2).ok_or(()),
    }
}

#[cfg(feature = "ext-zstd")]
fn zstd_encode(
    encoder: &mut CCtx<'static>,
    input: &[u8],
    flush: bool,
    end: bool,
) -> Result<Vec<u8>, ()> {
    let mut in_buf = InBuffer::around(input);
    let mut out = Vec::new();
    let mut chunk = vec![0u8; OUT_CHUNK];
    let op = if end {
        zstd::zstd_safe::zstd_sys::ZSTD_EndDirective::ZSTD_e_end
    } else if flush {
        zstd::zstd_safe::zstd_sys::ZSTD_EndDirective::ZSTD_e_flush
    } else {
        zstd::zstd_safe::zstd_sys::ZSTD_EndDirective::ZSTD_e_continue
    };
    loop {
        let mut output = OutBuffer::around(&mut chunk);
        let remaining = encoder
            .compress_stream2(&mut output, &mut in_buf, op)
            .map_err(|_| ())?;
        let written = output.pos();
        if written > 0 {
            if !allow_bytes(out.len() + written) {
                return Err(());
            }
            out.extend_from_slice(&chunk[..written]);
        }
        if in_buf.pos() == input.len() && remaining == 0 {
            break;
        }
        if written == 0 && remaining == 0 {
            break;
        }
    }
    Ok(out)
}

#[cfg(feature = "ext-zstd")]
struct ZstdReader {
    decoder: DCtx<'static>,
    pending: VecDeque<u8>,
    leftover: Vec<u8>,
    eof: bool,
}

#[cfg(feature = "ext-zstd")]
impl ZstdReader {
    fn read(&mut self, inner: &mut Stream, n: usize, vm: &mut Vm) -> Option<Vec<u8>> {
        while self.pending.len() < n && !self.eof {
            let input = if self.leftover.is_empty() {
                inner.read_some(IN_CHUNK, vm)?
            } else {
                std::mem::take(&mut self.leftover)
            };
            self.eof = input.is_empty();
            let consumed = self.decode_chunk(&input).ok()?;
            if consumed < input.len() {
                self.leftover = input[consumed..].to_vec();
            }
        }
        Some(self.pending.drain(..n.min(self.pending.len())).collect())
    }

    fn decode_chunk(&mut self, input: &[u8]) -> Result<usize, ()> {
        let mut in_buf = InBuffer::around(input);
        let mut chunk = vec![0u8; OUT_CHUNK];
        loop {
            let mut output = OutBuffer::around(&mut chunk);
            self.decoder
                .decompress_stream(&mut output, &mut in_buf)
                .map_err(|_| ())?;
            let written = output.pos();
            if written > 0 {
                if !allow_bytes(self.pending.len() + written) {
                    return Err(());
                }
                self.pending.extend(&chunk[..written]);
            }
            if written < OUT_CHUNK && (in_buf.pos() == input.len() || written == 0) {
                break;
            }
            if written == 0 {
                break;
            }
        }
        Ok(in_buf.pos())
    }
}

#[cfg(feature = "ext-brotli")]
struct BrotliReader {
    decoder: super::brotli_codec::Decoder,
    input: Vec<u8>,
    offset: usize,
    result: BrotliResult,
}

#[cfg(feature = "ext-brotli")]
impl BrotliReader {
    fn read(&mut self, inner: &mut Stream, n: usize, vm: &mut Vm) -> Option<Vec<u8>> {
        // PECL returns only complete output buffers or the final partial one.
        // A truncated stream discards the unfinished read, even if it produced bytes.
        if matches!(
            self.result,
            BrotliResult::ResultSuccess | BrotliResult::ResultFailure
        ) {
            return Some(Vec::new());
        }
        if !allow_bytes(n) {
            return None;
        }
        let mut out = vec![0; n];
        let mut written = 0;
        let mut started = false;
        loop {
            if matches!(self.result, BrotliResult::NeedsMoreInput) {
                self.input = inner.read_some(1 << 19, vm)?;
                self.offset = 0;
                if self.input.is_empty() {
                    return started.then(Vec::new);
                }
            }
            started = true;
            self.result =
                self.decoder
                    .read_into(&self.input, &mut self.offset, &mut out, &mut written);
            match self.result {
                BrotliResult::NeedsMoreInput => continue,
                BrotliResult::ResultFailure => return Some(Vec::new()),
                BrotliResult::NeedsMoreOutput | BrotliResult::ResultSuccess => {
                    out.truncate(written);
                    return Some(out);
                }
            }
        }
    }
}

fn inner_path(path: &[u8], codec: Codec) -> &[u8] {
    let prefix = codec.prefix();
    if path.len() >= prefix.len() && path[..prefix.len()].eq_ignore_ascii_case(prefix) {
        &path[prefix.len()..]
    } else if path.len() >= codec.option_ns().len() + 3
        && path[..codec.option_ns().len()].eq_ignore_ascii_case(codec.option_ns().as_bytes())
        && path[codec.option_ns().len()..].starts_with(b"://")
    {
        &path[codec.option_ns().len() + 3..]
    } else {
        path
    }
}

fn nested_scheme(path: &[u8]) -> Option<&[u8]> {
    let colon = path.iter().position(|&c| c == b':')?;
    if colon == 0 || !path[colon..].starts_with(b"://") {
        return None;
    }
    Some(&path[..colon])
}

fn check_nested_open(vm: &mut Vm, inner: &[u8], writable: bool, fname: &str) -> bool {
    if let Some(scheme) = nested_scheme(inner) {
        let local = matches!(
            scheme.to_ascii_lowercase().as_slice(),
            b"file"
                | b"php"
                | b"phar"
                | b"glob"
                | b"data"
                | b"compress.zlib"
                | b"compress.bzip2"
                | b"compress.zstd"
                | b"compress.brotli"
                | b"zip"
        );
        if !local {
            if vm.sandbox.is_some() {
                let host = crate::sandbox::extract_url_host(inner);
                if !crate::sandbox::check_net(vm, &host) {
                    return false;
                }
            }
            if !vm.ini_on(b"allow_url_fopen") {
                vm.warn(format!(
                    "{fname}(): {}:// wrapper is disabled in the server configuration by allow_url_fopen=0",
                    String::from_utf8_lossy(scheme)
                ));
                return false;
            }
        }
    }
    if vm.sandbox.is_some() && !crate::sandbox::check_fs(vm, inner, writable) {
        return false;
    }
    if nested_scheme(inner).is_none() && crate::builtins::fs::check_open_basedir(vm, inner) {
        return false;
    }
    true
}

#[allow(
    clippy::too_many_arguments,
    reason = "mirrors the stream wrapper open signature"
)]
pub(crate) fn open(
    vm: &mut Vm,
    codec_name: &str,
    path: &[u8],
    mode: &[u8],
    readable: bool,
    writable: bool,
    fname: &str,
    ctx: &Option<Zval>,
) -> Option<Opened> {
    let codec = match codec_name {
        #[cfg(feature = "ext-zstd")]
        "zstd" => Codec::Zstd,
        #[cfg(feature = "ext-brotli")]
        "brotli" => Codec::Brotli,
        _ => return None,
    };
    let inner = inner_path(path, codec);
    if !check_nested_open(vm, inner, writable, fname) {
        let inner_shown = String::from_utf8_lossy(inner);
        let shown = String::from_utf8_lossy(path);
        vm.warn(format!(
            "{fname}({inner_shown}): Failed to open stream: no suitable wrapper could be found"
        ));
        vm.warn(format!(
            "{fname}({shown}): Failed to open stream: operation failed"
        ));
        return None;
    }
    let inner_opened = streams::open_wrapper_as(vm, inner, mode, readable, writable, fname, ctx)?;
    crate::resource::burn_resource_id(vm);
    let inner_stream = inner_opened.into_stream(vm, inner, readable, writable, fname);
    let handle = CompHandle::new(
        codec,
        writable,
        inner_stream,
        context_level(ctx, codec),
        context_dict(ctx, codec),
    )?;
    let mut opened = Opened::new(
        StreamData::Comp(Box::new(handle)),
        Some(codec.wrapper()),
        codec.stream_type(),
        mode,
    );
    opened.context = ctx.clone();
    opened.read_only = readable && !writable;
    Some(opened)
}

pub(crate) fn close_write(vm: &mut Vm, stream: &mut Stream) {
    if let StreamData::Comp(handle) = &mut stream.data {
        handle.finish(vm);
    }
}
