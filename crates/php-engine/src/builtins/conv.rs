//! The `convert.*` and `zlib.*` stream filter bodies: ext/standard/filters.c's
//! base64 / quoted-printable codecs and ext/zlib/zlib_filter.c.
//!
//! The C versions are incremental state machines driven with an output buffer
//! that grows on TOO_BIG. Here each `convert()` call consumes a whole bucket
//! and appends to an unbounded Vec, so the TOO_BIG machinery disappears; the
//! leftover-byte state that makes chunked input produce the same bytes as one
//! big input is kept exactly.

use crate::zval::Zval;
#[cfg(feature = "ext-zlib")]
use libz_sys as zlib_sys;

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
    #[cfg(feature = "ext-zlib")]
    ZlibDeflate {
        level: i64,
        window: i64,
        memory: i64,
    },
    #[cfg(feature = "ext-zlib")]
    ZlibInflate {
        window: i64,
    },
}

pub struct Conv {
    mode: Mode,
    /// the codec's carried state
    st: State,
    /// the zlib stream, for the stream filters
    #[cfg(feature = "ext-zlib")]
    z: Option<ZState>,
    /// the `zError()` text of a failed zlib filter, reported as a notice
    pub error: Option<&'static str>,
    /// `PHP_CONV_ERR_INVALID_SEQ`: filters.c:1352's warning names the filter
    pub invalid_seq: bool,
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
    },
    QpDec {
        lbchars: Option<Vec<u8>>,
        scan_stat: u32,
        next_char: u32,
        lb_ptr: u32,
        lb_cnt: u32,
    },
}

/// `php_zlib_filter_data` (zlib_filter.c:26): the z_stream plus its fixed
/// 0x8000 input/output buffers.
#[cfg(feature = "ext-zlib")]
struct ZState {
    // boxed: zlib keeps a back-pointer into the z_stream, so it may not move
    st: Box<super::zlib::ZStream>,
    /// `data->finished`: deflate has a flush pending, inflate saw Z_STREAM_END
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

#[cfg(feature = "ext-zlib")]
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
    #[cfg(feature = "ext-zlib")]
    pub fn zlib(vm: &mut crate::vm::Vm, name: &str, params: &Zval) -> Option<Conv> {
        // php_error_docref(NULL, ...) prefixes the running function's name
        fn docref(vm: &mut crate::vm::Vm, msg: String) {
            let fname = vm.current_function_name();
            vm.warn(format!("{fname}(): {msg}"));
        }
        // zlib_filter.c:352 looks the options up in HASH_OF(params), so an
        // object's properties count too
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
        if name.eq_ignore_ascii_case("zlib.inflate") {
            let mut window = -15i64;
            if let Some(v) = opt_window(params) {
                let t = crate::vm::ops::to_long(&v.deref());
                if !(-15..=47).contains(&t) {
                    docref(vm, format!("Invalid parameter given for window size ({t})"));
                } else {
                    window = t;
                }
            }
            return Some(Conv::new(Mode::ZlibInflate { window }));
        }
        if name.eq_ignore_ascii_case("zlib.deflate") {
            let mut level = -1i64;
            let mut window = -15i64;
            let mut memory = super::zlib::MAX_MEM_LEVEL as i64;
            match params {
                Zval::Arr(a) => {
                    if let Some(v) = a.get_str(b"memory") {
                        let t = crate::vm::ops::to_long(&v.deref());
                        if !(1..=super::zlib::MAX_MEM_LEVEL as i64).contains(&t) {
                            docref(
                                vm,
                                format!("Invalid parameter given for memory level ({t})"),
                            );
                        } else {
                            memory = t;
                        }
                    }
                    if let Some(v) = a.get_str(b"window") {
                        let t = crate::vm::ops::to_long(&v.deref());
                        if !(-15..=31).contains(&t) {
                            docref(vm, format!("Invalid parameter given for window size ({t})"));
                        } else {
                            window = t;
                        }
                    }
                    if let Some(v) = a.get_str(b"level") {
                        let t = crate::vm::ops::to_long(&v.deref());
                        if !(-1..=9).contains(&t) {
                            docref(vm, format!("Invalid compression level specified. ({t})"));
                        } else {
                            level = t;
                        }
                    }
                }
                Zval::Str(_) | Zval::Double(_) | Zval::Long(_) => {
                    let t = crate::vm::ops::to_long(&params.deref());
                    if !(-1..=9).contains(&t) {
                        docref(vm, format!("Invalid compression level specified. ({t})"));
                    } else {
                        level = t;
                    }
                }
                Zval::Null | Zval::Undef => {}
                _ => docref(vm, "Invalid filter parameter, ignored".to_string()),
            }
            return Some(Conv::new(Mode::ZlibDeflate {
                level,
                window,
                memory,
            }));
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
            },
            Mode::QpDecode { lbchars } => State::QpDec {
                lbchars: lbchars.clone(),
                scan_stat: 0,
                next_char: 0,
                lb_ptr: 0,
                lb_cnt: 0,
            },
            #[cfg(feature = "ext-zlib")]
            Mode::ZlibDeflate { .. } | Mode::ZlibInflate { .. } => State::Base64Dec {
                urem: 0,
                urem_nbits: 0,
                ustat: 0,
                eos: false,
            },
        };
        #[cfg(feature = "ext-zlib")]
        let z = match &mode {
            #[cfg(feature = "ext-zlib")]
            Mode::ZlibDeflate {
                level,
                window,
                memory,
            } => {
                // boxed before the init: zlib's deflate_state points back at
                // the z_stream, so it must not move afterwards
                let mut st = Box::new(super::zlib::ZStream::new(false));
                // zlib_filter.c:430: deflateInit2(level, Z_DEFLATED, window,
                // memLevel, 0); a bad init just makes the factory fail
                if st.init_deflate(*level as i32, *window as i32, *memory as i32, 0) != 0 {
                    return Conv::new(Mode::Base64Decode);
                }
                Some(ZState { st, finished: true })
            }
            #[cfg(feature = "ext-zlib")]
            Mode::ZlibInflate { window } => {
                let mut st = Box::new(super::zlib::ZStream::new(true));
                if st.init_inflate(*window as i32) != 0 {
                    return Conv::new(Mode::Base64Decode);
                }
                Some(ZState {
                    st,
                    finished: false,
                })
            }
            _ => None,
        };
        Conv {
            mode,
            st,
            #[cfg(feature = "ext-zlib")]
            z,
            error: None,
            invalid_seq: false,
        }
    }

    /// Whether this codec handles the PSFS close/flush flags itself.
    pub fn is_zlib(&self) -> bool {
        #[cfg(feature = "ext-zlib")]
        {
            return matches!(
                self.mode,
                Mode::ZlibDeflate { .. } | Mode::ZlibInflate { .. }
            );
        }
        #[cfg(not(feature = "ext-zlib"))]
        false
    }

    /// As `convert`, but carrying the PSFS flags the zlib filters act on.
    pub fn convert_flags(&mut self, input: &[u8], out: &mut Vec<u8>, flags: i64) -> bool {
        let _ = flags;
        match &self.mode {
            #[cfg(feature = "ext-zlib")]
            Mode::ZlibDeflate { .. } => self.zlib_deflate(input, out, flags),
            #[cfg(feature = "ext-zlib")]
            Mode::ZlibInflate { .. } => self.zlib_inflate(input, out, flags),
            _ => self.convert(input, out),
        }
    }

    /// Convert one buffer, appending to `out`. False = invalid sequence.
    pub fn convert(&mut self, input: &[u8], out: &mut Vec<u8>) -> bool {
        match &self.mode {
            Mode::Base64Encode { .. } => self.base64_encode(input, out),
            Mode::Base64Decode => {
                let ok = self.base64_decode(input, out);
                if !ok {
                    self.invalid_seq = true;
                }
                ok
            }
            Mode::QpEncode { .. } => self.qp_encode(input, out),
            Mode::QpDecode { .. } => {
                let ok = self.qp_decode(input, out);
                if !ok {
                    self.invalid_seq = true;
                }
                ok
            }
            #[cfg(feature = "ext-zlib")]
            Mode::ZlibDeflate { .. } => self.zlib_deflate(input, out, 0),
            #[cfg(feature = "ext-zlib")]
            Mode::ZlibInflate { .. } => self.zlib_inflate(input, out, 0),
        }
    }

    /// End of stream: emit whatever the codec still holds.
    pub fn flush(&mut self, out: &mut Vec<u8>) -> bool {
        match &self.mode {
            Mode::Base64Encode { .. } => self.base64_encode_flush(out),
            Mode::Base64Decode => true,
            Mode::QpEncode { .. } => true,
            Mode::QpDecode { .. } => true,
            #[cfg(feature = "ext-zlib")]
            Mode::ZlibDeflate { .. } => self.zlib_deflate(&[], out, 2),
            #[cfg(feature = "ext-zlib")]
            Mode::ZlibInflate { .. } => self.zlib_inflate(&[], out, 2),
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
    /// carried state is the partially filled output byte (`urem`), how many of
    /// its bits are valid (`urem_nbits`) and the `pack_bcnt` bit position the
    /// C loop restarts from.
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
        // pack holds the output byte being assembled; pack_bcnt is how many
        // bits of it are still free. It is rebuilt on every call.
        let mut pack: u32 = 0;
        let mut pack_bcnt: u32 = 8;
        for &c in input {
            // fold the carried remainder into pack
            if pack_bcnt >= *urem_nbits {
                pack_bcnt -= *urem_nbits;
                pack |= *urem << pack_bcnt;
                *urem_nbits = 0;
            } else {
                *urem_nbits -= pack_bcnt;
                pack |= *urem >> *urem_nbits;
                *urem &= bmask(*urem_nbits);
                pack_bcnt = 0;
            }
            if pack_bcnt > 0 {
                let i = u32::from(b64_dec(c));
                *ustat |= i & 0x80;
                if i & 0xc0 == 0 {
                    if *ustat != 0 {
                        return false;
                    }
                    if 6 <= pack_bcnt {
                        pack_bcnt -= 6;
                        pack |= i << pack_bcnt;
                        *urem = 0;
                    } else {
                        *urem_nbits = 6 - pack_bcnt;
                        pack |= i >> *urem_nbits;
                        *urem = i & bmask(*urem_nbits);
                        pack_bcnt = 0;
                    }
                } else if *ustat != 0 {
                    // '=' padding: only legal at the two whole-byte positions
                    if pack_bcnt == 8 || pack_bcnt == 2 {
                        return false;
                    }
                    *eos = true;
                }
            }
            if (pack_bcnt | *ustat) == 0 {
                out.push(pack as u8);
                pack = 0;
                pack_bcnt = 8;
            }
        }
        if *urem_nbits >= pack_bcnt {
            *urem |= pack << (*urem_nbits - pack_bcnt);
        } else {
            *urem |= pack >> (pack_bcnt - *urem_nbits);
        }
        *urem_nbits += 8 - pack_bcnt;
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
        } = &mut self.st
        else {
            unreachable!()
        };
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

    // ---- quoted-printable decode (filters.c:873) --------------------------
    /// `php_conv_qprint_decode_convert`: `=XX` decodes, `=` followed by
    /// whitespace and a line break is a soft break, `==` is a literal `=`, and
    /// everything else passes through. With no `line-break-chars` option the
    /// line endings are auto-detected. The carried lb_ptr/lb_cnt hold a partial
    /// line break across calls.
    fn qp_decode(&mut self, input: &[u8], out: &mut Vec<u8>) -> bool {
        let State::QpDec {
            lbchars,
            scan_stat,
            next_char,
            lb_ptr,
            lb_cnt,
        } = &mut self.st
        else {
            unreachable!()
        };
        let isx = |c: u8| c.is_ascii_hexdigit();
        let lb_len = lbchars.as_ref().map_or(0, |l| l.len());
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
                    } else {
                        out.push(c);
                    }
                    ps += 1;
                }
                1 => {
                    if ps >= icnt {
                        break;
                    }
                    let c = input[ps];
                    if c == b' ' || c == b'\t' {
                        *scan_stat = 4;
                        ps += 1;
                    } else if lbchars.is_none() && *lb_cnt == 0 && c == b'\r' {
                        // auto-detect: looks like a network \r\n (or mac \r)
                        *lb_cnt += 1;
                        *scan_stat = 5;
                        ps += 1;
                    } else if lbchars.is_none() && *lb_cnt == 0 && c == b'\n' {
                        // auto-detect: unix line endings
                        *lb_cnt = 0;
                        *lb_ptr = 0;
                        *scan_stat = 0;
                        ps += 1;
                    } else if *lb_cnt < lb_len as u32
                        && lbchars.as_ref().unwrap()[*lb_cnt as usize] == c
                    {
                        *lb_cnt += 1;
                        *scan_stat = 5;
                        ps += 1;
                    } else {
                        // not a line break: `=` starts an escape (cases 2, 3)
                        if !isx(c) {
                            return false;
                        }
                        *next_char = hex_val(c) as u32;
                        *scan_stat = 2;
                        ps += 1;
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
                    *next_char = (*next_char << 4) | hex_val(c) as u32;
                    *scan_stat = 3;
                    ps += 1;
                    out.push(*next_char as u8);
                    *next_char = 0;
                    *scan_stat = 0;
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
                    if *lb_cnt < lb_len as u32 && lbchars.as_ref().unwrap()[*lb_cnt as usize] == c {
                        *lb_cnt += 1;
                        *scan_stat = 5;
                    } else if c != b'\t' && c != b' ' {
                        return false;
                    }
                    ps += 1;
                }
                5 => {
                    if ps >= icnt {
                        break;
                    }
                    if lbchars.is_none() && *lb_cnt == 1 && input[ps] == b'\n' {
                        // auto-detect: network line break
                        *lb_cnt = 0;
                        *lb_ptr = 0;
                        *scan_stat = 0;
                        ps += 1;
                    } else if lbchars.is_none() && *lb_cnt > 0 {
                        // auto-detect: mac line break
                        *lb_cnt = 0;
                        *lb_ptr = 0;
                        *scan_stat = 0;
                    } else if *lb_cnt >= lb_len as u32 {
                        // soft line break
                        *lb_cnt = 0;
                        *lb_ptr = 0;
                        *scan_stat = 0;
                    } else if lbchars.as_ref().unwrap()[*lb_cnt as usize] == input[ps] {
                        *lb_cnt += 1;
                        ps += 1;
                    } else {
                        *scan_stat = 6;
                    }
                }
                _ => {
                    // 6: a partial line break that turned out not to be one
                    let lb = lbchars.as_ref().unwrap();
                    if *lb_ptr < *lb_cnt {
                        out.push(lb[*lb_ptr as usize]);
                        *lb_ptr += 1;
                    } else {
                        *scan_stat = 0;
                        *lb_cnt = 0;
                        *lb_ptr = 0;
                    }
                }
            }
        }
        true
    }

    // ---- zlib (zlib_filter.c) --------------------------------------------
    /// zlib_filter.c:200: one `deflate` per <=0x8000 input chunk, then the
    /// flush pass when the stream is closing or flushing.
    #[cfg(feature = "ext-zlib")]
    fn zlib_deflate(&mut self, input: &[u8], out: &mut Vec<u8>, flags: i64) -> bool {
        let Some(z) = &mut self.z else { return false };
        let closing = flags & 2 != 0;
        let flushing = flags & 1 != 0;
        let mode = if closing {
            zlib_sys::Z_FULL_FLUSH
        } else if flushing {
            zlib_sys::Z_SYNC_FLUSH
        } else {
            zlib_sys::Z_NO_FLUSH
        };
        for chunk in input.chunks(0x8000) {
            let mut remaining = chunk;
            while !remaining.is_empty() {
                z.st.z.next_in = remaining.as_ptr() as *mut u8;
                z.st.z.avail_in = remaining.len() as u32;
                let mut buf = vec![0u8; 0x8000];
                z.st.z.next_out = buf.as_mut_ptr();
                z.st.z.avail_out = buf.len() as u32;
                z.finished = mode != zlib_sys::Z_NO_FLUSH;
                let st = unsafe { zlib_sys::deflate(&mut z.st.z, mode) };
                let consumed = remaining.len() - z.st.z.avail_in as usize;
                z.st.z.next_in = std::ptr::null_mut();
                z.st.z.avail_in = 0;
                if st != zlib_sys::Z_OK {
                    return false;
                }
                let n = buf.len() - z.st.z.avail_out as usize;
                out.extend_from_slice(&buf[..n]);
                remaining = &remaining[consumed..];
            }
        }
        if closing || (flushing && !z.finished) {
            // "Spit it out!": drain until deflate stops producing
            let mut st = zlib_sys::Z_OK;
            while st == zlib_sys::Z_OK {
                let mut buf = vec![0u8; 0x8000];
                z.st.z.next_out = buf.as_mut_ptr();
                z.st.z.avail_out = buf.len() as u32;
                st = unsafe {
                    zlib_sys::deflate(
                        &mut z.st.z,
                        if closing {
                            zlib_sys::Z_FINISH
                        } else {
                            zlib_sys::Z_SYNC_FLUSH
                        },
                    )
                };
                z.finished = true;
                let n = buf.len() - z.st.z.avail_out as usize;
                if n > 0 {
                    out.extend_from_slice(&buf[..n]);
                }
            }
        }
        true
    }

    /// zlib_filter.c:56: inflate each chunk, then a final Z_FINISH pass when
    /// the stream closes before Z_STREAM_END.
    #[cfg(feature = "ext-zlib")]
    fn zlib_inflate(&mut self, input: &[u8], out: &mut Vec<u8>, flags: i64) -> bool {
        let Some(z) = &mut self.z else { return false };
        let closing = flags & 2 != 0;
        let mode = if closing {
            zlib_sys::Z_FINISH
        } else {
            zlib_sys::Z_SYNC_FLUSH
        };
        for chunk in input.chunks(0x8000) {
            let mut bin = 0usize;
            while bin < chunk.len() && !z.finished {
                if crate::mem::overflow_pending() {
                    return false;
                }
                z.st.z.next_in = unsafe { chunk.as_ptr().add(bin) as *mut u8 };
                z.st.z.avail_in = (chunk.len() - bin) as u32;
                let mut buf = vec![0u8; 0x8000];
                z.st.z.next_out = buf.as_mut_ptr();
                z.st.z.avail_out = buf.len() as u32;
                let st = unsafe { zlib_sys::inflate(&mut z.st.z, mode) };
                let n = buf.len() - z.st.z.avail_out as usize;
                if n > 0 {
                    out.extend_from_slice(&buf[..n]);
                }
                let used = (chunk.len() - bin) - z.st.z.avail_in as usize;
                z.st.z.next_in = std::ptr::null_mut();
                z.st.z.avail_in = 0;
                bin += used;
                if st == zlib_sys::Z_STREAM_END {
                    z.finished = true;
                    break;
                }
                if st != zlib_sys::Z_OK && st != zlib_sys::Z_BUF_ERROR {
                    // zlib_filter.c:86: E_NOTICE "zlib: %s"
                    self.error = Some(super::zlib::z_error(st));
                    return false;
                }
                if used == 0 && n == 0 {
                    break;
                }
            }
        }
        if !z.finished && closing {
            let mut st = zlib_sys::Z_OK;
            while st == zlib_sys::Z_OK && !crate::mem::overflow_pending() {
                let mut buf = vec![0u8; 0x8000];
                z.st.z.next_out = buf.as_mut_ptr();
                z.st.z.avail_out = buf.len() as u32;
                st = unsafe { zlib_sys::inflate(&mut z.st.z, zlib_sys::Z_FINISH) };
                let n = buf.len() - z.st.z.avail_out as usize;
                if n > 0 {
                    out.extend_from_slice(&buf[..n]);
                }
            }
        }
        true
    }
}

/// The hex digit value of `c` (the caller has checked `is_ascii_hexdigit`).
fn hex_val(c: u8) -> u8 {
    match c {
        b'a'..=b'f' => c - 0x57,
        b'A'..=b'F' => c - 0x37,
        _ => c - 0x30,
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
