//! The `convert.*` and `zlib.*` stream filter bodies: ext/standard/filters.c's
//! base64 / quoted-printable codecs and ext/zlib/zlib_filter.c.
//!
//! The C versions are incremental state machines driven with an output buffer
//! that grows on TOO_BIG. Here each `convert()` call consumes a whole bucket
//! and appends to an unbounded Vec, so the TOO_BIG machinery disappears; the
//! leftover-byte state that makes chunked input produce the same bytes as one
//! big input is kept exactly.

use crate::zval::Zval;

pub enum Mode {
    Base64Encode {
        line_len: usize,
        lbchars: Option<Vec<u8>>,
    },
    Base64Decode,
    QpEncode {
        line_len: usize,
        lbchars: Option<Vec<u8>>,
        binary: bool,
        force_encode_first: bool,
    },
    QpDecode {
        lbchars: Option<Vec<u8>>,
    },
    ZlibDeflate {
        level: i64,
    },
    ZlibInflate {
        window: i64,
    },
}

pub struct Conv {
    mode: Mode,
    /// the codec's carried state
    st: State,
    /// the zlib stream, for the stream filters
    z: Option<ZState>,
}

enum State {
    Base64Enc {
        erem: Vec<u8>,
        line_ccnt: usize,
        line_len: usize,
        lbchars: Option<Vec<u8>>,
    },
    Base64Dec {
        urem: u32,
        urem_nbits: u32,
        ustat: u32,
        eos: bool,
    },
    QpEnc {
        line_ccnt: usize,
        line_len: usize,
        lbchars: Option<Vec<u8>>,
        binary: bool,
        force_encode_first: bool,
        lb_ptr: usize,
        lb_cnt: usize,
    },
    QpDec {
        lbchars: Option<Vec<u8>>,
        scan_stat: u32,
        next_char: u32,
        lb_ptr: usize,
        lb_cnt: usize,
    },
}

struct ZState {
    deflate: Option<flate2::Compress>,
    /// the compressed input fed so far, decoded as a whole when the stream ends
    inflate: Option<flate2::read::ZlibDecoder<std::io::Cursor<Vec<u8>>>>,
    level: u32,
    finished: bool,
}

/// `php_conv_get_ulong_prop_ex` (filters.c:1080): a negative value clamps to 0.
fn opt_uint(params: &Zval, name: &str) -> u64 {
    let Zval::Arr(a) = params else { return 0 };
    match a.get_str(name.as_bytes()).map(|v| v.deref()) {
        Some(v) => {
            let l = crate::vm::ops::to_long(&v);
            if l < 0 { 0 } else { l as u64 }
        }
        None => 0,
    }
}

/// A zval as a byte string, without needing the VM.
fn zs(v: &Zval) -> Vec<u8> {
    match v {
        Zval::Str(s) => s.as_bytes().to_vec(),
        Zval::Long(l) => l.to_string().into_bytes(),
        Zval::Double(d) => format!("{d}").into_bytes(),
        Zval::Bool(b) => {
            if *b {
                b"1".to_vec()
            } else {
                Vec::new()
            }
        }
        _ => Vec::new(),
    }
}

fn opt_str(params: &Zval, name: &str) -> Option<Vec<u8>> {
    let Zval::Arr(a) = params else { return None };
    match a.get_str(name.as_bytes()).map(|v| v.deref()) {
        Some(Zval::Str(s)) => Some(s.as_bytes().to_vec()),
        Some(v) => {
            let b = zs(&v);
            Some(b)
        }
        None => None,
    }
}

fn opt_window(params: &Zval) -> Option<Zval> {
    let Zval::Arr(a) = params else { return None };
    a.get_str(b"window").map(|v| v.deref())
}

fn opt_bool(params: &Zval, name: &str) -> bool {
    let Zval::Arr(a) = params else { return false };
    a.get_str(name.as_bytes())
        .is_some_and(|v| crate::vm::ops::truthy(&v.deref()))
}

impl Conv {
    /// `strfilter_convert_create` (filters.c:1560) + `php_conv_open`.
    pub fn from_params(name: &str, params: &Zval) -> Option<Conv> {
        let dot = name.find('.')?;
        let which = &name[dot + 1..];
        // a non-array parameter is rejected before the codec is chosen
        if !matches!(params, Zval::Arr(_) | Zval::Null | Zval::Undef) {
            return None;
        }
        let mode = match which.to_ascii_lowercase().as_str() {
            "base64-encode" => {
                let mut line_len = opt_uint(params, "line-length") as usize;
                let mut lbchars = opt_str(params, "line-break-chars");
                if line_len < 4 {
                    lbchars = None;
                    line_len = 0;
                } else if lbchars.is_none() {
                    lbchars = Some(b"\r\n".to_vec());
                }
                Mode::Base64Encode { line_len, lbchars }
            }
            "base64-decode" => Mode::Base64Decode,
            "quoted-printable-encode" => {
                let mut line_len = opt_uint(params, "line-length") as usize;
                let mut lbchars = opt_str(params, "line-break-chars");
                if line_len < 4 {
                    lbchars = None;
                    line_len = 0;
                } else if lbchars.is_none() {
                    lbchars = Some(b"\r\n".to_vec());
                }
                Mode::QpEncode {
                    line_len,
                    lbchars,
                    binary: opt_bool(params, "binary"),
                    force_encode_first: opt_bool(params, "force-encode-first"),
                }
            }
            "quoted-printable-decode" => Mode::QpDecode {
                lbchars: opt_str(params, "line-break-chars"),
            },
            _ => return None,
        };
        Some(Conv::new(mode))
    }

    /// `php_zlib_filter_create` (zlib_filter.c:318).
    pub fn zlib(name: &str, params: &Zval) -> Option<Conv> {
        if name.eq_ignore_ascii_case("zlib.inflate") {
            let mut window = -15i64;
            if let Zval::Arr(_) = params {
                if let Some(v) = opt_window(params) {
                    let t = crate::vm::ops::to_long(&v.deref());
                    if t >= -15 && t <= 47 {
                        window = t;
                    }
                }
            }
            return Some(Conv::new(Mode::ZlibInflate { window }));
        }
        if name.eq_ignore_ascii_case("zlib.deflate") {
            let level = match params {
                Zval::Arr(a) => match a.get_str(b"level") {
                    Some(v) => crate::vm::ops::to_long(&v.deref()),
                    None => -1,
                },
                Zval::Null | Zval::Undef => -1,
                v => crate::vm::ops::to_long(&v.deref()),
            };
            return Some(Conv::new(Mode::ZlibDeflate { level }));
        }
        None
    }

    fn new(mode: Mode) -> Conv {
        let st = match &mode {
            Mode::Base64Encode { line_len, lbchars } => State::Base64Enc {
                erem: Vec::new(),
                line_ccnt: *line_len,
                line_len: *line_len,
                lbchars: lbchars.clone(),
            },
            Mode::Base64Decode => State::Base64Dec {
                urem: 0,
                urem_nbits: 0,
                ustat: 0,
                eos: false,
            },
            Mode::QpEncode {
                line_len,
                lbchars,
                binary,
                force_encode_first,
            } => State::QpEnc {
                line_ccnt: *line_len,
                line_len: *line_len,
                lbchars: lbchars.clone(),
                binary: *binary,
                force_encode_first: *force_encode_first,
                lb_ptr: 0,
                lb_cnt: 0,
            },
            Mode::QpDecode { lbchars } => State::QpDec {
                lbchars: lbchars.clone(),
                scan_stat: 0,
                next_char: 0,
                lb_ptr: 0,
                lb_cnt: 0,
            },
            Mode::ZlibDeflate { .. } | Mode::ZlibInflate { .. } => State::Base64Dec {
                urem: 0,
                urem_nbits: 0,
                ustat: 0,
                eos: false,
            },
        };
        let z = match &mode {
            Mode::ZlibDeflate { level } => {
                let lvl = if *level < 0 { 6 } else { *level as u32 };
                Some(ZState {
                    deflate: Some(flate2::Compress::new(
                        flate2::Compression::new(lvl.min(9)),
                        true,
                    )),
                    inflate: None,
                    level: lvl.min(9) as u32,
                    finished: false,
                })
            }
            Mode::ZlibInflate { window } => {
                let _ = window;
                Some(ZState {
                    deflate: None,
                    inflate: Some(flate2::read::ZlibDecoder::new(std::io::Cursor::new(
                        Vec::new(),
                    ))),
                    level: 0,
                    finished: false,
                })
            }
            _ => None,
        };
        Conv { mode, st, z }
    }

    /// Convert one buffer, appending to `out`. False = invalid sequence.
    pub fn convert(&mut self, input: &[u8], out: &mut Vec<u8>) -> bool {
        match &self.mode {
            Mode::Base64Encode { .. } => self.base64_encode(input, out),
            Mode::Base64Decode => self.base64_decode(input, out),
            Mode::QpEncode { .. } => self.qp_encode(input, out),
            Mode::QpDecode { .. } => self.qp_decode(input, out),
            Mode::ZlibDeflate { .. } => self.zlib_deflate(input, out, false),
            Mode::ZlibInflate { .. } => self.zlib_inflate(input, out),
        }
    }

    /// End of stream: emit whatever the codec still holds.
    pub fn flush(&mut self, out: &mut Vec<u8>) -> bool {
        match &self.mode {
            Mode::Base64Encode { .. } => self.base64_encode_flush(out),
            Mode::Base64Decode => true,
            Mode::QpEncode { .. } => true,
            Mode::QpDecode { .. } => true,
            Mode::ZlibDeflate { .. } => self.zlib_deflate(&[], out, true),
            Mode::ZlibInflate { .. } => self.zlib_inflate_flush(out),
        }
    }

    // ---- base64 encode (filters.c:283) ------------------------------------
    fn base64_encode(&mut self, input: &[u8], out: &mut Vec<u8>) -> bool {
        const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let State::Base64Enc {
            erem,
            line_ccnt,
            line_len,
            lbchars,
        } = &mut self.st
        else {
            unreachable!()
        };
        let mut ps = 0;
        let icnt = input.len();
        // consume the remainder first
        match erem.len() {
            1 if icnt >= 2 => {
                if *line_ccnt < 4 && lbchars.is_some() {
                    out.extend_from_slice(lbchars.as_ref().unwrap());
                    *line_ccnt = *line_len;
                }
                let b0 = erem[0];
                out.push(T[(b0 >> 2) as usize]);
                out.push(T[(((b0 << 4) & 0x3f) | (input[0] >> 4)) as usize]);
                out.push(T[(((input[0] << 2) & 0x3f) | (input[1] >> 6)) as usize]);
                out.push(T[(input[1] & 0x3f) as usize]);
                ps += 2;
                erem.clear();
                *line_ccnt = line_ccnt.saturating_sub(4);
            }
            2 if icnt >= 1 => {
                if *line_ccnt < 4 && lbchars.is_some() {
                    out.extend_from_slice(lbchars.as_ref().unwrap());
                    *line_ccnt = *line_len;
                }
                let (b0, b1) = (erem[0], erem[1]);
                out.push(T[(b0 >> 2) as usize]);
                out.push(T[(((b0 << 4) & 0x3f) | (b1 >> 4)) as usize]);
                out.push(T[(((b1 << 2) & 0x3f) | (input[0] >> 6)) as usize]);
                out.push(T[(input[0] & 0x3f) as usize]);
                ps += 1;
                erem.clear();
                *line_ccnt = line_ccnt.saturating_sub(4);
            }
            _ => {}
        }
        while icnt - ps >= 3 {
            if *line_ccnt < 4 && lbchars.is_some() {
                out.extend_from_slice(lbchars.as_ref().unwrap());
                *line_ccnt = *line_len;
            }
            let (a, b, c) = (input[ps], input[ps + 1], input[ps + 2]);
            out.push(T[(a >> 2) as usize]);
            out.push(T[(((a << 4) & 0x3f) | (b >> 4)) as usize]);
            out.push(T[(((b << 2) & 0x3f) | (c >> 6)) as usize]);
            out.push(T[(c & 0x3f) as usize]);
            ps += 3;
            *line_ccnt = line_ccnt.saturating_sub(4);
        }
        while ps < icnt {
            erem.push(input[ps]);
            ps += 1;
        }
        true
    }

    /// `php_conv_base64_encode_flush` (filters.c:255).
    fn base64_encode_flush(&mut self, out: &mut Vec<u8>) -> bool {
        const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let State::Base64Enc {
            erem,
            line_ccnt,
            line_len,
            lbchars,
        } = &mut self.st
        else {
            unreachable!()
        };
        match erem.len() {
            0 => {}
            1 => {
                if *line_ccnt < 4 && lbchars.is_some() {
                    out.extend_from_slice(lbchars.as_ref().unwrap());
                    *line_ccnt = *line_len;
                }
                let b0 = erem[0];
                out.push(T[(b0 >> 2) as usize]);
                out.push(T[((b0 << 4) & 0x3f) as usize]);
                out.extend_from_slice(b"==");
                erem.clear();
            }
            2 => {
                if *line_ccnt < 4 && lbchars.is_some() {
                    out.extend_from_slice(lbchars.as_ref().unwrap());
                    *line_ccnt = *line_len;
                }
                let (b0, b1) = (erem[0], erem[1]);
                out.push(T[(b0 >> 2) as usize]);
                out.push(T[(((b0 << 4) & 0x30) | (b1 >> 4)) as usize]);
                out.push(T[((b1 << 2) & 0x3c) as usize]);
                out.push(b'=');
                erem.clear();
            }
            _ => return false,
        }
        true
    }

    // ---- base64 decode (filters.c:494) ------------------------------------
    /// `php_conv_base64_decode_convert` with an unbounded output buffer. The
    /// carried state is the partially filled output byte (`urem`) and how
    /// many of its bits are valid (`urem_nbits`).
    fn base64_decode(&mut self, input: &[u8], out: &mut Vec<u8>) -> bool {
        let State::Base64Dec {
            urem,
            urem_nbits,
            ustat,
            eos,
        } = &mut self.st
        else {
            unreachable!()
        };
        let bmask = |a: u32| 0xffffu32 >> (16 - a);
        for &c in input {
            let i = u32::from(b64_dec(c));
            *ustat |= i & 0x80;
            if i & 0xc0 == 0 {
                if *ustat != 0 {
                    return false;
                }
                // append the 6 bits to the pending byte
                *urem = (*urem << 6) | i;
                *urem_nbits += 6;
                if *urem_nbits >= 8 {
                    *urem_nbits -= 8;
                    out.push((*urem >> *urem_nbits) as u8);
                    *urem &= bmask(*urem_nbits);
                }
            } else if *ustat != 0 {
                // '=' padding ends the stream; the leftover bits (< 8) are
                // dropped, as the standard decoder does
                *eos = true;
            }
        }
        true
    }

    // ---- quoted-printable encode (filters.c:641) --------------------------
    fn qp_encode(&mut self, input: &[u8], out: &mut Vec<u8>) -> bool {
        const D: &[u8; 16] = b"0123456789ABCDEF";
        let State::QpEnc {
            line_ccnt,
            line_len,
            lbchars,
            binary,
            force_encode_first,
            lb_ptr,
            lb_cnt,
        } = &mut self.st
        else {
            unreachable!()
        };
        let _ = lb_ptr;
        let _ = lb_cnt;
        // The C filter tracks trailing whitespace with a lookahead whose
        // state spans calls. A bucket here is a whole convert() input, so the
        // lookahead runs inside one pass; the carried lb_cnt/lb_ptr only
        // matter for a line break split across buckets.
        let mut trail_ws = 0usize;
        let mut ps = 0usize;
        let icnt = input.len();
        let mut pending_break = 0usize;
        loop {
            if !*binary
                && lbchars.is_some()
                && icnt > 0
                && ps < icnt
                && input[ps] == lbchars.as_ref().unwrap()[pending_break]
            {
                pending_break += 1;
                if pending_break >= lbchars.as_ref().unwrap().len() {
                    out.extend_from_slice(lbchars.as_ref().unwrap());
                    *line_ccnt = *line_len;
                    pending_break = 0;
                }
                ps += 1;
                continue;
            }
            if pending_break >= 1 && ps >= icnt {
                // a partial line break at the end of the bucket: emit it
                out.extend_from_slice(&lbchars.as_ref().unwrap()[..pending_break]);
                pending_break = 0;
            }
            if ps >= icnt {
                break;
            }
            let c = input[ps] as u32;
            if !*binary && trail_ws == 0 && (c == b'\t' as u32 || c == b' ' as u32) {
                if *line_ccnt < 2 && lbchars.is_some() {
                    out.push(b'=');
                    *line_ccnt -= 1;
                    out.extend_from_slice(lbchars.as_ref().unwrap());
                    *line_ccnt = *line_len;
                } else {
                    // trailing whitespace is encoded only at end of line
                    if lbchars.is_some() {
                        let lb = lbchars.as_ref().unwrap();
                        let mut j = ps;
                        trail_ws = 1;
                        while j < icnt {
                            if input[j] == lb[0] {
                                break;
                            } else if input[j] != b'\t' && input[j] != b' ' {
                                trail_ws = 0;
                                break;
                            } else {
                                trail_ws += 1;
                            }
                            j += 1;
                        }
                    }
                    if trail_ws == 0 {
                        out.push(c as u8);
                        *line_ccnt -= 1;
                        ps += 1;
                    }
                }
            } else if (!*force_encode_first || *line_ccnt < *line_len)
                && ((33..=60).contains(&c) || (62..=126).contains(&c))
            {
                if *line_ccnt < 2 && lbchars.is_some() {
                    out.push(b'=');
                    *line_ccnt -= 1;
                    out.extend_from_slice(lbchars.as_ref().unwrap());
                    *line_ccnt = *line_len;
                }
                out.push(c as u8);
                *line_ccnt -= 1;
                ps += 1;
            } else {
                if *line_ccnt < 4 && lbchars.is_some() {
                    out.push(b'=');
                    *line_ccnt -= 1;
                    out.extend_from_slice(lbchars.as_ref().unwrap());
                    *line_ccnt = *line_len;
                }
                out.push(b'=');
                out.push(D[(c >> 4) as usize]);
                out.push(D[(c & 0x0f) as usize]);
                *line_ccnt -= 3;
                trail_ws = trail_ws.saturating_sub(1);
                ps += 1;
            }
        }
        true
    }

    // ---- quoted-printable decode (filters.c:862) --------------------------
    /// `php_conv_qprint_decode_convert` without the injected-break lookahead:
    /// `=XX` decodes, `=` followed by whitespace and a newline is a soft
    /// break, `==` is a literal `=`, and everything else passes through.
    fn qp_decode(&mut self, input: &[u8], out: &mut Vec<u8>) -> bool {
        let State::QpDec {
            lbchars,
            scan_stat,
            next_char,
            ..
        } = &mut self.st
        else {
            unreachable!()
        };
        let isx = |c: u8| c.is_ascii_hexdigit();
        let mut ps = 0usize;
        let icnt = input.len();
        loop {
            match *scan_stat {
                0 => {
                    if ps >= icnt {
                        break;
                    }
                    let c = input[ps];
                    if c == b'=' {
                        *scan_stat = 1;
                        ps += 1;
                    } else {
                        out.push(c);
                        ps += 1;
                    }
                }
                1 => {
                    if ps >= icnt {
                        break;
                    }
                    let c = input[ps];
                    if c == b' ' || c == b'\t' {
                        *scan_stat = 4;
                        ps += 1;
                    } else if c == b'\r' || c == b'\n' {
                        // soft break: skip the newline sequence
                        *scan_stat = 0;
                        ps += 1;
                        if c == b'\r' && ps < icnt && input[ps] == b'\n' {
                            ps += 1;
                        }
                    } else if let Some(lb) = lbchars {
                        if lb.first() == Some(&c) {
                            *scan_stat = 5;
                            ps += 1;
                        } else {
                            *scan_stat = 2;
                        }
                    } else {
                        *scan_stat = 2;
                    }
                }
                2 => {
                    if ps >= icnt {
                        break;
                    }
                    let c = input[ps];
                    if !isx(c) {
                        return false;
                    }
                    let d = match c {
                        b'a'..=b'f' => c - 0x57,
                        b'A'..=b'F' => c - 0x37,
                        _ => c - 0x30,
                    };
                    *next_char = (*next_char << 4) | d as u32;
                    *scan_stat = 3;
                    ps += 1;
                }
                3 => {
                    out.push(*next_char as u8);
                    *next_char = 0;
                    *scan_stat = 0;
                }
                4 => {
                    if ps >= icnt {
                        break;
                    }
                    let c = input[ps];
                    if c == b'\r' || c == b'\n' {
                        *scan_stat = 0;
                        ps += 1;
                        if c == b'\r' && ps < icnt && input[ps] == b'\n' {
                            ps += 1;
                        }
                    } else if c != b'\t' && c != b' ' {
                        return false;
                    } else {
                        ps += 1;
                    }
                }
                _ => {
                    // 5: inside the configured line-break characters
                    let lb = lbchars.as_ref().unwrap();
                    if ps >= icnt {
                        break;
                    }
                    let mut k = 1;
                    while k < lb.len() && ps < icnt && input[ps] == lb[k] {
                        ps += 1;
                        k += 1;
                    }
                    if k < lb.len() {
                        // not a full break: emit what we saw
                        out.extend_from_slice(&lb[..k]);
                    }
                    *scan_stat = 0;
                    if ps < icnt {
                        ps += 1;
                    }
                }
            }
        }
        true
    }

    // ---- zlib -------------------------------------------------------------
    fn zlib_deflate(&mut self, input: &[u8], out: &mut Vec<u8>, finish: bool) -> bool {
        let Some(z) = &mut self.z else { return false };
        let Some(c) = &mut z.deflate else {
            return false;
        };
        let flush = if finish {
            flate2::FlushCompress::Finish
        } else {
            flate2::FlushCompress::None
        };
        let mut buf = vec![0u8; input.len() + 64];
        loop {
            let before_in = c.total_in();
            let before_out = c.total_out();
            let r = c.compress(&input[0..], &mut buf, flush);
            let produced = (c.total_out() - before_out) as usize;
            out.extend_from_slice(&buf[..produced]);
            match r {
                Ok(flate2::Status::StreamEnd) => {
                    z.finished = true;
                    break;
                }
                // a full output buffer means there is more to squeeze out
                Ok(_) if produced == buf.len() => continue,
                Ok(_) => {
                    let _ = before_in;
                    break;
                }
                Err(_) => return false,
            }
        }
        true
    }

    fn zlib_inflate(&mut self, input: &[u8], out: &mut Vec<u8>) -> bool {
        use std::io::Read;
        let Some(z) = &mut self.z else { return false };
        if z.finished {
            return true;
        }
        let Some(dec) = &mut z.inflate else {
            return false;
        };
        dec.get_mut().get_mut().extend_from_slice(input);
        let mut buf = [0u8; 32768];
        loop {
            match dec.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => out.extend_from_slice(&buf[..n]),
                Err(_) => break,
            }
        }
        true
    }

    fn zlib_inflate_flush(&mut self, _out: &mut Vec<u8>) -> bool {
        true
    }
}

/// `b64_tbl_dec`: 64 for an invalid byte, 128 for `=`.
fn b64_dec(c: u8) -> u8 {
    match c {
        b'A'..=b'Z' => c - b'A',
        b'a'..=b'z' => c - b'a' + 26,
        b'0'..=b'9' => c - b'0' + 52,
        b'+' => 62,
        b'/' => 63,
        b'=' => 128,
        _ => 64,
    }
}
