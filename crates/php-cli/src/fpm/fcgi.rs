//! The FastCGI wire protocol (`sapi/fpm/fpm/fastcgi.c`, 8-byte records).
//!
//! Hand-written rather than taken from a crate: the framing is 60 lines and
//! the only Rust FastCGI crates are server *frameworks* that bring their own
//! request model; CLAUDE.md's reuse rule asks for behaviour parity, and the
//! reference implementation here is the specification. The parser is
//! incremental (`feed`), so a record split across reads is fine.

pub const VERSION_1: u8 = 1;
pub const BEGIN_REQUEST: u8 = 1;
pub const ABORT_REQUEST: u8 = 2;
pub const END_REQUEST: u8 = 3;
pub const PARAMS: u8 = 4;
pub const STDIN: u8 = 5;
pub const STDOUT: u8 = 6;
pub const STDERR: u8 = 7;
pub const DATA: u8 = 8;
pub const GET_VALUES: u8 = 9;
pub const GET_VALUES_RESULT: u8 = 10;

pub const RESPONDER: u16 = 1;
pub const REQUEST_COMPLETE: u8 = 0;
pub const CANT_MPX_CONN: u8 = 1;
pub const UNKNOWN_ROLE: u8 = 3;

pub const KEEP_CONN: u8 = 1;

/// The largest content a single record may carry (`FCGI_MAX_CONTENT_LEN`).
pub const MAX_CONTENT: usize = 0xffff;
/// The record content size the reference uses for its writes
/// (`sizeof(req->out_buf)` in main/fastcgi.c).
pub const BUF_SIZE: usize = 8 * 1024;
pub const WRITE_CHUNK: usize = BUF_SIZE;

#[derive(Clone, Debug, PartialEq)]
pub struct Record {
    pub ty: u8,
    pub id: u16,
    pub content: Vec<u8>,
    pub padding: u8,
}

/// Incremental record reader: bytes in, whole records out.
#[derive(Default)]
pub struct Reader {
    buf: Vec<u8>,
}

impl Reader {
    pub fn feed(&mut self, bytes: &[u8]) {
        self.buf.extend_from_slice(bytes);
    }

    /// The next whole record, if one is buffered.
    pub fn next_record(&mut self) -> Option<Record> {
        if self.buf.len() < 8 {
            return None;
        }
        let version = self.buf[0];
        // a bad version cannot be resynchronised; the caller drops the
        // connection (fcgi_read_request does the same)
        if version != VERSION_1 {
            return None;
        }
        let clen = u16::from_be_bytes([self.buf[4], self.buf[5]]) as usize;
        let pad = self.buf[6] as usize;
        if self.buf.len() < 8 + clen + pad {
            return None;
        }
        let rec = Record {
            ty: self.buf[1],
            id: u16::from_be_bytes([self.buf[2], self.buf[3]]),
            content: self.buf[8..8 + clen].to_vec(),
            padding: self.buf[6],
        };
        self.buf.drain(..8 + clen + pad);
        Some(rec)
    }

    /// True when the buffer holds a partial record whose version byte is
    /// wrong: the peer is not speaking FastCGI.
    pub fn desynced(&self) -> bool {
        self.buf.first().is_some_and(|&v| v != VERSION_1)
    }

    /// The bytes still waiting for the rest of a record.
    pub fn pending(&self) -> &[u8] {
        &self.buf
    }
}

/// One record, ready for the wire.
pub fn encode(ty: u8, id: u16, content: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(8 + content.len() + 8);
    encode_into(&mut out, ty, id, content);
    out
}

pub fn encode_into(out: &mut Vec<u8>, ty: u8, id: u16, content: &[u8]) {
    out.push(VERSION_1);
    out.push(ty);
    out.extend_from_slice(&id.to_be_bytes());
    out.extend_from_slice(&(content.len() as u16).to_be_bytes());
    out.push(0);
    out.push(0);
    out.extend_from_slice(content);
}

/// Write `content` as one or more records of `ty` (the reference splits at
/// `FCGI_BUF_SIZE - FCGI_HEADER_LEN`), then the empty record that ends the
/// stream.
pub fn write_stream(
    out: &mut Vec<u8>,
    ty: u8,
    id: u16,
    content: &[u8],
    chunk: usize,
    terminate: bool,
) {
    for part in content.chunks(chunk.max(1)) {
        encode_into(out, ty, id, part);
    }
    if terminate {
        encode_into(out, ty, id, &[]);
    }
}

/// The `BEGIN_REQUEST` body: roleB1 roleB0 flags reserved[5].
pub fn begin_request_body(role: u16, flags: u8) -> Vec<u8> {
    let mut b = role.to_be_bytes().to_vec();
    b.push(flags);
    b.extend_from_slice(&[0; 5]);
    b
}

/// `END_REQUEST`: app status, protocol status, 3 reserved bytes.
pub fn end_request_body(app_status: i32, proto_status: u8) -> Vec<u8> {
    let mut b = app_status.to_be_bytes().to_vec();
    b.push(proto_status);
    b.extend_from_slice(&[0; 3]);
    b
}

/// Whether a `BEGIN_REQUEST` role is one the reference accepts
/// (`fcgi_read_request`: only RESPONDER; anything else gets UNKNOWN_ROLE).
pub fn is_supported_role(role: u16) -> bool {
    role == RESPONDER
}

/// Decode `PARAMS`/`GET_VALUES` name-value pairs. `Err(())` means the record
/// is truncated, which `fcgi_read_nvpair` rejects.
pub fn parse_nvpair(data: &[u8]) -> Result<Vec<(Vec<u8>, Vec<u8>)>, ()> {
    let mut out = Vec::new();
    let mut p = 0usize;
    while p < data.len() {
        let (nlen, used) = read_len(data, p)?;
        p += used;
        let (vlen, used) = read_len(data, p)?;
        p += used;
        let end = p
            .checked_add(nlen)
            .and_then(|x| x.checked_add(vlen))
            .ok_or(())?;
        if end > data.len() {
            return Err(());
        }
        out.push((data[p..p + nlen].to_vec(), data[p + nlen..end].to_vec()));
        p = end;
    }
    Ok(out)
}

fn read_len(data: &[u8], p: usize) -> Result<(usize, usize), ()> {
    let b = *data.get(p).ok_or(())?;
    if b & 0x80 == 0 {
        return Ok((b as usize, 1));
    }
    if p + 4 > data.len() {
        return Err(());
    }
    let n = (((b & 0x7f) as usize) << 24)
        | ((data[p + 1] as usize) << 16)
        | ((data[p + 2] as usize) << 8)
        | data[p + 3] as usize;
    Ok((n, 4))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nvpair_roundtrip() {
        let mut data = Vec::new();
        for (n, v) in [("A", "1"), ("SCRIPT_FILENAME", "/x/y.php")] {
            assert!(n.len() < 128);
            data.push(n.len() as u8);
            data.push(v.len() as u8);
            data.extend_from_slice(n.as_bytes());
            data.extend_from_slice(v.as_bytes());
        }
        let got = parse_nvpair(&data).unwrap();
        assert_eq!(got.len(), 2);
        assert_eq!(got[1].1, b"/x/y.php");
    }

    #[test]
    fn record_split_across_reads() {
        let bytes = encode(BEGIN_REQUEST, 1, &begin_request_body(RESPONDER, 0));
        let mut r = Reader::default();
        r.feed(&bytes[..5]);
        assert!(r.next_record().is_none());
        r.feed(&bytes[5..]);
        let rec = r.next_record().unwrap();
        assert_eq!(rec.ty, BEGIN_REQUEST);
        assert_eq!(rec.id, 1);
        assert_eq!(rec.content.len(), 8);
    }

    #[test]
    fn long_nvpair_length() {
        let name = vec![b'N'; 200];
        let value = vec![b'V'; 300];
        let mut data = vec![0x80, 0, 0, 200, 0x80, 0, 0x01, 0x2c];
        data.extend_from_slice(&name);
        data.extend_from_slice(&value);
        let got = parse_nvpair(&data).unwrap();
        assert_eq!(got[0].0.len(), 200);
        assert_eq!(got[0].1.len(), 300);
    }
}
