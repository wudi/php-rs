//! Wire-compatible PHP value encoding/decoding, 32-bit flags, compression (FastLZ & Zlib),
//! and serializers (PHP, JSON, JSON_ARRAY, MsgPack via `rmp`, igbinary v2).

use std::collections::HashMap;
use std::io::{Cursor, Read, Write};

use flate2::Compression;
use flate2::read::ZlibDecoder;
use flate2::write::ZlibEncoder;

use crate::array::{ArrayHandle, Key, ZArray};
use crate::builtins::{json, serialize};
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

use super::options::{CompressionType, Options, ResultCode, Serializer};

/// `php-memcached` 32-bit flags layout.
pub const MEMC_VAL_TYPE_MASK: u32 = 0xf;
pub const MEMC_VAL_IS_STRING: u32 = 0;
pub const MEMC_VAL_IS_LONG: u32 = 1;
pub const MEMC_VAL_IS_DOUBLE: u32 = 2;
pub const MEMC_VAL_IS_BOOL: u32 = 3;
pub const MEMC_VAL_IS_SERIALIZED: u32 = 4;
pub const MEMC_VAL_IS_IGBINARY: u32 = 5;
pub const MEMC_VAL_IS_JSON: u32 = 6;
pub const MEMC_VAL_IS_MSGPACK: u32 = 7;

pub const MEMC_VAL_COMPRESSED: u32 = 1 << 4;
pub const MEMC_VAL_COMPRESSION_ZLIB: u32 = 1 << 5;
pub const MEMC_VAL_COMPRESSION_FASTLZ: u32 = 1 << 6;

/// Encode a PHP `Zval` into `(payload_bytes, flags)` using `php-memcached` wire format.
pub fn encode_value(vm: &mut Vm, val: &Zval, opts: &Options) -> Result<(Vec<u8>, u32), ResultCode> {
    let val = val.deref();
    let (raw, mut flags, compressible) = match &val {
        Zval::Str(s) => (s.as_bytes().to_vec(), MEMC_VAL_IS_STRING, true),
        Zval::Long(n) => (n.to_string().into_bytes(), MEMC_VAL_IS_LONG, false),
        Zval::Double(f) => (
            format_php_double(*f).into_bytes(),
            MEMC_VAL_IS_DOUBLE,
            false,
        ),
        Zval::Bool(b) => (
            if *b { b"1".to_vec() } else { Vec::new() },
            MEMC_VAL_IS_BOOL,
            false,
        ),
        _ => match opts.serializer {
            Serializer::Php => {
                let s = serialize::serialize_value(vm, &val).ok_or(ResultCode::PayloadFailure)?;
                (s.as_bytes().to_vec(), MEMC_VAL_IS_SERIALIZED, true)
            }
            Serializer::Json | Serializer::JsonArray => {
                let bytes = json::encode_value(vm, &val, 0).ok_or(ResultCode::PayloadFailure)?;
                (bytes, MEMC_VAL_IS_JSON, true)
            }
            Serializer::Msgpack => {
                let bytes = msgpack_encode(&val)?;
                (bytes, MEMC_VAL_IS_MSGPACK, true)
            }
            Serializer::Igbinary => {
                let bytes = igbinary_encode(&val)?;
                (bytes, MEMC_VAL_IS_IGBINARY, true)
            }
        },
    };

    let payload = if opts.compression
        && compressible
        && opts.compression_threshold > 0
        && raw.len() >= opts.compression_threshold
    {
        if let Some((compressed, comp_flag)) = compress_payload(&raw, opts) {
            flags |= MEMC_VAL_COMPRESSED | comp_flag;
            compressed
        } else {
            raw
        }
    } else {
        raw
    };

    if opts.item_size_limit > 0 && payload.len() > opts.item_size_limit {
        return Err(ResultCode::E2Big);
    }

    flags |= (opts.user_flags & 0xffff) << 16;
    Ok((payload, flags))
}

/// Decode a raw memcached item `(payload, flags)` back into a PHP `Zval`.
pub fn decode_value(
    vm: &mut Vm,
    payload: &[u8],
    flags: u32,
    opts: &Options,
) -> Result<Zval, ResultCode> {
    let owned;
    let data = if (flags & MEMC_VAL_COMPRESSED) != 0 {
        owned = decompress_payload(payload, flags)?;
        owned.as_slice()
    } else {
        payload
    };

    match flags & MEMC_VAL_TYPE_MASK {
        MEMC_VAL_IS_STRING => Ok(Zval::Str(ZStr::from(data))),
        MEMC_VAL_IS_LONG => {
            let s = std::str::from_utf8(data).map_err(|_| ResultCode::PayloadFailure)?;
            let n = s.trim().parse::<i64>().unwrap_or(0);
            Ok(Zval::Long(n))
        }
        MEMC_VAL_IS_DOUBLE => {
            let s = std::str::from_utf8(data).map_err(|_| ResultCode::PayloadFailure)?;
            let f = s.trim().parse::<f64>().unwrap_or(0.0);
            Ok(Zval::Double(f))
        }
        MEMC_VAL_IS_BOOL => Ok(Zval::Bool(data == b"1")),
        MEMC_VAL_IS_SERIALIZED => {
            let val = serialize::unserialize_with_options(vm, data, None, "unserialize");
            if matches!(val, Zval::Bool(false)) && data != b"b:0;" {
                Err(ResultCode::PayloadFailure)
            } else {
                Ok(val)
            }
        }
        MEMC_VAL_IS_JSON => {
            let assoc = opts.serializer == Serializer::JsonArray;
            let json_opts = if assoc { 1 } else { 0 };
            json::decode(vm, data, json_opts, 512, true).map_err(|_| ResultCode::PayloadFailure)
        }
        MEMC_VAL_IS_MSGPACK => msgpack_decode(data),
        MEMC_VAL_IS_IGBINARY => igbinary_decode(data),
        _ => Err(ResultCode::PayloadFailure),
    }
}

fn format_php_double(f: f64) -> String {
    if f.is_nan() {
        "NAN".to_string()
    } else if f.is_infinite() {
        if f.is_sign_negative() {
            "-INF".to_string()
        } else {
            "INF".to_string()
        }
    } else {
        format!("{f:.14}")
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_string()
    }
}

fn compress_payload(raw: &[u8], opts: &Options) -> Option<(Vec<u8>, u32)> {
    let orig_len = u32::try_from(raw.len()).ok()?;
    let (compressed, flag) = match opts.compression_type {
        CompressionType::Fastlz => {
            let mut state = fastlz_rs::CompressState::new_boxed();
            let c = state
                .compress_to_vec(raw, fastlz_rs::CompressionLevel::Default)
                .ok()?;
            (c, MEMC_VAL_COMPRESSION_FASTLZ)
        }
        CompressionType::Zlib => {
            let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
            enc.write_all(raw).ok()?;
            let c = enc.finish().ok()?;
            (c, MEMC_VAL_COMPRESSION_ZLIB)
        }
    };

    let total_len = compressed.len() + 4;
    if (raw.len() as f64) <= (total_len as f64) * opts.compression_factor {
        return None;
    }

    let mut out = Vec::with_capacity(total_len);
    out.extend_from_slice(&orig_len.to_le_bytes());
    out.extend_from_slice(&compressed);
    Some((out, flag))
}

fn decompress_payload(payload: &[u8], flags: u32) -> Result<Vec<u8>, ResultCode> {
    if payload.len() < 4 {
        return Err(ResultCode::PayloadFailure);
    }
    let expected_len =
        u32::from_le_bytes([payload[0], payload[1], payload[2], payload[3]]) as usize;
    // Guard against bogus header sizes (> 256 MiB).
    if expected_len > 256 * 1024 * 1024 {
        return Err(ResultCode::PayloadFailure);
    }
    let body = &payload[4..];

    let is_fastlz = (flags & MEMC_VAL_COMPRESSION_FASTLZ) != 0;
    let is_zlib = (flags & MEMC_VAL_COMPRESSION_ZLIB) != 0;

    if is_fastlz {
        let mut out = vec![0u8; expected_len];
        let written =
            fastlz_rs::decompress_to_buf(body, &mut out).map_err(|_| ResultCode::PayloadFailure)?;
        out.truncate(written);
        Ok(out)
    } else if is_zlib {
        let mut dec = ZlibDecoder::new(body);
        let mut out = Vec::with_capacity(expected_len);
        dec.read_to_end(&mut out)
            .map_err(|_| ResultCode::PayloadFailure)?;
        Ok(out)
    } else {
        // Legacy php-memcached without explicit compression algorithm bit: try zlib then fastlz.
        let mut dec = ZlibDecoder::new(body);
        let mut out = Vec::with_capacity(expected_len);
        if dec.read_to_end(&mut out).is_ok() {
            return Ok(out);
        }
        let mut out = vec![0u8; expected_len];
        let written =
            fastlz_rs::decompress_to_buf(body, &mut out).map_err(|_| ResultCode::PayloadFailure)?;
        out.truncate(written);
        Ok(out)
    }
}

// ---------------------------------------------------------------------------
// MessagePack serializer via `rmp`
// ---------------------------------------------------------------------------

fn msgpack_encode(val: &Zval) -> Result<Vec<u8>, ResultCode> {
    let mut buf = Vec::new();
    msgpack_write_val(val, &mut buf, 0)?;
    Ok(buf)
}

fn msgpack_write_val(val: &Zval, buf: &mut Vec<u8>, depth: usize) -> Result<(), ResultCode> {
    if depth > 256 {
        return Err(ResultCode::PayloadFailure);
    }
    let val = val.deref();
    match val {
        Zval::Null | Zval::Undef => {
            rmp::encode::write_nil(buf).map_err(|_| ResultCode::PayloadFailure)
        }
        Zval::Bool(b) => rmp::encode::write_bool(buf, b).map_err(|_| ResultCode::PayloadFailure),
        Zval::Long(n) => {
            rmp::encode::write_sint(buf, n).map_err(|_| ResultCode::PayloadFailure)?;
            Ok(())
        }
        Zval::Double(f) => rmp::encode::write_f64(buf, f).map_err(|_| ResultCode::PayloadFailure),
        Zval::Str(s) => {
            let bytes = s.as_bytes();
            if let Ok(text) = std::str::from_utf8(bytes) {
                rmp::encode::write_str(buf, text).map_err(|_| ResultCode::PayloadFailure)
            } else {
                rmp::encode::write_bin(buf, bytes).map_err(|_| ResultCode::PayloadFailure)
            }
        }
        Zval::Arr(arr) => {
            let is_list = arr
                .iter()
                .enumerate()
                .all(|(i, (k, _))| matches!(&*k, Key::Int(ki) if *ki == i as i64));
            if is_list {
                rmp::encode::write_array_len(buf, arr.len() as u32)
                    .map_err(|_| ResultCode::PayloadFailure)?;
                for (_, v) in arr.iter() {
                    msgpack_write_val(&v, buf, depth + 1)?;
                }
            } else {
                rmp::encode::write_map_len(buf, arr.len() as u32)
                    .map_err(|_| ResultCode::PayloadFailure)?;
                for (k, v) in arr.iter() {
                    match &*k {
                        Key::Int(ki) => {
                            rmp::encode::write_sint(buf, *ki)
                                .map_err(|_| ResultCode::PayloadFailure)?;
                        }
                        Key::Str(ks) => {
                            let kb = ks.as_bytes();
                            if let Ok(text) = std::str::from_utf8(kb) {
                                rmp::encode::write_str(buf, text)
                                    .map_err(|_| ResultCode::PayloadFailure)?;
                            } else {
                                rmp::encode::write_bin(buf, kb)
                                    .map_err(|_| ResultCode::PayloadFailure)?;
                            }
                        }
                    }
                    msgpack_write_val(&v, buf, depth + 1)?;
                }
            }
            Ok(())
        }
        _ => Err(ResultCode::PayloadFailure),
    }
}

fn msgpack_decode(data: &[u8]) -> Result<Zval, ResultCode> {
    let mut cursor = Cursor::new(data);
    msgpack_read_val(&mut cursor, 0)
}

fn msgpack_read_val(rd: &mut Cursor<&[u8]>, depth: usize) -> Result<Zval, ResultCode> {
    if depth > 256 {
        return Err(ResultCode::PayloadFailure);
    }
    let marker = rmp::decode::read_marker(rd).map_err(|_| ResultCode::PayloadFailure)?;
    match marker {
        rmp::Marker::Null => Ok(Zval::Null),
        rmp::Marker::True => Ok(Zval::Bool(true)),
        rmp::Marker::False => Ok(Zval::Bool(false)),
        rmp::Marker::FixPos(v) => Ok(Zval::Long(i64::from(v))),
        rmp::Marker::FixNeg(v) => Ok(Zval::Long(i64::from(v))),
        rmp::Marker::U8 => Ok(Zval::Long(i64::from(read_be_u8(rd)?))),
        rmp::Marker::U16 => Ok(Zval::Long(i64::from(read_be_u16(rd)?))),
        rmp::Marker::U32 => Ok(Zval::Long(i64::from(read_be_u32(rd)?))),
        rmp::Marker::U64 => Ok(Zval::Long(read_be_u64(rd)? as i64)),
        rmp::Marker::I8 => Ok(Zval::Long(i64::from(read_be_u8(rd)? as i8))),
        rmp::Marker::I16 => Ok(Zval::Long(i64::from(read_be_u16(rd)? as i16))),
        rmp::Marker::I32 => Ok(Zval::Long(i64::from(read_be_u32(rd)? as i32))),
        rmp::Marker::I64 => Ok(Zval::Long(read_be_u64(rd)? as i64)),
        rmp::Marker::F32 => Ok(Zval::Double(f64::from(f32::from_bits(read_be_u32(rd)?)))),
        rmp::Marker::F64 => Ok(Zval::Double(f64::from_bits(read_be_u64(rd)?))),
        rmp::Marker::FixStr(len) => read_msgpack_bytes(rd, usize::from(len)),
        rmp::Marker::Str8 | rmp::Marker::Bin8 => {
            let len = read_be_u8(rd)?;
            read_msgpack_bytes(rd, usize::from(len))
        }
        rmp::Marker::Str16 | rmp::Marker::Bin16 => {
            let len = read_be_u16(rd)?;
            read_msgpack_bytes(rd, usize::from(len))
        }
        rmp::Marker::Str32 | rmp::Marker::Bin32 => {
            let len = read_be_u32(rd)?;
            read_msgpack_bytes(rd, len as usize)
        }
        rmp::Marker::FixArray(len) => read_msgpack_array(rd, usize::from(len), depth),
        rmp::Marker::Array16 => {
            let len = read_be_u16(rd)?;
            read_msgpack_array(rd, usize::from(len), depth)
        }
        rmp::Marker::Array32 => {
            let len = read_be_u32(rd)?;
            read_msgpack_array(rd, len as usize, depth)
        }
        rmp::Marker::FixMap(len) => read_msgpack_map(rd, usize::from(len), depth),
        rmp::Marker::Map16 => {
            let len = read_be_u16(rd)?;
            read_msgpack_map(rd, usize::from(len), depth)
        }
        rmp::Marker::Map32 => {
            let len = read_be_u32(rd)?;
            read_msgpack_map(rd, len as usize, depth)
        }
        _ => Err(ResultCode::PayloadFailure),
    }
}

fn read_be_u8(rd: &mut Cursor<&[u8]>) -> Result<u8, ResultCode> {
    let mut b = [0u8; 1];
    rd.read_exact(&mut b)
        .map_err(|_| ResultCode::PayloadFailure)?;
    Ok(b[0])
}

fn read_be_u16(rd: &mut Cursor<&[u8]>) -> Result<u16, ResultCode> {
    let mut b = [0u8; 2];
    rd.read_exact(&mut b)
        .map_err(|_| ResultCode::PayloadFailure)?;
    Ok(u16::from_be_bytes(b))
}

fn read_be_u32(rd: &mut Cursor<&[u8]>) -> Result<u32, ResultCode> {
    let mut b = [0u8; 4];
    rd.read_exact(&mut b)
        .map_err(|_| ResultCode::PayloadFailure)?;
    Ok(u32::from_be_bytes(b))
}

fn read_be_u64(rd: &mut Cursor<&[u8]>) -> Result<u64, ResultCode> {
    let mut b = [0u8; 8];
    rd.read_exact(&mut b)
        .map_err(|_| ResultCode::PayloadFailure)?;
    Ok(u64::from_be_bytes(b))
}

fn read_msgpack_bytes(rd: &mut Cursor<&[u8]>, len: usize) -> Result<Zval, ResultCode> {
    let pos = rd.position() as usize;
    let slice = rd.get_ref();
    if len > slice.len().saturating_sub(pos) {
        return Err(ResultCode::PayloadFailure);
    }
    let bytes = &slice[pos..pos + len];
    rd.set_position((pos + len) as u64);
    Ok(Zval::Str(ZStr::from(bytes)))
}

fn read_msgpack_array(
    rd: &mut Cursor<&[u8]>,
    len: usize,
    depth: usize,
) -> Result<Zval, ResultCode> {
    let mut arr = ZArray::new();
    for _ in 0..len {
        let v = msgpack_read_val(rd, depth + 1)?;
        arr.push(v);
    }
    Ok(Zval::Arr(ArrayHandle::new(arr)))
}

fn read_msgpack_map(rd: &mut Cursor<&[u8]>, len: usize, depth: usize) -> Result<Zval, ResultCode> {
    let mut arr = ZArray::new();
    for _ in 0..len {
        let k = msgpack_read_val(rd, depth + 1)?;
        let v = msgpack_read_val(rd, depth + 1)?;
        match k {
            Zval::Long(i) => {
                arr.set(Key::Int(i), v);
            }
            Zval::Str(s) => {
                arr.set(Key::Str(s), v);
            }
            _ => return Err(ResultCode::PayloadFailure),
        }
    }
    Ok(Zval::Arr(ArrayHandle::new(arr)))
}

// ---------------------------------------------------------------------------
// igbinary v2 wire-compatible serializer/deserializer (pure Rust)
// ---------------------------------------------------------------------------

const IGBINARY_HEADER_V2: [u8; 4] = [0x00, 0x00, 0x00, 0x02];
const IGB_NULL: u8 = 0x00;
const IGB_BOOL_FALSE: u8 = 0x04;
const IGB_BOOL_TRUE: u8 = 0x05;
const IGB_LONG8P: u8 = 0x06;
const IGB_LONG8N: u8 = 0x07;
const IGB_LONG16P: u8 = 0x08;
const IGB_LONG16N: u8 = 0x09;
const IGB_LONG32P: u8 = 0x0a;
const IGB_LONG32N: u8 = 0x0b;
const IGB_DOUBLE: u8 = 0x0c;
const IGB_STRING_EMPTY: u8 = 0x0d;
const IGB_STRING_ID8: u8 = 0x0e;
const IGB_STRING_ID16: u8 = 0x0f;
const IGB_STRING_ID32: u8 = 0x10;
const IGB_STRING8: u8 = 0x11;
const IGB_STRING16: u8 = 0x12;
const IGB_STRING32: u8 = 0x13;
const IGB_ARRAY8: u8 = 0x14;
const IGB_ARRAY16: u8 = 0x15;
const IGB_ARRAY32: u8 = 0x16;
const IGB_LONG64P: u8 = 0x20;
const IGB_LONG64N: u8 = 0x21;

struct IgEncoder {
    buf: Vec<u8>,
    strings: HashMap<Vec<u8>, u32>,
}

impl IgEncoder {
    fn new() -> Self {
        let mut buf = Vec::with_capacity(64);
        buf.extend_from_slice(&IGBINARY_HEADER_V2);
        Self {
            buf,
            strings: HashMap::new(),
        }
    }

    fn write_int(&mut self, n: i64) {
        if n >= 0 {
            let v = n as u64;
            if v <= 0xff {
                self.buf.push(IGB_LONG8P);
                self.buf.push(v as u8);
            } else if v <= 0xffff {
                self.buf.push(IGB_LONG16P);
                self.buf.extend_from_slice(&(v as u16).to_be_bytes());
            } else if v <= 0xffff_ffff {
                self.buf.push(IGB_LONG32P);
                self.buf.extend_from_slice(&(v as u32).to_be_bytes());
            } else {
                self.buf.push(IGB_LONG64P);
                self.buf.extend_from_slice(&v.to_be_bytes());
            }
        } else {
            let v = n.unsigned_abs();
            if v <= 0xff {
                self.buf.push(IGB_LONG8N);
                self.buf.push(v as u8);
            } else if v <= 0xffff {
                self.buf.push(IGB_LONG16N);
                self.buf.extend_from_slice(&(v as u16).to_be_bytes());
            } else if v <= 0xffff_ffff {
                self.buf.push(IGB_LONG32N);
                self.buf.extend_from_slice(&(v as u32).to_be_bytes());
            } else {
                self.buf.push(IGB_LONG64N);
                self.buf.extend_from_slice(&v.to_be_bytes());
            }
        }
    }

    fn write_str(&mut self, bytes: &[u8]) {
        if bytes.is_empty() {
            self.buf.push(IGB_STRING_EMPTY);
            return;
        }
        if let Some(&id) = self.strings.get(bytes) {
            if id <= 0xff {
                self.buf.push(IGB_STRING_ID8);
                self.buf.push(id as u8);
            } else if id <= 0xffff {
                self.buf.push(IGB_STRING_ID16);
                self.buf.extend_from_slice(&(id as u16).to_be_bytes());
            } else {
                self.buf.push(IGB_STRING_ID32);
                self.buf.extend_from_slice(&id.to_be_bytes());
            }
            return;
        }
        let id = self.strings.len() as u32;
        self.strings.insert(bytes.to_vec(), id);
        let len = bytes.len();
        if len <= 0xff {
            self.buf.push(IGB_STRING8);
            self.buf.push(len as u8);
        } else if len <= 0xffff {
            self.buf.push(IGB_STRING16);
            self.buf.extend_from_slice(&(len as u16).to_be_bytes());
        } else {
            self.buf.push(IGB_STRING32);
            self.buf.extend_from_slice(&(len as u32).to_be_bytes());
        }
        self.buf.extend_from_slice(bytes);
    }

    fn write_val(&mut self, val: &Zval, depth: usize) -> Result<(), ResultCode> {
        if depth > 256 {
            return Err(ResultCode::PayloadFailure);
        }
        let val = val.deref();
        match val {
            Zval::Null | Zval::Undef => self.buf.push(IGB_NULL),
            Zval::Bool(false) => self.buf.push(IGB_BOOL_FALSE),
            Zval::Bool(true) => self.buf.push(IGB_BOOL_TRUE),
            Zval::Long(n) => self.write_int(n),
            Zval::Double(f) => {
                self.buf.push(IGB_DOUBLE);
                self.buf.extend_from_slice(&f.to_be_bytes());
            }
            Zval::Str(s) => self.write_str(s.as_bytes()),
            Zval::Arr(arr) => {
                let len = arr.len();
                if len <= 0xff {
                    self.buf.push(IGB_ARRAY8);
                    self.buf.push(len as u8);
                } else if len <= 0xffff {
                    self.buf.push(IGB_ARRAY16);
                    self.buf.extend_from_slice(&(len as u16).to_be_bytes());
                } else {
                    self.buf.push(IGB_ARRAY32);
                    self.buf.extend_from_slice(&(len as u32).to_be_bytes());
                }
                for (k, v) in arr.iter() {
                    match &*k {
                        Key::Int(ki) => self.write_int(*ki),
                        Key::Str(ks) => self.write_str(ks.as_bytes()),
                    }
                    self.write_val(&v, depth + 1)?;
                }
            }
            _ => return Err(ResultCode::PayloadFailure),
        }
        Ok(())
    }
}

fn igbinary_encode(val: &Zval) -> Result<Vec<u8>, ResultCode> {
    let mut enc = IgEncoder::new();
    enc.write_val(val, 0)?;
    Ok(enc.buf)
}

struct IgDecoder<'a> {
    data: &'a [u8],
    pos: usize,
    strings: Vec<Vec<u8>>,
}

impl<'a> IgDecoder<'a> {
    fn new(data: &'a [u8]) -> Result<Self, ResultCode> {
        if data.len() < 4 || data[..4] != IGBINARY_HEADER_V2 {
            return Err(ResultCode::PayloadFailure);
        }
        Ok(Self {
            data,
            pos: 4,
            strings: Vec::new(),
        })
    }

    fn read_u8(&mut self) -> Result<u8, ResultCode> {
        let b = *self.data.get(self.pos).ok_or(ResultCode::PayloadFailure)?;
        self.pos += 1;
        Ok(b)
    }

    fn read_exact(&mut self, n: usize) -> Result<&'a [u8], ResultCode> {
        if n > self.data.len().saturating_sub(self.pos) {
            return Err(ResultCode::PayloadFailure);
        }
        let s = &self.data[self.pos..self.pos + n];
        self.pos += n;
        Ok(s)
    }

    fn read_u16(&mut self) -> Result<u16, ResultCode> {
        let b = self.read_exact(2)?;
        Ok(u16::from_be_bytes([b[0], b[1]]))
    }

    fn read_u32(&mut self) -> Result<u32, ResultCode> {
        let b = self.read_exact(4)?;
        Ok(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn read_u64(&mut self) -> Result<u64, ResultCode> {
        let b = self.read_exact(8)?;
        Ok(u64::from_be_bytes([
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        ]))
    }

    fn read_val(&mut self, depth: usize) -> Result<Zval, ResultCode> {
        if depth > 256 {
            return Err(ResultCode::PayloadFailure);
        }
        let tag = self.read_u8()?;
        match tag {
            IGB_NULL => Ok(Zval::Null),
            IGB_BOOL_FALSE => Ok(Zval::Bool(false)),
            IGB_BOOL_TRUE => Ok(Zval::Bool(true)),
            IGB_LONG8P => Ok(Zval::Long(i64::from(self.read_u8()?))),
            IGB_LONG8N => Ok(Zval::Long(-i64::from(self.read_u8()?))),
            IGB_LONG16P => Ok(Zval::Long(i64::from(self.read_u16()?))),
            IGB_LONG16N => Ok(Zval::Long(-i64::from(self.read_u16()?))),
            IGB_LONG32P => Ok(Zval::Long(i64::from(self.read_u32()?))),
            IGB_LONG32N => Ok(Zval::Long(-i64::from(self.read_u32()?))),
            IGB_LONG64P => Ok(Zval::Long(self.read_u64()? as i64)),
            IGB_LONG64N => Ok(Zval::Long((self.read_u64()? as i64).wrapping_neg())),
            IGB_DOUBLE => {
                let bits = self.read_u64()?;
                Ok(Zval::Double(f64::from_bits(bits)))
            }
            IGB_STRING_EMPTY => Ok(Zval::Str(ZStr::from(b"".as_slice()))),
            IGB_STRING_ID8 => {
                let id = usize::from(self.read_u8()?);
                let s = self.strings.get(id).ok_or(ResultCode::PayloadFailure)?;
                Ok(Zval::Str(ZStr::from(s.as_slice())))
            }
            IGB_STRING_ID16 => {
                let id = usize::from(self.read_u16()?);
                let s = self.strings.get(id).ok_or(ResultCode::PayloadFailure)?;
                Ok(Zval::Str(ZStr::from(s.as_slice())))
            }
            IGB_STRING_ID32 => {
                let id = self.read_u32()? as usize;
                let s = self.strings.get(id).ok_or(ResultCode::PayloadFailure)?;
                Ok(Zval::Str(ZStr::from(s.as_slice())))
            }
            IGB_STRING8 => {
                let len = usize::from(self.read_u8()?);
                let bytes = self.read_exact(len)?.to_vec();
                self.strings.push(bytes.clone());
                Ok(Zval::Str(ZStr::from(bytes)))
            }
            IGB_STRING16 => {
                let len = usize::from(self.read_u16()?);
                let bytes = self.read_exact(len)?.to_vec();
                self.strings.push(bytes.clone());
                Ok(Zval::Str(ZStr::from(bytes)))
            }
            IGB_STRING32 => {
                let len = self.read_u32()? as usize;
                let bytes = self.read_exact(len)?.to_vec();
                self.strings.push(bytes.clone());
                Ok(Zval::Str(ZStr::from(bytes)))
            }
            IGB_ARRAY8 => {
                let len = usize::from(self.read_u8()?);
                self.read_array(len, depth)
            }
            IGB_ARRAY16 => {
                let len = usize::from(self.read_u16()?);
                self.read_array(len, depth)
            }
            IGB_ARRAY32 => {
                let len = self.read_u32()? as usize;
                self.read_array(len, depth)
            }
            _ => Err(ResultCode::PayloadFailure),
        }
    }

    fn read_array(&mut self, len: usize, depth: usize) -> Result<Zval, ResultCode> {
        let mut arr = ZArray::new();
        for _ in 0..len {
            let k = self.read_val(depth + 1)?;
            let v = self.read_val(depth + 1)?;
            match k {
                Zval::Long(i) => {
                    arr.set(Key::Int(i), v);
                }
                Zval::Str(s) => {
                    arr.set(Key::Str(s), v);
                }
                _ => return Err(ResultCode::PayloadFailure),
            }
        }
        Ok(Zval::Arr(ArrayHandle::new(arr)))
    }
}

fn igbinary_decode(data: &[u8]) -> Result<Zval, ResultCode> {
    let mut dec = IgDecoder::new(data)?;
    dec.read_val(0)
}
