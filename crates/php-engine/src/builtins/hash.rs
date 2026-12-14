//! ext/standard/md5.c, sha1.c, crc32.c, base64.c and quoted_printable.c.

use super::{arg, has_arg};
use crate::args::Arguments as CallArgs;
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

fn s(vm: &mut Vm, args: &CallArgs, i: usize) -> Vec<u8> {
    match args.get(i).as_deref() {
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

pub fn sha1_digest(data: &[u8]) -> [u8; 20] {
    use sha1::Digest;
    sha1::Sha1::digest(data).into()
}

pub(crate) fn hex(v: &[u8]) -> Vec<u8> {
    const H: &[u8; 16] = b"0123456789abcdef";
    let mut out = Vec::with_capacity(v.len() * 2);
    for &b in v {
        out.push(H[(b >> 4) as usize]);
        out.push(H[(b & 15) as usize]);
    }
    out
}

fn raw_flag(args: &CallArgs) -> bool {
    has_arg(args, 1) && crate::vm::ops::truthy(&arg(args, 1))
}

fn md5(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let d = md5_digest(&s(vm, args, 0));
    if raw_flag(args) {
        zs(d.to_vec())
    } else {
        zs(hex(&d))
    }
}

fn sha1(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let d = sha1_digest(&s(vm, args, 0));
    if raw_flag(args) {
        zs(d.to_vec())
    } else {
        zs(hex(&d))
    }
}

fn md5_file(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    file_hash(vm, args, false)
}

fn sha1_file(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    file_hash(vm, args, true)
}

fn file_hash(vm: &mut Vm, args: &mut CallArgs, sha: bool) -> Zval {
    let name = vm.zval_to_bytes_silent(&arg(args, 0));
    // Z_PARAM_PATH: the stream wrapper rejects an empty path
    if name.is_empty() {
        vm.value_error("Path must not be empty");
        return Zval::Null;
    }
    // through the stream wrappers, as php_stream_open_wrapper_ex: a directory
    // opens and hashes as empty (it is a dir stream, not a plain file)
    let data = match crate::builtins::streams::open_for_hash(
        vm,
        &name,
        if sha { "sha1_file" } else { "md5_file" },
    ) {
        Some(d) => d,
        None => return Zval::Bool(false),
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

/// ext/standard/crc32.c (the zlib polynomial, as crc32fast computes it)
fn crc32(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    Zval::Long(crc32fast::hash(&s(vm, args, 0)) as i64)
}

fn base64_encode(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    use base64::Engine;
    zs(base64::engine::general_purpose::STANDARD
        .encode(s(vm, args, 0))
        .into_bytes())
}

/// `php_base64_decode_impl` (ext/standard/base64.c): `-1` marks whitespace,
/// `-2` any other byte outside the alphabet.
pub fn base64_decode(st: &[u8], strict: bool) -> Option<Vec<u8>> {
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
    if strict && padding > 0 && (padding > 2 || !(i + padding).is_multiple_of(4)) {
        return None;
    }
    buf.truncate(j);
    Some(buf)
}

fn base64_decode_fn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let strict = has_arg(args, 1) && crate::vm::ops::truthy(&arg(args, 1));
    match base64_decode(&s(vm, args, 0), strict) {
        Some(v) => zs(v),
        None => Zval::Bool(false),
    }
}

/// ext/standard/quot_print.c
fn quoted_printable_encode(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    zs(qp_encode_pub(&s(vm, args, 0)))
}

pub(crate) fn qp_encode_pub(st: &[u8]) -> Vec<u8> {
    const MAXL: usize = 75;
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
            if lp > MAXL && (c <= 0xBF || c > 0xF4)
                || c > 0xBF && c <= 0xDF && lp + 3 > MAXL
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
    out
}

fn quoted_printable_decode(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    zs(qp_decode_pub(&s(vm, args, 0)))
}

pub(crate) fn qp_decode_pub(st: &[u8]) -> Vec<u8> {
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
    out
}

pub static FUNCS: &[crate::builtins::signatures::Function] = &[
    php_function!("standard", md5(php_param!(string: string), php_param!(binary: bool = php_default!(false))) -> string),
    php_function!("standard", md5_file(
        php_param!(filename: string),
        php_param!(binary: bool = php_default!(false))
    ) -> (false|string)),
    php_function!("standard", sha1(
        php_param!(string: string),
        php_param!(binary: bool = php_default!(false))
    ) -> string),
    php_function!("standard", sha1_file(
        php_param!(filename: string),
        php_param!(binary: bool = php_default!(false))
    ) -> (false|string)),
    php_function!("standard", crc32(php_param!(string: string)) -> int),
    php_function!("standard", base64_encode(php_param!(string: string)) -> string),
    php_function!("standard", "base64_decode" => base64_decode_fn(
        php_param!(string: string),
        php_param!(strict: bool = php_default!(false))
    ) -> (false|string)),
    php_function!("standard", quoted_printable_encode(php_param!(string: string)) -> string),
    php_function!("standard", quoted_printable_decode(php_param!(string: string)) -> string),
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
