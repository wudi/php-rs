//! AMQP 0-9-1 wire encoding: frames, method arguments and field tables.
//!
//! Every decoder is bounds-checked. Lengths that exceed the remaining buffer
//! or the configured frame limit return an error instead of allocating.

use super::methods::Method;

pub(crate) const FRAME_METHOD: u8 = 1;
pub(crate) const FRAME_HEADER: u8 = 2;
pub(crate) const FRAME_BODY: u8 = 3;
pub(crate) const FRAME_HEARTBEAT: u8 = 8;
pub(crate) const FRAME_END: u8 = 0xCE;
pub(crate) const PROTOCOL_HEADER: &[u8] = b"AMQP\x00\x00\x09\x01";

pub(crate) const CLASS_BASIC: u16 = 60;

pub(crate) const DEFAULT_FRAME_MAX: u32 = 131_072;
pub(crate) const MIN_FRAME_MAX: u32 = 4096;
pub(crate) const ABS_FRAME_MAX: u32 = 16 * 1024 * 1024;
/// Hard recursion bound for the codec, above the default INI limits.
pub(crate) const MAX_TABLE_DEPTH: usize = 512;
pub(crate) const MAX_TABLE_ENTRIES: usize = 65_536;

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Field {
    Bool(bool),
    I8(i8),
    U8(u8),
    I16(i16),
    U16(u16),
    I32(i32),
    U32(u32),
    I64(i64),
    F32(f32),
    F64(f64),
    Decimal { exponent: u8, significand: u32 },
    LongStr(Vec<u8>),
    Array(Vec<Field>),
    Timestamp(u64),
    Table(Table),
    Void,
}

/// A field table that keeps insertion order.
pub(crate) type Table = Vec<(Vec<u8>, Field)>;

/// One received frame.
#[derive(Debug)]
pub(crate) struct Frame {
    pub kind: u8,
    pub channel: u16,
    pub payload: Vec<u8>,
    /// A queued delivery whose consumer was cancelled before it was read.
    pub stale: bool,
}

impl Frame {
    /// The method and its arguments, when this is a well-formed method frame.
    pub fn method(&self) -> Option<(Method, &[u8])> {
        if self.kind != FRAME_METHOD {
            return None;
        }
        method_ids(&self.payload).ok()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum WireError {
    Truncated,
    Invalid(&'static str),
    TooLarge,
}

impl std::fmt::Display for WireError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Truncated => f.write_str("invalid AMQP data"),
            Self::Invalid(m) => f.write_str(m),
            Self::TooLarge => f.write_str("AMQP payload exceeds the configured limit"),
        }
    }
}

pub(crate) struct Cursor<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    pub fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    pub fn remaining(&self) -> usize {
        self.buf.len().saturating_sub(self.pos)
    }

    pub fn take(&mut self, n: usize) -> Result<&'a [u8], WireError> {
        if n > self.remaining() {
            return Err(WireError::Truncated);
        }
        let start = self.pos;
        self.pos += n;
        Ok(&self.buf[start..self.pos])
    }

    pub fn u8(&mut self) -> Result<u8, WireError> {
        Ok(self.take(1)?[0])
    }

    pub fn u16(&mut self) -> Result<u16, WireError> {
        let b = self.take(2)?;
        Ok(u16::from_be_bytes([b[0], b[1]]))
    }

    pub fn i16(&mut self) -> Result<i16, WireError> {
        Ok(self.u16()? as i16)
    }

    pub fn u32(&mut self) -> Result<u32, WireError> {
        let b = self.take(4)?;
        Ok(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }

    pub fn i32(&mut self) -> Result<i32, WireError> {
        Ok(self.u32()? as i32)
    }

    pub fn u64(&mut self) -> Result<u64, WireError> {
        let b = self.take(8)?;
        Ok(u64::from_be_bytes([
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        ]))
    }

    pub fn i64(&mut self) -> Result<i64, WireError> {
        Ok(self.u64()? as i64)
    }

    pub fn f32(&mut self) -> Result<f32, WireError> {
        Ok(f32::from_bits(self.u32()?))
    }

    pub fn f64(&mut self) -> Result<f64, WireError> {
        Ok(f64::from_bits(self.u64()?))
    }

    pub fn shortstr(&mut self) -> Result<Vec<u8>, WireError> {
        let n = self.u8()? as usize;
        Ok(self.take(n)?.to_vec())
    }

    pub fn longstr(&mut self) -> Result<Vec<u8>, WireError> {
        let n = self.u32()? as usize;
        Ok(self.take(n)?.to_vec())
    }

    /// A length-prefixed sub-cursor.
    fn nested(&mut self) -> Result<Cursor<'a>, WireError> {
        let n = self.u32()? as usize;
        Ok(Cursor::new(self.take(n)?))
    }
}

pub(crate) fn put_u16(out: &mut Vec<u8>, v: u16) {
    out.extend_from_slice(&v.to_be_bytes());
}
pub(crate) fn put_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_be_bytes());
}
pub(crate) fn put_u64(out: &mut Vec<u8>, v: u64) {
    out.extend_from_slice(&v.to_be_bytes());
}
pub(crate) fn put_i16(out: &mut Vec<u8>, v: i16) {
    out.extend_from_slice(&v.to_be_bytes());
}
pub(crate) fn put_i32(out: &mut Vec<u8>, v: i32) {
    out.extend_from_slice(&v.to_be_bytes());
}
pub(crate) fn put_i64(out: &mut Vec<u8>, v: i64) {
    out.extend_from_slice(&v.to_be_bytes());
}
pub(crate) fn put_f32(out: &mut Vec<u8>, v: f32) {
    put_u32(out, v.to_bits());
}
pub(crate) fn put_f64(out: &mut Vec<u8>, v: f64) {
    put_u64(out, v.to_bits());
}

pub(crate) fn put_shortstr(out: &mut Vec<u8>, s: &[u8]) -> Result<(), WireError> {
    if s.len() > 255 {
        return Err(WireError::Invalid("short string exceeds 255 bytes"));
    }
    out.push(s.len() as u8);
    out.extend_from_slice(s);
    Ok(())
}

pub(crate) fn put_longstr(out: &mut Vec<u8>, s: &[u8]) {
    put_u32(out, s.len() as u32);
    out.extend_from_slice(s);
}

pub(crate) fn put_bits(out: &mut Vec<u8>, bits: u8) {
    out.push(bits);
}

pub(crate) fn bit(packed: u8, index: u8) -> bool {
    packed & (1 << index) != 0
}

/// Append a body preceded by its 32-bit length.
fn put_sized(
    out: &mut Vec<u8>,
    body: impl FnOnce(&mut Vec<u8>) -> Result<(), WireError>,
) -> Result<(), WireError> {
    let len_at = out.len();
    put_u32(out, 0);
    body(out)?;
    let len = (out.len() - len_at - 4) as u32;
    out[len_at..len_at + 4].copy_from_slice(&len.to_be_bytes());
    Ok(())
}

pub(crate) fn encode_table_into(
    out: &mut Vec<u8>,
    table: &Table,
    depth: usize,
) -> Result<(), WireError> {
    if depth > MAX_TABLE_DEPTH {
        return Err(WireError::Invalid("field table nesting exceeds the limit"));
    }
    put_sized(out, |out| {
        for (k, v) in table {
            put_shortstr(out, k)?;
            encode_field(out, v, depth + 1)?;
        }
        Ok(())
    })
}

#[cfg(test)]
pub(crate) fn encode_table(table: &Table, depth: usize) -> Result<Vec<u8>, WireError> {
    let mut out = Vec::new();
    encode_table_into(&mut out, table, depth)?;
    Ok(out)
}

pub(crate) fn encode_field(
    out: &mut Vec<u8>,
    field: &Field,
    depth: usize,
) -> Result<(), WireError> {
    match field {
        Field::Bool(v) => {
            out.push(b't');
            out.push(u8::from(*v));
        }
        Field::I8(v) => {
            out.push(b'b');
            out.push(*v as u8);
        }
        Field::U8(v) => {
            out.push(b'B');
            out.push(*v);
        }
        Field::I16(v) => {
            out.push(b's');
            put_i16(out, *v);
        }
        Field::U16(v) => {
            out.push(b'u');
            put_u16(out, *v);
        }
        Field::I32(v) => {
            out.push(b'I');
            put_i32(out, *v);
        }
        Field::U32(v) => {
            out.push(b'i');
            put_u32(out, *v);
        }
        Field::I64(v) => {
            out.push(b'l');
            put_i64(out, *v);
        }
        Field::F32(v) => {
            out.push(b'f');
            put_f32(out, *v);
        }
        Field::F64(v) => {
            out.push(b'd');
            put_f64(out, *v);
        }
        Field::Decimal {
            exponent,
            significand,
        } => {
            out.push(b'D');
            out.push(*exponent);
            put_u32(out, *significand);
        }
        Field::LongStr(v) => {
            out.push(b'S');
            put_longstr(out, v);
        }
        Field::Array(items) => {
            if depth > MAX_TABLE_DEPTH {
                return Err(WireError::Invalid("field array nesting exceeds the limit"));
            }
            out.push(b'A');
            put_sized(out, |out| {
                items
                    .iter()
                    .try_for_each(|item| encode_field(out, item, depth + 1))
            })?;
        }
        Field::Timestamp(v) => {
            out.push(b'T');
            put_u64(out, *v);
        }
        Field::Table(t) => {
            out.push(b'F');
            encode_table_into(out, t, depth)?;
        }
        Field::Void => out.push(b'V'),
    }
    Ok(())
}

pub(crate) fn decode_table(cur: &mut Cursor<'_>, depth: usize) -> Result<Table, WireError> {
    if depth > MAX_TABLE_DEPTH {
        return Err(WireError::Invalid("field table nesting exceeds the limit"));
    }
    let mut inner = cur.nested()?;
    let mut table = Table::new();
    while inner.remaining() > 0 {
        if table.len() >= MAX_TABLE_ENTRIES {
            return Err(WireError::TooLarge);
        }
        let key = inner.shortstr()?;
        let value = decode_field(&mut inner, depth + 1)?;
        table.push((key, value));
    }
    Ok(table)
}

pub(crate) fn decode_field(cur: &mut Cursor<'_>, depth: usize) -> Result<Field, WireError> {
    if depth > MAX_TABLE_DEPTH {
        return Err(WireError::Invalid("field value nesting exceeds the limit"));
    }
    match cur.u8()? {
        b't' => Ok(Field::Bool(cur.u8()? != 0)),
        b'b' => Ok(Field::I8(cur.u8()? as i8)),
        b'B' => Ok(Field::U8(cur.u8()?)),
        b'U' | b's' => Ok(Field::I16(cur.i16()?)),
        b'u' => Ok(Field::U16(cur.u16()?)),
        b'I' => Ok(Field::I32(cur.i32()?)),
        b'i' => Ok(Field::U32(cur.u32()?)),
        b'L' | b'l' => Ok(Field::I64(cur.i64()?)),
        b'f' => Ok(Field::F32(cur.f32()?)),
        b'd' => Ok(Field::F64(cur.f64()?)),
        b'D' => Ok(Field::Decimal {
            exponent: cur.u8()?,
            significand: cur.u32()?,
        }),
        b'S' | b'x' => Ok(Field::LongStr(cur.longstr()?)),
        b'A' => {
            let mut inner = cur.nested()?;
            let mut items = Vec::new();
            while inner.remaining() > 0 {
                if items.len() >= MAX_TABLE_ENTRIES {
                    return Err(WireError::TooLarge);
                }
                items.push(decode_field(&mut inner, depth + 1)?);
            }
            Ok(Field::Array(items))
        }
        b'T' => Ok(Field::Timestamp(cur.u64()?)),
        b'F' => Ok(Field::Table(decode_table(cur, depth + 1)?)),
        b'V' => Ok(Field::Void),
        _ => Err(WireError::Invalid("unknown AMQP field type")),
    }
}

pub(crate) fn append_frame(out: &mut Vec<u8>, kind: u8, channel: u16, payload: &[u8]) {
    out.reserve(8 + payload.len());
    out.push(kind);
    put_u16(out, channel);
    put_u32(out, payload.len() as u32);
    out.extend_from_slice(payload);
    out.push(FRAME_END);
}

#[cfg(test)]
pub(crate) fn encode_frame(kind: u8, channel: u16, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(8 + payload.len());
    append_frame(&mut out, kind, channel, payload);
    out
}

/// Start a frame whose payload is written in place. Returns the offset to
/// pass to `end_frame`.
fn begin_frame(out: &mut Vec<u8>, kind: u8, channel: u16) -> usize {
    let start = out.len();
    out.push(kind);
    put_u16(out, channel);
    put_u32(out, 0);
    start
}

fn end_frame(out: &mut Vec<u8>, start: usize) {
    let len = (out.len() - start - 7) as u32;
    out[start + 3..start + 7].copy_from_slice(&len.to_be_bytes());
    out.push(FRAME_END);
}

/// Encode a method frame directly into `out`.
pub(crate) fn encode_method(
    out: &mut Vec<u8>,
    channel: u16,
    method: Method,
    args: impl FnOnce(&mut Vec<u8>) -> Result<(), WireError>,
) -> Result<(), WireError> {
    let start = begin_frame(out, FRAME_METHOD, channel);
    put_u16(out, method.class);
    put_u16(out, method.id);
    args(out)?;
    end_frame(out, start);
    Ok(())
}

#[cfg(test)]
pub(crate) fn method_frame(channel: u16, method: Method, args: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    encode_method(&mut out, channel, method, |out| {
        out.extend_from_slice(args);
        Ok(())
    })
    .unwrap();
    out
}

/// A parsed frame header plus a payload slice into the read buffer.
pub(crate) type FrameView<'a> = (u8, u16, &'a [u8], usize);

/// Parse one frame from `buf` without copying the payload. Returns the frame
/// view and the number of bytes consumed.
pub(crate) fn try_parse_frame_view(
    buf: &[u8],
    frame_max: u32,
) -> Result<Option<FrameView<'_>>, WireError> {
    if buf.len() < 7 {
        return Ok(None);
    }
    let kind = buf[0];
    let channel = u16::from_be_bytes([buf[1], buf[2]]);
    let size = u32::from_be_bytes([buf[3], buf[4], buf[5], buf[6]]);
    if size > frame_max.saturating_sub(8) && frame_max > 0 {
        return Err(WireError::TooLarge);
    }
    if size > ABS_FRAME_MAX {
        return Err(WireError::TooLarge);
    }
    let total = 8usize
        .checked_add(size as usize)
        .ok_or(WireError::TooLarge)?;
    if buf.len() < total {
        return Ok(None);
    }
    if buf[total - 1] != FRAME_END {
        return Err(WireError::Invalid("AMQP frame is missing the end marker"));
    }
    Ok(Some((kind, channel, &buf[7..total - 1], total)))
}

pub(crate) fn method_ids(payload: &[u8]) -> Result<(Method, &[u8]), WireError> {
    let mut cur = Cursor::new(payload);
    let method = Method::new(cur.u16()?, cur.u16()?);
    Ok((method, &payload[4..]))
}

#[derive(Debug, Clone, Default)]
pub(crate) struct BasicProperties {
    pub content_type: Option<Vec<u8>>,
    pub content_encoding: Option<Vec<u8>>,
    pub headers: Table,
    pub delivery_mode: Option<u8>,
    pub priority: Option<u8>,
    pub correlation_id: Option<Vec<u8>>,
    pub reply_to: Option<Vec<u8>>,
    pub expiration: Option<Vec<u8>>,
    pub message_id: Option<Vec<u8>>,
    pub timestamp: Option<u64>,
    pub kind: Option<Vec<u8>>,
    pub user_id: Option<Vec<u8>>,
    pub app_id: Option<Vec<u8>>,
    pub cluster_id: Option<Vec<u8>>,
}

/// Visit each property in wire order with its flag bit.
macro_rules! for_each_property {
    ($m:ident) => {
        $m!(str content_type 15);
        $m!(str content_encoding 14);
        $m!(table headers 13);
        $m!(u8 delivery_mode 12);
        $m!(u8 priority 11);
        $m!(str correlation_id 10);
        $m!(str reply_to 9);
        $m!(str expiration 8);
        $m!(str message_id 7);
        $m!(u64 timestamp 6);
        $m!(str kind 5);
        $m!(str user_id 4);
        $m!(str app_id 3);
        $m!(str cluster_id 2);
    };
}

fn encode_properties_into(out: &mut Vec<u8>, props: &BasicProperties) -> Result<(), WireError> {
    let flags_at = out.len();
    put_u16(out, 0);
    let mut flags = 0u16;
    macro_rules! encode {
        (str $f:ident $bit:literal) => {
            if let Some(v) = &props.$f {
                flags |= 1 << $bit;
                put_shortstr(out, v)?;
            }
        };
        (table $f:ident $bit:literal) => {
            if !props.$f.is_empty() {
                flags |= 1 << $bit;
                encode_table_into(out, &props.$f, 0)?;
            }
        };
        (u8 $f:ident $bit:literal) => {
            if let Some(v) = props.$f {
                flags |= 1 << $bit;
                out.push(v);
            }
        };
        (u64 $f:ident $bit:literal) => {
            if let Some(v) = props.$f {
                flags |= 1 << $bit;
                put_u64(out, v);
            }
        };
    }
    for_each_property!(encode);
    out[flags_at..flags_at + 2].copy_from_slice(&flags.to_be_bytes());
    Ok(())
}

fn decode_properties(cur: &mut Cursor<'_>) -> Result<BasicProperties, WireError> {
    let flags = cur.u16()?;
    let mut props = BasicProperties::default();
    macro_rules! decode {
        (str $f:ident $bit:literal) => {
            if flags & (1 << $bit) != 0 {
                props.$f = Some(cur.shortstr()?);
            }
        };
        (table $f:ident $bit:literal) => {
            if flags & (1 << $bit) != 0 {
                props.$f = decode_table(cur, 0)?;
            }
        };
        ($kind:ident $f:ident $bit:literal) => {
            if flags & (1 << $bit) != 0 {
                props.$f = Some(cur.$kind()?);
            }
        };
    }
    for_each_property!(decode);
    Ok(props)
}

pub(crate) fn append_content_header(
    out: &mut Vec<u8>,
    channel: u16,
    body_size: u64,
    props: &BasicProperties,
) -> Result<(), WireError> {
    let start = begin_frame(out, FRAME_HEADER, channel);
    put_u16(out, CLASS_BASIC);
    put_u16(out, 0);
    put_u64(out, body_size);
    encode_properties_into(out, props)?;
    end_frame(out, start);
    Ok(())
}

/// Decode a content header into the declared body size and properties.
pub(crate) fn decode_content_header(payload: &[u8]) -> Result<(u64, BasicProperties), WireError> {
    let mut cur = Cursor::new(payload);
    if cur.u16()? != CLASS_BASIC {
        return Err(WireError::Invalid("unexpected method received"));
    }
    let _weight = cur.u16()?;
    let body_size = cur.u64()?;
    Ok((body_size, decode_properties(&mut cur)?))
}

pub(crate) fn append_body_frames(out: &mut Vec<u8>, channel: u16, body: &[u8], frame_max: u32) {
    let max_payload = frame_max.saturating_sub(8).max(1) as usize;
    out.reserve(body.len() + 8 * body.len().div_ceil(max_payload));
    for chunk in body.chunks(max_payload) {
        append_frame(out, FRAME_BODY, channel, chunk);
    }
}

pub(crate) fn client_properties(
    persistent: bool,
    started: &[u8],
    connection_name: Option<&[u8]>,
) -> Table {
    fn text(key: &str, value: &[u8]) -> (Vec<u8>, Field) {
        (key.into(), Field::LongStr(value.to_vec()))
    }
    let kind: &[u8] = if persistent {
        b"persistent"
    } else {
        b"transient"
    };
    let client = vec![
        text("type", b"php-amqp extension"),
        text("version", b"2.3.0"),
        text("connection type", kind),
        text("connection started", started),
    ];
    // Only the capability the reference client library announces, so the
    // broker sends the same asynchronous methods.
    let caps = vec![(b"authentication_failure_close".to_vec(), Field::Bool(true))];
    let mut table = vec![
        text("product", b"php-rs"),
        text("version", b"2.3.0"),
        text("platform", b"Rust"),
        (b"capabilities".to_vec(), Field::Table(caps)),
        (b"client".to_vec(), Field::Table(client)),
    ];
    if let Some(name) = connection_name.filter(|n| !n.is_empty()) {
        table.push(text("connection_name", name));
    }
    table
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_roundtrip_and_partial_parse() {
        let method = Method::new(CLASS_BASIC, 40);
        let encoded = method_frame(1, method, b"xyz");
        assert!(
            try_parse_frame_view(&encoded[..4], DEFAULT_FRAME_MAX)
                .unwrap()
                .is_none()
        );
        let (kind, channel, payload, used) = try_parse_frame_view(&encoded, DEFAULT_FRAME_MAX)
            .unwrap()
            .unwrap();
        assert_eq!(kind, FRAME_METHOD);
        assert_eq!(channel, 1);
        assert_eq!(used, encoded.len());
        assert_eq!(method_ids(payload).unwrap(), (method, &b"xyz"[..]));
    }

    #[test]
    fn table_roundtrip_and_depth_limit() {
        let inner = vec![
            (b"n".to_vec(), Field::I64(7)),
            (b"s".to_vec(), Field::LongStr(b"ok".to_vec())),
        ];
        let table = vec![
            (b"nested".to_vec(), Field::Table(inner)),
            (
                b"dec".to_vec(),
                Field::Decimal {
                    exponent: 2,
                    significand: 15,
                },
            ),
        ];
        let encoded = encode_table(&table, 0).unwrap();
        let decoded = decode_table(&mut Cursor::new(&encoded), 0).unwrap();
        assert_eq!(decoded, table);

        let mut deep = Field::Void;
        for _ in 0..(MAX_TABLE_DEPTH + 2) {
            deep = Field::Array(vec![deep]);
        }
        let mut out = Vec::new();
        assert!(encode_field(&mut out, &deep, 0).is_err());
    }

    #[test]
    fn rejects_truncated_and_bad_end_marker() {
        let mut encoded = encode_frame(FRAME_HEARTBEAT, 0, &[]);
        encoded.pop();
        encoded.push(0);
        assert!(matches!(
            try_parse_frame_view(&encoded, DEFAULT_FRAME_MAX),
            Err(WireError::Invalid(_))
        ));
        assert_eq!(Cursor::new(&[0, 0, 0]).u32(), Err(WireError::Truncated));
    }

    #[test]
    fn properties_roundtrip() {
        let mut props = BasicProperties {
            content_type: Some(b"text/plain".to_vec()),
            delivery_mode: Some(2),
            ..BasicProperties::default()
        };
        props.headers.push((b"k".to_vec(), Field::Bool(true)));
        let mut encoded = Vec::new();
        append_content_header(&mut encoded, 1, 9, &props).unwrap();
        let (_, _, payload, _) = try_parse_frame_view(&encoded, DEFAULT_FRAME_MAX)
            .unwrap()
            .unwrap();
        let (size, decoded) = decode_content_header(payload).unwrap();
        assert_eq!(size, 9);
        assert_eq!(decoded.content_type.as_deref(), Some(&b"text/plain"[..]));
        assert_eq!(decoded.delivery_mode, Some(2));
        assert_eq!(decoded.headers, props.headers);
    }

    #[test]
    fn oversized_declared_table_does_not_allocate() {
        let mut buf = Vec::new();
        put_u32(&mut buf, 1_000_000);
        buf.extend_from_slice(&[0u8; 8]);
        assert_eq!(
            decode_table(&mut Cursor::new(&buf), 0),
            Err(WireError::Truncated)
        );
    }
}
