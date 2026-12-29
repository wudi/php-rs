//! ext/standard/string.c and friends.

use crate::args::{ArgumentValues, Arguments as CallArgs};
use crate::array::ArrayHandle;
use std::borrow::Cow;

use super::{arg, has_arg};
use crate::array::{Key, ZArray};
use crate::byte_buffer::ByteBuffer;
use crate::func::BuiltinFn;
use crate::vm::Vm;
use crate::vm::ops::to_long;
use crate::zval::{ZStr, Zval};

#[inline]
fn s(args: &CallArgs, i: usize) -> ZStr {
    args.string_value(i).unwrap_or_else(ZStr::empty)
}

#[inline]
fn l(args: &CallArgs, i: usize, def: i64) -> i64 {
    if has_arg(args, i) {
        to_long(&arg(args, i))
    } else {
        def
    }
}

#[inline]
fn b(args: &CallArgs, i: usize, def: bool) -> bool {
    if has_arg(args, i) {
        crate::vm::ops::truthy(&arg(args, i))
    } else {
        def
    }
}

fn zs(v: Vec<u8>) -> Zval {
    Zval::Str(ZStr::new(v))
}

fn strlen(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    Zval::Long(s(args, 0).len() as i64)
}

/// ext/standard/url.c `php_url_encode_impl`; `raw` keeps `~` and encodes space.
pub(crate) fn url_encode(st: &[u8], raw: bool) -> ByteBuffer {
    encode_url_bytes(st, raw).unwrap_or_else(|| ByteBuffer::from_slice(st))
}

// Plain inputs can be copied directly into the caller's result type.
// PHP returns a distinct owner even when every input byte is unreserved.
fn encode_url_bytes(st: &[u8], raw: bool) -> Option<ByteBuffer> {
    // php_url_encode_helper requests 3x the length before truncation.
    // Preserve that request for huge strings and tight memory limits.
    let maximum = 3 * st.len();
    let first = st.iter().position(|&c| !url_unreserved(c, raw));
    if first.is_none() && crate::mem::has_string_result_headroom(maximum) {
        return None;
    }
    let start = first.unwrap_or(st.len());
    let mut out = ByteBuffer::with_capacity(maximum);
    out.extend_from_slice(&st[..start]);
    encode_bytes(&st[start..], raw, |span| out.extend_from_slice(span));
    out.shrink_to_fit();
    Some(out)
}

#[inline]
fn url_unreserved(c: u8, raw: bool) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, b'-' | b'.' | b'_') || (raw && c == b'~')
}

#[inline]
fn encode_bytes(st: &[u8], raw: bool, mut emit: impl FnMut(&[u8])) {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut start = 0;
    for (i, &c) in st.iter().enumerate() {
        if url_unreserved(c, raw) {
            continue;
        }
        if i != start {
            emit(&st[start..i]);
        }
        if !raw && c == b' ' {
            emit(b"+");
        } else {
            emit(&[b'%', HEX[(c >> 4) as usize], HEX[(c & 15) as usize]]);
        }
        start = i + 1;
    }
    if start < st.len() {
        emit(&st[start..]);
    }
}

/// `php_url_decode_ex`; `plus` maps `+` to space.
pub fn url_decode(st: &[u8], plus: bool) -> Vec<u8> {
    decode_from(st, plus, 0)
}

fn decode_from(st: &[u8], plus: bool, start: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(st.len());
    out.extend_from_slice(&st[..start]);
    decode_bytes(&st[start..], plus, |span| out.extend_from_slice(span));
    out
}

#[inline]
pub(crate) fn decode_marker(st: &[u8], plus: bool) -> Option<usize> {
    if plus {
        memchr::memchr2(b'%', b'+', st)
    } else {
        memchr::memchr(b'%', st)
    }
}

#[inline]
fn decode_bytes(mut st: &[u8], plus: bool, mut emit: impl FnMut(&[u8])) {
    while let Some(i) = decode_marker(st, plus) {
        if i != 0 {
            emit(&st[..i]);
        }
        st = &st[i..];
        if st[0] == b'+' {
            emit(b" ");
        } else if let [_, a, b, rest @ ..] = st
            && let Some(hi) = (*a as char).to_digit(16)
            && let Some(lo) = (*b as char).to_digit(16)
        {
            emit(&[((hi << 4) | lo) as u8]);
            st = rest;
            continue;
        } else {
            // Consume only the '%' so a following marker can still decode.
            emit(b"%");
        }
        st = &st[1..];
    }
    if !st.is_empty() {
        emit(st);
    }
}

/// The VM has validated the unary function and both signatures. These
/// transforms consume binary strings and emit at most three bytes per byte.
pub(super) fn transform_bytes(
    builtin: crate::func::FastBuiltin,
    bytes: &[u8],
    mut emit: impl FnMut(&[u8]),
) -> Option<()> {
    use crate::func::FastBuiltin;
    match builtin {
        FastBuiltin::Rawurlencode | FastBuiltin::Urlencode => {
            encode_bytes(bytes, builtin == FastBuiltin::Rawurlencode, emit);
        }
        FastBuiltin::Rawurldecode | FastBuiltin::Urldecode => {
            decode_bytes(bytes, builtin == FastBuiltin::Urldecode, emit);
        }
        FastBuiltin::Strtolower => bytes.iter().for_each(|b| emit(&[b.to_ascii_lowercase()])),
        FastBuiltin::Strtoupper => bytes.iter().for_each(|b| emit(&[b.to_ascii_uppercase()])),
        _ => return None,
    }
    Some(())
}

/// Both decoders return a fresh string even when the input is unchanged.
/// Copy plain bytes into the final allocation without a temporary Vec.
pub(crate) fn url_decode_string(st: &[u8], plus: bool) -> ZStr {
    // Two overlapping loads cover a short component. Only presence
    // matters here, since decoding the entire component is inexpensive.
    let first = if (4..=8).contains(&st.len()) {
        let first = u32::from_ne_bytes(*st.first_chunk().unwrap());
        let last = u32::from_ne_bytes(*st.last_chunk().unwrap());
        let word = u64::from(first) | (u64::from(last) << 32);
        let contains = |byte| {
            let x = word ^ u64::from_ne_bytes([byte; 8]);
            x.wrapping_sub(0x0101_0101_0101_0101) & !x & 0x8080_8080_8080_8080 != 0
        };
        (contains(b'%') || (plus && contains(b'+'))).then_some(0)
    } else {
        decode_marker(st, plus)
    };
    let Some(start) = first else {
        return ZStr::from_slice(st);
    };
    decode_suffix(st, plus, start)
}

// Decoding only shrinks the input. A short suffix fits on the stack even
// after a long plain prefix, which we copy directly to its final location.
#[inline(never)]
fn decode_suffix(st: &[u8], plus: bool, start: usize) -> ZStr {
    let (prefix, suffix) = st.split_at(start);
    let mut decoded = [0; 128];
    if suffix.len() > decoded.len() || !crate::mem::has_string_result_headroom(st.len()) {
        return ZStr::new(decode_from(st, plus, start));
    }
    ZStr::concat_bytes(prefix, decode_into(suffix, plus, &mut decoded), false)
}

/// Decoding never expands the input. The caller bounds it by the scratch space.
pub(crate) fn decode_into<'a>(suffix: &[u8], plus: bool, decoded: &'a mut [u8]) -> &'a [u8] {
    let mut len = 0;
    decode_bytes(suffix, plus, |span| {
        let end = len + span.len();
        copy_short_span(&mut decoded[len..end], span);
        len = end;
    });
    &decoded[..len]
}

fn url_encode_string(st: &[u8], raw: bool) -> Zval {
    Zval::Str(encode_url_bytes(st, raw).map_or_else(|| ZStr::from_slice(st), ZStr::from_buffer))
}

fn urlencode(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    url_encode_string(&s(args, 0), false)
}

fn rawurlencode(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    url_encode_string(&s(args, 0), true)
}

fn urldecode(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    Zval::Str(url_decode_string(&s(args, 0), true))
}

fn rawurldecode(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    Zval::Str(url_decode_string(&s(args, 0), false))
}

/// ext/standard/url.c:php_url_parse_ex2, goto targets turned into a mode.
#[derive(Default)]
pub(crate) struct UrlParts<'a> {
    pub(crate) scheme: Option<Cow<'a, [u8]>>,
    pub(crate) host: Option<Cow<'a, [u8]>>,
    pub(crate) port: Option<u16>,
    pub(crate) user: Option<Cow<'a, [u8]>>,
    pub(crate) pass: Option<Cow<'a, [u8]>>,
    pub(crate) path: Option<Cow<'a, [u8]>>,
    pub(crate) query: Option<Cow<'a, [u8]>>,
    pub(crate) fragment: Option<Cow<'a, [u8]>>,
}

fn ctrl_strip(v: &[u8]) -> Cow<'_, [u8]> {
    // Printable ASCII needs no locale lookup. php_replace_controlchars
    // classifies the remaining bytes individually, even in a UTF-8 locale.
    // Check whole words before falling back to per-byte locale rules.
    // For ASCII, subtracting space or adding one sets a high bit on a
    // control byte. Any non-ASCII byte already has that bit set.
    let (words, tail) = v.as_chunks::<8>();
    let first = match words.iter().position(|&bytes| {
        let word = u64::from_ne_bytes(bytes);
        let low = word.wrapping_sub(u64::from_ne_bytes([b' '; 8]));
        let high = word.wrapping_add(u64::from_ne_bytes([1; 8]));
        (word | low | high) & u64::from_ne_bytes([0x80; 8]) != 0
    }) {
        Some(i) => i * 8,
        None if tail.iter().any(|b| !(b' '..=b'~').contains(b)) => words.len() * 8,
        None => return Cow::Borrowed(v),
    };
    let _locale = super::locale::locale_lock();
    let mut value = Cow::Borrowed(v);
    for (i, &byte) in v.iter().enumerate().skip(first) {
        // SAFETY: the unsigned byte is in the ctype domain and the lock
        // prevents concurrent changes to LC_CTYPE.
        if unsafe { libc::iscntrl(byte.into()) } != 0 {
            value.to_mut()[i] = b'_';
        }
    }
    value
}

/// strtol prefix: at least one digit, like `end != port_buf`.
fn strtol_prefix(s: &[u8]) -> Option<i64> {
    let t: &[u8] = {
        let mut i = 0;
        while i < s.len() && matches!(s[i], b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c) {
            i += 1;
        }
        &s[i..]
    };
    let (neg, t) = match t.first() {
        Some(b'-') => (true, &t[1..]),
        Some(b'+') => (false, &t[1..]),
        _ => (false, t),
    };
    // Both port parsers bound the field to five bytes.
    debug_assert!(s.len() <= 5);
    let (&first, rest) = t.split_first()?;
    if !first.is_ascii_digit() {
        return None;
    }
    let mut v = i64::from(first - b'0');
    for &digit in rest {
        if !digit.is_ascii_digit() {
            break;
        }
        v = v * 10 + i64::from(digit - b'0');
    }
    Some(if neg { -v } else { v })
}

enum Flow {
    Port,
    Host(usize),
    Path(usize),
}

pub(crate) fn url_parse(s: &[u8]) -> Option<UrlParts<'_>> {
    parse_url_parts(s, memchr::memchr(b':', s), -1)
}

// url.c classifies scheme bytes individually in LC_CTYPE. Keep ordinary
// ASCII schemes and invalid path punctuation independent of the locale lock.
fn valid_url_scheme(bytes: &[u8]) -> bool {
    for (i, &byte) in bytes.iter().enumerate() {
        if !byte.is_ascii() {
            let _locale = super::locale::locale_lock();
            return bytes[i..].iter().all(|&b| {
                // SAFETY: b is an unsigned byte and LC_CTYPE is locked.
                matches!(b, b'+' | b'.' | b'-') || unsafe { libc::isalnum(b.into()) != 0 }
            });
        }
        if !byte.is_ascii_alphanumeric() && !matches!(byte, b'+' | b'.' | b'-') {
            return false;
        }
    }
    true
}

fn parse_url_parts(s: &[u8], colon: Option<usize>, key: i64) -> Option<UrlParts<'_>> {
    let ue = s.len();
    let mut ret = UrlParts::default();
    let mut has_port = false;
    let mut sp;
    let flow;
    if let Some(e) = colon.filter(|&e| e != 0) {
        if !valid_url_scheme(&s[..e]) {
            let qmark = memchr::memchr2(b'?', b'#', s);
            if e + 1 < ue && qmark.is_none_or(|q| e < q) {
                flow = Flow::Port;
            } else if 1 < ue && s[0] == b'/' && s[1] == b'/' {
                flow = Flow::Host(2);
            } else {
                flow = Flow::Path(0);
            }
        } else if e + 1 == ue {
            // only scheme is available
            ret.scheme = Some(Cow::Borrowed(&s[..e]));
            return Some(ret);
        } else if s[e + 1] != b'/' {
            // mailto: and zlib: have no /; a.com:80 is a port
            let mut p = e + 1;
            while p < ue && s[p].is_ascii_digit() {
                p += 1;
            }
            if (p == ue || s[p] == b'/') && p - e < 7 {
                flow = Flow::Port;
            } else {
                ret.scheme = Some(Cow::Borrowed(&s[..e]));
                flow = Flow::Path(e + 1);
            }
        } else {
            ret.scheme = Some(Cow::Borrowed(&s[..e]));
            if e + 2 < ue && s[e + 2] == b'/' {
                let mut p = e + 3;
                let mut host = true;
                // file:///c:/... keeps the drive letter
                if s.get(e + 3) == Some(&b'/') && s[..e].eq_ignore_ascii_case(b"file") {
                    if e + 5 < ue && s[e + 5] == b':' {
                        p = e + 4;
                    }
                    host = false;
                }
                flow = if host { Flow::Host(p) } else { Flow::Path(p) };
            } else {
                flow = Flow::Path(e + 1);
            }
        }
    } else if colon.is_some() {
        flow = Flow::Port;
    } else if 1 < ue && s[0] == b'/' && s[1] == b'/' {
        flow = Flow::Host(2);
    } else {
        flow = Flow::Path(0);
    }

    let flow = match flow {
        Flow::Port => {
            let e = colon.unwrap();
            let p = e + 1;
            let mut pp = p;
            while pp < ue && pp - p < 6 && s[pp].is_ascii_digit() {
                pp += 1;
            }
            if pp - p > 0 && pp - p < 6 && (pp == ue || s[pp] == b'/') {
                let port = strtol_prefix(&s[p..pp]).unwrap_or(-1);
                if (0..=65535).contains(&port) {
                    has_port = true;
                    ret.port = Some(port as u16);
                    sp = 0;
                    if sp + 1 < ue && s[sp] == b'/' && s[sp + 1] == b'/' {
                        sp += 2;
                    }
                    Flow::Host(sp)
                } else {
                    return None;
                }
            } else if p == pp && pp == ue {
                return None;
            } else if 1 < ue && s[0] == b'/' && s[1] == b'/' {
                Flow::Host(2)
            } else {
                Flow::Path(0)
            }
        }
        other => other,
    };

    let mut sp = match flow {
        Flow::Path(p) => {
            just_path(&mut ret, s, p, key);
            return Some(ret);
        }
        Flow::Host(p) => p,
        Flow::Port => unreachable!(),
    };

    // parse_host
    let e = memchr::memchr3(b'/', b'?', b'#', &s[sp..]).map_or(ue, |i| sp + i);
    // A plain authority needs only one reverse scan. A final '@' rules
    // out a port, while a final ':' can still follow user information.
    let last = memchr::memrchr2(b'@', b':', &s[sp..e]).map(|i| sp + i);
    let at = last.and_then(|i| {
        if s[i] == b'@' {
            Some(i)
        } else {
            memchr::memrchr(b'@', &s[sp..i]).map(|p| sp + p)
        }
    });
    if let Some(p) = at {
        if key < 0 || matches!(key, 3 | 4) {
            if let Some(pp) = memchr::memchr(b':', &s[sp..p]).map(|i| sp + i) {
                ret.user = (key != 4).then(|| ctrl_strip(&s[sp..pp]));
                ret.pass = (key != 3).then(|| ctrl_strip(&s[pp + 1..p]));
            } else if key != 4 {
                ret.user = Some(ctrl_strip(&s[sp..p]));
            }
        }
        sp = p + 1;
    }
    // an IPv6 literal is not scanned for a port
    let ipv6 = sp < ue && s[sp] == b'[' && e > 0 && s[e - 1] == b']';
    let colon_p = last.filter(|&i| !ipv6 && s[i] == b':');
    let host_end = match colon_p {
        Some(mut p) => {
            if !has_port {
                p += 1;
                if e - p > 5 {
                    return None;
                } else if e - p > 0 {
                    let port = strtol_prefix(&s[p..e])?;
                    if (0..=65535).contains(&port) {
                        ret.port = Some(port as u16);
                    } else {
                        return None;
                    }
                }
                p -= 1;
            }
            p
        }
        None => e,
    };
    if host_end - sp < 1 {
        return None;
    }
    ret.host = (key < 0 || key == 1).then(|| ctrl_strip(&s[sp..host_end]));
    if e == ue {
        return Some(ret);
    }
    just_path(&mut ret, s, e, key);
    Some(ret)
}

// Split before replacing control bytes. A '?' in the fragment is literal,
// and an empty input has a path while a leading '?' or '#' omits it.
fn split_url_path(input: &[u8]) -> [Option<&[u8]>; 3] {
    split_url_at(input, memchr::memchr2(b'?', b'#', input))
}

fn split_url_at(input: &[u8], delimiter: Option<usize>) -> [Option<&[u8]>; 3] {
    let Some(end) = delimiter else {
        return [Some(input), None, None];
    };
    let path = (end != 0).then_some(&input[..end]);
    let rest = &input[end + 1..];
    if input[end] == b'#' {
        [path, None, Some(rest)]
    } else if let Some(i) = memchr::memchr(b'#', rest) {
        [path, Some(&rest[..i]), Some(&rest[i + 1..])]
    } else {
        [path, Some(rest), None]
    }
}

fn just_path<'a>(ret: &mut UrlParts<'a>, s: &'a [u8], sp: usize, key: i64) {
    // Authority validation is complete. An earlier component needs no
    // path scan or locale checks on the remaining bytes.
    if key < 0 {
        [ret.path, ret.query, ret.fragment] = split_url_path(&s[sp..]).map(|v| v.map(ctrl_strip));
    } else if key == 5 {
        // A path-only query never needs to search the query for '#'.
        let tail = &s[sp..];
        ret.path = url_path(tail, memchr::memchr2(b'?', b'#', tail)).map(ctrl_strip);
    } else if (6..=7).contains(&key) {
        let index = key as usize - 5;
        let fields = [&mut ret.path, &mut ret.query, &mut ret.fragment];
        *fields[index] = split_url_path(&s[sp..])[index].map(ctrl_strip);
    }
}

fn url_path(input: &[u8], delimiter: Option<usize>) -> Option<&[u8]> {
    (delimiter != Some(0)).then(|| &input[..delimiter.unwrap_or(input.len())])
}

fn parse_url(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let [input, component] = args.deref_prefix();
    let url = match &input {
        Zval::Str(s) => Cow::Borrowed(s.as_bytes()),
        value => Cow::Owned(vm.zval_to_bytes_silent(value)),
    };
    // Both ZPP and direct calls supply the literal default component.
    let key = to_long(&component);
    parse_url_value(&url, key).unwrap_or_else(|| {
        // Direct JIT calls omit the builtin frame. Reenter with the
        // original arguments for the parameter name and exception trace.
        if vm.frame().is_user()
            && let Some(func) = vm.find_function(b"parse_url")
            && func
                .builtin_handler()
                .is_some_and(|handler| std::ptr::fn_addr_eq(handler, parse_url as BuiltinFn))
        {
            return vm
                .invoke_call(crate::vm::Call::new(func), vec![input, component])
                .unwrap_or(Zval::Null);
        }
        vm.arg_value_error(
            2,
            &format!("must be a valid URL component identifier, {key} given"),
        );
        Zval::Null
    })
}

thread_local! {
    // url.c publishes known interned keys. Share only these immutable names
    // across requests, never a URL or its component values.
    static URL_KEYS: [ZStr; 8] = {
        let _metadata = crate::mem::pause();
        ["scheme", "host", "port", "user", "pass", "path", "query", "fragment"]
            .map(|name| ZStr::interned(ZStr::from(name).rc()))
    };
}

fn url_array<const N: usize>(fields: [Option<Zval>; N]) -> Zval {
    URL_KEYS.with(|keys| {
        let capacity = fields.iter().filter(|field| field.is_some()).count();
        let entries = keys[8 - N..]
            .iter()
            .zip(fields)
            .filter_map(|(name, value)| value.map(|v| (name.clone(), v)));
        Zval::arr(ZArray::from_unique_str_keys(capacity, entries))
    })
}

fn url_text(v: Cow<'_, [u8]>) -> Zval {
    match v {
        Cow::Borrowed(bytes) => Zval::Str(ZStr::from_slice(bytes)),
        Cow::Owned(bytes) => zs(bytes),
    }
}

// Only empty query and fragment fields use ZSTR_EMPTY_ALLOC. Even an
// empty path is a new string, as are all nonempty single-byte fields.
fn url_suffix(v: Cow<'_, [u8]>) -> Zval {
    if v.is_empty() {
        Zval::Str(ZStr::interned_empty())
    } else {
        url_text(v)
    }
}

// Parse before checking the component. A malformed URL returns false even
// when the component would otherwise require a diagnostic.
fn parse_url_value(url: &[u8], key: i64) -> Option<Zval> {
    // A colon after '?' or '#' cannot introduce a scheme or port. Keep
    // colons in root paths on the full parser: e.g. "/x:80/" is invalid.
    let first = memchr::memchr3(b':', b'?', b'#', url);
    let colon = first.filter(|&i| url[i] == b':');
    if colon.is_none() && !url.starts_with(b"//") {
        return match key {
            0..=4 => Some(Zval::Null),
            5 => Some(url_path(url, first).map_or(Zval::Null, |path| url_text(ctrl_strip(path)))),
            6 | 7 => Some(
                split_url_at(url, first)[key as usize - 5]
                    .map_or(Zval::Null, |v| url_suffix(ctrl_strip(v))),
            ),
            8.. => None,
            _ => {
                let [path, query, fragment] = split_url_at(url, first);
                Some(url_array([
                    path.map(|v| url_text(ctrl_strip(v))),
                    query.map(|v| url_suffix(ctrl_strip(v))),
                    fragment.map(|v| url_suffix(ctrl_strip(v))),
                ]))
            }
        };
    }
    let Some(r) = parse_url_parts(url, colon, key) else {
        return Some(Zval::Bool(false));
    };
    let port = |p: u16| Zval::Long(i64::from(p));
    if key > -1 {
        return Some(
            match key {
                0 => r.scheme.map(url_text),
                1 => r.host.map(url_text),
                2 => r.port.map(port),
                3 => r.user.map(url_text),
                4 => r.pass.map(url_text),
                5 => r.path.map(url_text),
                6 => r.query.map(url_suffix),
                7 => r.fragment.map(url_suffix),
                _ => return None,
            }
            .unwrap_or(Zval::Null),
        );
    }
    Some(url_array([
        r.scheme.map(url_text),
        r.host.map(url_text),
        r.port.map(port),
        r.user.map(url_text),
        r.pass.map(url_text),
        r.path.map(url_text),
        r.query.map(url_suffix),
        r.fragment.map(url_suffix),
    ]))
}

fn strtok(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let str = s(args, 0);
    // $token defaults to null: an omitted arg is NULL after the default
    // fill, and C (string.c) uses tok=NULL -> tok=str, keeping the state
    let has_tok = has_arg(args, 1) && !arg(args, 1).is_null();
    let tok = if has_tok { s(args, 1) } else { str.clone() };
    if has_tok {
        vm.ext.strtok = Some((str.to_vec(), 0));
    } else if vm.ext.strtok.is_none() {
        vm.warn("strtok(): Both arguments must be provided when starting tokenization");
        return Zval::Bool(false);
    }
    let Some((src, pos)) = vm.ext.strtok.as_mut() else {
        return Zval::Bool(false);
    };
    let is_delim = |b: u8| tok.as_bytes().contains(&b);
    let mut p = *pos;
    if p >= src.len() {
        // past the end: false, but the state stays set (PHP only frees it
        // when the delimiter skip runs off the end)
        return Zval::Bool(false);
    }
    while p < src.len() && is_delim(src[p]) {
        p += 1;
    }
    if p >= src.len() {
        vm.ext.strtok = None;
        return Zval::Bool(false);
    }
    let start = p;
    while p < src.len() && !is_delim(src[p]) {
        p += 1;
    }
    let out = src[start..p].to_vec();
    *pos = p + 1;
    zs(out)
}

/// `MM_ALIGNED_SIZE(_ZSTR_STRUCT_SIZE(l))`: the 24-byte string header,
/// `l` bytes and the trailing NUL, rounded to 8. `l` comes from a PHP integer,
/// so the sum stays below 2^64.
fn string_offset(l: u64) -> u64 {
    (24 + l + 1 + 7) & !7u64
}

/// `string_safe_falloc(nmemb, size, l)`'s byte request, or None when the
/// size_t sum wraps (PHP's integer-overflow fatal).
fn string_request(nmemb: u64, size: u64, l: u64) -> Option<usize> {
    let request = nmemb.checked_mul(size)?.checked_add(string_offset(l))?;
    Some(request as usize)
}

fn string_overflow(vm: &mut Vm, nmemb: u64, size: u64, l: u64) {
    vm.error(
        crate::vm::E::ERROR,
        format!(
            "Possible integer overflow in memory allocation ({nmemb} * {size} + {})",
            string_offset(l)
        ),
    );
}

fn str_repeat(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let st = s(args, 0);
    let n = l(args, 1, 0);
    if n < 0 {
        vm.arg_value_error(2, "must be greater than or equal to 0");
        return Zval::Null;
    }
    if st.is_empty() || n == 0 {
        return Zval::Str(ZStr::from_buffer(ByteBuffer::new()));
    }
    let Some(request) = string_request(st.len() as u64, n as u64, 0) else {
        string_overflow(vm, st.len() as u64, n as u64, 0);
        return Zval::Null;
    };
    if crate::mem::demand_string(request) {
        return Zval::Null;
    }
    Zval::Str(ZStr::from_buffer(ByteBuffer::repeat(&st, n as usize)))
}

/// Shared by the ordinary handler and the positional call fast path.
#[inline]
pub(crate) fn substr_value(st: &ZStr, start: i64, length: Option<i64>) -> Zval {
    let bytes = st.as_bytes();
    let len = bytes.len() as i64;
    if start > len {
        return Zval::Str(ZStr::interned_empty());
    }
    let start = if start < 0 {
        (len + start).max(0)
    } else {
        start
    };
    let tail = &bytes[start as usize..];
    // An omitted length already has the exact suffix. Clamp explicit
    // lengths before narrowing to usize, including on 32-bit targets.
    let part = match length {
        Some(n) if n < 0 => &tail[..(tail.len() as i64 + n).max(0) as usize],
        Some(n) if n < tail.len() as i64 => &tail[..n as usize],
        _ => tail,
    };
    if part.len() == bytes.len() {
        Zval::Str(st.clone())
    } else {
        Zval::Str(ZStr::from_slice_fast(part))
    }
}

fn substr(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let st = s(args, 0);
    let start = l(args, 1, 0);
    let length = if has_arg(args, 2) && !arg(args, 2).is_null() {
        Some(l(args, 2, 0))
    } else {
        None
    };
    substr_value(&st, start, length)
}

fn find(h: &[u8], n: &[u8], from: usize) -> Option<usize> {
    if n.is_empty() {
        return if from <= h.len() { Some(from) } else { None };
    }
    if from > h.len() || n.len() > h.len() - from {
        return None;
    }
    let tail = &h[from..];
    let position = match n {
        [byte] => memchr::memchr(*byte, tail),
        _ => memchr::memmem::find(tail, n),
    };
    position.map(|p| p + from)
}

fn search_offset(len: usize, off: i64) -> Option<usize> {
    let len = len as i64;
    let o = if off < 0 { len + off } else { off };
    (0..=len).contains(&o).then_some(o as usize)
}

// A negative reverse offset limits the last possible *start* of the
// needle. A positive offset trims the left edge in either direction.
fn search_position(h: &[u8], n: &[u8], off: i64, reverse: bool, ci: bool) -> Option<Zval> {
    let offset = search_offset(h.len(), off)?;
    let (base, bytes) = if reverse && off < 0 {
        (0, &h[..h.len().min(offset.saturating_add(n.len()))])
    } else {
        (offset, &h[offset..])
    };
    let found = match n {
        [] => Some(if reverse { bytes.len() } else { 0 }),
        _ if n.len() > bytes.len() => None,
        // string.c:2118 compares an unsigned table entry to a plain char.
        [byte] if ci && reverse && std::ffi::c_char::MIN != 0 && !byte.is_ascii() => None,
        [byte] if ci && byte.is_ascii_alphabetic() => {
            let (lower, upper) = (byte.to_ascii_lowercase(), byte.to_ascii_uppercase());
            if reverse {
                memchr::memrchr2(lower, upper, bytes)
            } else {
                memchr::memchr2(lower, upper, bytes)
            }
        }
        [byte] => {
            if reverse {
                memchr::memrchr(*byte, bytes)
            } else {
                memchr::memchr(*byte, bytes)
            }
        }
        _ if !ci => {
            if reverse {
                memchr::memmem::rfind(bytes, n)
            } else {
                memchr::memmem::find(bytes, n)
            }
        }
        _ if n.len() <= 32 => {
            // Bound the cost of repeated prefixes. Compare only candidate
            // windows, without allocating lowercase copies of either input.
            let starts = &bytes[..=bytes.len() - n.len()];
            let mut candidates =
                memchr::memchr2_iter(n[0].to_ascii_lowercase(), n[0].to_ascii_uppercase(), starts);
            let matches = |&i: &usize| bytes[i..i + n.len()].eq_ignore_ascii_case(n);
            if reverse {
                candidates.rfind(matches)
            } else {
                candidates.find(matches)
            }
        }
        _ => {
            let h = bytes.to_ascii_lowercase();
            let n = n.to_ascii_lowercase();
            if reverse {
                memchr::memmem::rfind(&h, &n)
            } else {
                memchr::memmem::find(&h, &n)
            }
        }
    };
    Some(position_result(found.map(|pos| base + pos)))
}

fn position_result(found: Option<usize>) -> Zval {
    found.map_or(Zval::Bool(false), |pos| Zval::Long(pos as i64))
}

pub(crate) fn is_fast_string_query(name: &[u8], handler: BuiltinFn) -> bool {
    let expected: BuiltinFn = match name {
        b"substr_replace" => substr_replace,
        b"parse_url" => parse_url,
        b"str_repeat" => str_repeat,
        b"strpos" => strpos,
        b"stripos" => stripos,
        b"strrpos" => strrpos,
        b"strripos" => strripos,
        b"str_contains" => str_contains,
        b"str_starts_with" => str_starts_with,
        b"str_ends_with" => str_ends_with,
        b"strspn" => strspn,
        b"strcspn" => strcspn,
        _ => return false,
    };
    std::ptr::fn_addr_eq(handler, expected)
}

pub(crate) fn fast_string_query(name: &[u8], args: &[Zval]) -> Option<Zval> {
    match (name, args) {
        (b"parse_url", [Zval::Str(url), tail @ ..]) => {
            let key = match tail {
                [] => -1,
                [Zval::Long(key)] if *key <= 7 => *key,
                _ => return None,
            };
            if !crate::mem::has_string_result_headroom(url.len()) {
                return None;
            }
            return parse_url_value(url, key);
        }
        (b"str_repeat", [Zval::Str(st), Zval::Long(n)]) => {
            let count = usize::try_from(*n).ok()?;
            if !crate::mem::has_string_result_headroom(st.len().checked_mul(count)?) {
                return None;
            }
            return Some(Zval::Str(ZStr::from_buffer(ByteBuffer::repeat(st, count))));
        }
        (b"substr_replace", [Zval::Str(s), Zval::Str(rep), Zval::Long(start), tail @ ..]) => {
            let length = match tail {
                [] | [Zval::Null] => None,
                [Zval::Long(n)] => Some(*n),
                _ => return None,
            };
            if !crate::mem::has_string_result_headroom(s.len().saturating_add(rep.len())) {
                return None;
            }
            return Some(replace_substring(s, rep, *start, length));
        }
        _ => {}
    }
    let [Zval::Str(h), Zval::Str(n), rest @ ..] = args else {
        return None;
    };
    let h = h.as_bytes();
    let n = n.as_bytes();
    Some(match (name, rest) {
        (b"strpos" | b"stripos" | b"strrpos" | b"strripos", rest) => {
            let offset = match rest {
                [] => 0,
                [Zval::Long(off)] => *off,
                _ => return None,
            };
            return search_position(
                h,
                n,
                offset,
                matches!(name, b"strrpos" | b"strripos"),
                matches!(name, b"stripos" | b"strripos"),
            );
        }
        (b"str_contains", []) => Zval::Bool(find(h, n, 0).is_some()),
        (b"str_starts_with", []) => Zval::Bool(h.starts_with(n)),
        (b"str_ends_with", []) => Zval::Bool(h.ends_with(n)),
        (b"strspn" | b"strcspn", rest) => {
            let (offset, length) = match rest {
                [] => (0, None),
                [Zval::Long(offset)] | [Zval::Long(offset), Zval::Null] => (*offset, None),
                [Zval::Long(offset), Zval::Long(length)] => (*offset, Some(*length)),
                _ => return None,
            };
            Zval::Long(byte_span(h, n, offset, length, name == b"strspn") as i64)
        }
        _ => return None,
    })
}

fn strpos_impl(vm: &mut Vm, args: &CallArgs, reverse: bool, ci: bool) -> Zval {
    search_position(&s(args, 0), &s(args, 1), l(args, 2, 0), reverse, ci).unwrap_or_else(|| {
        vm.arg_value_error(3, "must be contained in argument #1 ($haystack)");
        Zval::Null
    })
}

fn strpos(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    strpos_impl(vm, args, false, false)
}
fn stripos(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    strpos_impl(vm, args, false, true)
}
fn strrpos(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    strpos_impl(vm, args, true, false)
}
fn strripos(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    strpos_impl(vm, args, true, true)
}

fn str_contains(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    Zval::Bool(find(&s(args, 0), &s(args, 1), 0).is_some())
}
fn str_starts_with(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    Zval::Bool(s(args, 0).starts_with(&s(args, 1)))
}
fn str_ends_with(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    Zval::Bool(s(args, 0).ends_with(&s(args, 1)))
}

fn strtolower(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let input = s(args, 0);
    Zval::Str(input.changed_ascii_case::<true>().unwrap_or(input))
}
fn strtoupper(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let input = s(args, 0);
    Zval::Str(input.changed_ascii_case::<false>().unwrap_or(input))
}
fn ucfirst(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let mut v = ByteBuffer::from_slice(&s(args, 0));
    if let Some(c) = v.first_mut() {
        *c = c.to_ascii_uppercase();
    }
    Zval::Str(ZStr::from_buffer(v))
}
fn lcfirst(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let mut v = ByteBuffer::from_slice(&s(args, 0));
    if let Some(c) = v.first_mut() {
        *c = c.to_ascii_lowercase();
    }
    Zval::Str(ZStr::from_buffer(v))
}
fn ucwords(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let mut v = ByteBuffer::from_slice(&s(args, 0));
    let delims = if has_arg(args, 1) {
        ByteBuffer::from_slice(&s(args, 1))
    } else {
        ByteBuffer::from_slice(b" \t\r\n\x0c\x0b")
    };
    let mut up = true;
    for c in v.iter_mut() {
        if up {
            *c = c.to_ascii_uppercase();
        }
        up = delims.contains(c);
    }
    Zval::Str(ZStr::from_buffer(v))
}

/// Character mask with ranges ("a..z") as used by trim/addcslashes.
pub fn char_mask(vm: &mut Vm, m: &[u8]) -> [bool; 256] {
    let mut mask = [false; 256];
    let n = m.len();
    let mut i = 0;
    while i < n {
        let c = m[i];
        if i + 3 < n && m[i + 1] == b'.' && m[i + 2] == b'.' && m[i + 3] >= c {
            for x in c..=m[i + 3] {
                mask[x as usize] = true;
            }
            i += 4;
            continue;
        } else if i + 1 < n && m[i] == b'.' && m[i + 1] == b'.' {
            // php_error_docref prefixes the calling function's name
            let f = vm.current_function_name();
            if i == 0 {
                vm.warn(format!(
                    "{f}(): Invalid '..'-range, no character to the left of '..'"
                ));
            } else if i + 2 >= n {
                vm.warn(format!(
                    "{f}(): Invalid '..'-range, no character to the right of '..'"
                ));
            } else if m[i - 1] > m[i + 2] {
                vm.warn(format!(
                    "{f}(): Invalid '..'-range, '..'-range needs to be incrementing"
                ));
            } else {
                vm.warn(format!("{f}(): Invalid '..'-range"));
            }
            mask[c as usize] = true;
            i += 1;
            continue;
        }
        mask[c as usize] = true;
        i += 1;
    }
    mask
}

fn trim_impl(vm: &mut Vm, args: &CallArgs, left: bool, right: bool) -> Zval {
    let st = s(args, 0);
    let chars = args.string_value(1);
    match chars.as_deref() {
        None | Some(b" \n\r\t\x0b\0") => trim_bytes(st, left, right, |b| {
            matches!(b, b' ' | b'\n' | b'\r' | b'\t' | 0x0b | 0)
        }),
        Some([]) => Zval::Str(st),
        Some([ch]) => trim_bytes(st, left, right, |b| b == *ch),
        Some(chars @ [a, b, rest @ ..])
            if chars.len() <= 4 && !chars.windows(2).any(|pair| pair == b"..") =>
        {
            // Pad with an existing member so the edge checks are independent.
            let c = rest.first().unwrap_or(a);
            let d = rest.last().unwrap_or(b);
            trim_bytes(st, left, right, |x| {
                (x == *a) | (x == *b) | (x == *c) | (x == *d)
            })
        }
        Some(chars) => {
            // Ranges must be parsed even when the input is empty.
            let mask = char_mask(vm, chars);
            trim_bytes(st, left, right, |b| mask[b as usize])
        }
    }
}

#[inline]
fn trim_bytes(st: ZStr, left: bool, right: bool, trim: impl Fn(u8) -> bool) -> Zval {
    let bytes = st.as_bytes();
    let mut a = 0;
    let mut e = bytes.len();
    if left {
        while a < e && trim(bytes[a]) {
            a += 1;
        }
    }
    if right {
        while e > a && trim(bytes[e - 1]) {
            e -= 1;
        }
    }
    Zval::Str(if e - a == bytes.len() {
        st
    } else if e == a {
        ZStr::interned_empty()
    } else {
        ZStr::from_slice(&bytes[a..e])
    })
}

fn trim(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    trim_impl(vm, args, true, true)
}
fn ltrim(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    trim_impl(vm, args, true, false)
}
fn rtrim(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    trim_impl(vm, args, false, true)
}

/// Three plain arguments can run without a builtin frame. Preflight
/// expansions before allocating so the caller reports OOM at the call site.
pub(crate) fn fast_str_replace(search: &ZStr, replace: &ZStr, subject: &ZStr) -> Option<Zval> {
    const LIMIT: usize = 65536;
    if subject.len() > LIMIT || replace.len() > LIMIT {
        return None;
    }
    if subject.is_empty() {
        return Some(Zval::Str(ZStr::interned_empty()));
    }
    if search.is_empty() || search.len() > subject.len() {
        return Some(Zval::Str(subject.clone()));
    }
    // The single-byte translation needs neither expansion checks nor a count.
    if let ([from], [to]) = (search.as_bytes(), replace.as_bytes()) {
        return Some(translate_single_byte(subject, *from, *to));
    }
    // A multi-byte needle of the same length has exactly one possible
    // position. The bounded replacement itself fits without preflight.
    if search.len() > 1 && search.len() == subject.len() {
        return Some(Zval::Str(if search == subject {
            ZStr::from_slice_fast(replace)
        } else {
            subject.clone()
        }));
    }
    // Only a possible match needs expansion arithmetic or a substring finder.
    let Some(candidate) = replacement_candidate(subject, search) else {
        return Some(Zval::Str(subject.clone()));
    };
    let growth = replace.len().saturating_sub(search.len());
    let remaining = subject.len() - candidate;
    // Both factors fit in 17 bits. Only divide when even the byte-wise
    // upper bound could exceed the short-result limit.
    let room = (LIMIT - subject.len()) as u64;
    if remaining as u64 * growth as u64 > room
        && (remaining / search.len()) as u64 * growth as u64 > room
    {
        return replace_expanding(subject, search, replace, candidate, growth);
    }
    let result = replace_bounded(subject, search, replace, candidate, subject.len(), &mut 0);
    Some(Zval::Str(result.unwrap_or_else(|| subject.clone())))
}

// Keep the exact count and allocation diagnostics off the short path.
#[inline(never)]
fn replace_expanding(
    subject: &ZStr,
    search: &[u8],
    replace: &[u8],
    candidate: usize,
    growth: usize,
) -> Option<Zval> {
    let hits = match search {
        [byte] => 1 + memchr::memchr_iter(*byte, &subject[candidate + 1..]).count(),
        bytes => count_non_overlapping(&subject[candidate..], bytes),
    };
    if hits == 0 {
        return Some(Zval::Str(subject.clone()));
    }
    let request = string_request(hits as u64, growth as u64, subject.len() as u64)?;
    if crate::mem::demand_string(request) {
        // guard_builtin_oom discards this result and reports the pending error.
        return Some(Zval::Str(ZStr::interned_empty()));
    }
    let capacity = subject.len().checked_add(hits.checked_mul(growth)?)?;
    if capacity > isize::MAX as usize || capacity > u32::MAX as usize {
        return None;
    }
    replace_bounded(subject, search, replace, candidate, capacity, &mut 0).map(Zval::Str)
}

#[inline]
fn replacement_candidate(subject: &[u8], search: &[u8]) -> Option<usize> {
    memchr::memchr(
        search[0],
        &subject[..=subject.len().checked_sub(search.len())?],
    )
}

// For bounded literal substitutions the output can be built in one pass.
// A None result means there was no match and the caller can reuse the input.
fn replace_bounded(
    subject: &[u8],
    search: &[u8],
    replace: &[u8],
    candidate: usize,
    capacity: usize,
    count: &mut i64,
) -> Option<ZStr> {
    if let ([from], [to]) = (search, replace) {
        let first = candidate;
        let mut out = ZStr::from_slice(subject);
        let bytes = out.unique_bytes_mut();
        bytes[first] = *to;
        *count += 1;
        for pos in memchr::memchr_iter(*from, &subject[first + 1..]) {
            bytes[first + 1 + pos] = *to;
            *count += 1;
        }
        return Some(out);
    }
    // php_str_to_str_ex uses string_init_fast for a whole-string
    // match. The one-byte and case-insensitive paths allocate normally.
    if search.len() > 1 && search.len() == subject.len() {
        if search != subject {
            return None;
        }
        *count += 1;
        return Some(ZStr::from_slice_fast(replace));
    }
    // Most misses need only the initial byte. Defer the substring search
    // until that byte starts a false positive.
    let mut finder = None;
    let mut confirm = |bytes: &[u8], pos: usize| {
        if search.len() == 1 || bytes[pos..].starts_with(search) {
            return Some(pos);
        }
        // For short literals, filter the remaining candidates by their
        // last byte. A common first byte need not build a substring finder.
        if search.len() <= 16 {
            let last = search.len() - 1;
            return memchr::memchr_iter(search[last], &bytes[pos + search.len()..])
                .map(|i| pos + 1 + i)
                .find(|&at| bytes[at..].starts_with(search));
        }
        let finder = finder.get_or_insert_with(|| memchr::memmem::Finder::new(search));
        finder.find(&bytes[pos + 1..]).map(|i| pos + 1 + i)
    };
    let first = confirm(subject, candidate)?;
    let mut find = |bytes: &[u8]| confirm(bytes, replacement_candidate(bytes, search)?);
    let mut rest = &subject[first + search.len()..];
    *count += 1;
    if search.len() == replace.len() {
        // The final width is known on the first hit. Copy once even for a
        // single substitution and search only the unmodified source.
        let mut out = ZStr::from_slice(subject);
        let bytes = out.unique_bytes_mut();
        bytes[first..first + replace.len()].copy_from_slice(replace);
        let mut end = first + search.len();
        while let Some(next) = find(&subject[end..]) {
            let pos = end + next;
            end = pos + search.len();
            bytes[pos..end].copy_from_slice(replace);
            *count += 1;
        }
        return Some(out);
    }
    let Some(second) = find(rest) else {
        let len = first + replace.len() + rest.len();
        return Some(join_pair(&subject[..first], replace, rest, len));
    };
    // Both matches are known. Reserve their growth even when no exact
    // preflight was needed, avoiding a reallocation at the original length.
    let capacity = capacity.max(subject.len() + 2 * replace.len().saturating_sub(search.len()));
    let mut out = ZStr::with_capacity(capacity);
    out.extend_from_slice(&subject[..first]);
    out.extend_from_slice(replace);
    let mut next = second;
    loop {
        out.extend_from_slice(&rest[..next]);
        out.extend_from_slice(replace);
        *count += 1;
        rest = &rest[next + search.len()..];
        let Some(pos) = find(rest) else {
            break;
        };
        next = pos;
    }
    out.extend_from_slice(rest);
    Some(out)
}

fn str_replace_one(
    vm: &mut Vm,
    subject: &[u8],
    search: &[u8],
    replace: &[u8],
    ci: bool,
    count: &mut i64,
) -> Option<ZStr> {
    if search.is_empty() || search.len() > subject.len() {
        return None;
    }
    if !ci && (replace.len() == search.len() || search.len() == subject.len() && search.len() > 1) {
        let candidate = replacement_candidate(subject, search)?;
        return replace_bounded(subject, search, replace, candidate, subject.len(), count);
    }
    fn normalized(value: &[u8], ci: bool) -> Cow<'_, [u8]> {
        if ci {
            Cow::Owned(value.to_ascii_lowercase())
        } else {
            Cow::Borrowed(value)
        }
    }
    let hay = normalized(subject, ci);
    let needle = normalized(search, ci);
    // php_str_to_str_ex counts the matches first, then asks for the whole
    // result at once: `string_safe_falloc` (fallible) when it grows,
    // `string_alloc` (the length can only shrink) otherwise.
    let mut hits = memchr::memmem::find_iter(hay.as_ref(), needle.as_ref());
    if replace.len() == search.len() {
        let first = hits.next()?;
        let mut out = subject.to_vec();
        for start in std::iter::once(first).chain(hits) {
            out[start..start + replace.len()].copy_from_slice(replace);
            *count += 1;
        }
        return Some(ZStr::new(out));
    }
    let n = hits.count();
    if n == 0 {
        return None;
    }
    // php_char_to_str_ex records single-byte hits before requesting memory.
    if search.len() == 1 {
        *count += n as i64;
    }
    let newlen = if replace.len() > search.len() {
        let extra = (replace.len() - search.len()) as u64;
        let Some(request) = string_request(n as u64, extra, subject.len() as u64) else {
            string_overflow(vm, n as u64, extra, subject.len() as u64);
            return None;
        };
        if crate::mem::demand_string(request) {
            return None;
        }
        subject.len() + n * extra as usize
    } else {
        subject.len() - n * (search.len() - replace.len())
    };
    if search.len() > 1 {
        *count += n as i64;
    }
    let mut out = Vec::with_capacity(newlen);
    let mut end = 0;
    for start in memchr::memmem::find_iter(hay.as_ref(), needle.as_ref()) {
        out.extend_from_slice(&subject[end..start]);
        out.extend_from_slice(replace);
        end = start + needle.len();
    }
    out.extend_from_slice(&subject[end..]);
    Some(ZStr::new(out))
}

// If no term can start in this subject, even cascading replacements
// leave it untouched. Only skip direct strings: conversions of either
// array can invoke PHP, mutate later entries or issue diagnostics.
fn disjoint_replacements(terms: &ZArray, replace: &Zval, subject: &[u8]) -> bool {
    // Avoid an extra pass over a large input for a short list, or a
    // walk over unused replacements beyond the last search term.
    if subject.len() / 256 > terms.len() {
        return false;
    }
    let mut present = [false; 256];
    for &byte in subject {
        present[byte as usize] = true;
    }
    let absent = terms.try_for_each_entry(|_, value| match value {
        Zval::Str(s) if s.is_empty() || s.len() > subject.len() || !present[s[0] as usize] => {
            Ok(())
        }
        _ => Err(()),
    });
    absent.is_ok()
        && match replace {
            Zval::Str(_) => true,
            Zval::Arr(values) if values.len() <= terms.len() => values
                .try_for_each_entry(|_, value| match value {
                    Zval::Str(_) => Ok(()),
                    _ => Err(()),
                })
                .is_ok(),
            _ => false,
        }
}

fn replacement_text<'a>(vm: &mut Vm, value: &'a Zval) -> Cow<'a, ZStr> {
    match value {
        Zval::Str(s) => Cow::Borrowed(s),
        _ => Cow::Owned(vm.to_zstr(value).unwrap_or_default()),
    }
}

fn str_replace_impl(vm: &mut Vm, args: &mut CallArgs, ci: bool) -> Zval {
    let [search, replace, subject] = args.deref_prefix();
    let mut count = 0i64;
    let do_subject = |vm: &mut Vm, mut subject: ZStr, count: &mut i64| -> ZStr {
        if subject.is_empty() {
            return ZStr::interned_empty();
        }
        if let Zval::Arr(terms) = &search {
            if !ci && terms.len() >= 8 && disjoint_replacements(terms, &replace, &subject) {
                return subject;
            }
            // string.c: php_str_replace_in_subject. Convert the search term
            // before fetching the next live replacement. Either conversion
            // can invoke PHP and change a reference in a later bucket.
            let mut replacements = match &replace {
                Zval::Arr(values) => Some(values.entry_cursors()),
                _ => None,
            };
            for term in terms.values() {
                let needle = replacement_text(vm, &term);
                let replacement = match &mut replacements {
                    Some(entries) => Cow::Owned(
                        entries
                            .next()
                            .and_then(|entry| vm.array_entry_to_zstr(&entry))
                            .unwrap_or_else(ZStr::empty),
                    ),
                    None => replacement_text(vm, &replace),
                };
                if let Some(next) = str_replace_one(vm, &subject, &needle, &replacement, ci, count)
                {
                    if next.is_empty() {
                        return ZStr::interned_empty();
                    }
                    subject = next;
                } else if vm.bailout || crate::mem::overflow_pending() {
                    return ZStr::interned_empty();
                }
            }
            subject
        } else {
            let needle = replacement_text(vm, &search);
            let replacement = replacement_text(vm, &replace);
            match str_replace_one(vm, &subject, &needle, &replacement, ci, count) {
                Some(next) => next,
                None if vm.bailout || crate::mem::overflow_pending() => ZStr::interned_empty(),
                None => subject,
            }
        }
    };
    if let (Zval::Str(_), Zval::Arr(_)) = (&search, &replace) {
        vm.type_error(format!(
            "{}(): Argument #2 ($replace) must be of type string when argument #1 ($search) is a string",
            if ci { "str_ireplace" } else { "str_replace" }
        ));
        return Zval::Null;
    }
    let r = match subject {
        Zval::Arr(a) => {
            let mut out = ZArray::new();
            for (k, v) in a.iter() {
                // every subject element is stringified, arrays included
                let sb = vm.to_zstr(&v).unwrap_or_default();
                let r = do_subject(vm, sb, &mut count);
                out.set(k.clone(), Zval::Str(r));
            }
            Zval::arr(out)
        }
        Zval::Str(sb) => Zval::Str(do_subject(vm, sb, &mut count)),
        v => {
            let sb = vm.to_zstr(&v).unwrap_or_default();
            Zval::Str(do_subject(vm, sb, &mut count))
        }
    };
    args.write_reference(3, Zval::Long(count));
    r
}

fn str_replace(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    str_replace_impl(vm, args, false)
}
fn str_ireplace(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    str_replace_impl(vm, args, true)
}

fn str_pad(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let st = s(args, 0);
    let len = l(args, 1, 0);
    let pad = if has_arg(args, 2) {
        s(args, 2)
    } else {
        ZStr::from(" ")
    };
    let ty = l(args, 3, 1);
    if len <= st.len() as i64 {
        return Zval::Str(st);
    }
    if pad.is_empty() {
        vm.arg_value_error(3, "must not be empty");
        return Zval::Null;
    }
    if !(0..=2).contains(&ty) {
        vm.arg_value_error(4, "must be STR_PAD_LEFT, STR_PAD_RIGHT, or STR_PAD_BOTH");
        return Zval::Null;
    }
    let total = len as usize - st.len();
    // `string_safe_falloc(1, len, num_pad_chars)`: the whole result is
    // requested up front, so an impossible size trips the limit right here
    let Some(request) = string_request(1, st.len() as u64, total as u64) else {
        string_overflow(vm, 1, st.len() as u64, total as u64);
        return Zval::Null;
    };
    if crate::mem::demand_string(request) {
        return Zval::Null;
    }
    let (left, right) = match ty {
        0 => (total, 0),
        2 => (total / 2, total - total / 2),
        _ => (0, total),
    };
    let mk = |n: usize| -> Vec<u8> { (0..n).map(|i| pad[i % pad.len()]).collect() };
    let mut out = mk(left);
    out.extend_from_slice(&st);
    out.extend_from_slice(&mk(right));
    zs(out)
}

fn str_split(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let st = s(args, 0);
    let n = l(args, 1, 1);
    if n < 1 {
        vm.arg_value_error(2, "must be greater than 0");
        return Zval::Null;
    }
    if st.is_empty() {
        return Zval::arr(ZArray::from_list(vec![]));
    }
    let values = ArgumentValues::from_exact_iter(
        st.chunks(n as usize)
            .map(|chunk| Zval::Str(ZStr::from_slice(chunk))),
    );
    Zval::arr(ZArray::from_owned_list(values))
}

fn explode(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let sep = s(args, 0);
    let st = s(args, 1);
    let limit = if has_arg(args, 2) {
        l(args, 2, i64::MAX)
    } else {
        i64::MAX
    };
    if sep.is_empty() {
        vm.arg_value_error(1, "must not be empty");
        return Zval::Null;
    }
    explode_value(&sep, &st, limit)
}

/// The caller has already validated the delimiter. Stop scanning at the
/// limit so the final piece can be taken directly from the input.
pub(crate) fn explode_value(sep: &[u8], st: &ZStr, limit: i64) -> Zval {
    debug_assert!(!sep.is_empty());
    if limit < 0 {
        let mut out = ZArray::new();
        let mut start = 0;
        // A negative limit discards complete trailing pieces. Count matches
        // without constructing any strings for the discarded suffix.
        let count = memchr::memmem::find_iter(st, sep).count() as i64 + 1;
        let keep = (count + limit).max(0) as usize;
        for end in memchr::memmem::find_iter(st, sep).take(keep) {
            if crate::mem::overflow_pending() {
                break;
            }
            out.push(Zval::Str(ZStr::from_slice(&st[start..end])));
            start = end + sep.len();
        }
        return Zval::arr(out);
    }
    let splits = usize::try_from(limit.max(1) - 1).unwrap_or(usize::MAX);
    if let [byte] = sep {
        explode_parts(st, 1, memchr::memchr_iter(*byte, st).take(splits))
    } else {
        explode_parts(
            st,
            sep.len(),
            memchr::memmem::find_iter(st, sep).take(splits),
        )
    }
}

fn explode_parts(st: &ZStr, width: usize, mut matches: impl Iterator<Item = usize>) -> Zval {
    let Some(first) = matches.next() else {
        // No split: retain the input and write the sole bucket directly.
        let value = if st.is_empty() {
            ZStr::from_slice_fast(st)
        } else {
            st.clone()
        };
        return Zval::arr(ZArray::from_exact_values(std::iter::once(Zval::Str(value))));
    };
    // Stage only delimiters, up to the first packed table's capacity.
    // An exhausted iterator also covers a positive limit reached mid-input.
    let mut ends = [0; 8];
    ends[0] = first;
    let mut n = 1;
    while n < ends.len() {
        let Some(next) = matches.next() else {
            if crate::mem::overflow_pending() || !crate::mem::has_string_result_headroom(st.len()) {
                break;
            }
            ends[n] = st.len();
            let pieces = (0..n + 1).map(|i| {
                let start = if i == 0 { 0 } else { ends[i - 1] + width };
                Zval::Str(ZStr::from_slice_fast(&st[start..ends[i]]))
            });
            return Zval::arr(ZArray::from_exact_values(pieces));
        };
        ends[n] = next;
        n += 1;
    }
    let mut start = 0;
    let mut out = ZArray::new();
    for end in ends[..n].iter().copied().chain(matches) {
        if crate::mem::overflow_pending() {
            return Zval::arr(out);
        }
        out.push(Zval::Str(ZStr::from_slice_fast(&st[start..end])));
        start = end + width;
    }
    out.push(Zval::Str(ZStr::from_slice_fast(&st[start..])));
    Zval::arr(out)
}

/// Keep empty and single-value joins independent of the multi-piece
/// scratch buffer. A sole string (including a reference) is returned as is.
#[inline]
pub(crate) fn implode_strings(glue: &ZStr, pieces: &ZArray) -> Option<ZStr> {
    match pieces.len() {
        0 => Some(ZStr::empty()),
        1 => pieces.query_nth_value(0, |v| match v {
            Zval::Str(s) => Some(s.clone()),
            Zval::Ref(r) => r.borrow().as_zstr().cloned(),
            _ => None,
        })?,
        2 => pieces.query_nth_value(0, |left| {
            let Zval::Str(left) = left else { return None };
            pieces.query_nth_value(1, |right| {
                let Zval::Str(right) = right else { return None };
                let len = left
                    .len()
                    .checked_add(glue.len())?
                    .checked_add(right.len())?;
                if len == 0 || !crate::mem::has_string_result_headroom(len) {
                    return implode_measured(glue, pieces, len);
                }
                Some(join_pair(left, glue, right, len))
            })?
        })?,
        n => implode_many(glue, pieces, n),
    }
}

/// Copy a byte slice into its exact scratch span. Overlapping ends
/// avoid a variable-size copy call for short pieces and separators.
#[inline(always)]
pub(super) fn copy_short_span(dst: &mut [u8], src: &[u8]) {
    debug_assert_eq!(dst.len(), src.len());
    match src {
        [] => {}
        [byte] => dst[0] = *byte,
        [a, b] => [dst[0], dst[1]] = [*a, *b],
        [a, b, c] => [dst[0], dst[1], dst[2]] = [*a, *b, *c],
        _ if (4..=8).contains(&src.len()) => {
            *dst.first_chunk_mut().unwrap() = *src.first_chunk::<4>().unwrap();
            *dst.last_chunk_mut().unwrap() = *src.last_chunk::<4>().unwrap();
        }
        _ if (9..=16).contains(&src.len()) => {
            *dst.first_chunk_mut().unwrap() = *src.first_chunk::<8>().unwrap();
            *dst.last_chunk_mut().unwrap() = *src.last_chunk::<8>().unwrap();
        }
        _ if (17..=32).contains(&src.len()) => {
            *dst.first_chunk_mut().unwrap() = *src.first_chunk::<16>().unwrap();
            *dst.last_chunk_mut().unwrap() = *src.last_chunk::<16>().unwrap();
        }
        _ => dst.copy_from_slice(src),
    }
}

// Stage a piece and its separator together. Splitting the exact span
// keeps both copies local to the same bounds check.
#[inline]
fn stage_join(dst: &mut [u8], first: &[u8], second: &[u8]) {
    let (left, right) = dst.split_at_mut(first.len());
    copy_short_span(left, first);
    copy_short_span(right, second);
}

// Borrow both live buckets through the join. With room for the separator
// and the shorter side, the longer one goes straight to the result storage.
pub(super) fn join_pair(left: &[u8], glue: &[u8], right: &[u8], len: usize) -> ZStr {
    if glue.is_empty() {
        return ZStr::concat_bytes(left, right, false);
    }
    if left.is_empty() {
        return ZStr::concat_bytes(glue, right, false);
    }
    if right.is_empty() {
        return ZStr::concat_bytes(left, glue, false);
    }
    let mut scratch = [0; 64];
    let prefix = left.len() <= right.len();
    let (first, second) = if prefix { (left, glue) } else { (glue, right) };
    if let Some(span) = scratch.get_mut(..first.len() + second.len()) {
        stage_join(span, first, second);
        let (a, b) = if prefix {
            (&*span, right)
        } else {
            (left, &*span)
        };
        return ZStr::concat_bytes(a, b, false);
    }
    let mut out = ZStr::with_capacity(len);
    out.extend_from_slice(left);
    out.extend_from_slice(glue);
    out.extend_from_slice(right);
    out
}

// Keep the heap check and result allocation out of the per-bucket visitor.
// Only the last live bucket can finish a staged join.
#[inline(never)]
fn finish_staged_join(prefix: &[u8], tail: &ZStr) -> Option<ZStr> {
    let len = prefix.len() + tail.len();
    (len != 0 && crate::mem::has_string_result_headroom(len))
        .then(|| ZStr::concat_bytes(prefix, tail, false))
}

/// Measure the live buckets in order. The length also acts as the write
/// cursor until the prefix outgrows the scratch buffer. The final piece
/// can be copied directly from its bucket regardless of its size.
#[inline(never)]
fn implode_many(glue: &[u8], pieces: &ZArray, mut remaining: usize) -> Option<ZStr> {
    let mut prefix = [0u8; 128];
    let mut len = 0usize;
    let mut joined = None;
    pieces
        .try_for_each_entry(|_, value| {
            let Zval::Str(s) = value else { return Err(()) };
            let end = len.checked_add(s.len()).ok_or(())?;
            remaining -= 1;
            if remaining == 0 {
                if let Some(staged) = prefix.get(..len) {
                    joined = finish_staged_join(staged, s);
                }
                len = end;
            } else {
                let next = end.checked_add(glue.len()).ok_or(())?;
                if let Some(dst) = prefix.get_mut(len..next) {
                    stage_join(dst, s, glue);
                }
                len = next;
            }
            Ok(())
        })
        .ok()?;
    if joined.is_some() {
        return joined;
    }
    implode_measured(glue, pieces, len)
}

fn implode_measured(glue: &[u8], pieces: &ZArray, len: usize) -> Option<ZStr> {
    if !crate::mem::has_string_result_headroom(len) {
        // Repeated glue can dwarf the input. Preflight PHP's exact request
        // before a growing buffer can trip the limit at a different size.
        // The caller's OOM guard discards the placeholder on failure.
        if crate::mem::demand_string_bytes(len) {
            return Some(ZStr::interned_empty());
        }
        return None;
    }
    let mut out = ZStr::with_capacity(len);
    let mut first = true;
    pieces.for_each_entry(|_, value| {
        let Zval::Str(s) = value else { unreachable!() };
        if !first {
            out.extend_from_slice(glue);
        }
        out.extend_from_slice(s);
        first = false;
    });
    Some(out)
}

fn implode(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let a0 = arg(args, 0);
    let missing_array = |vm: &mut Vm| {
        vm.type_error(format!(
            "{}(): If argument #1 ($separator) is of type string, \
             argument #2 ($array) must be of type array, null given",
            vm.current_function_name()
        ));
    };
    let (sep, arr) = if has_arg(args, 1) {
        match (&a0, arg(args, 1)) {
            (Zval::Arr(a), sep) => {
                if let Zval::Arr(_) = sep {
                    vm.type_error(format!(
                        "{}(): Argument #1 ($separator) must be of type string, array given",
                        vm.current_function_name()
                    ));
                    return Zval::Null;
                }
                (vm.to_zstr(&sep).unwrap_or_default(), a.clone())
            }
            (sep, Zval::Arr(a)) => (vm.to_zstr(sep).unwrap_or_default(), a),
            _ => {
                missing_array(vm);
                return Zval::Null;
            }
        }
    } else {
        match &a0 {
            Zval::Arr(a) => (ZStr::empty(), a.clone()),
            _ => {
                missing_array(vm);
                return Zval::Null;
            }
        }
    };
    if let Some(joined) = implode_strings(&sep, &arr) {
        return Zval::Str(joined);
    }
    // php_implode measures its strings before allocating the result. For
    // string-only input no conversions (or user callbacks) are necessary.
    // Avoid geometric buffer growth and its transient extra allocation.
    let capacity = sep
        .len()
        .checked_mul(arr.len().saturating_sub(1))
        .and_then(|base| {
            arr.values()
                .try_fold(base, |total, v| total.checked_add(v.as_zstr()?.len()))
        });
    let mut out = ByteBuffer::with_capacity(capacity.unwrap_or(0));
    for (i, v) in arr.values().enumerate() {
        if i > 0 {
            out.extend_from_slice(&sep);
        }
        let v = v.deref();
        match vm.to_zstr(&v) {
            Some(x) => out.extend_from_slice(&x),
            None => return Zval::Null,
        }
    }
    Zval::Str(ZStr::from_buffer(out))
}

fn isheb(c: u8) -> bool {
    (224..=250).contains(&c)
}
fn isblank(c: u8) -> bool {
    c == b' ' || c == b'\t'
}
fn isnewline(c: u8) -> bool {
    c == b'\n' || c == b'\r'
}

fn hebrev(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let st = s(args, 0);
    let max_chars = if has_arg(args, 1) { l(args, 1, 0) } else { 0 };
    let str_len = st.len();
    if str_len == 0 {
        return zs(Vec::new());
    }
    // PHP writes backwards from the end of an str_len buffer.
    let mut heb = vec![0u8; str_len];
    // C reads the NUL terminator just past the end while scanning
    let at = |i: usize| st.get(i).copied().unwrap_or(0);
    let mut target = str_len as isize - 1;
    let mut tmp = 0usize;
    let (mut block_start, mut block_end) = (0usize, 0usize);
    let mut block_type = if isheb(st[0]) { 2 } else { 1 };
    loop {
        if block_type == 2 {
            while (isheb(at(tmp + 1))
                || isblank(at(tmp + 1))
                || at(tmp + 1).is_ascii_punctuation()
                || at(tmp + 1) == b'\n')
                && block_end < str_len - 1
            {
                tmp += 1;
                block_end += 1;
            }
            let mut i = block_start + 1;
            while i <= block_end + 1 {
                let c = st[i - 1];
                heb[target as usize] = match c {
                    b'(' => b')',
                    b')' => b'(',
                    b'[' => b']',
                    b']' => b'[',
                    b'{' => b'}',
                    b'}' => b'{',
                    b'<' => b'>',
                    b'>' => b'<',
                    b'\\' => b'/',
                    b'/' => b'\\',
                    _ => c,
                };
                target -= 1;
                i += 1;
            }
            block_type = 1;
        } else {
            while !isheb(at(tmp + 1)) && at(tmp + 1) != b'\n' && block_end < str_len - 1 {
                tmp += 1;
                block_end += 1;
            }
            while (isblank(st[tmp]) || st[tmp].is_ascii_punctuation())
                && st[tmp] != b'/'
                && st[tmp] != b'-'
                && block_end > block_start
            {
                tmp -= 1;
                block_end -= 1;
            }
            let mut i = block_end as isize + 1;
            while i > block_start as isize {
                heb[target as usize] = st[(i - 1) as usize];
                target -= 1;
                i -= 1;
            }
            block_type = 2;
        }
        block_start = block_end + 1;
        if block_end >= str_len - 1 {
            break;
        }
    }

    let mut out: Vec<u8> = Vec::with_capacity(str_len);
    let mut begin = str_len - 1;
    let mut end = str_len - 1;
    loop {
        let mut char_count: i64 = 0;
        while (max_chars == 0 || (max_chars > 0 && char_count < max_chars)) && begin > 0 {
            char_count += 1;
            begin -= 1;
            if isnewline(heb[begin]) {
                while begin > 0 && isnewline(heb[begin - 1]) {
                    begin -= 1;
                    char_count += 1;
                }
                break;
            }
        }
        if max_chars >= 0 && char_count == max_chars {
            // try to avoid breaking words
            let mut new_char_count = char_count;
            let mut new_begin = begin;
            while new_char_count > 0 {
                if isblank(heb[new_begin]) || isnewline(heb[new_begin]) {
                    break;
                }
                new_begin += 1;
                new_char_count -= 1;
            }
            if new_char_count > 0 {
                begin = new_begin;
            }
        }
        let orig_begin = begin;
        if isblank(heb[begin]) {
            heb[begin] = b'\n';
        }
        while begin <= end && isnewline(heb[begin]) {
            begin += 1;
        }
        out.extend_from_slice(&heb[begin..=end.min(heb.len() - 1)]);
        let mut i = orig_begin;
        while i <= end && isnewline(heb[i]) {
            out.push(heb[i]);
            i += 1;
        }
        begin = orig_begin;
        if begin == 0 {
            break;
        }
        begin -= 1;
        end = begin;
    }
    zs(out)
}

fn utf8_encode(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let st = s(args, 0);
    let mut out = Vec::with_capacity(st.len() * 2);
    for &c in st.as_bytes() {
        if c < 0x80 {
            out.push(c);
        } else {
            out.push(0xc0 | (c >> 6));
            out.push(0x80 | (c & 0x3f));
        }
    }
    zs(out)
}

/// `php_next_utf8_char` for UTF-8: (code point, bytes consumed, valid).
fn next_utf8_char(st: &[u8], pos: usize) -> (u32, usize, bool) {
    let b = |i: usize| st.get(i).copied().unwrap_or(0);
    // utf8_lead / utf8_trail from html.c
    let lead = |c: u8| c < 0x80 || (0xc2..=0xf4).contains(&c);
    let trail = |c: u8| (0x80..=0xbf).contains(&c);
    let avail = st.len() - pos;
    let c = b(pos);
    if c < 0x80 {
        (c as u32, 1, true)
    } else if c < 0xc2 {
        (0, 1, false)
    } else if c < 0xe0 {
        if avail < 2 {
            return (0, 1, false);
        }
        if !trail(b(pos + 1)) {
            return (0, if lead(b(pos + 1)) { 1 } else { 2 }, false);
        }
        let cp = ((c as u32 & 0x1f) << 6) | (b(pos + 1) as u32 & 0x3f);
        if cp < 0x80 {
            return (0, 2, false);
        }
        (cp, 2, true)
    } else if c < 0xf0 {
        if avail < 3 || !trail(b(pos + 1)) || !trail(b(pos + 2)) {
            if avail < 2 || lead(b(pos + 1)) {
                return (0, 1, false);
            }
            if avail < 3 || lead(b(pos + 2)) {
                return (0, 2, false);
            }
            return (0, 3, false);
        }
        let cp = ((c as u32 & 0x0f) << 12)
            | ((b(pos + 1) as u32 & 0x3f) << 6)
            | (b(pos + 2) as u32 & 0x3f);
        if cp < 0x800 || (0xd800..=0xdfff).contains(&cp) {
            return (0, 3, false);
        }
        (cp, 3, true)
    } else if c < 0xf5 {
        if avail < 4 || !trail(b(pos + 1)) || !trail(b(pos + 2)) || !trail(b(pos + 3)) {
            if avail < 2 || lead(b(pos + 1)) {
                return (0, 1, false);
            }
            if avail < 3 || lead(b(pos + 2)) {
                return (0, 2, false);
            }
            if avail < 4 || lead(b(pos + 3)) {
                return (0, 3, false);
            }
            return (0, 4, false);
        }
        let cp = ((c as u32 & 0x07) << 18)
            | ((b(pos + 1) as u32 & 0x3f) << 12)
            | ((b(pos + 2) as u32 & 0x3f) << 6)
            | (b(pos + 3) as u32 & 0x3f);
        if !(0x10000..=0x10ffff).contains(&cp) {
            return (0, 4, false);
        }
        (cp, 4, true)
    } else {
        (0, 1, false)
    }
}

fn utf8_decode(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let st = s(args, 0);
    let mut out = Vec::with_capacity(st.len());
    let mut i = 0;
    while i < st.len() {
        let (cp, n, ok) = next_utf8_char(st.as_bytes(), i);
        out.push(if ok && cp <= 0xFF { cp as u8 } else { b'?' });
        i += n;
    }
    zs(out)
}

fn strrev(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let mut v = s(args, 0).to_vec();
    v.reverse();
    zs(v)
}

/// `binary_strncmp`: `memcmp` over the common prefix, so the sign *and
/// magnitude* match the C library's, then a three-way length compare —
/// strcmp() (not `<=>`) returns this unnormalized.
pub(crate) fn bin_ncmp(a: &[u8], b: &[u8], n: usize) -> i64 {
    let common = n.min(a.len()).min(b.len());
    let ret = unsafe {
        libc::memcmp(
            a.as_ptr() as *const libc::c_void,
            b.as_ptr() as *const libc::c_void,
            common,
        )
    };
    if ret != 0 {
        return ret as i64;
    }
    // THREEWAY_COMPARE: a length difference yields -1/1, not its magnitude
    let (l1, l2) = (n.min(a.len()), n.min(b.len()));
    (l1 > l2) as i64 - (l1 < l2) as i64
}

fn strcmp(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    Zval::Long(bin_ncmp(&s(args, 0), &s(args, 1), usize::MAX))
}

fn strcasecmp(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let a = s(args, 0);
    let c = s(args, 1);
    let n = a.len().min(c.len());
    for i in 0..n {
        let d = a[i].to_ascii_lowercase() as i32 - c[i].to_ascii_lowercase() as i32;
        if d != 0 {
            return Zval::Long(d as i64);
        }
    }
    Zval::Long(match a.len().cmp(&c.len()) {
        std::cmp::Ordering::Less => -1,
        std::cmp::Ordering::Equal => 0,
        std::cmp::Ordering::Greater => 1,
    })
}

fn strncmp(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let n = l(args, 2, 0);
    if n < 0 {
        vm.arg_value_error(3, "must be greater than or equal to 0");
        return Zval::Null;
    }
    Zval::Long(bin_ncmp(&s(args, 0), &s(args, 1), n as usize))
}

fn strncasecmp(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let n = l(args, 2, 0);
    if n < 0 {
        vm.arg_value_error(3, "must be greater than or equal to 0");
        return Zval::Null;
    }
    let a = s(args, 0);
    let c = s(args, 1);
    let n = n as usize;
    // binary_strncasecmp returns the lowercased byte difference
    let common = n.min(a.len()).min(c.len());
    for i in 0..common {
        let d = a[i].to_ascii_lowercase() as i32 - c[i].to_ascii_lowercase() as i32;
        if d != 0 {
            return Zval::Long(d as i64);
        }
    }
    let (la, lc) = (n.min(a.len()), n.min(c.len()));
    Zval::Long(if la < lc {
        -1
    } else if la > lc {
        1
    } else {
        0
    })
}

/// strnatcmp_ex from ext/standard/strnatcmp.c.
pub fn strnatcmp_ex(a: &[u8], b: &[u8], fold: bool) -> i32 {
    let (aend, bend) = (a.len(), b.len());
    if aend == 0 || bend == 0 {
        return if aend == bend {
            0
        } else if aend > bend {
            1
        } else {
            -1
        };
    }
    // compare_right: the longest digit run wins, otherwise the first
    // difference is remembered in `bias`
    let compare_right = |mut ap: usize, mut bp: usize| -> i32 {
        let mut bias = 0;
        loop {
            let da = ap < aend && a[ap].is_ascii_digit();
            let db = bp < bend && b[bp].is_ascii_digit();
            if !da && !db {
                return bias;
            } else if !da {
                return -1;
            } else if !db {
                return 1;
            } else if a[ap] < b[bp] {
                if bias == 0 {
                    bias = -1;
                }
            } else if a[ap] > b[bp] && bias == 0 {
                bias = 1;
            }
            ap += 1;
            bp += 1;
        }
    };
    // compare_left: left-aligned numbers, first difference wins
    let compare_left = |mut ap: usize, mut bp: usize| -> i32 {
        loop {
            let da = ap < aend && a[ap].is_ascii_digit();
            let db = bp < bend && b[bp].is_ascii_digit();
            if !da && !db {
                return 0;
            } else if !da {
                return -1;
            } else if !db {
                return 1;
            } else if a[ap] < b[bp] {
                return -1;
            } else if a[ap] > b[bp] {
                return 1;
            }
            ap += 1;
            bp += 1;
        }
    };
    let mut ap = 0usize;
    let mut bp = 0usize;
    let mut ca = a[ap];
    let mut cb = b[bp];
    // skip over leading zeros
    while ca == b'0' && ap + 1 < aend && a[ap + 1].is_ascii_digit() {
        ap += 1;
        ca = a[ap];
    }
    while cb == b'0' && bp + 1 < bend && b[bp + 1].is_ascii_digit() {
        bp += 1;
        cb = b[bp];
    }
    loop {
        // skip consecutive whitespace
        while ca.is_ascii_whitespace() {
            ap += 1;
            ca = if ap < aend { a[ap] } else { 0 };
        }
        while cb.is_ascii_whitespace() {
            bp += 1;
            cb = if bp < bend { b[bp] } else { 0 };
        }
        if ca.is_ascii_digit() && cb.is_ascii_digit() {
            let fractional = ca == b'0' || cb == b'0';
            let result = if fractional {
                compare_left(ap, bp)
            } else {
                compare_right(ap, bp)
            };
            // the helpers leave the cursors on the first non-digit
            if result != 0 {
                return result;
            }
            while ap < aend && a[ap].is_ascii_digit() {
                ap += 1;
            }
            while bp < bend && b[bp].is_ascii_digit() {
                bp += 1;
            }
            if ap == aend && bp == bend {
                return 0;
            } else if ap == aend {
                return -1;
            } else if bp == bend {
                return 1;
            }
            ca = a[ap];
            cb = b[bp];
        }
        let (x, y) = if fold {
            (ca.to_ascii_uppercase(), cb.to_ascii_uppercase())
        } else {
            (ca, cb)
        };
        if x < y {
            return -1;
        }
        if x > y {
            return 1;
        }
        ap += 1;
        bp += 1;
        if ap >= aend && bp >= bend {
            return 0;
        } else if ap >= aend {
            return -1;
        } else if bp >= bend {
            return 1;
        }
        ca = a[ap];
        cb = b[bp];
    }
}

fn strnatcmp(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    Zval::Long(strnatcmp_ex(&s(args, 0), &s(args, 1), false) as i64)
}
fn strnatcasecmp(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    Zval::Long(strnatcmp_ex(&s(args, 0), &s(args, 1), true) as i64)
}

/// Return the invalid argument number so a fused call can defer diagnostics
/// to its internal frame. Length is relative to the remaining bytes.
pub(crate) fn count_substrings(
    haystack: &[u8],
    needle: &[u8],
    offset: i64,
    length: Option<i64>,
) -> Result<i64, usize> {
    if needle.is_empty() {
        return Err(2);
    }
    let start = search_offset(haystack.len(), offset).ok_or(3usize)?;
    let mut bytes = &haystack[start..];
    if let Some(length) = length {
        let end = search_offset(bytes.len(), length).ok_or(4usize)?;
        bytes = &bytes[..end];
    }
    let count = match needle {
        [byte] => memchr::memchr_iter(*byte, bytes).count(),
        _ => count_non_overlapping(bytes, needle),
    };
    Ok(count as i64)
}

/// Count a nonempty multi-byte needle without restarting a substring search
/// for each match in a dense run.
fn count_non_overlapping(mut bytes: &[u8], needle: &[u8]) -> usize {
    let mut finder = None;
    let mut count = 0;
    while bytes.len() >= needle.len() {
        if bytes[0] != needle[0] {
            let Some(skip) = memchr::memchr(needle[0], &bytes[1..]) else {
                break;
            };
            bytes = &bytes[skip + 1..];
        }
        if !bytes.starts_with(needle) {
            // A false prefix can recur at every byte. Let the full search
            // skip those candidates and reuse its preprocessed needle.
            let search = finder.get_or_insert_with(|| memchr::memmem::Finder::new(needle));
            let Some(skip) = search.find(&bytes[1..]) else {
                break;
            };
            bytes = &bytes[skip + 1..];
        }
        // The first block consists of whole matches. An equal adjacent
        // block doubles that count without admitting overlapping matches.
        let mut width = needle.len();
        let mut copies = 1;
        while bytes.len() - width >= width
            && bytes[width] == needle[0]
            && bytes[..width] == bytes[width..2 * width]
        {
            width *= 2;
            copies *= 2;
        }
        count += copies;
        bytes = &bytes[width..];
    }
    count
}

fn substr_count(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let h = s(args, 0);
    let n = s(args, 1);
    let offset = l(args, 2, 0);
    let length = (has_arg(args, 3) && !arg(args, 3).is_null()).then(|| l(args, 3, 0));
    match count_substrings(h.as_bytes(), n.as_bytes(), offset, length) {
        Ok(count) => Zval::Long(count),
        Err(argno) => {
            let message = if argno == 2 {
                "must not be empty"
            } else {
                "must be contained in argument #1 ($haystack)"
            };
            vm.arg_value_error(argno, message);
            Zval::Null
        }
    }
}

fn strstr_impl(args: &CallArgs, ci: bool) -> Zval {
    let h = s(args, 0);
    let n = s(args, 1);
    let before = b(args, 2, false);
    let (hs, ns) = if ci {
        (
            h.as_bytes().to_ascii_lowercase(),
            n.as_bytes().to_ascii_lowercase(),
        )
    } else {
        (h.to_vec(), n.to_vec())
    };
    match find(&hs, &ns, 0) {
        Some(p) => zs(if before {
            h[..p].to_vec()
        } else {
            h[p..].to_vec()
        }),
        None => Zval::Bool(false),
    }
}

fn strstr(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    strstr_impl(args, false)
}
fn stristr(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    strstr_impl(args, true)
}
fn strrchr(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let h = s(args, 0);
    let n = s(args, 1);
    let c = n.first().copied().unwrap_or(0);
    let before = b(args, 2, false);
    match h.iter().rposition(|&x| x == c) {
        Some(p) => zs(if before {
            h[..p].to_vec()
        } else {
            h[p..].to_vec()
        }),
        None => Zval::Bool(false),
    }
}

fn chr(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let n = l(args, 0, 0);
    if !(0..=255).contains(&n) {
        vm.deprecated(
            "chr(): Providing a value not in-between 0 and 255 is deprecated, this is \
             because a byte value must be in the [0, 255] interval. The value used will \
             be constrained using % 256",
        );
    }
    zs(vec![(n & 0xff) as u8])
}

fn ord(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let st = s(args, 0);
    if st.len() != 1 {
        if st.is_empty() {
            vm.deprecated("ord(): Providing an empty string is deprecated");
        } else {
            vm.deprecated(
                "ord(): Providing a string that is not one byte long is deprecated. \
                 Use ord($str[0]) instead",
            );
        }
    }
    Zval::Long(st.first().copied().unwrap_or(0) as i64)
}

fn nl2br(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let st = s(args, 0);
    let xhtml = b(args, 1, true);
    let br: &[u8] = if xhtml { b"<br />" } else { b"<br>" };
    // PHP_FUNCTION(nl2br): count replacements, then one
    // `string_safe_falloc(repl_cnt, repl_len, ZSTR_LEN(str), fallible)`.
    let mut repl_cnt = 0u64;
    let mut i = 0;
    while i < st.len() {
        let c = st[i];
        if c == b'\r' || c == b'\n' {
            repl_cnt += 1;
            if i + 1 < st.len()
                && ((c == b'\r' && st[i + 1] == b'\n') || (c == b'\n' && st[i + 1] == b'\r'))
            {
                i += 1;
            }
        }
        i += 1;
    }
    if repl_cnt == 0 {
        return Zval::Str(st);
    }
    let repl_len = br.len() as u64;
    let Some(request) = string_request(repl_cnt, repl_len, st.len() as u64) else {
        string_overflow(vm, repl_cnt, repl_len, st.len() as u64);
        return Zval::Null;
    };
    if crate::mem::demand_string(request) {
        return Zval::Null;
    }
    let mut out = ByteBuffer::with_capacity(st.len() + repl_cnt as usize * br.len());
    let mut i = 0;
    while i < st.len() {
        let c = st[i];
        if c == b'\r' || c == b'\n' {
            out.extend_from_slice(br);
            out.push(c);
            if i + 1 < st.len()
                && ((c == b'\r' && st[i + 1] == b'\n') || (c == b'\n' && st[i + 1] == b'\r'))
            {
                out.push(st[i + 1]);
                i += 1;
            }
        } else {
            out.push(c);
        }
        i += 1;
    }
    Zval::Str(ZStr::from_buffer(out))
}

pub fn htmlspecialchars_bytes(st: &[u8], flags: i64, double_encode: bool) -> Vec<u8> {
    let quotes = flags & 3;
    let mut out = Vec::with_capacity(st.len());
    let mut i = 0;
    while i < st.len() {
        let c = st[i];
        match c {
            b'&' => {
                if !double_encode {
                    // keep valid entities
                    if let Some(end) = st[i + 1..].iter().position(|&x| x == b';') {
                        let ent = &st[i + 1..i + 1 + end];
                        let valid = !ent.is_empty()
                            && (ent.iter().all(|x| x.is_ascii_alphanumeric())
                                || (ent[0] == b'#'
                                    && ent.len() > 1
                                    && (ent[1..].iter().all(|x| x.is_ascii_digit())
                                        || ((ent[1] == b'x' || ent[1] == b'X')
                                            && ent.len() > 2
                                            && ent[2..].iter().all(|x| x.is_ascii_hexdigit())))));
                        if valid {
                            out.push(b'&');
                            i += 1;
                            continue;
                        }
                    }
                }
                out.extend_from_slice(b"&amp;");
            }
            b'"' if quotes & 2 != 0 => out.extend_from_slice(b"&quot;"),
            b'\'' if quotes == 3 => out.extend_from_slice(if flags & (16 | 32) != 0 {
                b"&apos;"
            } else {
                b"&#039;"
            }),
            b'<' => out.extend_from_slice(b"&lt;"),
            b'>' => out.extend_from_slice(b"&gt;"),
            _ => out.push(c),
        }
        i += 1;
    }
    out
}

fn htmlspecialchars_decode(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    Zval::Str(super::html::decode_specialchars(
        s(args, 0),
        l(args, 1, 3 | 8),
    ))
}

/// `php_register_variable_ex`: the name is split on `[`/`]` and the path is
/// walked down, creating intermediate arrays. Returns false on a nesting
/// overflow, which drops the whole variable.
pub(crate) fn register_variable(root: &mut ZArray, name: &[u8], val: &Zval, depth: usize) -> bool {
    register_input(root, name, Cow::Borrowed(val), depth)
}

/// Move a freshly decoded value straight into a flat bucket. Other input
/// sources may still need the original value for a second registration.
#[inline]
fn register_input(root: &mut ZArray, name: &[u8], value: Cow<'_, Zval>, depth: usize) -> bool {
    // ignore leading spaces in the variable name
    let name = &name[name.iter().take_while(|&&c| c == b' ').count()..];
    if memchr::memchr3(b' ', b'.', b'[', name).is_none() {
        if !name.is_empty() {
            root.set(Key::from_bytes(name), value.into_owned());
        }
        return true;
    }
    register_complex_input(root, name, &value, depth)
}

fn register_complex_input(root: &mut ZArray, name: &[u8], val: &Zval, depth: usize) -> bool {
    // spaces and dots in the base name become underscores
    let mut base = name.to_vec();
    for c in base.iter_mut() {
        if *c == b' ' || *c == b'.' {
            *c = b'_';
        }
    }
    let Some(open) = base.iter().position(|&c| c == b'[') else {
        if base.is_empty() {
            return true;
        }
        root.set(Key::from_bytes(&base), val.clone());
        return true;
    };
    base.truncate(open);
    if base.is_empty() {
        return true;
    }
    // "a[b" without a closing bracket is one flat name with '_' separators
    let Some(_) = name[open..].iter().position(|&c| c == b']') else {
        let mut flat = name.to_vec();
        for c in flat.iter_mut() {
            if *c == b' ' || *c == b'.' || *c == b'[' {
                *c = b'_';
            }
        }
        root.set(Key::from_bytes(&flat), val.clone());
        return true;
    };
    if depth > 64 {
        return false;
    }
    // the key list: "a[b][c]" -> ["a", "b", "c"]
    let mut keys: Vec<Vec<u8>> = vec![base];
    let mut rest = &name[open..];
    while let Some(r) = rest.strip_prefix(b"[") {
        match r.iter().position(|&c| c == b']') {
            Some(e) => {
                keys.push(r[..e].to_vec());
                rest = &r[e + 1..];
            }
            None => break,
        }
    }
    // Keep only a weak native bucket locator between path components. No
    // reference into a parent Vec survives a child operation or allocation.
    let mut location: Option<crate::array::BucketToken> = None;
    for (i, k) in keys.iter().enumerate() {
        let last = i + 1 == keys.len();
        let advance = |cur: &mut ZArray| {
            if last {
                if k.is_empty() {
                    cur.push(val.clone());
                } else {
                    cur.set(Key::from_bytes(k), val.clone());
                }
                return None;
            }
            let position = if k.is_empty() {
                cur.push(Zval::new_arr())?
            } else {
                let key = Key::from_bytes(k);
                if !cur
                    .query(&key, |v| matches!(v, Zval::Arr(_)))
                    .unwrap_or(false)
                {
                    cur.set(key.clone(), Zval::new_arr());
                }
                cur.find_pos(&key)?
            };
            Some(cur.escaping_bucket_token(position))
        };
        location = match location {
            None => advance(root),
            Some(parent) => parent
                .update(|slot| {
                    let Zval::Arr(child) = slot else { return None };
                    advance(ArrayHandle::make_mut(child))
                })
                .flatten(),
        };
        if location.is_none() {
            return true;
        }
    }
    true
}

/// `php_default_treat_data` for `PARSE_STRING`.
pub(super) fn parse_str_into(vm: &mut Vm, input: &[u8], target: &mut ZArray) {
    treat_data(vm, input, target, DataKind::String);
}

/// `PARSE_GET`/`PARSE_COOKIE`/`PARSE_STRING` of `php_default_treat_data`.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum DataKind {
    Get,
    Post,
    Cookie,
    String,
}

/// Cookie names are literal. Query names usually need no decoding and can
/// stay borrowed until registration has copied the key.
fn input_pair(pair: &[u8], cookie: bool) -> Option<(Cow<'_, [u8]>, &[u8])> {
    let eq = memchr::memchr(b'=', pair);
    let (name, value) = eq.map_or((pair, &[][..]), |i| (&pair[..i], &pair[i + 1..]));
    let name = if cookie {
        let name = name.trim_ascii_start();
        if eq.is_some() && name.is_empty() {
            return None;
        }
        Cow::Borrowed(name)
    } else if let Some(start) = memchr::memchr2(b'%', b'+', name) {
        Cow::Owned(decode_from(name, true, start))
    } else {
        Cow::Borrowed(name)
    };
    Some((name, value))
}

pub(crate) fn treat_data(vm: &mut Vm, input: &[u8], target: &mut ZArray, kind: DataKind) {
    let seps: Cow<'_, [u8]> = match kind {
        DataKind::Cookie => Cow::Borrowed(b";"),
        _ => vm
            .ini
            .get(b"arg_separator.input".as_slice())
            .map(|v| Cow::Owned(v.to_vec()))
            .unwrap_or(Cow::Borrowed(b"&")),
    };
    let max_vars = vm
        .ini
        .get(b"max_input_vars".as_slice())
        .and_then(|v| {
            std::str::from_utf8(v)
                .ok()
                .and_then(|s| s.parse::<i64>().ok())
        })
        .unwrap_or(1000);
    let mut count = 0i64;
    let source = match kind {
        DataKind::Get => Some(super::filter::FormSource::Get),
        DataKind::Post => Some(super::filter::FormSource::Post),
        DataKind::Cookie => Some(super::filter::FormSource::Cookie),
        DataKind::String => None,
    };
    let cookie = kind == DataKind::Cookie;
    for pair in input.split(|&c| seps.contains(&c)) {
        if pair.is_empty() {
            continue;
        }
        count += 1;
        if count > max_vars {
            let m = format!(
                "Input variables exceeded {max_vars}. To increase the limit change \
                 max_input_vars in php.ini."
            );
            let f = vm.current_function_name();
            vm.warn(format!("{f}(): {m}"));
            break;
        }
        let Some((name, value)) = input_pair(pair, cookie) else {
            continue;
        };
        let value = url_decode(value, !cookie);
        if let Some(source) = source {
            super::filter::register_form_input(
                vm,
                source,
                target,
                &name,
                Zval::Str(ZStr::new(value)),
            );
        } else {
            let value = super::filter::sapi_filter_string(vm, value);
            register_variable(target, &name, &Zval::Str(ZStr::new(value)), 0);
        }
    }
}

/// `sapi_handle_post` for `application/x-www-form-urlencoded`.
pub(crate) fn handle_post_urlencoded(vm: &mut Vm, body: &[u8], target: &mut ZArray) {
    treat_data(vm, body, target, DataKind::Post);
}

/// `rfc1867_post_handler`: fill `$_POST` (plain parts) and `$_FILES` (parts
/// with a `filename`). Uploaded bytes land in a real temp file so that
/// `is_uploaded_file()`/`move_uploaded_file()` work.
/// shortcut: no max_file_uploads/max_input_vars/post_max_size limits, no
/// MAX_FILE_SIZE handling, no multibyte filename conversion.
pub(crate) fn handle_post_multipart(
    vm: &mut Vm,
    content_type: &[u8],
    body: &[u8],
    post: &mut ZArray,
    files: &mut ZArray,
) {
    let Some(boundary) = boundary_of(content_type) else {
        vm.warn("Missing boundary in multipart/form-data POST data");
        return;
    };
    // multipart_buffer_new: the first boundary is prefixed with "--"
    let mut delim = b"--".to_vec();
    delim.extend_from_slice(&boundary);
    let mut rest = body;
    // skip the preamble: the first boundary line
    match find_sub(rest, &delim) {
        Some(i) => rest = &rest[i + delim.len()..],
        None => return,
    }
    // rfc1867_post_handler: `max_multipart_body_parts` defaults to
    // `max_input_vars + max_file_uploads` when unset; exceeding it aborts with
    // a startup warning, and exceeding `max_file_uploads` skips the extra
    // uploads after one warning.
    let max_file_uploads = vm
        .ini
        .get(b"max_file_uploads".as_slice())
        .and_then(|v| std::str::from_utf8(v).ok())
        .and_then(|s| s.trim().parse::<i64>().ok())
        .unwrap_or(20);
    let max_input_vars = vm
        .ini
        .get(b"max_input_vars".as_slice())
        .and_then(|v| std::str::from_utf8(v).ok())
        .and_then(|s| s.trim().parse::<i64>().ok())
        .unwrap_or(1000);
    let mut body_parts_left = vm
        .ini
        .get(b"max_multipart_body_parts".as_slice())
        .and_then(|v| std::str::from_utf8(v).ok())
        .and_then(|s| s.trim().parse::<i64>().ok())
        .filter(|n| *n >= 0)
        .unwrap_or(max_input_vars + max_file_uploads);
    let body_parts_limit = body_parts_left;
    let mut upload_left = max_file_uploads;
    let mut upload_warned = false;
    let mut input_vars_left = max_input_vars;
    let mut input_vars_warned = false;
    let mut anonymous_index = 0u32;
    loop {
        // after a boundary: "--" ends the body, otherwise CRLF then headers
        if rest.starts_with(b"--") {
            return;
        }
        rest = match rest.strip_prefix(b"\r\n") {
            Some(r) => r,
            None => rest.strip_prefix(b"\n").unwrap_or(rest),
        };
        let Some((head_end, body_start)) = find_blank_line(rest) else {
            return;
        };
        let headers = &rest[..head_end];
        rest = &rest[body_start..];
        let next = find_sub(rest, &delim).unwrap_or(rest.len());
        let mut value = &rest[..next];
        // the CRLF before the boundary belongs to the delimiter
        if let Some(v) = value.strip_suffix(b"\r\n") {
            value = v;
        } else if let Some(v) = value.strip_suffix(b"\n") {
            value = v;
        }
        // step over the delimiter itself: the loop head then sees either the
        // closing "--" or the CRLF before the next part's headers
        rest = rest.get(next + delim.len()..).unwrap_or(&[]);
        body_parts_left -= 1;
        if body_parts_left < 0 {
            vm.error_at(
                crate::vm::errors::E::WARNING,
                &format!(
                    "PHP Request Startup: Multipart body parts limit exceeded {body_parts_limit}. To increase the limit change max_multipart_body_parts in php.ini."
                ),
                crate::zval::ZStr::from("Unknown"),
                0,
            );
            return;
        }

        let mut name: Option<Vec<u8>> = None;
        let mut filename: Option<Vec<u8>> = None;
        let mut ctype: Option<Vec<u8>> = None;
        for line in headers.split(|&c| c == b'\n') {
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            let Some(colon) = line.iter().position(|&c| c == b':') else {
                continue;
            };
            let key = &line[..colon];
            let val = &line[colon + 1..];
            let val = &val[val.iter().take_while(|&&c| c == b' ' || c == b'\t').count()..];
            if key.eq_ignore_ascii_case(b"content-disposition") {
                for pair in split_quoted(val, b';') {
                    let Some(eq) = pair.iter().position(|&c| c == b'=') else {
                        continue;
                    };
                    let k = &pair[..eq];
                    let v = unquote(&pair[eq + 1..]);
                    if k.trim_ascii().eq_ignore_ascii_case(b"name") {
                        name = Some(v.to_vec());
                    } else if k.trim_ascii().eq_ignore_ascii_case(b"filename") {
                        filename = Some(v.to_vec());
                    }
                }
            } else if key.eq_ignore_ascii_case(b"content-type") {
                ctype = Some(val.to_vec());
            }
        }
        // `rfc1867_post_handler`: a part with a filename but no `name` gets a
        // numeric anonymous name; a part with neither is garbled and skipped.
        anonymous_index += 1;
        let name = match (name, filename.is_some()) {
            (Some(n), _) => n,
            (None, true) => anonymous_index.to_string().into_bytes(),
            (None, false) => continue,
        };
        // A part with no `filename` is a plain form field
        // (`rfc1867_post_handler`: `!filename`).
        let Some(filename) = filename else {
            // a plain form field: safe_php_register_variable, counted against
            // `max_input_vars` with one startup warning past the limit
            input_vars_left -= 1;
            if input_vars_left < 0 {
                if !input_vars_warned {
                    input_vars_warned = true;
                    vm.error_at(
                        crate::vm::errors::E::WARNING,
                        &format!(
                            "PHP Request Startup: Input variables exceeded {max_input_vars}. To increase the limit change max_input_vars in php.ini."
                        ),
                        crate::zval::ZStr::from("Unknown"),
                        0,
                    );
                }
                continue;
            }
            super::filter::register_form_input(
                vm,
                super::filter::FormSource::Post,
                post,
                &name,
                Zval::Str(ZStr::from_slice(value)),
            );
            continue;
        };
        // `rfc1867_post_handler`: beyond `max_file_uploads` the upload is
        // skipped, with one startup warning the first time.
        if upload_left <= 0 {
            if !upload_warned {
                upload_warned = true;
                vm.error_at(
                    crate::vm::errors::E::WARNING,
                    "PHP Request Startup: Maximum number of allowable file uploads has been exceeded",
                    crate::zval::ZStr::from("Unknown"),
                    0,
                );
            }
            continue;
        }
        if !filename.is_empty() {
            upload_left -= 1;
        }
        // a file part: write the bytes out, then build the $_FILES entry; an
        // empty filename is PHP_UPLOAD_ERROR_D (rfc1867.c:1092), no tmp file
        let cancelled = filename.is_empty();
        let (tmp_name, error) = if cancelled {
            (Vec::new(), 4)
        } else {
            match write_upload(&filename, value) {
                Some(p) => (p, 0),
                None => (Vec::new(), 6),
            }
        };
        let ctype = if cancelled { None } else { ctype };
        let size = if cancelled { 0 } else { value.len() as i64 };
        let full_path = filename.clone();
        // php_ap_basename: everything after the last slash
        let base = filename
            .iter()
            .rposition(|&c| c == b'/' || c == b'\\')
            .map_or(filename.clone(), |i| filename[i + 1..].to_vec());
        let mut entry = ZArray::new();
        for (k, v) in [
            (&b"name"[..], base),
            (b"full_path", full_path),
            (b"type", ctype.unwrap_or_default()),
            (b"tmp_name", tmp_name),
        ] {
            entry.set(Key::from_bytes(k), Zval::Str(ZStr::new(v)));
        }
        entry.set(Key::from_bytes(b"error"), Zval::Long(error));
        entry.set(Key::from_bytes(b"size"), Zval::Long(size));
        register_variable(files, &name, &Zval::arr(entry), 0);
    }
}

/// `multipart_buffer_new`'s boundary extraction from the Content-Type.
fn boundary_of(ct: &[u8]) -> Option<Vec<u8>> {
    let lower = ct.to_ascii_lowercase();
    let at = find_sub(&lower, b"boundary")?;
    let eq = at + ct[at..].iter().position(|&c| c == b'=')?;
    let val = &ct[eq + 1..];
    if val.first() == Some(&b'"') {
        let end = val[1..].iter().position(|&c| c == b'"')?;
        return Some(val[1..1 + end].to_vec());
    }
    let end = val.iter().position(|&c| c == b',' || c == b';');
    Some(val[..end.unwrap_or(val.len())].to_vec())
}

/// `php_ap_memstr`: byte offset of `needle` in `hay`.
fn find_sub(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || hay.len() < needle.len() {
        return None;
    }
    hay.windows(needle.len()).position(|w| w == needle)
}

/// Split on `sep`, ignoring separators inside double quotes.
fn split_quoted(s: &[u8], sep: u8) -> Vec<&[u8]> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut quoted = false;
    for (i, &c) in s.iter().enumerate() {
        match c {
            b'"' => quoted = !quoted,
            c if c == sep && !quoted => {
                out.push(&s[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(&s[start..]);
    out
}

/// `getword_conf`: strip surrounding quotes and backslash escapes.
fn unquote(v: &[u8]) -> Vec<u8> {
    let v = v.trim_ascii();
    let v = match (v.first(), v.last()) {
        (Some(b'"'), Some(b'"')) if v.len() >= 2 => &v[1..v.len() - 1],
        (Some(b'\''), Some(b'\'')) if v.len() >= 2 => &v[1..v.len() - 1],
        _ => v,
    };
    let mut out = Vec::with_capacity(v.len());
    let mut i = 0;
    while i < v.len() {
        if v[i] == b'\\' && i + 1 < v.len() {
            i += 1;
        }
        out.push(v[i]);
        i += 1;
    }
    out
}

/// Position of the blank line ending a part's headers, plus the body offset.
fn find_blank_line(b: &[u8]) -> Option<(usize, usize)> {
    let mut start = 0;
    for (i, &c) in b.iter().enumerate() {
        if c != b'\n' {
            continue;
        }
        let line = &b[start..i];
        if line.is_empty() || line == b"\r" {
            return Some((start, i + 1));
        }
        start = i + 1;
    }
    None
}

/// `php_open_temporary_file`: a `phpXXXXXX` file under upload_tmp_dir.
fn write_upload(_filename: &[u8], data: &[u8]) -> Option<Vec<u8>> {
    use crate::platform::OsStrExt;
    let dir = std::env::temp_dir();
    let mut n = 0u32;
    loop {
        let name = dir.join(format!(
            "php{:06X}",
            crate::platform::process_id().wrapping_mul(31) ^ n
        ));
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&name)
        {
            Ok(mut f) => {
                use std::io::Write;
                if f.write_all(data).is_err() {
                    let _ = std::fs::remove_file(&name);
                    return None;
                }
                return Some(name.as_os_str().as_bytes().to_vec());
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && n < 1000 => n += 1,
            Err(_) => return None,
        }
    }
}

/// A bounded query cannot exceed the default 1000 input variables. With
/// default filtering and separators no PHP diagnostic or callback is needed.
/// Keep decoding and name normalization identical to treat_data.
pub(crate) fn short_query(vm: &Vm, input: &[u8]) -> Option<ZArray> {
    if input.len() > 256 || !crate::mem::has_reference_headroom() {
        return None;
    }
    // Revisions are unique across VMs and change on every INI write.
    // Cache only eligibility, never request-owned strings or arrays.
    thread_local! {
        static DEFAULT_QUERY_INI: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    }
    let revision = vm.ini.revision();
    if DEFAULT_QUERY_INI.get() != revision {
        if vm.ini.contains_key(b"arg_separator.input".as_slice())
            || vm.ini.contains_key(b"max_input_vars".as_slice())
            || vm.ini.contains_key(b"filter.default".as_slice())
        {
            return None;
        }
        DEFAULT_QUERY_INI.set(revision);
    }
    let mut result = ZArray::new();
    for pair in input.split(|&c| c == b'&').filter(|p| !p.is_empty()) {
        let (name, value) = input_pair(pair, false)?;
        let decoded = Zval::Str(url_decode_string(value, true));
        register_input(&mut result, &name, Cow::Owned(decoded), 0);
    }
    Some(result)
}

pub(crate) fn parse_str(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let input = s(args, 0);
    let Some(r) = args.reference_at(1) else {
        return Zval::Null;
    };
    // try_array_init always installs a fresh array, discarding any
    // previous value
    let mut arr = ZArray::new();
    parse_str_into(vm, &input, &mut arr);
    *r.borrow_mut() = Zval::Arr(ArrayHandle::new(arr));
    Zval::Null
}

fn addslashes(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    zs(addslashes_str(s(args, 0).as_bytes()))
}

pub(crate) fn addslashes_str(st: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(st.len());
    for &c in st.iter() {
        match c {
            b'\'' | b'"' | b'\\' => {
                out.push(b'\\');
                out.push(c);
            }
            0 => out.extend_from_slice(b"\\0"),
            c => out.push(c),
        }
    }
    out
}

fn stripslashes(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let st = s(args, 0);
    let mut out = Vec::with_capacity(st.len());
    let mut i = 0;
    while i < st.len() {
        if st[i] == b'\\' {
            if i + 1 < st.len() {
                out.push(if st[i + 1] == b'0' { 0 } else { st[i + 1] });
                i += 2;
            } else {
                i += 1;
            }
        } else {
            out.push(st[i]);
            i += 1;
        }
    }
    zs(out)
}

/// `php_char_to_str_ex`: one-byte key, fallible `string_safe_falloc`
/// of `char_count * (to_len - 1) + ZSTR_LEN(str)` when the result grows.
fn strtr_char(vm: &mut Vm, st: &ZStr, from: u8, to: &[u8]) -> Zval {
    let char_count = memchr::memchr_iter(from, st).count();
    if char_count == 0 {
        return Zval::Str(st.clone());
    }
    if to.is_empty() {
        let mut out = ByteBuffer::with_capacity(st.len() - char_count);
        for &c in st.as_bytes() {
            if c != from {
                out.push(c);
            }
        }
        return Zval::Str(ZStr::from_buffer(out));
    }
    // string_safe_falloc(char_count, to_len - 1, ZSTR_LEN(str), fallible)
    let Some(request) = string_request(char_count as u64, (to.len() - 1) as u64, st.len() as u64)
    else {
        string_overflow(
            vm,
            char_count as u64,
            (to.len() - 1) as u64,
            st.len() as u64,
        );
        return Zval::Null;
    };
    if crate::mem::demand_string(request) {
        return Zval::Null;
    }
    let mut out = ByteBuffer::with_capacity(st.len() + char_count * (to.len() - 1));
    let mut end = 0;
    for start in memchr::memchr_iter(from, st) {
        out.extend_from_slice(&st[end..start]);
        out.extend_from_slice(to);
        end = start + 1;
    }
    out.extend_from_slice(&st[end..]);
    Zval::Str(ZStr::from_buffer(out))
}

const STRTR_LARGE_MAP: usize = 32;

/// Check four independent table entries per branch in unchanged spans.
/// Return the exact byte position for the caller's prefix copy.
#[inline]
fn first_translation(bytes: &[u8], changed: impl Fn(u8) -> bool) -> Option<usize> {
    let (groups, tail) = bytes.as_chunks::<4>();
    for (i, &[a, b, c, d]) in groups.iter().enumerate() {
        let hits = [changed(a), changed(b), changed(c), changed(d)];
        if hits[0] | hits[1] | hits[2] | hits[3] {
            return Some(i * 4 + hits.into_iter().position(|hit| hit).unwrap());
        }
    }
    tail.iter()
        .copied()
        .position(changed)
        .map(|i| groups.len() * 4 + i)
}

// Only plain string replacements can be evaluated without callbacks or
// conversion diagnostics. Index rules by their live order, ignoring holes.
fn translate_small_map(input: &ZStr, map: &ZArray) -> Option<Zval> {
    let n = map.len();
    if !(2..STRTR_LARGE_MAP).contains(&n) {
        return None;
    }
    let mut keys = [0u8; STRTR_LARGE_MAP];
    let mut count = 0;
    let mut single_bytes = true;
    map.try_for_each_entry(|k, v| {
        let (Key::Str(key), Zval::Str(_)) = (k, v) else {
            return Err(());
        };
        single_bytes &= key.len() == 1;
        if key.len() <= input.len() {
            keys[count] = *key.first().ok_or(())?;
            count += 1;
        }
        Ok(())
    })
    .ok()?;
    let src = input.as_bytes();
    if count == 0 {
        return Some(Zval::Str(input.clone()));
    }
    let keys = &keys[..count];
    if !single_bytes {
        return translate_prefixes(input, map, keys);
    }
    // Small maps need only their keys on a miss. Validate the live rules
    // under one table borrow and fetch replacements only for actual hits.
    // A deleted bucket never contributes to a rule's ordinal.
    if let [a, b, tail @ ..] = keys
        && tail.len() <= 1
    {
        let find = |bytes: &[u8]| match tail.first() {
            Some(c) => memchr::memchr3(*a, *b, *c, bytes),
            None => memchr::memchr2(*a, *b, bytes),
        };
        let Some(first) = find(src) else {
            return Some(Zval::Str(input.clone()));
        };
        let rule = |byte| {
            if *a == byte {
                1
            } else if *b == byte {
                2
            } else if tail.first() == Some(&byte) {
                3
            } else {
                0
            }
        };
        let Some(next) = find(&src[first + 1..]) else {
            return translate_single(src, map, first, rule(src[first]) - 1);
        };
        return translate_multiple::<4>(src, map, rule, first, first + 1 + next);
    }
    // Defer the ordinal table until a second hit. A single hit needs
    // just one lookup among the live keys.
    let initials = InitialBytes::from_keys(keys);
    let find = |bytes: &[u8]| first_translation(bytes, |b| initials.contains(b));
    let Some(first) = find(src) else {
        return Some(Zval::Str(input.clone()));
    };
    let Some(next) = find(&src[first + 1..]) else {
        return translate_single(src, map, first, keys.iter().position(|&k| k == src[first])?);
    };
    let table = byte_rule_index(keys);
    translate_multiple::<STRTR_LARGE_MAP>(
        src,
        map,
        |byte| table[usize::from(byte)] as usize,
        first,
        first + 1 + next,
    )
}

// Most prefix maps have very few distinct leading bytes. Search the
// original input before retaining any rules, even for long subjects.
fn translate_prefixes(input: &ZStr, map: &ZArray, initials: &[u8]) -> Option<Zval> {
    let mut distinct = [0; 3];
    let mut count = 0;
    for &byte in initials {
        if distinct[..count].contains(&byte) {
            continue;
        }
        if count == distinct.len() {
            let index = InitialBytes::from_keys(initials);
            let find = |bytes: &[u8]| first_translation(bytes, |b| index.contains(b));
            let Some(first) = find(input) else {
                return Some(Zval::Str(input.clone()));
            };
            // Keep larger dense maps on the length-indexed translator.
            if map.len() > 8 || input.len() > 32 {
                return None;
            }
            return translate_prefix_hits(input, map, first, find);
        }
        distinct[count] = byte;
        count += 1;
    }
    let find = |bytes: &[u8]| match &distinct[..count] {
        [a] => memchr::memchr(*a, bytes),
        [a, b] => memchr::memchr2(*a, *b, bytes),
        [a, b, c] => memchr::memchr3(*a, *b, *c, bytes),
        _ => unreachable!(),
    };
    let Some(first) = find(input) else {
        return Some(Zval::Str(input.clone()));
    };
    translate_prefix_hits(input, map, first, find)
}

#[inline(never)]
fn translate_prefix_hits(
    input: &ZStr,
    map: &ZArray,
    first: usize,
    find: impl Fn(&[u8]) -> Option<usize> + Clone,
) -> Option<Zval> {
    // With only one possible start, select the longest matching rule
    // in place. No sorting or retained key/value handles are needed.
    if input.len() <= 32 && find(&input[first + 1..]).is_none() {
        let rest = &input[first..];
        let mut width = 0;
        let mut rule = 0;
        let mut ordinal = 0;
        map.for_each_entry(|key, _| {
            if let Key::Str(key) = key
                && key.len() > width
                && rest.starts_with(key)
            {
                width = key.len();
                rule = ordinal;
            }
            ordinal += 1;
        });
        if width == 0 {
            return Some(Zval::Str(input.clone()));
        }
        return map.query_nth_value(rule, |value| {
            let replacement = value.as_zstr()?;
            let len = (input.len() - width).checked_add(replacement.len())?;
            crate::mem::has_string_result_headroom(len)
                .then(|| Zval::Str(join_pair(&input[..first], replacement, &rest[width..], len)))
        })?;
    }
    let mut rules = smallvec::SmallVec::<[(ZStr, ZStr); 8]>::new();
    map.for_each_entry(|key, value| {
        let (Key::Str(key), Zval::Str(value)) = (key, value) else {
            unreachable!()
        };
        if key.len() <= input.len() - first {
            rules.push((key.clone(), value.clone()));
        }
    });
    rules.sort_unstable_by_key(|(key, _)| std::cmp::Reverse(key.len()));
    let rules = &rules;
    let mut pos = first;
    let mut hits = std::iter::from_fn(move || {
        while pos < input.len() {
            let start = pos;
            let rest = &input[start..];
            let hit = rules.iter().find(|(key, _)| rest.starts_with(key));
            pos += hit.map_or(1, |(key, _)| key.len());
            pos += find(&input[pos..]).unwrap_or(input.len() - pos);
            if let Some((key, value)) = hit {
                return Some((start, key.len(), value));
            }
        }
        None
    });
    let Some(hit) = hits.next() else {
        return Some(Zval::Str(input.clone()));
    };
    translate_hits(input, std::iter::once(hit).chain(hits))
}

fn byte_rule_index(keys: &[u8]) -> [u8; 256] {
    let mut table = [0u8; 256];
    for (i, &key) in keys.iter().enumerate() {
        table[usize::from(key)] = (i + 1) as u8;
    }
    table
}

fn translate_single(src: &[u8], map: &ZArray, first: usize, rule: usize) -> Option<Zval> {
    // Query by live ordinal even if a deleted bucket precedes the match.
    map.query_nth_value(rule, |value| {
        let Zval::Str(rep) = value else {
            unreachable!()
        };
        replace_substring(src, rep, first as i64, Some(1))
    })
}

// Keep the replacement handles and the output allocation off the miss path.
// Only measure and copy original input spans, never rescan replacement bytes.
#[inline(never)]
fn translate_multiple<const N: usize>(
    src: &[u8],
    map: &ZArray,
    index: impl Fn(u8) -> usize + Copy,
    first: usize,
    second: usize,
) -> Option<Zval> {
    debug_assert!(map.len() < N);
    let mut values: [Option<ZStr>; N] = [const { None }; N];
    let mut i = 0;
    map.for_each_entry(|_, v| {
        let Zval::Str(s) = v else { unreachable!() };
        i += 1;
        values[i] = Some(s.clone());
    });
    let hits = std::iter::once(first)
        .chain(second..src.len())
        .filter_map(|pos| values[index(src[pos])].as_ref().map(|v| (pos, 1, v)));
    translate_hits(src, hits)
}

fn translate_hits<'a>(
    src: &[u8],
    hits: impl Iterator<Item = (usize, usize, &'a ZStr)> + Clone,
) -> Option<Zval> {
    let len = hits.clone().try_fold(src.len(), |len, (_, width, v)| {
        (len - width).checked_add(v.len())
    })?;
    if !crate::mem::has_string_result_headroom(len) {
        return None;
    }
    if len == 0 {
        return Some(Zval::Str(ZStr::from_slice(&[])));
    }
    let mut out = ZStr::with_capacity(len);
    let mut copied = 0;
    for (pos, width, replacement) in hits {
        out.extend_from_slice(&src[copied..pos]);
        out.extend_from_slice(replacement);
        copied = pos + width;
    }
    out.extend_from_slice(&src[copied..]);
    Some(Zval::Str(out))
}

/// Plain string rules need no builtin frame or conversion callbacks.
/// Bound the speculative scan even when the table contains deleted buckets.
/// Single string rules have the same literal replacement semantics as str_replace.
pub(crate) fn fast_strtr_map(input: &ZStr, map: &ZArray) -> Option<Zval> {
    if input.is_empty() || map.used() >= STRTR_LARGE_MAP {
        return None;
    }
    if map.len() == 1 {
        return map.query_entry_at(map.valid_pos(0), |k, v| {
            let (Key::Str(key), Zval::Str(replace)) = (k, v) else {
                return None;
            };
            if key.is_empty() {
                return None;
            }
            let growth = replace.len().saturating_sub(key.len());
            let bound = input
                .len()
                .saturating_add((input.len() / key.len()).saturating_mul(growth));
            if !crate::mem::has_string_result_headroom(bound) {
                return None;
            }
            fast_str_replace(key, replace, input)
        })?;
    }
    translate_small_map(input, map)
}

#[derive(Default)]
struct InitialBytes([u64; 4]);

impl InitialBytes {
    fn from_keys(keys: &[u8]) -> Self {
        let mut initials = Self::default();
        for &key in keys {
            initials.insert(key);
        }
        initials
    }

    fn insert(&mut self, byte: u8) {
        self.0[usize::from(byte >> 6)] |= 1 << (byte & 63);
    }

    fn contains(&self, byte: u8) -> bool {
        self.0[usize::from(byte >> 6)] & (1 << (byte & 63)) != 0
    }
}

#[derive(Default)]
struct TranslationIndex {
    initials: InitialBytes,
    // Bit n - 1 records length n. Only unusually long keys need storage.
    lengths: u64,
    long_lengths: std::collections::BTreeSet<usize>,
    numeric: bool,
}

impl TranslationIndex {
    fn build(vm: &mut Vm, map: &ZArray, limit: usize) -> Self {
        let mut index = Self::default();
        let mut empty_key = false;
        map.for_each_entry(|key, _| {
            let mut digits;
            let bytes = match key {
                Key::Str(s) => s.as_bytes(),
                Key::Int(i) => {
                    index.numeric = true;
                    digits = itoa::Buffer::new();
                    digits.format(*i).as_bytes()
                }
            };
            if bytes.is_empty() {
                empty_key = true;
            } else if bytes.len() <= limit {
                index.initials.insert(bytes[0]);
                if bytes.len() <= 64 {
                    index.lengths |= 1 << (bytes.len() - 1);
                } else {
                    index.long_lengths.insert(bytes.len());
                }
            }
        });
        // A warning handler can access the original array. The argument
        // owns its copy-on-write view throughout warnings and conversions.
        if empty_key {
            vm.warn("strtr(): Ignoring replacement of empty string");
        }
        index
    }

    fn longest<'a>(
        &self,
        map: &'a ZArray,
        rest: &[u8],
    ) -> Option<(usize, crate::array::ArrayRead<'a>)> {
        if !self.initials.contains(rest[0]) {
            return None;
        }
        if rest.len() > 64 && !self.long_lengths.is_empty() {
            for &len in self.long_lengths.range(..=rest.len()).rev() {
                if let Some(value) = map.get_str(&rest[..len]) {
                    return Some((len, value));
                }
            }
        }
        let mut lengths = self.lengths & (u64::MAX >> 64usize.saturating_sub(rest.len()));
        while lengths != 0 {
            let len = 64 - lengths.leading_zeros() as usize;
            let key = &rest[..len];
            let value = if self.numeric
                && let Some(i) = crate::array::numeric_key(key)
            {
                map.get_int(i).or_else(|| map.get_str(key))
            } else {
                map.get_str(key)
            };
            if let Some(value) = value {
                return Some((len, value));
            }
            lengths ^= 1 << (len - 1);
        }
        None
    }
}

// string.c: php_strtr_array_ex. Match longest keys against the original
// input. Convert only the selected replacement, once per occurrence.
fn strtr_map(vm: &mut Vm, input: ZStr, map: &ZArray) -> Zval {
    if let Some(result) = translate_small_map(&input, map) {
        return result;
    }
    let index = TranslationIndex::build(vm, map, input.len());
    if index.lengths == 0 && index.long_lengths.is_empty() {
        return Zval::Str(input);
    }
    let mut out = ByteBuffer::new();
    let mut pos = 0;
    let mut copied = 0;
    while pos < input.len() {
        let Some((width, value)) = index.longest(map, &input[pos..]) else {
            pos += 1;
            continue;
        };
        if crate::mem::overflow_pending() {
            return Zval::Null;
        }
        let converted;
        let replacement = match &*value {
            Zval::Str(s) => s,
            v => {
                let Some(s) = vm.to_zstr(v) else {
                    return Zval::Null;
                };
                converted = s;
                &converted
            }
        };
        if pos > copied {
            out.extend_from_slice(&input[copied..pos]);
        }
        out.extend_from_slice(replacement);
        if crate::mem::overflow_pending() {
            return Zval::Null;
        }
        pos += width;
        copied = pos;
    }
    if copied == 0 {
        return Zval::Str(input);
    }
    out.extend_from_slice(&input[copied..]);
    Zval::Str(ZStr::from_buffer(out))
}

fn strtr(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let st = s(args, 0);
    // shortcut for empty string, before any warning
    if st.is_empty() {
        return Zval::empty_str();
    }
    // strtr() is frameless: the 2-arg form parses $from as array, the 3-arg
    // form as string, so the reported type differs by arity. The args vec is
    // default-filled to nparams, so the arity comes from NUM_ARGS().
    let nargs = vm.frames.last().map(|f| f.num_args as usize).unwrap_or(0);
    if nargs <= 2 {
        let Zval::Arr(map) = arg(args, 1) else {
            let t = arg(args, 1).value_name();
            vm.type_error(format!(
                "strtr(): Argument #2 ($from) must be of type array, {t} given"
            ));
            return Zval::Null;
        };
        // php_strtr_array: a single pair uses php_char_to_str_ex /
        // php_str_to_str_ex with a fallible safe_falloc of the whole result.
        if map.len() == 1 {
            let Some((k, v)) = map.iter().next() else {
                return Zval::Str(st);
            };
            let mut digits = itoa::Buffer::new();
            let kb = match &*k {
                Key::Int(i) => digits.format(*i).as_bytes(),
                Key::Str(s) => s.as_bytes(),
            };
            let Some(replace) = vm.to_zstr(&v.deref()) else {
                return Zval::Null;
            };
            if kb.is_empty() {
                vm.warn("strtr(): Ignoring replacement of empty string");
                return Zval::Str(st);
            }
            if kb.len() == 1 {
                return strtr_char(vm, &st, kb[0], replace.as_bytes());
            }
            let mut count = 0i64;
            return match str_replace_one(vm, &st, kb, replace.as_bytes(), false, &mut count) {
                Some(out) => Zval::Str(out),
                None if crate::mem::overflow_pending() || vm.bailout => Zval::Null,
                None => Zval::Str(st),
            };
        }
        return strtr_map(vm, st, &map);
    }
    if matches!(arg(args, 1), Zval::Arr(_)) {
        vm.type_error("strtr(): Argument #2 ($from) must be of type string, array given");
        return Zval::Null;
    }
    let from = s(args, 1);
    let to = s(args, 2);
    translate_string(&st, &from, &to)
}

pub(crate) fn translate_string(st: &ZStr, from: &[u8], to: &[u8]) -> Zval {
    let n = from.len().min(to.len());
    if n == 0 || st.is_empty() {
        return Zval::Str(st.clone());
    }
    if n == 1 {
        return translate_single_byte(st, from[0], to[0]);
    }
    // Cache only the paired prefix. PHP ignores excess bytes on either side.
    if (16..=CACHED_ALPHABET).contains(&n) {
        return Zval::Str(LAST_TRANSLATION.with_borrow_mut(|entry| {
            let from = &from[..n];
            let to = &to[..n];
            if !entry.matches(from, to) {
                entry.reset(from, to);
            }
            entry.translate(st)
        }));
    }
    translate_uncached(st, from, to)
}

// Keep the search iterator out of the cached alphabet path. Even an
// identity pair produces a fresh string when its source byte occurs.
#[inline(never)]
fn translate_single_byte(st: &ZStr, from: u8, to: u8) -> Zval {
    let Some(first) = memchr::memchr(from, st) else {
        return Zval::Str(st.clone());
    };
    let mut out = ZStr::from_slice(st);
    let bytes = out.unique_bytes_mut();
    bytes[first] = to;
    for index in memchr::memchr_iter(from, &st[first + 1..]) {
        bytes[first + 1 + index] = to;
    }
    Zval::Str(out)
}

// Keep the full table off the stack on a cache hit.
#[inline(never)]
fn translate_uncached(st: &ZStr, from: &[u8], to: &[u8]) -> Zval {
    // A short alphabet can reject a miss before initializing all 256
    // entries. Only the paired prefix participates in the translation.
    match &from[..from.len().min(to.len())] {
        [a, b] if memchr::memchr2(*a, *b, st).is_none() => return Zval::Str(st.clone()),
        [a, b, c] if memchr::memchr3(*a, *b, *c, st).is_none() => return Zval::Str(st.clone()),
        _ => {}
    }
    translate_bytes(st, &translation_table(from, to))
}

/// Compare binary cache keys. Overlapping fixed-size loads cover every
/// byte of common short keys without a variable-length comparison call.
#[inline]
pub(super) fn cached_bytes_equal(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    // Compare a whole block with independent loads instead of a chain
    // of early exits on each word of a long pattern.
    #[inline(always)]
    fn word(s: &[u8], at: usize) -> u128 {
        u128::from_ne_bytes(*s[at..].first_chunk().unwrap())
    }
    #[inline(always)]
    fn equal_block(a: &[u8], b: &[u8], at: usize) -> bool {
        let lo = word(a, at) ^ word(b, at);
        let hi = word(a, at + 16) ^ word(b, at + 16);
        (lo | hi) == 0
    }
    match a.len() {
        4..=7 => {
            let first = |s: &[u8]| u32::from_ne_bytes(*s.first_chunk().unwrap());
            let last = |s: &[u8]| u32::from_ne_bytes(*s.last_chunk().unwrap());
            ((first(a) ^ first(b)) | (last(a) ^ last(b))) == 0
        }
        8..=16 => {
            let first = |s: &[u8]| u64::from_ne_bytes(*s.first_chunk().unwrap());
            let last = |s: &[u8]| u64::from_ne_bytes(*s.last_chunk().unwrap());
            ((first(a) ^ first(b)) | (last(a) ^ last(b))) == 0
        }
        17..=32 => {
            (a.first_chunk::<16>() == b.first_chunk::<16>())
                & (a.last_chunk::<16>() == b.last_chunk::<16>())
        }
        33..=48 => {
            (a.first_chunk::<32>() == b.first_chunk::<32>())
                & (a.last_chunk::<16>() == b.last_chunk::<16>())
        }
        49..=64 => equal_block(a, b, 0) & equal_block(a, b, a.len() - 32),
        65..=96 => equal_block(a, b, 0) & equal_block(a, b, 32) & equal_block(a, b, a.len() - 32),
        _ => a == b,
    }
}

// Keep bounded, owned bytes only. A PHP string may be mutated in place or
// released between calls, and repeated source bytes are order-sensitive.
const CACHED_ALPHABET: usize = 64;

struct Translation {
    len: usize,
    from: [u8; CACHED_ALPHABET],
    to: [u8; CACHED_ALPHABET],
    map: [u8; 256],
    // A pair of overlapping 32-bit words is an exact key through eight
    // bytes. Keep these rows compact, including the cached output.
    short: [TranslationPair<u64, 8>; 5],
    long: [TranslationPair<[u64; 2], 16>; 8],
}

// Keep two examples per length so alternating equal-width inputs can
// reuse their translations. Never retain PHP owners or share changed results.
type TranslationPair<K, const N: usize> = [Option<ShortTranslation<K, N>>; 2];

struct ShortTranslation<K, const N: usize> {
    key: K,
    output: [u8; N],
    changed: bool,
}

impl Translation {
    #[inline]
    fn matches(&self, from: &[u8], to: &[u8]) -> bool {
        let n = from.len();
        if self.len != n {
            return false;
        }
        // Up to 32 bytes, the first and last blocks cover the whole
        // alphabet. Keep the saved ends adjacent even when they overlap.
        if n <= 32 {
            let diff = |saved: &[u8], bytes: &[u8]| {
                let word = |s: &[u8]| u128::from_ne_bytes(*s.first_chunk().unwrap());
                (word(saved) ^ word(bytes)) | (word(&saved[16..]) ^ word(&bytes[n - 16..]))
            };
            return diff(&self.from, from) | diff(&self.to, to) == 0;
        }
        cached_bytes_equal(&self.from[..n], from) && cached_bytes_equal(&self.to[..n], to)
    }

    #[inline(never)]
    fn reset(&mut self, from: &[u8], to: &[u8]) {
        self.len = from.len();
        self.from[..self.len].copy_from_slice(from);
        self.to[..self.len].copy_from_slice(to);
        if self.len <= 32 {
            self.from[16..32].copy_from_slice(&from[self.len - 16..]);
            self.to[16..32].copy_from_slice(&to[self.len - 16..]);
        }
        self.map = translation_table(from, to);
        self.short.fill_with(Default::default);
        self.long.fill_with(Default::default);
    }

    #[inline]
    fn translate(&mut self, input: &ZStr) -> ZStr {
        let bytes = input.as_bytes();
        let len = bytes.len();
        if !(4..=16).contains(&len) {
            return translate_mapped(input, &self.map);
        }
        // Both ways have the same width. Load the overlapping ends once
        // and compare the resulting exact key against either candidate.
        let output = if len <= 8 {
            let lo = u32::from_ne_bytes(*bytes.first_chunk().unwrap());
            let hi = u32::from_ne_bytes(*bytes.last_chunk().unwrap());
            let key = u64::from(lo) | (u64::from(hi) << 32);
            ShortTranslation::lookup(&mut self.short[len - 4], bytes, key, &self.map)
        } else {
            let key = [
                u64::from_ne_bytes(*bytes.first_chunk().unwrap()),
                u64::from_ne_bytes(*bytes.last_chunk().unwrap()),
            ];
            ShortTranslation::lookup(&mut self.long[len - 9], bytes, key, &self.map)
        };
        output.map_or_else(|| input.clone(), ZStr::from_slice)
    }
}

impl<K: Eq, const N: usize> ShortTranslation<K, N> {
    #[inline]
    fn lookup<'a>(
        entries: &'a mut TranslationPair<K, N>,
        bytes: &[u8],
        key: K,
        map: &[u8; 256],
    ) -> Option<&'a [u8]> {
        let entry = match entries
            .iter()
            .position(|e| e.as_ref().is_some_and(|hit| hit.key == key))
        {
            Some(i) => entries[i].as_ref().unwrap(),
            None => Self::remember(entries, bytes, key, map),
        };
        entry.changed.then_some(&entry.output[..bytes.len()])
    }

    #[inline(never)]
    fn remember<'a>(
        entries: &'a mut TranslationPair<K, N>,
        bytes: &[u8],
        key: K,
        map: &[u8; 256],
    ) -> &'a Self {
        let mut output = [0; N];
        for (dst, &src) in output.iter_mut().zip(bytes) {
            *dst = map[usize::from(src)];
        }
        entries[1] = entries[0].take();
        entries[0].insert(ShortTranslation {
            key,
            output,
            changed: output[..bytes.len()] != *bytes,
        })
    }
}

thread_local! {
    static LAST_TRANSLATION: std::cell::RefCell<Translation> = const {
        std::cell::RefCell::new(Translation {
            len: 0,
            from: [0; CACHED_ALPHABET],
            to: [0; CACHED_ALPHABET],
            map: [0; 256],
            short: [const { [None, None] }; 5],
            long: [const { [None, None] }; 8],
        })
    };
}

/// Map only paired bytes. A repeated source byte uses its last replacement.
pub(crate) fn translation_table(from: &[u8], to: &[u8]) -> [u8; 256] {
    let mut map = std::array::from_fn(|i| i as u8);
    for (&source, &replacement) in from.iter().zip(to) {
        map[source as usize] = replacement;
    }
    map
}

#[inline]
fn translate_exact<const N: usize>(input: &ZStr, src: &[u8], map: &[u8; 256]) -> ZStr {
    let bytes = src.first_chunk::<N>().unwrap();
    let output = bytes.map(|b| map[usize::from(b)]);
    if output == *bytes {
        input.clone()
    } else {
        ZStr::from_slice(&output)
    }
}

// The first M bytes and the last N cover the input. Overlapping
// bytes are read from the original string and emitted only once.
#[inline]
fn translate_short<const M: usize, const N: usize>(
    input: &ZStr,
    src: &[u8],
    map: &[u8; 256],
) -> ZStr {
    let first = src.first_chunk::<M>().unwrap();
    let last = src.last_chunk::<N>().unwrap();
    let translate = |b: u8| map[usize::from(b)];
    let left = first.map(translate);
    let right = last.map(translate);
    if (left == *first) & (right == *last) {
        return input.clone();
    }
    ZStr::concat_bytes(&left, &right[M + N - src.len()..], false)
}

pub(crate) fn translate_bytes(input: &ZStr, map: &[u8; 256]) -> Zval {
    Zval::Str(translate_mapped(input, map))
}

fn translate_mapped(input: &ZStr, map: &[u8; 256]) -> ZStr {
    let bytes = input.as_bytes();
    // Reuse the resolved payload for both loads. Through 16 bytes, the
    // ends overlap by at most three bytes, even at the word boundary.
    match bytes.len() {
        5..=7 => return translate_short::<4, 4>(input, bytes, map),
        8 => return translate_exact::<8>(input, bytes, map),
        9..=12 => return translate_short::<8, 4>(input, bytes, map),
        13..=15 => return translate_short::<8, 8>(input, bytes, map),
        16 => return translate_exact::<16>(input, bytes, map),
        17..=24 => return translate_short::<16, 8>(input, bytes, map),
        25..=31 => return translate_short::<16, 16>(input, bytes, map),
        32 => return translate_exact::<32>(input, bytes, map),
        1 => return translate_exact::<1>(input, bytes, map),
        2 => return translate_exact::<2>(input, bytes, map),
        3 => return translate_exact::<3>(input, bytes, map),
        4 => return translate_exact::<4>(input, bytes, map),
        _ => {}
    }
    // A table maps every unchanged byte to itself. Start at the first
    // changed block without locating an individual byte inside that block.
    let translate = |b: u8| map[b as usize];
    let (blocks, tail) = bytes.as_chunks::<8>();
    let prefix = match blocks
        .iter()
        .position(|block| block.map(translate) != *block)
    {
        Some(i) => i * 8,
        None if tail.iter().any(|&b| translate(b) != b) => blocks.len() * 8,
        None => return input.clone(),
    };
    ZStr::from_mapped_bytes(bytes, prefix, map)
}

fn replace_substring(sv: &[u8], rv: &[u8], st: i64, ln: Option<i64>) -> Zval {
    // PHP clamps the offset to [0, len] and then the length so that
    // offset + length never exceeds len (unlike substr(), which only
    // clamps the end).
    let slen = sv.len() as i64;
    let f = if st < 0 {
        slen.saturating_add(st).max(0)
    } else {
        st.min(slen)
    };
    let mut l = ln.unwrap_or(slen);
    if l < 0 {
        l = (slen - f).saturating_add(l).max(0);
    }
    let (a, e) = (f as usize, f.saturating_add(l).min(slen) as usize);
    let len = sv.len() - (e - a) + rv.len();
    if len == 0 {
        return Zval::Str(ZStr::from_slice(&[]));
    }
    Zval::Str(join_pair(&sv[..a], rv, &sv[e..], len))
}

fn substr_replace(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let [subj, rep, start, mut len] = args.deref_prefix();
    if let (Zval::Str(s), Zval::Str(r), Zval::Long(offset), Zval::Long(n)) =
        (&subj, &rep, &start, &len)
    {
        return replace_substring(s, r, *offset, Some(*n));
    }
    if len.is_undef() {
        len = Zval::Null;
    }
    if !matches!(subj, Zval::Arr(_)) {
        for (i, v) in [(3, &start), (4, &len)] {
            if matches!(v, Zval::Arr(_)) {
                _vm.arg_type_error(i, "cannot be an array when working on a single string");
                return Zval::Null;
            }
        }
    }
    let get_i = |v: &Zval, i: usize, def: Option<i64>| -> Option<i64> {
        match v {
            Zval::Arr(a) => a.query_nth_value(i, to_long).or(def),
            Zval::Null => def,
            v => Some(to_long(v)),
        }
    };
    match &subj {
        Zval::Arr(a) => {
            let mut out = ZArray::new();
            for (i, (k, v)) in a.iter().enumerate() {
                // zval_get_tmp_string warns on arrays
                let sv = match v.deref() {
                    Zval::Str(s) => s.to_vec(),
                    v => match _vm.to_zstr(&v) {
                        Some(z) => z.to_vec(),
                        None => return Zval::Null,
                    },
                };
                let rv = match &rep {
                    Zval::Arr(r) => match r.values().nth(i) {
                        Some(x) => match _vm.to_zstr(&x) {
                            Some(z) => z.to_vec(),
                            None => return Zval::Null,
                        },
                        None => Vec::new(),
                    },
                    r => match _vm.to_zstr(r) {
                        Some(z) => z.to_vec(),
                        None => return Zval::Null,
                    },
                };
                let st = get_i(&start, i, Some(0)).unwrap_or(0);
                let ln = get_i(&len, i, None);
                out.set(k.clone(), replace_substring(&sv, &rv, st, ln));
            }
            Zval::arr(out)
        }
        v => {
            if let (Zval::Str(sv), Zval::Str(rv)) = (v, &rep) {
                return replace_substring(sv, rv, to_long(&start), get_i(&len, 0, None));
            }
            let sv = _vm.zval_to_bytes_silent(v);
            let rv = match &rep {
                Zval::Arr(r) => r
                    .values()
                    .next()
                    .map(|x| _vm.zval_to_bytes_silent(&x))
                    .unwrap_or_default(),
                r => _vm.zval_to_bytes_silent(r),
            };
            let st = get_i(&start, 0, Some(0)).unwrap_or(0);
            let ln = if len.is_null() {
                None
            } else {
                get_i(&len, 0, None)
            };
            replace_substring(&sv, &rv, st, ln)
        }
    }
}

fn wordwrap(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let text = s(args, 0);
    let width = l(args, 1, 75);
    let brk = if has_arg(args, 2) {
        s(args, 2)
    } else {
        ZStr::from("\n")
    };
    let cut = b(args, 3, false);
    if brk.is_empty() {
        vm.arg_value_error(3, "must not be empty");
        return Zval::Null;
    }
    if width == 0 && cut {
        vm.arg_value_error(4, "cannot be true when argument #2 ($width) is 0");
        return Zval::Null;
    }
    if text.is_empty() {
        return Zval::Str(text);
    }
    // The multi-character / forced-cut path sizes the whole result up front
    // (`string_safe_falloc`), so an impossible size trips the limit
    // before the loop runs.
    if !(brk.len() == 1 && !cut) {
        let req = if width > 0 {
            string_request(
                text.len() as u64 / width as u64 + 1,
                brk.len() as u64,
                text.len() as u64,
            )
        } else {
            string_request(text.len() as u64, brk.len() as u64 + 1, 0)
        };
        let Some(req) = req else {
            if width > 0 {
                string_overflow(
                    vm,
                    text.len() as u64 / width as u64 + 1,
                    brk.len() as u64,
                    text.len() as u64,
                );
            } else {
                string_overflow(vm, text.len() as u64, brk.len() as u64 + 1, 0);
            }
            return Zval::Null;
        };
        if crate::mem::demand_string(req) {
            return Zval::Null;
        }
    }
    let width = width.max(0) as usize;
    let t = text.as_bytes();
    let bk = brk.as_bytes();
    let mut out = ByteBuffer::new();
    let mut last_start = 0usize;
    let mut last_space = 0usize;
    let mut current = 0usize;
    while current < t.len() {
        if t[current..].starts_with(bk) {
            out.extend_from_slice(&t[last_start..current + bk.len()]);
            current += bk.len() - 1;
            last_start = current + 1;
            last_space = last_start;
        } else if t[current] == b' ' {
            if current - last_start >= width {
                out.extend_from_slice(&t[last_start..current]);
                out.extend_from_slice(bk);
                last_start = current + 1;
            }
            last_space = current;
        } else if current - last_start >= width && cut && last_start >= last_space {
            out.extend_from_slice(&t[last_start..current]);
            out.extend_from_slice(bk);
            last_start = current;
            last_space = current;
        } else if current - last_start >= width && last_start < last_space {
            out.extend_from_slice(&t[last_start..last_space]);
            out.extend_from_slice(bk);
            last_start = last_space + 1;
            last_space = last_start;
        }
        current += 1;
    }
    if last_start < t.len() {
        out.extend_from_slice(&t[last_start..]);
    }
    Zval::Str(ZStr::from_buffer(out))
}

fn chunk_split(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let st = s(args, 0);
    let n = l(args, 1, 76);
    let end = if has_arg(args, 2) {
        s(args, 2)
    } else {
        ZStr::from("\r\n")
    };
    if n < 1 {
        vm.arg_value_error(2, "must be greater than 0");
        return Zval::Null;
    }
    if n as usize > st.len() {
        // BC: shorter-than-chunk strings come back with just the ending, and
        // the whole result is requested in one `string_safe_falloc`
        let Some(req) = string_request(st.len() as u64, 1, end.len() as u64) else {
            string_overflow(vm, st.len() as u64, 1, end.len() as u64);
            return Zval::Null;
        };
        if crate::mem::demand_string(req) {
            return Zval::Null;
        }
        let mut out = st.to_vec();
        out.extend_from_slice(&end);
        return zs(out);
    }
    if st.is_empty() {
        return zs(Vec::new());
    }
    let mut out = Vec::new();
    for c in st.chunks(n as usize) {
        out.extend_from_slice(c);
        out.extend_from_slice(&end);
    }
    zs(out)
}

fn str_increment(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let st = s(args, 0);
    if st.is_empty() {
        vm.arg_value_error(1, "must not be empty");
        return Zval::Null;
    }
    if !st.iter().all(|c| c.is_ascii_alphanumeric()) {
        vm.arg_value_error(1, "must be composed only of alphanumeric ASCII characters");
        return Zval::Null;
    }
    Zval::Str(crate::vm::ops::increment_string(&st))
}

fn str_decrement(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let st = s(args, 0);
    if st.is_empty() {
        vm.arg_value_error(1, "must not be empty");
        return Zval::Null;
    }
    if !st.iter().all(|c| c.is_ascii_alphanumeric()) {
        vm.arg_value_error(1, "must be composed only of alphanumeric ASCII characters");
        return Zval::Null;
    }
    if st[0] == b'0' {
        let m = format!(
            "\"{}\" is out of decrement range",
            String::from_utf8_lossy(&st)
        );
        vm.arg_value_error(1, &m);
        return Zval::Null;
    }
    let mut v = st.to_vec();
    let mut carry = true;
    let mut pos = v.len();
    while carry && pos > 0 {
        pos -= 1;
        let c = v[pos];
        if c == b'a' || c == b'A' || c == b'0' {
            v[pos] = if c == b'0' { b'9' } else { c + 25 };
        } else {
            v[pos] -= 1;
            carry = false;
        }
    }
    if carry || (v[0] == b'0' && v.len() > 1) {
        if v.len() == 1 {
            let m = format!(
                "\"{}\" is out of decrement range",
                String::from_utf8_lossy(&st)
            );
            vm.arg_value_error(1, &m);
            return Zval::Null;
        }
        v.remove(0);
    }
    zs(v)
}

fn bin2hex(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let st = s(args, 0);
    let hex = b"0123456789abcdef";
    let mut out = Vec::with_capacity(st.len() * 2);
    for &c in st.iter() {
        out.push(hex[(c >> 4) as usize]);
        out.push(hex[(c & 15) as usize]);
    }
    zs(out)
}

fn hex2bin(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let st = s(args, 0);
    if !st.len().is_multiple_of(2) {
        vm.warn("hex2bin(): Hexadecimal input string must have an even length");
        return Zval::Bool(false);
    }
    let mut out = Vec::with_capacity(st.len() / 2);
    for c in st.chunks(2) {
        let h = |x: u8| (x as char).to_digit(16);
        match (h(c[0]), h(c[1])) {
            (Some(a), Some(b)) => out.push((a * 16 + b) as u8),
            _ => {
                vm.warn("hex2bin(): Input string must be hexadecimal string");
                return Zval::Bool(false);
            }
        }
    }
    zs(out)
}

// ---- sprintf family ---------------------------------------------------------------------------

const ADJ_WIDTH: u8 = 1;
const ADJ_PRECISION: u8 = 2;

#[allow(
    clippy::too_many_arguments,
    reason = "The formatter keeps the PHP formatting operands explicit"
)]
fn append_string(
    out: &mut Vec<u8>,
    add: &[u8],
    min_width: usize,
    max_width: usize,
    padding: u8,
    left: bool,
    neg: bool,
    expprec: bool,
    always_sign: bool,
) {
    let mut add = add;
    let mut copy_len = if expprec {
        max_width.min(add.len())
    } else {
        add.len()
    };
    let npad = min_width.saturating_sub(copy_len);
    if !left {
        if (neg || always_sign) && padding == b'0' {
            out.push(if neg { b'-' } else { b'+' });
            add = &add[1..];
            copy_len -= 1;
        }
        for _ in 0..npad {
            out.push(padding);
        }
    }
    out.extend_from_slice(&add[..copy_len]);
    if left {
        for _ in 0..npad {
            out.push(padding);
        }
    }
}

/// php_conv_fp for 'F'/'e'/'E': (digits string without sign, is_negative)
pub fn conv_fp(format: u8, num: f64, precision: usize, dec_point: u8) -> (Vec<u8>, bool) {
    let neg = num.is_sign_negative() && num != 0.0 || (num == 0.0 && num.is_sign_negative());
    let a = num.abs();
    let mut s = Vec::new();
    if format == b'F' {
        let mut f = format!("{:.*}", precision, a).into_bytes();
        if dec_point != b'.'
            && let Some(p) = f.iter_mut().find(|c| **c == b'.')
        {
            *p = dec_point;
        }
        s.extend_from_slice(&f);
    } else {
        let (_, digits, decpt) = crate::vm::fmt::dtoa(a, Some(precision + 1));
        let mut d = digits.into_bytes();
        while d.len() < precision + 1 {
            d.push(b'0');
        }
        s.push(d[0]);
        if precision > 0 {
            s.push(b'.');
            s.extend_from_slice(&d[1..]);
        }
        s.push(format);
        let e = if a == 0.0 { 0 } else { decpt - 1 };
        if e != 0 {
            s.push(if e < 0 { b'-' } else { b'+' });
            s.extend_from_slice(e.abs().to_string().as_bytes());
        } else {
            s.extend_from_slice(b"+0");
        }
    }
    let neg = neg && !(num == 0.0 && format == b'F' && false);
    (
        s,
        neg && num != 0.0 || (num == 0.0 && num.is_sign_negative()),
    )
}

pub fn php_sprintf(vm: &mut Vm, fmt: &[u8], args: &CallArgs, extra: i64) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(fmt.len() + 16);
    let mut i = 0;
    let mut currarg = 0usize;
    let argc = args.len();
    let mut max_missing: i64 = -1;
    let getnum = |fmt: &[u8], i: &mut usize| -> i64 {
        let start = *i;
        while *i < fmt.len() && fmt[*i].is_ascii_digit() {
            *i += 1;
        }
        std::str::from_utf8(&fmt[start..*i])
            .ok()
            .and_then(|x| x.parse::<i64>().ok())
            .unwrap_or(i64::MAX)
    };
    // an explicit "N$" after a '*' picks the width/precision argument
    let explicit_argnum = |fmt: &[u8], i: &mut usize| -> Option<i64> {
        let mut j = *i;
        while j < fmt.len() && fmt[j].is_ascii_digit() {
            j += 1;
        }
        if j < fmt.len() && fmt[j] == b'$' {
            let n = getnum(fmt, i);
            *i += 1;
            Some(n)
        } else {
            None
        }
    };
    while i < fmt.len() {
        let c = fmt[i];
        if c != b'%' {
            out.push(c);
            i += 1;
            continue;
        }
        i += 1;
        if i < fmt.len() && fmt[i] == b'%' {
            out.push(b'%');
            i += 1;
            continue;
        }
        let mut left = false;
        let mut adjusting = 0u8;
        let mut padding = b' ';
        let mut always_sign = false;
        let mut expprec = false;
        let mut width = 0usize;
        let mut precision: i64 = 0;
        let mut argnum: Option<usize> = None;
        if i < fmt.len() && !fmt[i].is_ascii_alphabetic() {
            // argnum
            let mut j = i;
            while j < fmt.len() && fmt[j].is_ascii_digit() {
                j += 1;
            }
            if j < fmt.len() && fmt[j] == b'$' {
                let n = getnum(fmt, &mut i);
                if n <= 0 || n >= i32::MAX as i64 {
                    vm.value_error("Argument number specifier must be greater than zero and less than 2147483647");
                    return None;
                }
                argnum = Some(n as usize - 1);
                i += 1;
            }
            // modifiers
            loop {
                if i >= fmt.len() {
                    break;
                }
                match fmt[i] {
                    b' ' | b'0' => padding = fmt[i],
                    b'-' => left = true,
                    b'+' => always_sign = true,
                    b'\'' => {
                        if i + 1 < fmt.len() {
                            i += 1;
                            padding = fmt[i];
                        } else {
                            vm.value_error("Missing padding character");
                            return None;
                        }
                    }
                    _ => break,
                }
                i += 1;
            }
            // width
            if i < fmt.len() && fmt[i] == b'*' {
                i += 1;
                let wn = match explicit_argnum(fmt, &mut i) {
                    Some(n) if n <= 0 || n >= i32::MAX as i64 => {
                        vm.value_error("Argument number specifier must be greater than zero and less than 2147483647");
                        return None;
                    }
                    Some(n) => n as usize - 1,
                    None => {
                        let n = currarg;
                        currarg += 1;
                        n
                    }
                };
                if wn >= argc {
                    max_missing = max_missing.max(wn as i64);
                    continue;
                }
                match args.deref_value(wn).unwrap() {
                    Zval::Long(w) if (0..=i32::MAX as i64).contains(&w) => width = w as usize,
                    Zval::Long(_) => {
                        vm.value_error("Width must be between 0 and 2147483647");
                        return None;
                    }
                    _ => {
                        vm.value_error("Width must be an integer");
                        return None;
                    }
                }
                adjusting |= ADJ_WIDTH;
            } else if i < fmt.len() && fmt[i].is_ascii_digit() {
                let n = getnum(fmt, &mut i);
                if n >= i32::MAX as i64 {
                    vm.value_error("Width must be between 0 and 2147483647");
                    return None;
                }
                width = n as usize;
                adjusting |= ADJ_WIDTH;
            }
            // precision
            if i < fmt.len() && fmt[i] == b'.' {
                i += 1;
                if i < fmt.len() && fmt[i] == b'*' {
                    i += 1;
                    let pn = match explicit_argnum(fmt, &mut i) {
                        Some(n) if n <= 0 || n >= i32::MAX as i64 => {
                            vm.value_error("Argument number specifier must be greater than zero and less than 2147483647");
                            return None;
                        }
                        Some(n) => n as usize - 1,
                        None => {
                            let n = currarg;
                            currarg += 1;
                            n
                        }
                    };
                    if pn >= argc {
                        max_missing = max_missing.max(pn as i64);
                        continue;
                    }
                    match args.deref_value(pn).unwrap() {
                        Zval::Long(p) if (-1..=i32::MAX as i64).contains(&p) => precision = p,
                        Zval::Long(_) => {
                            vm.value_error("Precision must be between -1 and 2147483647");
                            return None;
                        }
                        _ => {
                            vm.value_error("Precision must be an integer");
                            return None;
                        }
                    }
                    adjusting |= ADJ_PRECISION;
                    expprec = true;
                } else if i < fmt.len() && fmt[i].is_ascii_digit() {
                    let n = getnum(fmt, &mut i);
                    if n >= i32::MAX as i64 {
                        vm.value_error("Precision must be between 0 and 2147483647");
                        return None;
                    }
                    precision = n;
                    adjusting |= ADJ_PRECISION;
                    expprec = true;
                } else {
                    precision = 0;
                    adjusting |= ADJ_PRECISION;
                }
            }
        }
        if i < fmt.len() && fmt[i] == b'l' {
            i += 1;
        }
        let an = match argnum {
            Some(n) => n,
            None => {
                let n = currarg;
                currarg += 1;
                n
            }
        };
        if i >= fmt.len() {
            vm.value_error("Missing format specifier at end of string");
            return None;
        }
        let spec = fmt[i];
        if an >= argc {
            if !matches!(
                spec,
                b's' | b'd'
                    | b'u'
                    | b'e'
                    | b'E'
                    | b'f'
                    | b'F'
                    | b'g'
                    | b'G'
                    | b'h'
                    | b'H'
                    | b'c'
                    | b'o'
                    | b'x'
                    | b'X'
                    | b'b'
                    | b'%'
            ) {
                vm.value_error(format!("Unknown format specifier \"{}\"", spec as char));
                return None;
            }
            max_missing = max_missing.max(an as i64);
            i += 1;
            continue;
        }
        if expprec && precision == -1 && !matches!(spec, b'g' | b'G' | b'h' | b'H') {
            vm.value_error("Precision -1 is only supported for %g, %G, %h and %H");
            return None;
        }
        let v = args.deref_value(an).unwrap();
        match spec {
            b's' => {
                let st = vm.to_zstr(&v)?;
                append_string(
                    &mut out,
                    &st,
                    width,
                    precision.max(0) as usize,
                    padding,
                    left,
                    false,
                    expprec,
                    false,
                );
            }
            b'd' => {
                let n = vm.to_long_cast(&v);
                let mut num = n.unsigned_abs().to_string().into_bytes();
                let neg = n < 0;
                if neg {
                    num.insert(0, b'-');
                } else if always_sign {
                    num.insert(0, b'+');
                }
                let pad = if left && padding == b'0' {
                    b' '
                } else {
                    padding
                };
                append_string(&mut out, &num, width, 0, pad, left, neg, false, always_sign);
            }
            b'u' => {
                let n = vm.to_long_cast(&v) as u64;
                let pad = if left && padding == b'0' {
                    b' '
                } else {
                    padding
                };
                append_string(
                    &mut out,
                    n.to_string().as_bytes(),
                    width,
                    0,
                    pad,
                    left,
                    false,
                    false,
                    false,
                );
            }
            b'e' | b'E' | b'f' | b'F' | b'g' | b'G' | b'h' | b'H' => {
                let f = vm.to_double_cast(&v);
                let mut prec = if adjusting & ADJ_PRECISION == 0 {
                    6
                } else {
                    precision
                };
                if prec > 53 {
                    let f = vm.current_function_name();
                    vm.notice(format!(
                        "{f}(): Requested precision of {prec} digits was truncated to PHP maximum of 53 digits"
                    ));
                    prec = 53;
                }
                if f.is_nan() {
                    append_string(
                        &mut out,
                        b"NaN",
                        3,
                        0,
                        padding,
                        left,
                        false,
                        false,
                        always_sign,
                    );
                } else if f.is_infinite() {
                    let st: &[u8] = if f < 0.0 { b"-INF" } else { b"INF" };
                    append_string(
                        &mut out,
                        st,
                        st.len(),
                        0,
                        padding,
                        left,
                        f < 0.0,
                        false,
                        always_sign,
                    );
                } else {
                    let (st, neg) = match spec {
                        b'e' | b'E' | b'f' | b'F' => {
                            // only %f takes the LC_NUMERIC radix; %F and %e/%E use '.'
                            let dp = if spec == b'f' {
                                super::locale::decimal_point()
                            } else {
                                b'.'
                            };
                            let (digits, neg) = conv_fp(
                                if spec == b'f' { b'F' } else { spec },
                                f,
                                prec as usize,
                                dp,
                            );
                            let mut st = Vec::new();
                            if neg {
                                st.push(b'-');
                            } else if always_sign {
                                st.push(b'+');
                            }
                            st.extend_from_slice(&digits);
                            (st, neg)
                        }
                        _ => {
                            if prec == 0 {
                                prec = 1;
                            }
                            let exp_char = if spec == b'G' || spec == b'H' {
                                'E'
                            } else {
                                'e'
                            };
                            let g = if spec == b'g' || spec == b'G' {
                                crate::vm::fmt::gcvt_dp(
                                    f,
                                    prec as i32,
                                    exp_char,
                                    super::locale::decimal_point(),
                                )
                            } else {
                                crate::vm::fmt::gcvt(f, prec as i32, exp_char)
                            };
                            let neg = g.starts_with('-');
                            let mut st = Vec::new();
                            if !neg && always_sign {
                                st.push(b'+');
                            }
                            st.extend_from_slice(g.as_bytes());
                            (st, neg)
                        }
                    };
                    append_string(
                        &mut out,
                        &st,
                        width,
                        0,
                        padding,
                        left,
                        neg,
                        false,
                        always_sign,
                    );
                }
            }
            b'c' => out.push(vm.to_long_cast(&v) as u8),
            b'o' | b'x' | b'X' | b'b' => {
                let n = vm.to_long_cast(&v) as u64;
                let st = match spec {
                    b'o' => format!("{n:o}"),
                    b'x' => format!("{n:x}"),
                    b'X' => format!("{n:X}"),
                    _ => format!("{n:b}"),
                };
                // append2n passes max_width 0, so any precision empties the
                // digits and only the padding is left (formatted_print.c:361)
                append_string(
                    &mut out,
                    st.as_bytes(),
                    width,
                    // append2n passes max_width 0: any explicit precision truncates to nothing
                    0,
                    padding,
                    left,
                    false,
                    expprec,
                    false,
                );
            }
            b'%' => out.push(b'%'),
            _ => {
                vm.value_error(format!("Unknown format specifier \"{}\"", spec as char));
                return None;
            }
        }
        i += 1;
    }
    if max_missing >= 0 {
        if extra == -1 {
            vm.value_error(format!(
                "The arguments array must contain {} items, {} given",
                max_missing + 1,
                argc
            ));
        } else {
            vm.throw_error(
                "ArgumentCountError",
                format!(
                    "{} arguments are required, {} given",
                    max_missing + extra + 1,
                    argc as i64 + extra
                ),
            );
        }
        return None;
    }
    Some(out)
}

fn sprintf(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let f = s(args, 0);
    match php_sprintf(vm, &f, &args.slice(1..), 1) {
        Some(o) => zs(o),
        None => Zval::Null,
    }
}

fn printf(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let f = s(args, 0);
    match php_sprintf(vm, &f, &args.slice(1..), 1) {
        Some(o) => {
            let n = o.len();
            vm.echo_bytes(&o);
            Zval::Long(n as i64)
        }
        None => Zval::Null,
    }
}

fn vsprintf(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let f = s(args, 0);
    let a: ArgumentValues = match arg(args, 1) {
        Zval::Arr(a) => a.map_entries_owned(|_, value| value.clone()),
        _ => ArgumentValues::default(),
    };
    match php_sprintf(vm, &f, &CallArgs::from(a), -1) {
        Some(o) => zs(o),
        None => Zval::Null,
    }
}

fn vprintf(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let f = s(args, 0);
    let a: ArgumentValues = match arg(args, 1) {
        Zval::Arr(a) => a.map_entries_owned(|_, value| value.clone()),
        _ => ArgumentValues::default(),
    };
    match php_sprintf(vm, &f, &CallArgs::from(a), -1) {
        Some(o) => {
            let n = o.len();
            vm.echo_bytes(&o);
            Zval::Long(n as i64)
        }
        None => Zval::Null,
    }
}

fn number_format(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let num = arg(args, 0);
    let dec = l(args, 1, 0);
    let dp = arg(args, 2);
    let ts = arg(args, 3);
    let dp = if let Zval::Str(s) = &dp {
        s.as_bytes()
    } else {
        b"."
    };
    let ts = if let Zval::Str(s) = &ts {
        s.as_bytes()
    } else {
        b","
    };
    format_number_value(&num, dec, dp, ts)
}

/// Preserve the builtin frame for conversions, diagnostics and large results.
pub(crate) fn fast_number_format(args: &[&Zval]) -> Option<Zval> {
    let [num @ (Zval::Long(_) | Zval::Double(_)), rest @ ..] = args else {
        return None;
    };
    let dec = match rest.first() {
        None => 0,
        Some(Zval::Long(n)) if *n <= 64 => *n,
        _ => return None,
    };
    let dp: &[u8] = match rest.get(1) {
        None | Some(Zval::Null) => b".",
        Some(Zval::Str(s)) => s.as_bytes(),
        _ => return None,
    };
    let ts: &[u8] = match rest.get(2) {
        None | Some(Zval::Null) => b",",
        Some(Zval::Str(s)) => s.as_bytes(),
        _ => return None,
    };
    if rest.len() > 3 || !format_result_fits(dec, dp.len(), ts.len()) {
        return None;
    }
    Some(format_number_value(num, dec, dp, ts))
}

fn format_result_fits(dec: i64, point: usize, group: usize) -> bool {
    // At most 309 integer digits for a finite double, 102 group separators,
    // a sign and the fractional part. Allow for growth of the output buffer.
    let digits = 310 + dec.max(0) as usize;
    let bound = digits
        .saturating_add(point)
        .saturating_add(group.saturating_mul(102));
    crate::mem::has_string_result_headroom(bound.saturating_mul(2))
}

#[test]
fn wide_number_format_retains_the_builtin_frame() {
    assert!(!format_result_fits(2, 1, 2_500_000));
    assert!(!format_result_fits(1, usize::MAX, 1));
}

fn format_number_value(num: &Zval, dec: i64, dp: &[u8], ts: &[u8]) -> Zval {
    // ints (and doubles of >= 2^52, which have no fractional part left) take
    // PHP's integer path: `(int64_t)` truncation, then long rounding
    let out = match num {
        Zval::Long(l) => number_format_long(*l, dec, dp, ts),
        Zval::Double(d) if d.abs() >= 4503599627370496.0 && crate::vm::ops::fits_long(*d) => {
            number_format_long(*d as i64, dec, dp, ts)
        }
        v => number_format_bytes(crate::vm::ops::to_double(v), dec, dp, ts),
    };
    zs(out)
}

/// `_php_math_number_format_long` (math.c:1226).
fn number_format_long(num: i64, dec: i64, dp: &[u8], ts: &[u8]) -> Vec<u8> {
    let neg = num < 0;
    let mut tmpnum = num.unsigned_abs();
    if dec < 0 {
        // powers[] holds 10^0..10^19 on 64-bit (math.c:1229)
        if dec < -19 {
            tmpnum = 0;
        } else {
            let power = 10u64.pow((-dec) as u32);
            let rest = tmpnum % power;
            tmpnum /= power;
            // half away from zero
            tmpnum = if rest >= power / 2 {
                tmpnum * power + power
            } else {
                tmpnum * power
            };
        }
    }
    let mut out = Vec::new();
    if neg && tmpnum != 0 {
        out.push(b'-');
    }
    let digits = tmpnum.to_string();
    let ib = digits.as_bytes();
    for (i, c) in ib.iter().enumerate() {
        if i > 0 && (ib.len() - i).is_multiple_of(3) {
            out.extend_from_slice(ts);
        }
        out.push(*c);
    }
    if dec > 0 {
        out.extend_from_slice(dp);
        out.resize(out.len() + dec as usize, b'0');
    }
    out
}

pub fn number_format_bytes(num: f64, dec: i64, dp: &[u8], ts: &[u8]) -> Vec<u8> {
    // `%.*F` prints inf/nan; the non-digit early return keeps that verbatim,
    // sign and separators included (spprintf.c:554)
    if !num.is_finite() {
        return if num.is_nan() {
            b"nan".to_vec()
        } else {
            b"inf".to_vec()
        };
    }
    let dec_n = dec.max(0) as usize;
    let rounded = super::math::php_round(num, dec, 1);
    let neg = rounded < 0.0;
    let a = rounded.abs();
    let s = format!("{:.*}", dec_n, a);
    let (int_part, frac_part) = match s.find('.') {
        Some(p) => (&s[..p], &s[p + 1..]),
        None => (&s[..], ""),
    };
    let mut out = Vec::new();
    let is_zero = a == 0.0 || s.bytes().all(|c| c == b'0' || c == b'.');
    if neg && !is_zero {
        out.push(b'-');
    }
    let ib = int_part.as_bytes();
    for (i, c) in ib.iter().enumerate() {
        if i > 0 && (ib.len() - i) % 3 == 0 {
            out.extend_from_slice(ts);
        }
        out.push(*c);
    }
    if dec_n > 0 {
        out.extend_from_slice(dp);
        out.extend_from_slice(frac_part.as_bytes());
    }
    out
}

fn str_word_count(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let st = s(args, 0);
    let fmt = l(args, 1, 0);
    let extra = if has_arg(args, 2) {
        s(args, 2).to_vec()
    } else {
        Vec::new()
    };
    if !(0..=2).contains(&fmt) {
        vm.arg_value_error(2, "must be a valid format value");
        return Zval::Null;
    }
    if st.is_empty() {
        return if fmt == 0 {
            Zval::Long(0)
        } else {
            Zval::new_arr()
        };
    }
    let is_word = |c: u8| c.is_ascii_alphabetic() || c == b'\'' || c == b'-' || extra.contains(&c);
    let mut p = 0;
    let mut e = st.len();
    // the first ' or - and the last - are not part of a word
    if (st[p] == b'\'' && !extra.contains(&b'\'')) || (st[p] == b'-' && !extra.contains(&b'-')) {
        p += 1;
    }
    if st[e - 1] == b'-' && !extra.contains(&b'-') {
        e -= 1;
    }
    let mut words: Vec<(usize, Vec<u8>)> = Vec::new();
    while p < e {
        let s0 = p;
        while p < e && is_word(st[p]) {
            p += 1;
        }
        if p > s0 {
            words.push((s0, st[s0..p].to_vec()));
        }
        p += 1;
    }
    match fmt {
        0 => Zval::Long(words.len() as i64),
        1 => Zval::arr(words.into_iter().map(|(_, w)| zs(w)).collect()),
        _ => {
            let mut a = ZArray::new();
            for (p, w) in words {
                a.set(Key::Int(p as i64), zs(w));
            }
            Zval::arr(a)
        }
    }
}

fn similar_text_impl(a: &[u8], b: &[u8]) -> usize {
    if a.is_empty() || b.is_empty() {
        return 0;
    }
    let (mut max, mut pa, mut pb) = (0, 0, 0);
    for i in 0..a.len() {
        for j in 0..b.len() {
            let mut k = 0;
            while i + k < a.len() && j + k < b.len() && a[i + k] == b[j + k] {
                k += 1;
            }
            if k > max {
                max = k;
                pa = i;
                pb = j;
            }
        }
    }
    if max == 0 {
        return 0;
    }
    max + similar_text_impl(&a[..pa], &b[..pb]) + similar_text_impl(&a[pa + max..], &b[pb + max..])
}

fn similar_text(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let a = s(args, 0);
    let c = s(args, 1);
    let sim = similar_text_impl(&a, &c);
    if args.len() > 2
        && let Zval::Ref(r) = &(*args.at(2))
    {
        let pct = if a.len() + c.len() == 0 {
            0.0
        } else {
            sim as f64 * 2.0 * 100.0 / (a.len() + c.len()) as f64
        };
        r.set(Zval::Double(pct));
    }
    Zval::Long(sim as i64)
}

fn levenshtein(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let a = s(args, 0);
    let c = s(args, 1);
    let ins = l(args, 2, 1);
    let rep = l(args, 3, 1);
    let del = l(args, 4, 1);
    if a.is_empty() {
        return Zval::Long(c.len() as i64 * ins);
    }
    if c.is_empty() {
        return Zval::Long(a.len() as i64 * del);
    }
    let mut p1: Vec<i64> = (0..=c.len() as i64).map(|i| i * ins).collect();
    let mut p2 = vec![0i64; c.len() + 1];
    for i in 0..a.len() {
        p2[0] = p1[0] + del;
        for j in 0..c.len() {
            let mut c0 = p1[j] + if a[i] == c[j] { 0 } else { rep };
            let c1 = p1[j + 1] + del;
            if c1 < c0 {
                c0 = c1;
            }
            let c2 = p2[j] + ins;
            if c2 < c0 {
                c0 = c2;
            }
            p2[j + 1] = c0;
        }
        std::mem::swap(&mut p1, &mut p2);
    }
    Zval::Long(p1[c.len()])
}

fn ucwords_dummy(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    zs(s(args, 0).to_vec())
}

fn strpbrk(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let st = s(args, 0);
    let cl = s(args, 1);
    if cl.is_empty() {
        vm.arg_value_error(2, "must be a non-empty string");
        return Zval::Null;
    }
    match st.iter().position(|c| cl.contains(c)) {
        Some(p) => zs(st[p..].to_vec()),
        None => Zval::Bool(false),
    }
}

fn spn_impl(args: &CallArgs, accept: bool) -> Zval {
    let st = s(args, 0);
    let mask = s(args, 1);
    let length = (has_arg(args, 3) && !arg(args, 3).is_null()).then(|| l(args, 3, 0));
    Zval::Long(byte_span(&st, &mask, l(args, 2, 0), length, accept) as i64)
}

pub(crate) fn byte_span(
    st: &[u8],
    mask: &[u8],
    off: i64,
    length: Option<i64>,
    accept: bool,
) -> usize {
    let len = st.len() as i64;
    let start = if off < 0 {
        (len + off).max(0)
    } else {
        off.min(len)
    } as usize;
    let end = match length {
        Some(ln) if ln < 0 => (len + ln).max(start as i64) as usize,
        Some(ln) => start + ln.min(len - start as i64) as usize,
        None => st.len(),
    };
    let seg = &st[start..end];
    match seg {
        [] => return 0,
        [byte] => return usize::from(mask.contains(byte) == accept),
        _ => {}
    }
    match (mask, accept) {
        ([], false) => seg.len(),
        ([], true) => 0,
        ([a], false) => memchr::memchr(*a, seg).unwrap_or(seg.len()),
        ([a, b], false) => memchr::memchr2(*a, *b, seg).unwrap_or(seg.len()),
        ([a, b, c], false) => memchr::memchr3(*a, *b, *c, seg).unwrap_or(seg.len()),
        ([a], true) => {
            let repeated = u64::from_ne_bytes([*a; 8]);
            let mut rest = seg;
            while let Some((word, tail)) = rest.split_first_chunk::<8>() {
                if u64::from_ne_bytes(*word) != repeated {
                    break;
                }
                rest = tail;
            }
            seg.len() - rest.len() + rest.iter().take_while(|c| *c == a).count()
        }
        (mask, _) if seg.len() >= 4 && mask.len() >= 4 => {
            // A long input often starts with the delimiter. Avoid building
            // a table when the span ends before consuming any bytes.
            if mask.contains(&seg[0]) != accept {
                return 0;
            }
            let mut contains = [false; 256];
            for &byte in mask {
                contains[byte as usize] = true;
            }
            1 + seg[1..]
                .iter()
                .take_while(|&&byte| contains[byte as usize] == accept)
                .count()
        }
        (mask, _) => seg
            .iter()
            .take_while(|c| mask.contains(c) == accept)
            .count(),
    }
}

fn strspn(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    spn_impl(args, true)
}
fn strcspn(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    spn_impl(args, false)
}

fn substr_compare(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let h = s(args, 0);
    let n = s(args, 1);
    let off = l(args, 2, 0);
    let len = h.len() as i64;
    let o = if off < 0 { (len + off).max(0) } else { off };
    if o > len {
        vm.arg_value_error(3, "must be contained in argument #1 ($haystack)");
        return Zval::Null;
    }
    let cmp_len = if has_arg(args, 3) && !arg(args, 3).is_null() {
        let ln = l(args, 3, 0);
        if ln < 0 {
            vm.arg_value_error(4, "must be greater than or equal to 0");
            return Zval::Null;
        }
        Some(ln as usize)
    } else {
        None
    };
    let cs = b(args, 4, false);
    let x = &h[o as usize..];
    // string.c:6252: no length means the longer of the two remainders
    let cl = cmp_len.unwrap_or_else(|| n.len().max(x.len()));
    // binary_str(n)casecmp_l: raw byte difference, then three-way length
    let common = cl.min(x.len()).min(n.len());
    for i in 0..common {
        let (a, c) = (x[i], n[i]);
        let d = if cs {
            a.to_ascii_lowercase() as i64 - c.to_ascii_lowercase() as i64
        } else {
            a as i64 - c as i64
        };
        if d != 0 {
            return Zval::Long(d);
        }
    }
    Zval::Long(match cl.min(x.len()).cmp(&cl.min(n.len())) {
        std::cmp::Ordering::Less => -1,
        std::cmp::Ordering::Equal => 0,
        std::cmp::Ordering::Greater => 1,
    })
}

fn quotemeta(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let st = s(args, 0);
    let mut out = Vec::new();
    for &c in st.iter() {
        if b".\\+*?[^]$()".contains(&c) {
            out.push(b'\\');
        }
        out.push(c);
    }
    zs(out)
}

fn addcslashes(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let st = s(args, 0);
    let m = s(args, 1);
    let mask = char_mask(vm, &m);
    let mut out = Vec::new();
    for &c in st.iter() {
        if !mask[c as usize] {
            out.push(c);
            continue;
        }
        out.push(b'\\');
        if !(32..=126).contains(&c) {
            match c {
                b'\n' => out.push(b'n'),
                b'\t' => out.push(b't'),
                b'\r' => out.push(b'r'),
                0x07 => out.push(b'a'),
                0x0b => out.push(b'v'),
                0x08 => out.push(b'b'),
                0x0c => out.push(b'f'),
                _ => out.extend_from_slice(format!("{:03o}", c).as_bytes()),
            }
        } else {
            out.push(c);
        }
    }
    zs(out)
}

fn stripcslashes(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let st = s(args, 0);
    let mut out = Vec::new();
    let mut i = 0;
    while i < st.len() {
        if st[i] != b'\\' || i + 1 >= st.len() {
            if st[i] != b'\\' {
                out.push(st[i]);
            }
            i += 1;
            continue;
        }
        i += 1;
        let c = st[i];
        match c {
            b'n' => out.push(b'\n'),
            b't' => out.push(b'\t'),
            b'r' => out.push(b'\r'),
            b'a' => out.push(0x07),
            b'v' => out.push(0x0b),
            b'b' => out.push(0x08),
            b'f' => out.push(0x0c),
            b'x' if i + 1 < st.len() && st[i + 1].is_ascii_hexdigit() => {
                let mut v = 0u32;
                let mut k = 0;
                while k < 2 && i + 1 < st.len() && st[i + 1].is_ascii_hexdigit() {
                    v = v * 16 + (st[i + 1] as char).to_digit(16).unwrap();
                    i += 1;
                    k += 1;
                }
                out.push(v as u8);
            }
            b'0'..=b'7' => {
                let mut v = 0u32;
                let mut k = 0;
                while k < 3 && i < st.len() && (b'0'..=b'7').contains(&st[i]) {
                    v = v * 8 + (st[i] - b'0') as u32;
                    i += 1;
                    k += 1;
                }
                i -= 1;
                out.push(v as u8);
            }
            c => out.push(c),
        }
        i += 1;
    }
    zs(out)
}

fn strip_tags(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let st = s(args, 0);
    let allow = match args.get(1).map(|v| v.deref()) {
        Some(Zval::Arr(a)) => {
            let mut tags = Vec::new();
            for (_, v) in a.iter() {
                tags.push(b'<');
                tags.extend_from_slice(&vm.zval_to_bytes_silent(&v));
                tags.push(b'>');
            }
            Some(tags)
        }
        Some(Zval::Str(a)) => Some(a.to_vec()),
        _ => None,
    };
    zs(strip_tags_ex(&st, allow.as_deref(), false))
}

/// `php_tag_find`: normalize the tag, then look for it as a substring of the
/// (lowercased) allowed-tag set.
fn tag_allowed(tag: &[u8], set: &[u8]) -> bool {
    let mut norm = Vec::with_capacity(tag.len());
    let mut state = 0;
    for (i, &c) in tag.iter().enumerate() {
        match c {
            b'<' => norm.push(c),
            b'>' => break,
            _ => {
                if !c.is_ascii_whitespace() {
                    state = 1;
                    let prev = if i > 0 { tag[i - 1] } else { 0 };
                    let next = tag.get(i + 1).copied().unwrap_or(0);
                    if c != b'/' || (prev != b'<' && next != b'>') {
                        norm.push(c.to_ascii_lowercase());
                    }
                } else if state == 1 {
                    break;
                }
            }
        }
    }
    norm.push(b'>');
    set.windows(norm.len()).any(|w| w == norm.as_slice())
}

/// `php_strip_tags_ex` (ext/standard/string.c).
pub(crate) fn strip_tags_ex(st: &[u8], allow: Option<&[u8]>, allow_tag_spaces: bool) -> Vec<u8> {
    let allow = allow.map(|a| a.to_ascii_lowercase());
    let allow = allow.as_deref();
    let buf = st;
    let end = buf.len();
    let mut rp: Vec<u8> = Vec::with_capacity(end);
    let mut tbuf: Vec<u8> = Vec::new();
    let mut p = 0usize;
    let mut lc = 0u8;
    let mut br: i32 = 0;
    let mut depth: i32 = 0;
    let mut in_q = 0u8;
    let mut state = 0u8;
    let mut is_xml = false;
    let at = |i: usize| -> u8 { buf.get(i).copied().unwrap_or(0) };
    'outer: loop {
        match state {
            0 => loop {
                if p >= end {
                    break 'outer;
                }
                let c = buf[p];
                match c {
                    0 => {}
                    b'<' => {
                        if in_q != 0 {
                        } else if at(p + 1).is_ascii_whitespace() && !allow_tag_spaces {
                            rp.push(c);
                        } else {
                            lc = b'<';
                            state = 1;
                            if allow.is_some() {
                                tbuf.push(b'<');
                            }
                            p += 1;
                            continue 'outer;
                        }
                    }
                    b'>' => {
                        if depth != 0 {
                            depth -= 1;
                        } else if in_q == 0 {
                            rp.push(c);
                        }
                    }
                    _ => rp.push(c),
                }
                p += 1;
            },
            1 => loop {
                if p >= end {
                    break 'outer;
                }
                let c = buf[p];
                let reg = |tbuf: &mut Vec<u8>, c: u8| {
                    if allow.is_some() {
                        tbuf.push(c);
                    }
                };
                match c {
                    0 => {}
                    b'<' => {
                        if in_q != 0 {
                        } else if at(p + 1).is_ascii_whitespace() && !allow_tag_spaces {
                            reg(&mut tbuf, c);
                        } else {
                            depth += 1;
                        }
                    }
                    b'>' => {
                        if depth != 0 {
                            depth -= 1;
                        } else if in_q == 0 {
                            lc = b'>';
                            if is_xml && p >= 1 && buf[p - 1] == b'-' {
                            } else {
                                in_q = 0;
                                state = 0;
                                is_xml = false;
                                if let Some(set) = allow {
                                    tbuf.push(b'>');
                                    if tag_allowed(&tbuf, set) {
                                        rp.extend_from_slice(&tbuf);
                                    }
                                    tbuf.clear();
                                }
                                p += 1;
                                continue 'outer;
                            }
                        }
                    }
                    b'"' | b'\'' => {
                        if p != 0 && (in_q == 0 || c == in_q) {
                            in_q = if in_q != 0 { 0 } else { c };
                        }
                        reg(&mut tbuf, c);
                    }
                    b'!' => {
                        if p >= 1 && buf[p - 1] == b'<' {
                            state = 3;
                            lc = c;
                            p += 1;
                            continue 'outer;
                        }
                        reg(&mut tbuf, c);
                    }
                    b'?' => {
                        if p >= 1 && buf[p - 1] == b'<' {
                            br = 0;
                            state = 2;
                            p += 1;
                            continue 'outer;
                        }
                        reg(&mut tbuf, c);
                    }
                    _ => reg(&mut tbuf, c),
                }
                p += 1;
            },
            2 => loop {
                if p >= end {
                    break 'outer;
                }
                let c = buf[p];
                match c {
                    b'(' => {
                        if lc != b'"' && lc != b'\'' {
                            lc = b'(';
                            br += 1;
                        }
                    }
                    b')' => {
                        if lc != b'"' && lc != b'\'' {
                            lc = b')';
                            br -= 1;
                        }
                    }
                    b'>' => {
                        if depth != 0 {
                            depth -= 1;
                        } else if in_q == 0 && br == 0 && p >= 1 && lc != b'"' && buf[p - 1] == b'?'
                        {
                            in_q = 0;
                            state = 0;
                            tbuf.clear();
                            p += 1;
                            continue 'outer;
                        }
                    }
                    b'"' | b'\'' => {
                        if p >= 1 && buf[p - 1] != b'\\' {
                            if lc == c {
                                lc = 0;
                            } else if lc != b'\\' {
                                lc = c;
                            }
                            if p != 0 && (in_q == 0 || c == in_q) {
                                in_q = if in_q != 0 { 0 } else { c };
                            }
                        }
                    }
                    b'l' | b'L'
                        // `<?xml` switches back to HTML state
                        if state == 2
                            && p > 4
                            && (buf[p - 1] == b'm' || buf[p - 1] == b'M')
                            && (buf[p - 2] == b'x' || buf[p - 2] == b'X')
                            && buf[p - 3] == b'?'
                            && buf[p - 4] == b'<'
                        => {
                            state = 1;
                            is_xml = true;
                            p += 1;
                            continue 'outer;
                        }
                    _ => {}
                }
                p += 1;
            },
            3 => loop {
                if p >= end {
                    break 'outer;
                }
                let c = buf[p];
                match c {
                    b'>' => {
                        if depth != 0 {
                            depth -= 1;
                        } else if in_q == 0 {
                            in_q = 0;
                            state = 0;
                            tbuf.clear();
                            p += 1;
                            continue 'outer;
                        }
                    }
                    b'"' | b'\'' => {
                        if p != 0 && buf[p - 1] != b'\\' && (in_q == 0 || c == in_q) {
                            in_q = if in_q != 0 { 0 } else { c };
                        }
                    }
                    b'-' => {
                        if p >= 2 && buf[p - 1] == b'-' && buf[p - 2] == b'!' {
                            state = 4;
                            p += 1;
                            continue 'outer;
                        }
                    }
                    b'E' | b'e'
                        // `<!DOCTYPE` exception
                        if p > 6
                            && (buf[p - 1] == b'p' || buf[p - 1] == b'P')
                            && (buf[p - 2] == b'y' || buf[p - 2] == b'Y')
                            && (buf[p - 3] == b't' || buf[p - 3] == b'T')
                            && (buf[p - 4] == b'c' || buf[p - 4] == b'C')
                            && (buf[p - 5] == b'o' || buf[p - 5] == b'O')
                            && (buf[p - 6] == b'd' || buf[p - 6] == b'D')
                        => {
                            state = 1;
                            p += 1;
                            continue 'outer;
                        }
                    _ => {}
                }
                p += 1;
            },
            _ => {
                while p < end {
                    if buf[p] == b'>'
                        && in_q == 0
                        && p >= 2
                        && buf[p - 1] == b'-'
                        && buf[p - 2] == b'-'
                    {
                        in_q = 0;
                        state = 0;
                        tbuf.clear();
                        p += 1;
                        continue 'outer;
                    }
                    p += 1;
                }
                break;
            }
        }
    }
    rp
}

fn str_word_dummy(_vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    Zval::Null
}

thread_local! {
    /// uniqid.c's `prev_tv`: successive calls must differ, so the clock is
    /// polled until the microsecond moves
    static PREV_TV: std::cell::Cell<(i64, u32)> = const { std::cell::Cell::new((0, 0)) };
}

fn uniqid(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    use std::time::{SystemTime, UNIX_EPOCH};
    PREV_TV.with(|p| {
        loop {
            let d = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
            let now = (d.as_secs() as i64, d.subsec_micros());
            if now != p.get() {
                p.set(now);
                break;
            }
        }
    });
    let now = PREV_TV.with(|p| p.get());
    let mut out = s(args, 0).to_vec();
    out.extend_from_slice(format!("{:08x}{:05x}", now.0, now.1 % 0x100000).as_bytes());
    if b(args, 1, false) {
        // uniqid.c:75: "%.8F" of a random 32-bit value scaled into [0, 10)
        let mut bytes = [0u8; 4];
        crate::builtins::random::cspng(&mut bytes);
        let seed = (u32::from_ne_bytes(bytes) as f64 / u32::MAX as f64) * 10.0;
        out.extend_from_slice(format!("{seed:.8}").as_bytes());
    }
    zs(out)
}

fn str_rot13(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    zs(s(args, 0)
        .iter()
        .map(|c| match c {
            b'a'..=b'm' | b'A'..=b'M' => c + 13,
            b'n'..=b'z' | b'N'..=b'Z' => c - 13,
            _ => *c,
        })
        .collect())
}

fn str_word_count_unused(_vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    Zval::Null
}

fn count_chars(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let st = s(args, 0);
    let mode = l(args, 1, 0);
    let mut counts = [0i64; 256];
    for &c in st.iter() {
        counts[c as usize] += 1;
    }
    match mode {
        0 => Zval::arr((0..256).map(|i| Zval::Long(counts[i])).collect()),
        1 | 2 => {
            let mut a = ZArray::new();
            for (i, &n) in counts.iter().enumerate() {
                if (mode == 1 && n > 0) || (mode == 2 && n == 0) {
                    a.set(Key::Int(i as i64), Zval::Long(n));
                }
            }
            Zval::arr(a)
        }
        3 | 4 => {
            let v: Vec<u8> = (0..=255u8)
                .filter(|&i| (counts[i as usize] > 0) == (mode == 3))
                .collect();
            zs(v)
        }
        _ => {
            vm.arg_value_error(2, "must be between 0 and 4 (inclusive)");
            Zval::Null
        }
    }
}

fn str_shuffle(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let mut v = s(args, 0).to_vec();
    // php_binary_string_shuffle() over the default engine
    let mut src = super::random::GlobalEngine;
    if !super::random::shuffle_bytes_with(vm, &mut src, &mut v) {
        return Zval::Null;
    }
    zs(v)
}

fn md5_dummy(_vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    Zval::Null
}

pub(super) static RUST_FUNCTIONS: &[super::signatures::Function] =
    &[php_function!("Core", strlen(php_param!(string: string)) -> int)];

pub static FUNCS: &[crate::builtins::signatures::Function] = &[
    php_function!("standard", urlencode(php_param!(string: string)) -> string),
    php_function!("standard", rawurlencode(php_param!(string: string)) -> string),
    php_function!("standard", urldecode(php_param!(string: string)) -> string),
    php_function!("standard", rawurldecode(php_param!(string: string)) -> string),
    php_function!("standard", parse_url(
        php_param!(url: string),
        php_param!(component: int = ("-1", crate::constexpr::CExpr::Lit(crate::zval::Zval::Long(-1))))
    ) -> (null|false|int|string|array)),
    php_function!("standard", strtok(
        php_param!(string: string),
        php_param!(token: (null|string) = php_default!(null))
    ) -> (false|string)),
    php_function!("standard", str_repeat(php_param!(string: string), php_param!(times: int)) -> string),
    php_function!("standard", substr(
        php_param!(string: string),
        php_param!(offset: int),
        php_param!(length: (null|int) = php_default!(null))
    ) -> string),
    php_function!("standard", strpos(
        php_param!(haystack: string),
        php_param!(needle: string),
        php_param!(offset: int = php_default!(0))
    ) -> (false|int)),
    php_function!("standard", stripos(
        php_param!(haystack: string),
        php_param!(needle: string),
        php_param!(offset: int = php_default!(0))
    ) -> (false|int)),
    php_function!("standard", strrpos(
        php_param!(haystack: string),
        php_param!(needle: string),
        php_param!(offset: int = php_default!(0))
    ) -> (false|int)),
    php_function!("standard", strripos(
        php_param!(haystack: string),
        php_param!(needle: string),
        php_param!(offset: int = php_default!(0))
    ) -> (false|int)),
    php_function!("standard", str_contains(php_param!(haystack: string), php_param!(needle: string)) -> bool),
    php_function!("standard", str_starts_with(php_param!(haystack: string), php_param!(needle: string)) -> bool),
    php_function!("standard", str_ends_with(php_param!(haystack: string), php_param!(needle: string)) -> bool),
    php_function!("standard", strtolower(php_param!(string: string)) -> string),
    php_function!("standard", strtoupper(php_param!(string: string)) -> string),
    php_function!("standard", ucfirst(php_param!(string: string)) -> string),
    php_function!("standard", lcfirst(php_param!(string: string)) -> string),
    php_function!("standard", ucwords(
        php_param!(string: string),
        php_param!(separators: string = ("\" \\t\\r\\n\\f\\v\"", crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b" \x09\x0d\x0a\x0c\x0b")))))
    ) -> string),
    php_function!("standard", trim(
        php_param!(string: string),
        php_param!(characters: string = ("\" \\n\\r\\t\\v\\000\"", crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b" \x0a\x0d\x09\x0b\x00")))))
    ) -> string),
    php_function!("standard", ltrim(
        php_param!(string: string),
        php_param!(characters: string = ("\" \\n\\r\\t\\v\\000\"", crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b" \x0a\x0d\x09\x0b\x00")))))
    ) -> string),
    php_function!("standard", rtrim(
        php_param!(string: string),
        php_param!(characters: string = ("\" \\n\\r\\t\\v\\000\"", crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b" \x0a\x0d\x09\x0b\x00")))))
    ) -> string),
    php_function!("standard", "chop" => rtrim(
        php_param!(string: string),
        php_param!(characters: string = ("\" \\n\\r\\t\\v\\000\"", crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b" \x0a\x0d\x09\x0b\x00")))))
    ) -> string),
    php_function!("standard", str_replace(
        php_param!(search: (string|array)),
        php_param!(replace: (string|array)),
        php_param!(subject: (string|array)),
        php_param!(&count: none = php_default!(null))
    ) -> (string|array)),
    php_function!("standard", str_ireplace(
        php_param!(search: (string|array)),
        php_param!(replace: (string|array)),
        php_param!(subject: (string|array)),
        php_param!(&count: none = php_default!(null))
    ) -> (string|array)),
    php_function!("standard", str_pad(
        php_param!(string: string),
        php_param!(length: int),
        php_param!(pad_string: string = ("' '", crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b" "))))),
        php_param!(pad_type: int = php_constant_default!(STR_PAD_RIGHT))
    ) -> string),
    php_function!("standard", str_split(php_param!(string: string), php_param!(length: int = php_default!(1))) -> array),
    php_function!("standard", explode(
        php_param!(separator: string),
        php_param!(string: string),
        php_param!(limit: int = php_constant_default!(PHP_INT_MAX))
    ) -> array),
    php_function!("standard", implode(
        php_param!(separator: (string|array)),
        php_param!(array: (null|array) = php_default!(null))
    ) -> string),
    php_function!("standard", "join" => implode(
        php_param!(separator: (string|array)),
        php_param!(array: (null|array) = php_default!(null))
    ) -> string),
    php_function!("standard", strrev(php_param!(string: string)) -> string),
    php_function!("Core", strcmp(php_param!(string1: string), php_param!(string2: string)) -> int),
    php_function!("Core", strcasecmp(php_param!(string1: string), php_param!(string2: string)) -> int),
    php_function!("Core", strncmp(
        php_param!(string1: string),
        php_param!(string2: string),
        php_param!(length: int)
    ) -> int),
    php_function!("Core", strncasecmp(
        php_param!(string1: string),
        php_param!(string2: string),
        php_param!(length: int)
    ) -> int),
    php_function!("standard", strnatcmp(php_param!(string1: string), php_param!(string2: string)) -> int),
    php_function!("standard", strnatcasecmp(php_param!(string1: string), php_param!(string2: string)) -> int),
    php_function!("standard", substr_count(
        php_param!(haystack: string),
        php_param!(needle: string),
        php_param!(offset: int = php_default!(0)),
        php_param!(length: (null|int) = php_default!(null))
    ) -> int),
    php_function!("standard", strstr(
        php_param!(haystack: string),
        php_param!(needle: string),
        php_param!(before_needle: bool = php_default!(false))
    ) -> (false|string)),
    php_function!("standard", "strchr" => strstr(
        php_param!(haystack: string),
        php_param!(needle: string),
        php_param!(before_needle: bool = php_default!(false))
    ) -> (false|string)),
    php_function!("standard", stristr(
        php_param!(haystack: string),
        php_param!(needle: string),
        php_param!(before_needle: bool = php_default!(false))
    ) -> (false|string)),
    php_function!("standard", strrchr(
        php_param!(haystack: string),
        php_param!(needle: string),
        php_param!(before_needle: bool = php_default!(false))
    ) -> (false|string)),
    php_function!("standard", chr(php_param!(codepoint: int)) -> string),
    php_function!("standard", ord(php_param!(character: string)) -> int),
    php_function!("standard", nl2br(
        php_param!(string: string),
        php_param!(use_xhtml: bool = php_default!(true))
    ) -> string),
    php_function!("standard", hebrev(
        php_param!(string: string),
        php_param!(max_chars_per_line: int = php_default!(0))
    ) -> string),
    php_function!("standard", utf8_encode(
        php_param!(string: string)
    ) -> string; flags: 2048, attrs: vec![crate::func::AttrDecl { name: crate::zval::ZStr::from_slice(b"Deprecated"), args: vec![(Some(crate::zval::ZStr::from_slice(b"since")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"8.2")))), (Some(crate::zval::ZStr::from_slice(b"message")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"visit the php.net documentation for various alternatives"))))], line: 1, strict_types: false, validation_error: None }], line_start: 2, line_end: 2),
    php_function!("standard", utf8_decode(
        php_param!(string: string)
    ) -> string; flags: 2048, attrs: vec![crate::func::AttrDecl { name: crate::zval::ZStr::from_slice(b"Deprecated"), args: vec![(Some(crate::zval::ZStr::from_slice(b"since")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"8.2")))), (Some(crate::zval::ZStr::from_slice(b"message")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"visit the php.net documentation for various alternatives"))))], line: 1, strict_types: false, validation_error: None }], line_start: 2, line_end: 2),
    php_function!("standard", htmlspecialchars_decode(
        php_param!(string: string),
        php_param!(flags: int = ("ENT_QUOTES | ENT_SUBSTITUTE | ENT_HTML401", crate::constexpr::CExpr::Binary(php_ast::BinOp::BitOr, Box::new(crate::constexpr::CExpr::Binary(php_ast::BinOp::BitOr, Box::new(crate::constexpr::CExpr::Const { name: crate::zval::ZStr::from_slice(b"ENT_QUOTES"), fallback: None, line: 1 }), Box::new(crate::constexpr::CExpr::Const { name: crate::zval::ZStr::from_slice(b"ENT_SUBSTITUTE"), fallback: None, line: 1 }), 1)), Box::new(crate::constexpr::CExpr::Const { name: crate::zval::ZStr::from_slice(b"ENT_HTML401"), fallback: None, line: 1 }), 1)))
    ) -> string),
    php_function!("standard", parse_str(php_param!(string: string), php_param!(&result: none)) -> void),
    php_function!("standard", addslashes(php_param!(string: string)) -> string),
    php_function!("standard", stripslashes(php_param!(string: string)) -> string),
    php_function!("standard", strtr(
        php_param!(string: string),
        php_param!(from: (string|array)),
        php_param!(to: (null|string) = php_default!(null))
    ) -> string),
    php_function!("standard", substr_replace(
        php_param!(string: (string|array)),
        php_param!(replace: (string|array)),
        php_param!(offset: (int|array)),
        php_param!(length: (null|int|array) = php_default!(null))
    ) -> (string|array)),
    php_function!("standard", wordwrap(
        php_param!(string: string),
        php_param!(width: int = php_default!(75)),
        php_param!("break": string = ("\"\\n\"", crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"\x0a"))))),
        php_param!(cut_long_words: bool = php_default!(false))
    ) -> string),
    php_function!("standard", chunk_split(
        php_param!(string: string),
        php_param!(length: int = php_default!(76)),
        php_param!(separator: string = ("\"\\r\\n\"", crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"\x0d\x0a")))))
    ) -> string),
    php_function!("standard", bin2hex(php_param!(string: string)) -> string),
    php_function!("standard", hex2bin(php_param!(string: string)) -> (false|string)),
    php_function!("standard", sprintf(
        php_param!(format: string),
        php_param!(...values: mixed)
    ) -> string),
    php_function!("standard", printf(
        php_param!(format: string),
        php_param!(...values: mixed)
    ) -> int),
    php_function!("standard", vsprintf(php_param!(format: string), php_param!(values: array)) -> string),
    php_function!("standard", vprintf(php_param!(format: string), php_param!(values: array)) -> int),
    php_function!("standard", number_format(
        php_param!(num: float),
        php_param!(decimals: int = php_default!(0)),
        php_param!(decimal_separator: (null|string) = ("'.'", crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"."))))),
        php_param!(thousands_separator: (null|string) = ("','", crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b",")))))
    ) -> string),
    php_function!("standard", str_word_count(
        php_param!(string: string),
        php_param!(format: int = php_default!(0)),
        php_param!(characters: (null|string) = php_default!(null))
    ) -> (int|array)),
    php_function!("standard", similar_text(
        php_param!(string1: string),
        php_param!(string2: string),
        php_param!(&percent: none = php_default!(null))
    ) -> int),
    php_function!("standard", levenshtein(
        php_param!(string1: string),
        php_param!(string2: string),
        php_param!(insertion_cost: int = php_default!(1)),
        php_param!(replacement_cost: int = php_default!(1)),
        php_param!(deletion_cost: int = php_default!(1))
    ) -> int),
    php_function!("standard", strpbrk(php_param!(string: string), php_param!(characters: string)) -> (false|string)),
    php_function!("standard", strspn(
        php_param!(string: string),
        php_param!(characters: string),
        php_param!(offset: int = php_default!(0)),
        php_param!(length: (null|int) = php_default!(null))
    ) -> int),
    php_function!("standard", strcspn(
        php_param!(string: string),
        php_param!(characters: string),
        php_param!(offset: int = php_default!(0)),
        php_param!(length: (null|int) = php_default!(null))
    ) -> int),
    php_function!("standard", substr_compare(
        php_param!(haystack: string),
        php_param!(needle: string),
        php_param!(offset: int),
        php_param!(length: (null|int) = php_default!(null)),
        php_param!(case_insensitive: bool = php_default!(false))
    ) -> int),
    php_function!("standard", quotemeta(php_param!(string: string)) -> string),
    php_function!("standard", addcslashes(php_param!(string: string), php_param!(characters: string)) -> string),
    php_function!("standard", stripcslashes(php_param!(string: string)) -> string),
    php_function!("standard", strip_tags(
        php_param!(string: string),
        php_param!(allowed_tags: (null|string|array) = php_default!(null))
    ) -> string),
    php_function!("standard", uniqid(
        php_param!(prefix: string = ("''", crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b""))))),
        php_param!(more_entropy: bool = php_default!(false))
    ) -> string),
    php_function!("standard", count_chars(
        php_param!(string: string),
        php_param!(mode: int = php_default!(0))
    ) -> (string|array)),
    php_function!("standard", str_shuffle(php_param!(string: string)) -> string),
    php_function!("standard", str_rot13(php_param!(string: string)) -> string),
    php_function!("standard", str_increment(php_param!(string: string)) -> string),
    php_function!("standard", str_decrement(php_param!(string: string)) -> string),
];

#[allow(dead_code)]
fn _unused() -> [BuiltinFn; 4] {
    [
        ucwords_dummy,
        str_word_dummy,
        str_word_count_unused,
        md5_dummy,
    ]
}

#[cfg(test)]
mod hot_string_tests {
    use super::*;

    #[test]
    fn short_query_rechecks_ini_and_preserves_decoding_and_overwrites() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        let query = b"flat=first&&flat=a%00b&+a.b=x+y&7=n&list[]=left&list[]=right&odd[key=z";
        for name in ["arg_separator.input", "max_input_vars", "filter.default"] {
            let result = short_query(&vm, query).unwrap();
            assert_eq!(result.len(), 5);
            let check = |key, expected: &[u8]| {
                assert_eq!(
                    result.get_str(key).unwrap().as_zstr().unwrap().as_bytes(),
                    expected
                );
            };
            check(b"flat", b"a\0b");
            check(b"a_b", b"x y");
            check(b"odd_key", b"z");
            assert_eq!(
                result.get_int(7).unwrap().as_zstr().unwrap().as_bytes(),
                b"n"
            );
            let list = result.get_str(b"list").unwrap();
            assert_eq!(list.as_arr().unwrap().len(), 2);
            assert!(short_query(&vm, b"").unwrap().is_empty());
            vm.ini.insert(ZStr::from(name), ZStr::from("1"));
            assert!(short_query(&vm, query).is_none());
            vm.ini.remove(name.as_bytes());
        }
        assert!(short_query(&vm, &[b'a'; 257]).is_none());
        assert!(short_query(&vm, &[b'a'; 256]).is_some());
    }

    #[test]
    fn expanding_replacement_counts_only_confirmed_multibyte_hits() {
        let _request = crate::RequestGuard::begin();
        let replacement = ZStr::from_slice(&[b'x'; 32768]);
        let needle = ZStr::from("ab");
        let miss = ZStr::from("aaaaaa");
        let result = fast_str_replace(&needle, &replacement, &miss).unwrap();
        assert!(ZStr::ptr_eq(result.as_zstr().unwrap(), &miss));
        let result = fast_str_replace(&needle, &replacement, &ZStr::from("axabab")).unwrap();
        let bytes = result.as_zstr().unwrap().as_bytes();
        assert_eq!(&bytes[..2], b"ax");
        assert_eq!(&bytes[2..], &[b'x'; 65536]);
        let long = ZStr::from_slice(&[b'y'; 65537]);
        assert!(fast_str_replace(&needle, &long, &miss).is_none());
        assert!(fast_str_replace(&needle, &replacement, &long).is_none());
    }

    #[test]
    fn position_queries_share_offset_and_byte_rules() {
        let _request = crate::RequestGuard::begin();
        for (name, needle, off, expected) in [
            ("stripos", "aB", -3, Some(2)),
            ("strrpos", "Ab", 1, Some(2)),
            ("strripos", "aBA", -4, Some(0)),
            ("strripos", "aBA", -3, Some(2)),
            ("strripos", "", -2, Some(3)),
            ("strrpos", "", 5, Some(5)),
            ("strripos", "A", 5, None),
        ] {
            let args = [Zval::str("AbAba"), Zval::str(needle), Zval::Long(off)];
            let found = fast_string_query(name.as_bytes(), &args).unwrap();
            match expected {
                Some(pos) => assert!(matches!(found, Zval::Long(n) if n == pos)),
                None => assert!(matches!(found, Zval::Bool(false))),
            }
        }
        assert!(search_position(b"x", b"", i64::MIN, true, true).is_none());
        let found = search_position(b"x\xff", b"\xff", 0, true, true).unwrap();
        assert_eq!(matches!(found, Zval::Long(1)), std::ffi::c_char::MIN == 0);
    }

    #[test]
    fn short_translations_and_word_spans_cover_every_boundary() {
        let _request = crate::RequestGuard::begin();
        let map = translation_table(b"a", b"z");
        for len in 0..=40 {
            let mut bytes = vec![b'!'; len];
            let unchanged = ZStr::from_slice(&bytes);
            assert!(ZStr::ptr_eq(
                &translate_mapped(&unchanged, &map),
                &unchanged
            ));
            for i in 0..len {
                bytes[i] = b'a';
                assert_eq!(byte_span(&bytes, b"!", 0, None, true), i);
                let out = translate_mapped(&ZStr::from_slice(&bytes), &map);
                bytes[i] = b'z';
                assert_eq!(out.as_bytes(), bytes);
                bytes[i] = b'!';
            }
            assert_eq!(byte_span(&bytes, b"!", 0, None, true), len);
        }
    }

    #[test]
    fn small_translation_maps_keep_miss_owners_and_match_longest_original_prefixes() {
        let _request = crate::RequestGuard::begin();
        let mut map = ZArray::new();
        let input = ZStr::from("abcaba");
        let miss = ZStr::from("....");
        for (key, replacement, expected) in [
            ("a", "ab", "abbcabbab"),
            ("ab", "Y", "YcYab"),
            ("abc", "Z", "ZYab"),
            ("aba", "", "Z"),
        ] {
            map.set(Key::from(key), Zval::str(replacement));
            let out = fast_strtr_map(&input, &map).unwrap();
            assert_eq!(out.as_zstr().unwrap().as_bytes(), expected.as_bytes());
            let out = fast_strtr_map(&miss, &map).unwrap();
            assert!(ZStr::ptr_eq(&miss, out.as_zstr().unwrap()));
        }
    }

    #[test]
    fn dense_translation_initials_skip_holes_and_preserve_binary_prefixes() {
        let _request = crate::RequestGuard::begin();
        let mut map = ZArray::new();
        map.set(Key::from("gone"), Zval::str("unused"));
        for (i, b) in [0, 64, 128, 255].into_iter().enumerate() {
            map.set(Key::Str(ZStr::from_slice(&[b])), Zval::str(i.to_string()));
        }
        map.remove(&Key::from("gone"));
        let check = |map: &ZArray, input: &[u8], expected: &[u8]| {
            let input = ZStr::from_slice(input);
            let result = fast_strtr_map(&input, map).unwrap();
            let out = result.as_zstr().unwrap();
            assert_eq!(out.as_bytes(), expected);
            if input.as_bytes() == expected {
                assert!(ZStr::ptr_eq(&input, out));
            }
        };
        check(&map, b"abc", b"abc");
        check(&map, b"a\xffb", b"a3b");
        check(&map, b"\x80@\0\xff", b"2103");
        map.set(Key::from("@xy"), Zval::str("long"));
        map.set(Key::from("@x"), Zval::str("short"));
        check(&map, b"z@xyz", b"zlongz");
        check(&map, b"z@xz", b"zshortz");
        check(&map, b"@xy@x\xff", b"longshort3");
        map.remove(&Key::from("@"));
        check(&map, b"z@zz", b"z@zz");
        map.set(Key::from(""), Zval::str("ignored"));
        assert!(fast_strtr_map(&ZStr::from("abc"), &map).is_none());
    }

    #[test]
    fn exact_translation_widths_keep_duplicate_order_and_binary_values() {
        let _request = crate::RequestGuard::begin();
        let map = translation_table(b"x\0x", b"y\xffz");
        for len in [8, 16, 32] {
            let mut input = vec![0; len];
            input[0] = b'x';
            input[len - 1] = b'x';
            let out = translate_mapped(&ZStr::from_slice(&input), &map);
            assert_eq!(out[0], b'z');
            assert_eq!(out[len - 1], b'z');
            assert!(out[1..len - 1].iter().all(|&b| b == 255));
        }
    }

    #[test]
    fn array_translation_warns_for_empty_keys_only_on_nonempty_input() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        vm.capture_output();
        let status = vm.run_direct(
            r#"
            set_error_handler(function ($level, $msg) { echo $msg, '/'; });
            echo strtr('ab', ['' => 'unused']), '/';
            echo strtr('ab', ['a' => 'x', '' => 'unused', 'ab' => 'y']), '/';
            echo strtr('', ['' => 'unused']), '/';
            echo strtr('a-12b', [-12 => 'X']);
        "#,
        );
        assert_eq!(status, 0);
        assert_eq!(
            vm.take_output(),
            b"strtr(): Ignoring replacement of empty string/ab/\
              strtr(): Ignoring replacement of empty string/y//aXb"
        );
    }

    #[test]
    fn single_rule_translation_skips_holes_and_rejects_empty_keys() {
        let _request = crate::RequestGuard::begin();
        let mut map = ZArray::new();
        map.set(Key::from("gone"), Zval::Null);
        map.set(Key::from("ab"), Zval::str("XYZ"));
        map.remove(&Key::from("gone"));
        let input = ZStr::from("aaabab");
        let result = fast_strtr_map(&input, &map).unwrap();
        assert_eq!(result.as_zstr().unwrap().as_bytes(), b"aaXYZXYZ");
        let mut map = ZArray::new();
        map.set(Key::from(""), Zval::str("ignored"));
        assert!(fast_strtr_map(&input, &map).is_none());
        let mut hits = 2;
        let out = replace_bounded(b"\0a\0", b"\0", b"x", 0, 3, &mut hits).unwrap();
        assert_eq!((out.as_bytes(), hits), (b"xax".as_slice(), 4));
    }

    #[test]
    fn substr_clamps_relative_to_the_remaining_binary_input() {
        let _request = crate::RequestGuard::begin();
        let input = ZStr::from_slice(b"a\0\xffcd");
        for (start, length, expected) in [
            (0, Some(i64::MAX), &input[..]),
            (i64::MIN, None, &input[..]),
            (1, None, &input[1..]),
            (-1, None, &input[4..]),
            (5, None, &[]),
            (1, Some(i64::MAX), &input[1..]),
            (2, Some(1), &input[2..3]),
            (1, Some(-2), &input[1..3]),
            (-3, Some(-1), &input[2..4]),
            (4, Some(i64::MIN), &[]),
            (5, Some(0), &[]),
            (i64::MAX, None, &[]),
        ] {
            let result = substr_value(&input, start, length);
            let text = result.as_zstr().unwrap();
            assert_eq!(text.as_bytes(), expected);
            assert_eq!(ZStr::ptr_eq(text, &input), expected.len() == input.len());
            assert_eq!(text.is_interned(), expected.len() < 2);
        }
    }

    #[test]
    fn multi_byte_replacements_handle_false_prefixes_and_whole_strings() {
        let _request = crate::RequestGuard::begin();
        for (needle, replacement, text) in [
            ("abcdefghij", "0123456789", "abc-abcdefghij-abc"),
            ("abcdefghij", "x", "aabcdabcdefghijabcdefghij"),
            ("abcdefghij", "x", "abcdefghik"),
            ("abcdefghij", "x", "abcdefghij"),
            ("aa", "ab", "aaaaa"),
            ("a\0", "xb", "aa\0a\0"),
        ] {
            let input = ZStr::from(text);
            let result =
                fast_str_replace(&ZStr::from(needle), &ZStr::from(replacement), &input).unwrap();
            let output = result.as_zstr().unwrap();
            assert_eq!(
                output.as_bytes(),
                text.replace(needle, replacement).as_bytes()
            );
            assert_eq!(ZStr::ptr_eq(output, &input), !text.contains(needle));
            assert_eq!(
                output.is_interned(),
                text == needle && replacement.len() == 1
            );
        }
    }

    #[test]
    fn bounded_replacements_reuse_misses_and_expand_non_overlapping_hits() {
        let _request = crate::RequestGuard::begin();
        for (text, search, replacement) in [
            ("abc", "x", "long"),
            ("abc", "x", "y"),
            ("abc", "a", "a"),
            ("abc", "c", "d"),
            ("a\0b\0", "\0", "x"),
            ("ababa", "ac", "long"),
            ("aabacaba", "aba", "ababa"),
            ("prefix<&<", "<", "&lt;"),
            ("ab\0ab\0", "ab\0", "ab\0cd"),
            ("xxxxxxxxxxxyyyyyyyyyyx", "xxxxxxxxxy", ""),
        ] {
            let input = ZStr::from(text);
            let result =
                fast_str_replace(&ZStr::from(search), &ZStr::from(replacement), &input).unwrap();
            let output = result.as_zstr().unwrap();
            assert_eq!(
                output.as_bytes(),
                text.replace(search, replacement).as_bytes()
            );
            assert_eq!(ZStr::ptr_eq(&input, output), !text.contains(search));
        }
        let input = ZStr::from_slice(&[b'a'; 32769]);
        let result = fast_str_replace(&ZStr::from("a"), &ZStr::from("ab"), &input).unwrap();
        assert_eq!(result.as_zstr().unwrap().as_bytes(), b"ab".repeat(32769));
    }

    #[test]
    fn cache_keys_compare_every_byte_at_block_boundaries() {
        let original = [b'a'; 128];
        for len in 0..=original.len() {
            let mut other = original;
            assert!(cached_bytes_equal(&original[..len], &other[..len]));
            for i in 0..len {
                other[i] = 0xff;
                assert!(!cached_bytes_equal(&original[..len], &other[..len]));
                other[i] = b'a';
            }
        }
    }

    #[test]
    fn short_translation_masks_ignore_unpaired_bytes_and_use_the_last_rule() {
        let _request = crate::RequestGuard::begin();
        let input = ZStr::from("a\0a");
        for (from, to) in [(b"bca".as_slice(), b"XY".as_slice()), (b"bcda", b"XYZ")] {
            let output = translate_string(&input, from, to);
            assert!(ZStr::ptr_eq(output.as_zstr().unwrap(), &input));
        }
        let output = translate_string(&input, b"a\0a", b"XYZ");
        assert_eq!(output.as_zstr().unwrap().as_bytes(), b"ZYZ");
    }

    #[test]
    fn trim_edges_keep_binary_masks_and_ranges_distinct() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        let input = ZStr::from("//abc//");
        for (handler, expected) in [
            (trim as BuiltinFn, "abc"),
            (ltrim as BuiltinFn, "abc//"),
            (rtrim as BuiltinFn, "//abc"),
        ] {
            let mut args = CallArgs::from([Zval::Str(input.clone()), Zval::str("/")]);
            let result = handler(&mut vm, &mut args);
            assert_eq!(result.as_zstr().unwrap().as_bytes(), expected.as_bytes());
            let mut args = CallArgs::from([Zval::Str(input.clone()), Zval::str(".")]);
            let result = handler(&mut vm, &mut args);
            assert!(ZStr::ptr_eq(result.as_zstr().unwrap(), &input));
        }
        for (bytes, mask, expected) in [
            (b"\0x\0".as_slice(), b"\0".as_slice(), b"x".as_slice()),
            (b"\xff.x.\xff", b".\xff", b"x"),
            (b"cabxcc", b"abc", b"x"),
            (b"dbaxc", b"abcd", b"x"),
            (b"c1az", b"a..z", b"1"),
            (b"aa", b"a", b""),
        ] {
            let mut args = CallArgs::from([
                Zval::Str(ZStr::from_slice(bytes)),
                Zval::Str(ZStr::from_slice(mask)),
            ]);
            assert_eq!(
                trim(&mut vm, &mut args).as_zstr().unwrap().as_bytes(),
                expected
            );
        }
    }

    #[test]
    fn substring_replacement_clamps_both_ends_and_keeps_binary_bytes() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        for (start, length, expected) in [
            (2, 1, "ab\0!de"),
            (-3, -1, "ab\0!e"),
            (i64::MIN, i64::MAX, "\0!"),
            (i64::MAX, 1, "abcde\0!"),
            (1, i64::MIN, "a\0!bcde"),
        ] {
            let values = [
                Zval::str("abcde"),
                Zval::str("\0!"),
                Zval::Long(start),
                Zval::Long(length),
            ];
            let fast = fast_string_query(b"substr_replace", &values).unwrap();
            let framed = substr_replace(&mut vm, &mut CallArgs::from(values));
            for result in [fast, framed] {
                assert_eq!(result.as_zstr().unwrap().as_bytes(), expected.as_bytes());
            }
        }
        let input = [b'a'; 160];
        let result = replace_substring(&input, b"!", 80, Some(0));
        assert_eq!(
            result.as_zstr().unwrap().as_bytes(),
            [&input[..80], b"!", &input[80..]].concat()
        );
    }

    #[test]
    fn equal_width_replacements_read_only_original_spans() {
        let _request = crate::RequestGuard::begin();
        let mut count = 0;
        let result = replace_bounded(b"aaaaa-aa", b"aa", b"ba", 0, 8, &mut count).unwrap();
        assert_eq!(result.as_bytes(), b"babaa-ba");
        assert_eq!(count, 3);
    }

    #[test]
    fn path_component_stops_at_the_first_delimiter() {
        let _request = crate::RequestGuard::begin();
        for (url, expected) in [
            ("https://example.org/a\tb?q#f", Some("/a_b")),
            ("//host?x/y#z", None),
            ("scheme:#part", None),
            ("", Some("")),
            ("/a#b?c", Some("/a")),
        ] {
            let value = parse_url_value(url.as_bytes(), 5).unwrap();
            match expected {
                Some(path) => assert_eq!(value.as_zstr().unwrap().as_bytes(), path.as_bytes()),
                None => assert!(value.is_null()),
            }
        }
        assert!(matches!(
            parse_url_value(b"http://host:99999/p", 5),
            Some(Zval::Bool(false))
        ));
    }
}
