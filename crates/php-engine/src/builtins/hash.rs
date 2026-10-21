//! ext/standard/md5.c, sha1.c, crc32.c, base64.c and quoted_printable.c.

use std::os::unix::ffi::OsStrExt;

use super::{arg, has_arg};
use crate::func::BuiltinFn;
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

fn s(vm: &mut Vm, args: &[Zval], i: usize) -> Vec<u8> {
    match args.get(i) {
        Some(Zval::Str(s)) => s.to_vec(),
        Some(v) => vm.zval_to_bytes_silent(v),
        None => Vec::new(),
    }
}

fn zs(v: Vec<u8>) -> Zval {
    Zval::Str(ZStr::new(v))
}

pub(crate) fn md5_digest(data: &[u8]) -> [u8; 16] {
    use md5::Digest;
    md5::Md5::digest(data).into()
}

fn sha1_digest(data: &[u8]) -> [u8; 20] {
    use sha1::Digest;
    sha1::Sha1::digest(data).into()
}

fn hex(v: &[u8]) -> Vec<u8> {
    const H: &[u8; 16] = b"0123456789abcdef";
    let mut out = Vec::with_capacity(v.len() * 2);
    for &b in v {
        out.push(H[(b >> 4) as usize]);
        out.push(H[(b & 15) as usize]);
    }
    out
}

fn raw_flag(args: &[Zval]) -> bool {
    has_arg(args, 1) && crate::vm::ops::truthy(&arg(args, 1))
}

fn md5(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let d = md5_digest(&s(vm, args, 0));
    if raw_flag(args) {
        zs(d.to_vec())
    } else {
        zs(hex(&d))
    }
}

fn sha1(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let d = sha1_digest(&s(vm, args, 0));
    if raw_flag(args) {
        zs(d.to_vec())
    } else {
        zs(hex(&d))
    }
}

fn md5_file(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    file_hash(vm, args, false)
}

fn sha1_file(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    file_hash(vm, args, true)
}

fn file_hash(vm: &mut Vm, args: &mut [Zval], sha: bool) -> Zval {
    let name = vm.zval_to_bytes_silent(&arg(args, 0));
    // Z_PARAM_PATH: the stream wrapper rejects an empty path
    if name.is_empty() {
        vm.value_error("Path must not be empty");
        return Zval::Null;
    }
    let data = match std::fs::read(std::ffi::OsStr::from_bytes(&name)) {
        Ok(d) => d,
        Err(_) => {
            let (f, l) = vm.current_location();
            let mut m = b"".to_vec();
            m.extend_from_slice(if sha { b"sha1_file(" } else { b"md5_file(" });
            m.extend_from_slice(&name);
            m.extend_from_slice(b"): Failed to open stream: No such file or directory");
            vm.error_at_bytes(crate::vm::E::WARNING, &m, f, l);
            return Zval::Bool(false);
        }
    };
    if sha {
        let d = sha1_digest(&data);
        if raw_flag(args) {
            zs(d.to_vec())
        } else {
            zs(hex(&d))
        }
    } else {
        let d = md5_digest(&data);
        if raw_flag(args) {
            zs(d.to_vec())
        } else {
            zs(hex(&d))
        }
    }
}

/// ext/standard/crc32.c
fn crc32(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &b in &s(vm, args, 0) {
        crc ^= b as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    Zval::Long((crc ^ 0xFFFF_FFFF) as i64)
}

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn base64_encode(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let st = s(vm, args, 0);
    let mut out = Vec::with_capacity(st.len().div_ceil(3) * 4);
    for chunk in st.chunks(3) {
        let b = [
            chunk[0],
            chunk.get(1).copied().unwrap_or(0),
            chunk.get(2).copied().unwrap_or(0),
        ];
        let n = ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32;
        out.push(B64[(n >> 18) as usize & 63]);
        out.push(B64[(n >> 12) as usize & 63]);
        out.push(if chunk.len() > 1 {
            B64[(n >> 6) as usize & 63]
        } else {
            b'='
        });
        out.push(if chunk.len() > 2 {
            B64[n as usize & 63]
        } else {
            b'='
        });
    }
    zs(out)
}

/// `php_base64_decode_impl` (ext/standard/base64.c): `-1` marks whitespace,
/// `-2` any other byte outside the alphabet.
pub(crate) fn base64_decode(st: &[u8], strict: bool) -> Option<Vec<u8>> {
    let table = |c: u8| -> i32 {
        match c {
            b'A'..=b'Z' => (c - b'A') as i32,
            b'a'..=b'z' => (c - b'a' + 26) as i32,
            b'0'..=b'9' => (c - b'0' + 52) as i32,
            b'+' => 62,
            b'/' => 63,
            b' ' | b'\t' | b'\r' | b'\n' => -1,
            _ => -2,
        }
    };
    // `buf` is the output buffer; `j` counts only the completed bytes, so a
    // trailing partial group is dropped (as `*outl = j` does)
    let mut buf: Vec<u8> = Vec::with_capacity(st.len());
    let mut j = 0usize;
    let mut i = 0usize;
    let mut padding = 0usize;
    for &c in st {
        if c == b'=' {
            padding += 1;
            continue;
        }
        let ch = table(c);
        if !strict {
            if ch < 0 {
                continue;
            }
        } else {
            if ch == -1 {
                continue;
            }
            // bad characters, or any data after padding
            if ch == -2 || padding > 0 {
                return None;
            }
        }
        let ch = ch as u8;
        match i % 4 {
            0 => buf.push(ch << 2),
            1 => {
                buf[j] |= ch >> 4;
                j += 1;
                buf.push((ch & 0x0f) << 4);
            }
            2 => {
                buf[j] |= ch >> 2;
                j += 1;
                buf.push((ch & 0x03) << 6);
            }
            _ => {
                buf[j] |= ch;
                j += 1;
            }
        }
        i += 1;
    }
    // truncated input (one char in the last group) and bad padding
    if strict && i % 4 == 1 {
        return None;
    }
    if strict && padding > 0 && (padding > 2 || (i + padding) % 4 != 0) {
        return None;
    }
    buf.truncate(j);
    Some(buf)
}

fn base64_decode_fn(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let strict = has_arg(args, 1) && crate::vm::ops::truthy(&arg(args, 1));
    match base64_decode(&s(vm, args, 0), strict) {
        Some(v) => zs(v),
        None => Zval::Bool(false),
    }
}

/// ext/standard/quot_print.c
fn quoted_printable_encode(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    const MAXL: usize = 75;
    let st = s(vm, args, 0);
    let mut out = Vec::with_capacity(st.len() + st.len() / 3);
    let mut i = 0;
    let mut lp = 0usize;
    while i < st.len() {
        let c = st[i];
        let next = st.get(i + 1).copied();
        if c == b'\r' && next == Some(b'\n') && i + 1 < st.len() - 1 {
            out.extend_from_slice(b"\r\n");
            i += 2;
            lp = 0;
            continue;
        }
        i += 1;
        if c.is_ascii_control()
            || c == 0x7F
            || c & 0x80 != 0
            || c == b'='
            || (c == b' ' && next == Some(b'\r'))
        {
            // a multi-byte character is kept whole: its continuation bytes count
            lp += 3;
            if lp > MAXL && c <= 0x7F
                || c > 0x7F && c <= 0xDF && lp + 3 > MAXL
                || c > 0xDF && c <= 0xEF && lp + 6 > MAXL
                || c > 0xEF && c <= 0xF4 && lp + 9 > MAXL
            {
                out.extend_from_slice(b"=\r\n");
                lp = 3;
            }
            out.push(b'=');
            out.push(b"0123456789ABCDEF"[(c >> 4) as usize]);
            out.push(b"0123456789ABCDEF"[(c & 15) as usize]);
        } else {
            lp += 1;
            if lp > MAXL {
                out.extend_from_slice(b"=\r\n");
                lp = 1;
            }
            out.push(c);
        }
    }
    zs(out)
}

fn quoted_printable_decode(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let st = s(vm, args, 0);
    let mut out = Vec::with_capacity(st.len());
    let mut i = 0;
    while i < st.len() {
        if st[i] == b'=' {
            if st.get(i + 1) == Some(&b'\r') && st.get(i + 2) == Some(&b'\n') {
                i += 3;
                continue;
            }
            if st.get(i + 1) == Some(&b'\n') {
                i += 2;
                continue;
            }
            if i + 2 < st.len() && st[i + 1].is_ascii_hexdigit() && st[i + 2].is_ascii_hexdigit() {
                let h = std::str::from_utf8(&st[i + 1..i + 3]).unwrap_or("00");
                out.push(u8::from_str_radix(h, 16).unwrap_or(0));
                i += 3;
                continue;
            }
        }
        out.push(st[i]);
        i += 1;
    }
    zs(out)
}

pub static FUNCS: &[(&str, BuiltinFn)] = &[
    ("md5", md5),
    ("md5_file", md5_file),
    ("sha1", sha1),
    ("sha1_file", sha1_file),
    ("crc32", crc32),
    ("base64_encode", base64_encode),
    ("base64_decode", base64_decode_fn),
    ("quoted_printable_encode", quoted_printable_encode),
    ("quoted_printable_decode", quoted_printable_decode),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn digests() {
        assert_eq!(
            hex(&md5_digest(b"abc")),
            b"900150983cd24fb0d6963f7d28e17f72"
        );
        assert_eq!(
            hex(&sha1_digest(b"abc")),
            b"a9993e364706816aba3e25717850c26c9cd0d89d"
        );
    }

    #[test]
    fn base64_roundtrip() {
        assert_eq!(base64_decode(b"YWJj", true).unwrap(), b"abc");
        assert_eq!(base64_decode(b"Y W J j", false).unwrap(), b"abc");
        // strict still skips whitespace but rejects other stray bytes
        assert_eq!(base64_decode(b"Y W J j", true).unwrap(), b"abc");
        assert_eq!(base64_decode(b"YWJj!", true), None);
    }
}
