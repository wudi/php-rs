//! Memcached ASCII text protocol and Binary protocol (including SASL PLAIN auth).

use std::io::{self, Read, Write};

use super::options::ResultCode;

/// Binary protocol magic bytes.
const BIN_REQ_MAGIC: u8 = 0x80;
const BIN_RES_MAGIC: u8 = 0x81;

/// Binary protocol opcodes.
const OP_GET: u8 = 0x00;
const OP_SET: u8 = 0x01;
const OP_ADD: u8 = 0x02;
const OP_REPLACE: u8 = 0x03;
const OP_DELETE: u8 = 0x04;
const OP_INCREMENT: u8 = 0x05;
const OP_DECREMENT: u8 = 0x06;
const OP_FLUSH: u8 = 0x08;
const OP_NOOP: u8 = 0x0a;
const OP_VERSION: u8 = 0x0b;
const OP_GETKQ: u8 = 0x0d;
const OP_APPEND: u8 = 0x0e;
const OP_PREPEND: u8 = 0x0f;
const OP_STAT: u8 = 0x10;
const OP_SETQ: u8 = 0x11;
const OP_ADDQ: u8 = 0x12;
const OP_REPLACEQ: u8 = 0x13;
const OP_DELETEQ: u8 = 0x14;
const OP_INCREMENTQ: u8 = 0x15;
const OP_DECREMENTQ: u8 = 0x16;
const OP_QUITQ: u8 = 0x17;
const OP_FLUSHQ: u8 = 0x18;
const OP_APPENDQ: u8 = 0x19;
const OP_PREPENDQ: u8 = 0x1a;
const OP_TOUCH: u8 = 0x1c;
const OP_SASL_AUTH: u8 = 0x21;

/// Binary protocol response status codes.
const BIN_STATUS_OK: u16 = 0x0000;
const BIN_STATUS_KEY_NOT_FOUND: u16 = 0x0001;
const BIN_STATUS_KEY_EXISTS: u16 = 0x0002;
const BIN_STATUS_VALUE_TOO_LARGE: u16 = 0x0003;
const BIN_STATUS_INVALID_ARGS: u16 = 0x0004;
const BIN_STATUS_ITEM_NOT_STORED: u16 = 0x0005;
const BIN_STATUS_INCR_DECR_NON_NUM: u16 = 0x0006;
const BIN_STATUS_AUTH_ERROR: u16 = 0x0020;
const BIN_STATUS_AUTH_CONTINUE: u16 = 0x0021;
const BIN_STATUS_OUT_OF_MEMORY: u16 = 0x0082;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoreCmd {
    Set,
    Add,
    Replace,
    Append,
    Prepend,
    Cas,
}

#[derive(Debug, Clone)]
pub struct RawItem {
    pub key: Vec<u8>,
    pub value: Vec<u8>,
    pub flags: u32,
    pub cas: u64,
}

#[derive(Debug)]
pub enum ProtoError {
    Io(io::Error),
    Code(ResultCode),
}

impl From<io::Error> for ProtoError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

impl ProtoError {
    pub fn result_code(&self) -> ResultCode {
        match self {
            Self::Code(c) => *c,
            Self::Io(e) => match e.kind() {
                io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => ResultCode::Timeout,
                io::ErrorKind::UnexpectedEof
                | io::ErrorKind::ConnectionReset
                | io::ErrorKind::BrokenPipe => ResultCode::ConnectionFailure,
                _ => ResultCode::UnknownReadFailure,
            },
        }
    }
}

// ---------------------------------------------------------------------------
// Unified entry points
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
pub fn store<S: Read + Write>(
    stream: &mut S,
    binary: bool,
    cmd: StoreCmd,
    key: &[u8],
    value: &[u8],
    flags: u32,
    expiration: u32,
    cas: u64,
    noreply: bool,
) -> Result<(), ProtoError> {
    if binary {
        bin_store(stream, cmd, key, value, flags, expiration, cas, noreply)
    } else {
        ascii_store(stream, cmd, key, value, flags, expiration, cas, noreply)
    }
}

pub fn get_single<S: Read + Write>(
    stream: &mut S,
    binary: bool,
    key: &[u8],
    with_cas: bool,
) -> Result<Option<RawItem>, ProtoError> {
    if binary {
        bin_get_single(stream, key)
    } else {
        let mut items = ascii_get_multi(stream, &[key], with_cas)?;
        Ok(items.pop())
    }
}

pub fn get_multi<S: Read + Write>(
    stream: &mut S,
    binary: bool,
    keys: &[&[u8]],
    with_cas: bool,
) -> Result<Vec<RawItem>, ProtoError> {
    if keys.is_empty() {
        return Ok(Vec::new());
    }
    if binary {
        bin_get_multi(stream, keys)
    } else {
        ascii_get_multi(stream, keys, with_cas)
    }
}

pub fn delete<S: Read + Write>(
    stream: &mut S,
    binary: bool,
    key: &[u8],
    time: u32,
    noreply: bool,
) -> Result<(), ProtoError> {
    if binary {
        bin_delete(stream, key, noreply)
    } else {
        ascii_delete(stream, key, time, noreply)
    }
}

#[allow(clippy::too_many_arguments)]
pub fn incr_decr<S: Read + Write>(
    stream: &mut S,
    binary: bool,
    is_incr: bool,
    key: &[u8],
    delta: u64,
    initial: Option<u64>,
    expiry: u32,
    noreply: bool,
) -> Result<u64, ProtoError> {
    if binary {
        bin_incr_decr(stream, is_incr, key, delta, initial, expiry, noreply)
    } else {
        ascii_incr_decr(stream, is_incr, key, delta, noreply)
    }
}

pub fn touch<S: Read + Write>(
    stream: &mut S,
    binary: bool,
    key: &[u8],
    expiration: u32,
    noreply: bool,
) -> Result<(), ProtoError> {
    if binary {
        bin_touch(stream, key, expiration)
    } else {
        ascii_touch(stream, key, expiration, noreply)
    }
}

pub fn flush<S: Read + Write>(
    stream: &mut S,
    binary: bool,
    delay: u32,
    noreply: bool,
) -> Result<(), ProtoError> {
    if binary {
        bin_flush(stream, delay, noreply)
    } else {
        ascii_flush(stream, delay, noreply)
    }
}

pub fn stats<S: Read + Write>(
    stream: &mut S,
    binary: bool,
    args: Option<&str>,
) -> Result<Vec<(String, String)>, ProtoError> {
    if binary {
        bin_stats(stream, args)
    } else {
        ascii_stats(stream, args)
    }
}

pub fn version<S: Read + Write>(stream: &mut S, binary: bool) -> Result<String, ProtoError> {
    if binary {
        bin_version(stream)
    } else {
        ascii_version(stream)
    }
}

pub fn all_keys<S: Read + Write>(stream: &mut S, binary: bool) -> Result<Vec<String>, ProtoError> {
    if binary {
        // Binary protocol has no lru_crawler; query `stats items` then `stats cachedump`.
        let items = bin_stats(stream, Some("items"))?;
        let mut slabs = Vec::new();
        for (k, _) in items {
            // format: items:<slab_id>:<field>
            let mut parts = k.split(':');
            if parts.next() == Some("items")
                && let Some(slab) = parts.next()
                && !slabs.iter().any(|s| s == slab)
            {
                slabs.push(slab.to_string());
            }
        }
        let mut keys = Vec::new();
        for slab in slabs {
            let arg = format!("cachedump {slab} 0");
            if let Ok(entries) = bin_stats(stream, Some(&arg)) {
                for (k, _) in entries {
                    keys.push(k);
                }
            }
        }
        return Ok(keys);
    }

    // ASCII protocol: try `lru_crawler metadump all`, fallback to `stats items` + `stats cachedump`.
    stream.write_all(b"lru_crawler metadump all\r\n")?;
    stream.flush()?;
    let first = read_line(stream)?;
    if !first.starts_with(b"ERROR") && !first.starts_with(b"CLIENT_ERROR") {
        let mut keys = Vec::new();
        let mut line = first;
        loop {
            if line == b"END" {
                break;
            }
            if let Some(k) = parse_metadump_key(&line) {
                keys.push(k);
            }
            line = read_line(stream)?;
        }
        return Ok(keys);
    }

    let items = ascii_stats(stream, Some("items"))?;
    let mut slabs = Vec::new();
    for (k, _) in items {
        let mut parts = k.split(':');
        if parts.next() == Some("items")
            && let Some(slab) = parts.next()
            && !slabs.iter().any(|s| s == slab)
        {
            slabs.push(slab.to_string());
        }
    }
    let mut keys = Vec::new();
    for slab in slabs {
        let cmd = format!("stats cachedump {slab} 0\r\n");
        stream.write_all(cmd.as_bytes())?;
        stream.flush()?;
        loop {
            let line = read_line(stream)?;
            if line == b"END" {
                break;
            }
            if let Some(rest) = line.strip_prefix(b"ITEM ")
                && let Some(sp) = rest.iter().position(|&b| b == b' ')
            {
                keys.push(String::from_utf8_lossy(&rest[..sp]).into_owned());
            }
        }
    }
    Ok(keys)
}

fn parse_metadump_key(line: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(line).ok()?;
    for tok in text.split_whitespace() {
        if let Some(k) = tok.strip_prefix("key=") {
            return Some(percent_decode(k));
        }
    }
    None
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3])
            && let Ok(val) = u8::from_str_radix(hex, 16)
        {
            out.push(val);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub fn sasl_auth_plain<S: Read + Write>(
    stream: &mut S,
    username: &str,
    password: &str,
) -> Result<(), ProtoError> {
    let mut body = Vec::with_capacity(username.len() + password.len() + 2);
    body.push(0);
    body.extend_from_slice(username.as_bytes());
    body.push(0);
    body.extend_from_slice(password.as_bytes());
    write_bin_req(stream, OP_SASL_AUTH, b"PLAIN", &[], &body, 0)?;
    stream.flush()?;
    let res = read_bin_res(stream)?;
    map_bin_status(res.status)
}

pub fn quit<S: Read + Write>(stream: &mut S, binary: bool) {
    if binary {
        let _ = write_bin_req(stream, OP_QUITQ, &[], &[], &[], 0);
        let _ = stream.flush();
    } else {
        let _ = stream.write_all(b"quit\r\n");
        let _ = stream.flush();
    }
}

// ---------------------------------------------------------------------------
// ASCII Text Protocol
// ---------------------------------------------------------------------------

fn read_line<S: Read>(stream: &mut S) -> io::Result<Vec<u8>> {
    let mut line = Vec::with_capacity(64);
    let mut byte = [0u8; 1];
    loop {
        let n = stream.read(&mut byte)?;
        if n == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "Connection closed while reading response line",
            ));
        }
        if byte[0] == b'\n' {
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            return Ok(line);
        }
        line.push(byte[0]);
        if line.len() > 1024 * 1024 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Response line exceeded limit",
            ));
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn ascii_store<S: Read + Write>(
    stream: &mut S,
    cmd: StoreCmd,
    key: &[u8],
    value: &[u8],
    flags: u32,
    expiration: u32,
    cas: u64,
    noreply: bool,
) -> Result<(), ProtoError> {
    let verb = match cmd {
        StoreCmd::Set => "set",
        StoreCmd::Add => "add",
        StoreCmd::Replace => "replace",
        StoreCmd::Append => "append",
        StoreCmd::Prepend => "prepend",
        StoreCmd::Cas => "cas",
    };
    let mut header = Vec::with_capacity(key.len() + 64);
    header.extend_from_slice(verb.as_bytes());
    header.push(b' ');
    header.extend_from_slice(key);
    if cmd == StoreCmd::Cas {
        write!(header, " {flags} {expiration} {} {cas}", value.len()).unwrap();
    } else {
        write!(header, " {flags} {expiration} {}", value.len()).unwrap();
    }
    if noreply {
        header.extend_from_slice(b" noreply");
    }
    header.extend_from_slice(b"\r\n");

    stream.write_all(&header)?;
    stream.write_all(value)?;
    stream.write_all(b"\r\n")?;
    stream.flush()?;

    if noreply {
        return Ok(());
    }

    let line = read_line(stream)?;
    match line.as_slice() {
        b"STORED" => Ok(()),
        b"NOT_STORED" => Err(ProtoError::Code(ResultCode::NotStored)),
        b"EXISTS" => Err(ProtoError::Code(ResultCode::DataExists)),
        b"NOT_FOUND" => Err(ProtoError::Code(ResultCode::NotFound)),
        _ => Err(ProtoError::Code(classify_ascii_error(&line))),
    }
}

fn ascii_get_multi<S: Read + Write>(
    stream: &mut S,
    keys: &[&[u8]],
    with_cas: bool,
) -> Result<Vec<RawItem>, ProtoError> {
    let mut req = Vec::with_capacity(keys.len() * 32 + 16);
    req.extend_from_slice(if with_cas { b"gets" } else { b"get" });
    for k in keys {
        req.push(b' ');
        req.extend_from_slice(k);
    }
    req.extend_from_slice(b"\r\n");
    stream.write_all(&req)?;
    stream.flush()?;

    let mut items = Vec::new();
    loop {
        let line = read_line(stream)?;
        if line == b"END" {
            break;
        }
        if let Some(rest) = line.strip_prefix(b"VALUE ") {
            let text = std::str::from_utf8(rest)
                .map_err(|_| ProtoError::Code(ResultCode::ProtocolError))?;
            let mut parts = text.split_whitespace();
            let key = parts
                .next()
                .ok_or(ProtoError::Code(ResultCode::ProtocolError))?
                .as_bytes()
                .to_vec();
            let flags = parts
                .next()
                .and_then(|s| s.parse::<u32>().ok())
                .ok_or(ProtoError::Code(ResultCode::ProtocolError))?;
            let bytes_len = parts
                .next()
                .and_then(|s| s.parse::<usize>().ok())
                .ok_or(ProtoError::Code(ResultCode::ProtocolError))?;
            let cas = parts
                .next()
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(0);

            let mut value = vec![0u8; bytes_len];
            stream.read_exact(&mut value)?;
            let mut crlf = [0u8; 2];
            stream.read_exact(&mut crlf)?;
            if crlf != *b"\r\n" {
                return Err(ProtoError::Code(ResultCode::ProtocolError));
            }
            items.push(RawItem {
                key,
                value,
                flags,
                cas,
            });
        } else {
            return Err(ProtoError::Code(classify_ascii_error(&line)));
        }
    }
    Ok(items)
}

fn ascii_delete<S: Read + Write>(
    stream: &mut S,
    key: &[u8],
    time: u32,
    noreply: bool,
) -> Result<(), ProtoError> {
    let mut req = Vec::with_capacity(key.len() + 32);
    req.extend_from_slice(b"delete ");
    req.extend_from_slice(key);
    if time > 0 {
        write!(req, " {time}").unwrap();
    }
    if noreply {
        req.extend_from_slice(b" noreply");
    }
    req.extend_from_slice(b"\r\n");
    stream.write_all(&req)?;
    stream.flush()?;
    if noreply {
        return Ok(());
    }
    let line = read_line(stream)?;
    match line.as_slice() {
        b"DELETED" => Ok(()),
        b"NOT_FOUND" => Err(ProtoError::Code(ResultCode::NotFound)),
        _ => Err(ProtoError::Code(classify_ascii_error(&line))),
    }
}

fn ascii_incr_decr<S: Read + Write>(
    stream: &mut S,
    is_incr: bool,
    key: &[u8],
    delta: u64,
    noreply: bool,
) -> Result<u64, ProtoError> {
    let mut req = Vec::with_capacity(key.len() + 32);
    req.extend_from_slice(if is_incr { b"incr " } else { b"decr " });
    req.extend_from_slice(key);
    write!(req, " {delta}").unwrap();
    if noreply {
        req.extend_from_slice(b" noreply");
    }
    req.extend_from_slice(b"\r\n");
    stream.write_all(&req)?;
    stream.flush()?;
    if noreply {
        return Ok(0);
    }
    let line = read_line(stream)?;
    if line == b"NOT_FOUND" {
        return Err(ProtoError::Code(ResultCode::NotFound));
    }
    if let Ok(text) = std::str::from_utf8(&line)
        && let Ok(val) = text.trim().parse::<u64>()
    {
        return Ok(val);
    }
    Err(ProtoError::Code(classify_ascii_error(&line)))
}

fn ascii_touch<S: Read + Write>(
    stream: &mut S,
    key: &[u8],
    expiration: u32,
    noreply: bool,
) -> Result<(), ProtoError> {
    let mut req = Vec::with_capacity(key.len() + 32);
    req.extend_from_slice(b"touch ");
    req.extend_from_slice(key);
    write!(req, " {expiration}").unwrap();
    if noreply {
        req.extend_from_slice(b" noreply");
    }
    req.extend_from_slice(b"\r\n");
    stream.write_all(&req)?;
    stream.flush()?;
    if noreply {
        return Ok(());
    }
    let line = read_line(stream)?;
    match line.as_slice() {
        b"TOUCHED" => Ok(()),
        b"NOT_FOUND" => Err(ProtoError::Code(ResultCode::NotFound)),
        _ => Err(ProtoError::Code(classify_ascii_error(&line))),
    }
}

fn ascii_flush<S: Read + Write>(
    stream: &mut S,
    delay: u32,
    noreply: bool,
) -> Result<(), ProtoError> {
    let mut req = Vec::with_capacity(32);
    req.extend_from_slice(b"flush_all");
    if delay > 0 {
        write!(req, " {delay}").unwrap();
    }
    if noreply {
        req.extend_from_slice(b" noreply");
    }
    req.extend_from_slice(b"\r\n");
    stream.write_all(&req)?;
    stream.flush()?;
    if noreply {
        return Ok(());
    }
    let line = read_line(stream)?;
    if line == b"OK" {
        Ok(())
    } else {
        Err(ProtoError::Code(classify_ascii_error(&line)))
    }
}

fn ascii_stats<S: Read + Write>(
    stream: &mut S,
    args: Option<&str>,
) -> Result<Vec<(String, String)>, ProtoError> {
    match args {
        Some(a) if !a.is_empty() => {
            stream.write_all(format!("stats {a}\r\n").as_bytes())?;
        }
        _ => {
            stream.write_all(b"stats\r\n")?;
        }
    }
    stream.flush()?;
    let mut out = Vec::new();
    loop {
        let line = read_line(stream)?;
        if line == b"END" {
            break;
        }
        if let Some(rest) = line.strip_prefix(b"STAT ") {
            let text = String::from_utf8_lossy(rest);
            if let Some((k, v)) = text.split_once(' ') {
                out.push((k.to_string(), v.to_string()));
            }
        } else {
            return Err(ProtoError::Code(classify_ascii_error(&line)));
        }
    }
    Ok(out)
}

fn ascii_version<S: Read + Write>(stream: &mut S) -> Result<String, ProtoError> {
    stream.write_all(b"version\r\n")?;
    stream.flush()?;
    let line = read_line(stream)?;
    if let Some(rest) = line.strip_prefix(b"VERSION ") {
        Ok(String::from_utf8_lossy(rest).into_owned())
    } else {
        Err(ProtoError::Code(classify_ascii_error(&line)))
    }
}

fn classify_ascii_error(line: &[u8]) -> ResultCode {
    if line.starts_with(b"CLIENT_ERROR") {
        if line.windows(23).any(|w| w == b"object too large for ca") {
            return ResultCode::E2Big;
        }
        ResultCode::ClientError
    } else if line.starts_with(b"SERVER_ERROR") {
        if line.windows(13).any(|w| w == b"out of memory") {
            return ResultCode::ServerMemoryAllocationFailure;
        }
        ResultCode::ServerError
    } else {
        ResultCode::ProtocolError
    }
}

// ---------------------------------------------------------------------------
// Binary Protocol
// ---------------------------------------------------------------------------

struct BinResponse {
    opcode: u8,
    status: u16,
    cas: u64,
    extras: Vec<u8>,
    key: Vec<u8>,
    value: Vec<u8>,
}

fn write_bin_req<S: Write>(
    stream: &mut S,
    opcode: u8,
    key: &[u8],
    extras: &[u8],
    value: &[u8],
    cas: u64,
) -> io::Result<()> {
    let key_len = key.len() as u16;
    let extras_len = extras.len() as u8;
    let total_body = (extras.len() + key.len() + value.len()) as u32;

    let mut hdr = [0u8; 24];
    hdr[0] = BIN_REQ_MAGIC;
    hdr[1] = opcode;
    hdr[2..4].copy_from_slice(&key_len.to_be_bytes());
    hdr[4] = extras_len;
    // data_type = 0, vbucket = 0
    hdr[8..12].copy_from_slice(&total_body.to_be_bytes());
    // opaque = 0
    hdr[16..24].copy_from_slice(&cas.to_be_bytes());

    stream.write_all(&hdr)?;
    if !extras.is_empty() {
        stream.write_all(extras)?;
    }
    if !key.is_empty() {
        stream.write_all(key)?;
    }
    if !value.is_empty() {
        stream.write_all(value)?;
    }
    Ok(())
}

fn read_bin_res<S: Read>(stream: &mut S) -> Result<BinResponse, ProtoError> {
    let mut hdr = [0u8; 24];
    stream.read_exact(&mut hdr)?;
    if hdr[0] != BIN_RES_MAGIC {
        return Err(ProtoError::Code(ResultCode::ProtocolError));
    }
    let opcode = hdr[1];
    let key_len = u16::from_be_bytes([hdr[2], hdr[3]]) as usize;
    let extras_len = usize::from(hdr[4]);
    let status = u16::from_be_bytes([hdr[6], hdr[7]]);
    let total_body = u32::from_be_bytes([hdr[8], hdr[9], hdr[10], hdr[11]]) as usize;
    let cas = u64::from_be_bytes([
        hdr[16], hdr[17], hdr[18], hdr[19], hdr[20], hdr[21], hdr[22], hdr[23],
    ]);

    if extras_len + key_len > total_body {
        return Err(ProtoError::Code(ResultCode::ProtocolError));
    }
    let val_len = total_body - extras_len - key_len;

    let mut extras = vec![0u8; extras_len];
    if extras_len > 0 {
        stream.read_exact(&mut extras)?;
    }
    let mut key = vec![0u8; key_len];
    if key_len > 0 {
        stream.read_exact(&mut key)?;
    }
    let mut value = vec![0u8; val_len];
    if val_len > 0 {
        stream.read_exact(&mut value)?;
    }

    Ok(BinResponse {
        opcode,
        status,
        cas,
        extras,
        key,
        value,
    })
}

fn map_bin_status(status: u16) -> Result<(), ProtoError> {
    match status {
        BIN_STATUS_OK => Ok(()),
        BIN_STATUS_KEY_NOT_FOUND => Err(ProtoError::Code(ResultCode::NotFound)),
        BIN_STATUS_KEY_EXISTS => Err(ProtoError::Code(ResultCode::DataExists)),
        BIN_STATUS_VALUE_TOO_LARGE => Err(ProtoError::Code(ResultCode::E2Big)),
        BIN_STATUS_INVALID_ARGS => Err(ProtoError::Code(ResultCode::InvalidArguments)),
        BIN_STATUS_ITEM_NOT_STORED => Err(ProtoError::Code(ResultCode::NotStored)),
        BIN_STATUS_INCR_DECR_NON_NUM => Err(ProtoError::Code(ResultCode::ClientError)),
        BIN_STATUS_AUTH_ERROR => Err(ProtoError::Code(ResultCode::AuthFailure)),
        BIN_STATUS_AUTH_CONTINUE => Err(ProtoError::Code(ResultCode::AuthContinue)),
        BIN_STATUS_OUT_OF_MEMORY => {
            Err(ProtoError::Code(ResultCode::ServerMemoryAllocationFailure))
        }
        _ => Err(ProtoError::Code(ResultCode::Failure)),
    }
}

#[allow(clippy::too_many_arguments)]
fn bin_store<S: Read + Write>(
    stream: &mut S,
    cmd: StoreCmd,
    key: &[u8],
    value: &[u8],
    flags: u32,
    expiration: u32,
    cas: u64,
    noreply: bool,
) -> Result<(), ProtoError> {
    let opcode = match (cmd, noreply) {
        (StoreCmd::Set | StoreCmd::Cas, false) => OP_SET,
        (StoreCmd::Set | StoreCmd::Cas, true) => OP_SETQ,
        (StoreCmd::Add, false) => OP_ADD,
        (StoreCmd::Add, true) => OP_ADDQ,
        (StoreCmd::Replace, false) => OP_REPLACE,
        (StoreCmd::Replace, true) => OP_REPLACEQ,
        (StoreCmd::Append, false) => OP_APPEND,
        (StoreCmd::Append, true) => OP_APPENDQ,
        (StoreCmd::Prepend, false) => OP_PREPEND,
        (StoreCmd::Prepend, true) => OP_PREPENDQ,
    };

    let mut extras_buf = [0u8; 8];
    let extras: &[u8] = match cmd {
        StoreCmd::Append | StoreCmd::Prepend => &[],
        _ => {
            extras_buf[0..4].copy_from_slice(&flags.to_be_bytes());
            extras_buf[4..8].copy_from_slice(&expiration.to_be_bytes());
            &extras_buf
        }
    };

    let req_cas = if cmd == StoreCmd::Cas { cas } else { 0 };
    write_bin_req(stream, opcode, key, extras, value, req_cas)?;
    stream.flush()?;

    if noreply {
        return Ok(());
    }
    let res = read_bin_res(stream)?;
    map_bin_status(res.status)
}

fn bin_get_single<S: Read + Write>(
    stream: &mut S,
    key: &[u8],
) -> Result<Option<RawItem>, ProtoError> {
    write_bin_req(stream, OP_GET, key, &[], &[], 0)?;
    stream.flush()?;
    let res = read_bin_res(stream)?;
    if res.status == BIN_STATUS_KEY_NOT_FOUND {
        return Ok(None);
    }
    map_bin_status(res.status)?;
    let flags = if res.extras.len() >= 4 {
        u32::from_be_bytes([res.extras[0], res.extras[1], res.extras[2], res.extras[3]])
    } else {
        0
    };
    Ok(Some(RawItem {
        key: key.to_vec(),
        value: res.value,
        flags,
        cas: res.cas,
    }))
}

fn bin_get_multi<S: Read + Write>(
    stream: &mut S,
    keys: &[&[u8]],
) -> Result<Vec<RawItem>, ProtoError> {
    for k in keys {
        write_bin_req(stream, OP_GETKQ, k, &[], &[], 0)?;
    }
    write_bin_req(stream, OP_NOOP, &[], &[], &[], 0)?;
    stream.flush()?;

    let mut items = Vec::new();
    loop {
        let res = read_bin_res(stream)?;
        if res.opcode == OP_NOOP {
            break;
        }
        if res.status == BIN_STATUS_OK {
            let flags = if res.extras.len() >= 4 {
                u32::from_be_bytes([res.extras[0], res.extras[1], res.extras[2], res.extras[3]])
            } else {
                0
            };
            items.push(RawItem {
                key: res.key,
                value: res.value,
                flags,
                cas: res.cas,
            });
        }
    }
    Ok(items)
}

fn bin_delete<S: Read + Write>(
    stream: &mut S,
    key: &[u8],
    noreply: bool,
) -> Result<(), ProtoError> {
    let op = if noreply { OP_DELETEQ } else { OP_DELETE };
    write_bin_req(stream, op, key, &[], &[], 0)?;
    stream.flush()?;
    if noreply {
        return Ok(());
    }
    let res = read_bin_res(stream)?;
    map_bin_status(res.status)
}

fn bin_incr_decr<S: Read + Write>(
    stream: &mut S,
    is_incr: bool,
    key: &[u8],
    delta: u64,
    initial: Option<u64>,
    expiry: u32,
    noreply: bool,
) -> Result<u64, ProtoError> {
    let op = match (is_incr, noreply) {
        (true, false) => OP_INCREMENT,
        (true, true) => OP_INCREMENTQ,
        (false, false) => OP_DECREMENT,
        (false, true) => OP_DECREMENTQ,
    };
    let mut extras = [0u8; 20];
    extras[0..8].copy_from_slice(&delta.to_be_bytes());
    let (init_val, exp_val) = match initial {
        Some(v) => (v, expiry),
        // 0xffff_ffff in binary protocol means "do not create if missing"
        None => (0, u32::MAX),
    };
    extras[8..16].copy_from_slice(&init_val.to_be_bytes());
    extras[16..20].copy_from_slice(&exp_val.to_be_bytes());

    write_bin_req(stream, op, key, &extras, &[], 0)?;
    stream.flush()?;
    if noreply {
        return Ok(0);
    }
    let res = read_bin_res(stream)?;
    map_bin_status(res.status)?;
    if res.value.len() < 8 {
        return Err(ProtoError::Code(ResultCode::ProtocolError));
    }
    Ok(u64::from_be_bytes([
        res.value[0],
        res.value[1],
        res.value[2],
        res.value[3],
        res.value[4],
        res.value[5],
        res.value[6],
        res.value[7],
    ]))
}

fn bin_touch<S: Read + Write>(
    stream: &mut S,
    key: &[u8],
    expiration: u32,
) -> Result<(), ProtoError> {
    let extras = expiration.to_be_bytes();
    write_bin_req(stream, OP_TOUCH, key, &extras, &[], 0)?;
    stream.flush()?;
    let res = read_bin_res(stream)?;
    map_bin_status(res.status)
}

fn bin_flush<S: Read + Write>(stream: &mut S, delay: u32, noreply: bool) -> Result<(), ProtoError> {
    let op = if noreply { OP_FLUSHQ } else { OP_FLUSH };
    let extras_buf = delay.to_be_bytes();
    let extras: &[u8] = if delay > 0 { &extras_buf } else { &[] };
    write_bin_req(stream, op, &[], extras, &[], 0)?;
    stream.flush()?;
    if noreply {
        return Ok(());
    }
    let res = read_bin_res(stream)?;
    map_bin_status(res.status)
}

fn bin_stats<S: Read + Write>(
    stream: &mut S,
    args: Option<&str>,
) -> Result<Vec<(String, String)>, ProtoError> {
    let key = args.map(str::as_bytes).unwrap_or(&[]);
    write_bin_req(stream, OP_STAT, key, &[], &[], 0)?;
    stream.flush()?;
    let mut out = Vec::new();
    loop {
        let res = read_bin_res(stream)?;
        map_bin_status(res.status)?;
        if res.key.is_empty() && res.value.is_empty() {
            break;
        }
        out.push((
            String::from_utf8_lossy(&res.key).into_owned(),
            String::from_utf8_lossy(&res.value).into_owned(),
        ));
    }
    Ok(out)
}

fn bin_version<S: Read + Write>(stream: &mut S) -> Result<String, ProtoError> {
    write_bin_req(stream, OP_VERSION, &[], &[], &[], 0)?;
    stream.flush()?;
    let res = read_bin_res(stream)?;
    map_bin_status(res.status)?;
    Ok(String::from_utf8_lossy(&res.value).into_owned())
}
