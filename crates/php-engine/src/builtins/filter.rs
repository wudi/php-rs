//! ext/filter: `filter.c`, `logical_filters.c`, `sanitizing_filters.c`,
//! `callback_filter.c`.
//!
//! `php_filter_call`/`php_zval_filter` are ported as `filter_call`/`zval_filter`;
//! the per-filter bodies keep the C names so the two can be diffed side by side.

use crate::args::Arguments as CallArgs;
use crate::array::ArrayHandle;

use super::{arg, has_arg};
use crate::array::{Key, ZArray};
use crate::vm::Vm;
use crate::vm::ops::{Num, NumInfo, is_numeric_str, to_double, to_long, truthy};
use crate::zval::{ZStr, Zval};

// ---- filter ids and flags (filter_private.h) -----------------------------------------------

const REQUIRE_ARRAY: i64 = 0x1000000;
const REQUIRE_SCALAR: i64 = 0x2000000;
const FORCE_ARRAY: i64 = 0x4000000;
const NULL_ON_FAILURE: i64 = 0x8000000;
const THROW_ON_FAILURE: i64 = 0x10000000;

const ALLOW_OCTAL: i64 = 0x0001;
const ALLOW_HEX: i64 = 0x0002;
const STRIP_LOW: i64 = 0x0004;
const STRIP_HIGH: i64 = 0x0008;
const ENCODE_LOW: i64 = 0x0010;
const ENCODE_HIGH: i64 = 0x0020;
const ENCODE_AMP: i64 = 0x0040;
const NO_ENCODE_QUOTES: i64 = 0x0080;
const EMPTY_STRING_NULL: i64 = 0x0100;
const STRIP_BACKTICK: i64 = 0x0200;
const ALLOW_FRACTION: i64 = 0x1000;
const ALLOW_THOUSAND: i64 = 0x2000;
const ALLOW_SCIENTIFIC: i64 = 0x4000;
const PATH_REQUIRED: i64 = 0x040000;
const QUERY_REQUIRED: i64 = 0x080000;
const HOSTNAME: i64 = 0x100000;
const IPV4: i64 = 0x00100000;
const IPV6: i64 = 0x00200000;
const NO_RES_RANGE: i64 = 0x00400000;
const NO_PRIV_RANGE: i64 = 0x00800000;
const GLOBAL_RANGE: i64 = 0x20000000;
const EMAIL_UNICODE: i64 = 0x100000;

const VALIDATE_ALL: i64 = 0x0100;
const VALIDATE_INT: i64 = 0x0101;
const VALIDATE_BOOL: i64 = 0x0102;
const VALIDATE_FLOAT: i64 = 0x0103;
const VALIDATE_REGEXP: i64 = 0x0110;
const VALIDATE_URL: i64 = 0x0111;
const VALIDATE_EMAIL: i64 = 0x0112;
const VALIDATE_IP: i64 = 0x0113;
const VALIDATE_MAC: i64 = 0x0114;
const VALIDATE_DOMAIN: i64 = 0x0115;
const VALIDATE_LAST: i64 = 0x0115;

const SANITIZE_ALL: i64 = 0x0200;
const SANITIZE_STRING: i64 = 0x0201;
const SANITIZE_ENCODED: i64 = 0x0202;
const SANITIZE_SPECIAL_CHARS: i64 = 0x0203;
const FILTER_DEFAULT: i64 = 0x0204;
const SANITIZE_EMAIL: i64 = 0x0205;
const SANITIZE_URL: i64 = 0x0206;
const SANITIZE_NUMBER_INT: i64 = 0x0207;
const SANITIZE_NUMBER_FLOAT: i64 = 0x0208;
const SANITIZE_FULL_SPECIAL_CHARS: i64 = 0x020a;
const SANITIZE_ADD_SLASHES: i64 = 0x020b;
const SANITIZE_LAST: i64 = 0x020b;
const CALLBACK: i64 = 0x0400;

const INPUT_POST: i64 = 0;
const INPUT_GET: i64 = 1;
const INPUT_COOKIE: i64 = 2;
const INPUT_ENV: i64 = 4;
const INPUT_SERVER: i64 = 5;

#[derive(Clone, Copy)]
pub(crate) enum FormSource {
    Post = INPUT_POST as isize,
    Get = INPUT_GET as isize,
    Cookie = INPUT_COOKIE as isize,
}

/// `PHP_FILTER_ID_EXISTS`
fn id_exists(id: i64) -> bool {
    (SANITIZE_ALL..=SANITIZE_LAST).contains(&id)
        || (VALIDATE_ALL..=VALIDATE_LAST).contains(&id)
        || id == CALLBACK
}

/// `filter_list` (filter.c:42), in table order.
pub(crate) const FILTER_LIST: &[(&str, i64)] = &[
    ("int", VALIDATE_INT),
    ("boolean", VALIDATE_BOOL),
    ("float", VALIDATE_FLOAT),
    ("validate_regexp", VALIDATE_REGEXP),
    ("validate_domain", VALIDATE_DOMAIN),
    ("validate_url", VALIDATE_URL),
    ("validate_email", VALIDATE_EMAIL),
    ("validate_ip", VALIDATE_IP),
    ("validate_mac", VALIDATE_MAC),
    ("string", SANITIZE_STRING),
    ("stripped", SANITIZE_STRING),
    ("encoded", SANITIZE_ENCODED),
    ("special_chars", SANITIZE_SPECIAL_CHARS),
    ("full_special_chars", SANITIZE_FULL_SPECIAL_CHARS),
    ("unsafe_raw", FILTER_DEFAULT),
    ("email", SANITIZE_EMAIL),
    ("url", SANITIZE_URL),
    ("number_int", SANITIZE_NUMBER_INT),
    ("number_float", SANITIZE_NUMBER_FLOAT),
    ("add_slashes", SANITIZE_ADD_SLASHES),
    ("callback", CALLBACK),
];

/// The name `php_find_filter` resolves `id` to, for the THROW_ON_FAILURE text.
fn filter_name(id: i64) -> &'static str {
    FILTER_LIST
        .iter()
        .find(|(_, i)| *i == id)
        .unwrap_or(&FILTER_LIST[14])
        .0
}

/// A filter handler's verdict: `Err` is C `FAILURE`, i.e. "did not validate".
/// The handler has already rewritten `value` per the flags.
type FilterResult = Result<(), ()>;

/// `PHP_INPUT_FILTER_PARAM_DECL`'s `flags` and `option_array`. Every caller in
/// filter.c passes `charset = NULL`.
struct Ctx {
    flags: i64,
    options: Option<ZArray>,
}

/// `FETCH_LONG_OPTION`
fn opt_long(o: &Option<ZArray>, name: &[u8]) -> Option<i64> {
    o.as_ref().and_then(|a| a.query_str(name, to_long))
}

/// `FETCH_DOUBLE_OPTION`
fn opt_double(o: &Option<ZArray>, name: &[u8]) -> Option<f64> {
    o.as_ref().and_then(|a| a.query_str(name, to_double))
}

/// `FETCH_STRING_OPTION`/`FETCH_STR_OPTION`: a non-string entry is not set.
fn opt_str(o: &Option<ZArray>, name: &[u8]) -> Option<ZStr> {
    match o.as_ref().and_then(|a| a.get_str(name)).map(|v| v.deref()) {
        Some(Zval::Str(s)) => Some(s),
        _ => None,
    }
}

/// `PHP_FILTER_TRIM_DEFAULT_EX`: strip " \t\r\v\n" from both ends.
fn trim_default(s: &[u8]) -> &[u8] {
    let is = |c: u8| matches!(c, b' ' | b'\t' | b'\r' | 0x0b | b'\n');
    let start = s.iter().position(|&c| !is(c)).unwrap_or(s.len());
    let end = s.iter().rposition(|&c| !is(c)).map_or(start, |e| e + 1);
    &s[start..end]
}

/// `RETURN_VALIDATION_FAILED`
fn validation_failed(vm: &Vm, ctx: &Ctx, value: &mut Zval) -> FilterResult {
    // a pending ValueError wins: the C returns SUCCESS and the zval is discarded
    if vm.exception.is_some() {
        return Ok(());
    }
    *value = if ctx.flags & (THROW_ON_FAILURE | NULL_ON_FAILURE) != 0 {
        Zval::Null
    } else {
        Zval::Bool(false)
    };
    Err(())
}

// ---- sanitizing_filters.c ------------------------------------------------------------------

/// `php_filter_encode_html`: the bytes selected by `enc` become `&#NN;`.
fn encode_html(value: &mut Zval, enc: &[bool; 256]) {
    let Zval::Str(s) = value else { return };
    if s.is_empty() {
        return;
    }
    if crate::mem::demand_string_bytes(s.len()) {
        return;
    }
    let mut out = Vec::with_capacity(s.len());
    let mut next_check = 65536usize;
    for &c in s.as_bytes() {
        if enc[c as usize] {
            out.extend_from_slice(b"&#");
            out.extend_from_slice(c.to_string().as_bytes());
            out.push(b';');
        } else {
            out.push(c);
        }
        if out.len() >= next_check {
            if crate::mem::demand_string_bytes(out.len()) {
                return;
            }
            next_check = out.len().saturating_add(65536);
        }
    }
    if crate::mem::demand_string_bytes(out.len()) {
        return;
    }
    *value = Zval::Str(ZStr::new(out));
}

const HEXCHARS: &[u8; 16] = b"0123456789ABCDEF";
const DEFAULT_URL_ENCODE: &[u8] =
    b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789-._";

/// `php_filter_encode_url`
fn encode_url(value: &mut Zval, keep_list: &[u8]) {
    let Zval::Str(s) = value else { return };
    let cap = s.len().saturating_mul(3);
    if crate::mem::demand_string_bytes(cap) {
        return;
    }
    let mut keep = [false; 256];
    for &c in keep_list {
        keep[c as usize] = true;
    }
    let mut out = Vec::with_capacity(cap);
    for &c in s.as_bytes() {
        if keep[c as usize] {
            out.push(c);
        } else {
            out.push(b'%');
            out.push(HEXCHARS[(c >> 4) as usize]);
            out.push(HEXCHARS[(c & 15) as usize]);
        }
    }
    *value = Zval::Str(ZStr::new(out));
}

/// `php_filter_strip`
fn strip(value: &mut Zval, flags: i64) {
    if flags & (STRIP_LOW | STRIP_HIGH | STRIP_BACKTICK) == 0 {
        return;
    }
    let Zval::Str(s) = value else { return };
    let out: Vec<u8> = s
        .as_bytes()
        .iter()
        .copied()
        .filter(|&c| {
            !((c >= 127 && flags & STRIP_HIGH != 0)
                || (c < 32 && flags & STRIP_LOW != 0)
                || (c == b'`' && flags & STRIP_BACKTICK != 0))
        })
        .collect();
    *value = Zval::Str(ZStr::new(out));
}

/// `filter_map_apply`: keep only the bytes in `allowed`.
fn map_apply(value: &mut Zval, allowed: &[u8]) {
    let Zval::Str(s) = value else { return };
    let mut keep = [false; 256];
    for &c in allowed {
        keep[c as usize] = true;
    }
    let out: Vec<u8> = s
        .as_bytes()
        .iter()
        .copied()
        .filter(|&c| keep[c as usize])
        .collect();
    *value = Zval::Str(ZStr::new(out));
}

const LOWALPHA: &[u8] = b"abcdefghijklmnopqrstuvwxyz";
const HIALPHA: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ";
const DIGIT: &[u8] = b"0123456789";

fn php_filter_string(_vm: &mut Vm, ctx: &Ctx, value: &mut Zval) -> FilterResult {
    strip(value, ctx.flags);
    let mut enc = [false; 256];
    if ctx.flags & NO_ENCODE_QUOTES == 0 {
        enc[b'\'' as usize] = true;
        enc[b'"' as usize] = true;
    }
    if ctx.flags & ENCODE_AMP != 0 {
        enc[b'&' as usize] = true;
    }
    if ctx.flags & ENCODE_LOW != 0 {
        enc[..32].fill(true);
    }
    if ctx.flags & ENCODE_HIGH != 0 {
        enc[127..].fill(true);
    }
    encode_html(value, &enc);
    // strip tags, which implicitly also removes NUL bytes
    let Zval::Str(s) = value else {
        return Ok(());
    };
    let new = super::string::strip_tags_ex(s.as_bytes(), None, true);
    *value = if new.is_empty() && ctx.flags & EMPTY_STRING_NULL != 0 {
        Zval::Null
    } else {
        Zval::Str(ZStr::new(new))
    };
    Ok(())
}

fn php_filter_encoded(_vm: &mut Vm, ctx: &Ctx, value: &mut Zval) -> FilterResult {
    strip(value, ctx.flags);
    encode_url(value, DEFAULT_URL_ENCODE);
    Ok(())
}

fn php_filter_special_chars(_vm: &mut Vm, ctx: &Ctx, value: &mut Zval) -> FilterResult {
    strip(value, ctx.flags);
    let mut enc = [false; 256];
    // encodes ' " < > & and \0 to numerical entities; low bytes are always
    // encoded, strip_low or not
    enc[..32].fill(true);
    enc[b'\'' as usize] = true;
    enc[b'"' as usize] = true;
    enc[b'<' as usize] = true;
    enc[b'>' as usize] = true;
    enc[b'&' as usize] = true;
    if ctx.flags & ENCODE_HIGH != 0 {
        enc[127..].fill(true);
    }
    encode_html(value, &enc);
    Ok(())
}

fn php_filter_full_special_chars(vm: &mut Vm, ctx: &Ctx, value: &mut Zval) -> FilterResult {
    let quotes = if ctx.flags & NO_ENCODE_QUOTES == 0 {
        super::html::QUOTE_SINGLE | super::html::QUOTE_DOUBLE
    } else {
        0
    };
    let Zval::Str(s) = value else {
        return Ok(());
    };
    // php_escape_html_entities_ex(all=1, double_encode=0)
    let out = super::html::escape_entities_ex(vm, s.as_bytes(), true, quotes, false);
    if crate::mem::overflow_pending() {
        return Ok(());
    }
    *value = Zval::Str(ZStr::new(out));
    Ok(())
}

fn php_filter_unsafe_raw(_vm: &mut Vm, ctx: &Ctx, value: &mut Zval) -> FilterResult {
    let len = match value {
        Zval::Str(s) => s.len(),
        _ => 0,
    };
    if ctx.flags != 0 && len > 0 {
        strip(value, ctx.flags);
        let mut enc = [false; 256];
        if ctx.flags & ENCODE_AMP != 0 {
            enc[b'&' as usize] = true;
        }
        if ctx.flags & ENCODE_LOW != 0 {
            enc[..32].fill(true);
        }
        if ctx.flags & ENCODE_HIGH != 0 {
            enc[127..].fill(true);
        }
        encode_html(value, &enc);
    } else if ctx.flags & EMPTY_STRING_NULL != 0 && len == 0 {
        *value = Zval::Null;
    }
    Ok(())
}

fn php_filter_email(_vm: &mut Vm, _ctx: &Ctx, value: &mut Zval) -> FilterResult {
    // section 6 of rfc 822
    let mut allowed = Vec::from(LOWALPHA);
    allowed.extend_from_slice(HIALPHA);
    allowed.extend_from_slice(DIGIT);
    allowed.extend_from_slice(b"!#$%&'*+-=?^_`{|}~@.[]");
    map_apply(value, &allowed);
    Ok(())
}

fn php_filter_url(_vm: &mut Vm, _ctx: &Ctx, value: &mut Zval) -> FilterResult {
    // section 5 of rfc 1738: SAFE EXTRA NATIONAL PUNCTUATION RESERVED
    let mut allowed = Vec::from(LOWALPHA);
    allowed.extend_from_slice(HIALPHA);
    allowed.extend_from_slice(DIGIT);
    allowed.extend_from_slice(b"$-_.+");
    allowed.extend_from_slice(b"!*'(),");
    allowed.extend_from_slice(b"{}|\\^~[]`");
    allowed.extend_from_slice(b"<>#%\"");
    allowed.extend_from_slice(b";/?:@&=");
    map_apply(value, &allowed);
    Ok(())
}

fn php_filter_number_int(_vm: &mut Vm, _ctx: &Ctx, value: &mut Zval) -> FilterResult {
    let mut allowed = Vec::from(b"+-");
    allowed.extend_from_slice(DIGIT);
    map_apply(value, &allowed);
    Ok(())
}

fn php_filter_number_float(_vm: &mut Vm, ctx: &Ctx, value: &mut Zval) -> FilterResult {
    let mut allowed = Vec::from(b"+-");
    allowed.extend_from_slice(DIGIT);
    if ctx.flags & ALLOW_FRACTION != 0 {
        allowed.push(b'.');
    }
    if ctx.flags & ALLOW_THOUSAND != 0 {
        allowed.push(b',');
    }
    if ctx.flags & ALLOW_SCIENTIFIC != 0 {
        allowed.extend_from_slice(b"eE");
    }
    map_apply(value, &allowed);
    Ok(())
}

fn php_filter_add_slashes(_vm: &mut Vm, _ctx: &Ctx, value: &mut Zval) -> FilterResult {
    let Zval::Str(s) = value else {
        return Ok(());
    };
    *value = Zval::Str(ZStr::new(super::string::addslashes_str(s.as_bytes())));
    Ok(())
}

// ---- logical_filters.c ---------------------------------------------------------------------

/// `php_filter_parse_int`
fn parse_int(s: &[u8]) -> Option<i64> {
    let end = s.len();
    let mut i = 0;
    let mut is_negative = false;
    match s.first() {
        Some(b'-') => {
            is_negative = true;
            i += 1;
        }
        Some(b'+') => i += 1,
        _ => {}
    }
    if i < end && s[i] == b'0' && i + 1 == end {
        // special cases: +0 and -0
        return Some(0);
    }
    // must start with 1..9
    if i < end && (b'1'..=b'9').contains(&s[i]) {
        i += 1;
    } else {
        return None;
    }
    // MAX_LENGTH_OF_LONG - 1 == 19 on 64-bit
    if end - i > 19 {
        return None;
    }
    let mut v: i64 = (s[i - 1] - b'0') as i64 * if is_negative { -1 } else { 1 };
    while i < end {
        let c = s[i];
        if !c.is_ascii_digit() {
            return None;
        }
        let d = (c - b'0') as i64;
        i += 1;
        if !is_negative && v <= (i64::MAX - d) / 10 {
            v = v * 10 + d;
        } else if is_negative && v >= (i64::MIN + d) / 10 {
            v = v * 10 - d;
        } else {
            return None;
        }
    }
    Some(v)
}

/// `php_filter_parse_octal` / `php_filter_parse_hex`
fn parse_radix(s: &[u8], radix: u64) -> Option<i64> {
    let mut v: u64 = 0;
    for &c in s {
        let n = match c {
            b'0'..=b'9' => (c - b'0') as u64,
            b'a'..=b'f' => (c - b'a') as u64 + 10,
            b'A'..=b'F' => (c - b'A') as u64 + 10,
            _ => return None,
        };
        if n >= radix || v > u64::MAX / radix {
            return None;
        }
        v *= radix;
        if v > u64::MAX - n {
            return None;
        }
        v += n;
    }
    Some(v as i64)
}

fn php_filter_int(vm: &mut Vm, ctx: &Ctx, value: &mut Zval) -> FilterResult {
    let min_range = opt_long(&ctx.options, b"min_range");
    let max_range = opt_long(&ctx.options, b"max_range");
    let Zval::Str(sv) = value else {
        return Ok(());
    };
    if sv.is_empty() {
        return validation_failed(vm, ctx, value);
    }
    let p = trim_default(sv.as_bytes());
    if p.is_empty() {
        return validation_failed(vm, ctx, value);
    }
    let mut ctx_value: i64 = 0;
    let mut error = false;
    if p[0] == b'0' {
        let mut q = &p[1..];
        if ctx.flags & ALLOW_HEX != 0 && matches!(q.first(), Some(b'x' | b'X')) {
            q = &q[1..];
            if q.is_empty() {
                return validation_failed(vm, ctx, value);
            }
            match parse_radix(q, 16) {
                Some(v) => ctx_value = v,
                None => error = true,
            }
        } else if ctx.flags & ALLOW_OCTAL != 0 {
            // support explicit octal prefix notation
            if matches!(q.first(), Some(b'o' | b'O')) {
                q = &q[1..];
                if q.is_empty() {
                    return validation_failed(vm, ctx, value);
                }
            }
            match parse_radix(q, 8) {
                Some(v) => ctx_value = v,
                None => error = true,
            }
        } else if !q.is_empty() {
            error = true;
        }
    } else {
        match parse_int(p) {
            Some(v) => ctx_value = v,
            None => error = true,
        }
    }
    if error || min_range.is_some_and(|m| ctx_value < m) || max_range.is_some_and(|m| ctx_value > m)
    {
        return validation_failed(vm, ctx, value);
    }
    *value = Zval::Long(ctx_value);
    Ok(())
}

fn php_filter_boolean(vm: &mut Vm, ctx: &Ctx, value: &mut Zval) -> FilterResult {
    let Zval::Str(sv) = value else {
        return Ok(());
    };
    let s = trim_default(sv.as_bytes());
    let eq = |t: &[u8]| s.eq_ignore_ascii_case(t);
    // true for "1", "true", "on", "yes"; false for "0", "false", "off",
    // "no" and ""; failure otherwise
    let ret = match s.len() {
        0 => Some(false),
        1 if s[0] == b'1' => Some(true),
        1 if s[0] == b'0' => Some(false),
        2 if eq(b"on") => Some(true),
        2 if eq(b"no") => Some(false),
        3 if eq(b"yes") => Some(true),
        3 if eq(b"off") => Some(false),
        4 if eq(b"true") => Some(true),
        5 if eq(b"false") => Some(false),
        _ => None,
    };
    match ret {
        Some(b) => {
            *value = Zval::Bool(b);
            Ok(())
        }
        None => validation_failed(vm, ctx, value),
    }
}

fn php_filter_float(vm: &mut Vm, ctx: &Ctx, value: &mut Zval) -> FilterResult {
    let Zval::Str(sv) = value else {
        return Ok(());
    };
    let s = trim_default(sv.as_bytes());

    let mut dec_sep = b'.';
    if let Some(d) = opt_str(&ctx.options, b"decimal") {
        if d.len() != 1 {
            let f = vm.current_function_name();
            vm.value_error(format!(
                "{f}(): \"decimal\" option must be one character long"
            ));
            return validation_failed(vm, ctx, value);
        }
        dec_sep = d.as_bytes()[0];
    }
    let tsd_sep: ZStr = match opt_str(&ctx.options, b"thousand") {
        Some(t) if t.is_empty() => {
            let f = vm.current_function_name();
            vm.value_error(format!("{f}(): \"thousand\" option must not be empty"));
            return validation_failed(vm, ctx, value);
        }
        Some(t) => t,
        None => ZStr::from_slice(b"',."),
    };
    let min_range = opt_double(&ctx.options, b"min_range");
    let max_range = opt_double(&ctx.options, b"max_range");

    // Rebuild the number with '.' as the decimal point, rejecting a thousands
    // separator that is not exactly between digit groups.
    let mut num: Vec<u8> = Vec::with_capacity(s.len() + 1);
    let mut i = 0;
    if i < s.len() && (s[i] == b'+' || s[i] == b'-') {
        num.push(s[i]);
        i += 1;
    }
    let at = |k: usize| s.get(k).copied().unwrap_or(0);
    let mut first = true;
    loop {
        let mut n = 0;
        while i < s.len() && s[i].is_ascii_digit() {
            n += 1;
            num.push(s[i]);
            i += 1;
        }
        if i == s.len() || at(i) == dec_sep || at(i) == b'e' || at(i) == b'E' {
            if !first && n != 3 {
                return validation_failed(vm, ctx, value);
            }
            if at(i) == dec_sep {
                num.push(b'.');
                i += 1;
                while i < s.len() && s[i].is_ascii_digit() {
                    num.push(s[i]);
                    i += 1;
                }
            }
            if at(i) == b'e' || at(i) == b'E' {
                num.push(s[i]);
                i += 1;
                if i < s.len() && (s[i] == b'+' || s[i] == b'-') {
                    num.push(s[i]);
                    i += 1;
                }
                while i < s.len() && s[i].is_ascii_digit() {
                    num.push(s[i]);
                    i += 1;
                }
            }
            break;
        }
        if ctx.flags & ALLOW_THOUSAND != 0 && tsd_sep.as_bytes().contains(&at(i)) {
            if if first { !(1..=3).contains(&n) } else { n != 3 } {
                return validation_failed(vm, ctx, value);
            }
            first = false;
            i += 1;
        } else {
            return validation_failed(vm, ctx, value);
        }
    }
    if i != s.len() {
        return validation_failed(vm, ctx, value);
    }

    match is_numeric_str(&num, false) {
        Some(NumInfo {
            num: Num::Long(l), ..
        }) => {
            if min_range.is_some_and(|m| (l as f64) < m)
                || max_range.is_some_and(|m| (l as f64) > m)
            {
                return validation_failed(vm, ctx, value);
            }
            *value = Zval::Double(l as f64);
            Ok(())
        }
        Some(NumInfo {
            num: Num::Double(d),
            ..
        }) => {
            // a zero result carrying a non-zero digit is an underflow, and
            // non-finite values are rejected
            if (d == 0.0 && num.len() > 1 && num.iter().any(|c| matches!(c, b'1'..=b'9')))
                || !d.is_finite()
            {
                return validation_failed(vm, ctx, value);
            }
            if min_range.is_some_and(|m| d < m) || max_range.is_some_and(|m| d > m) {
                return validation_failed(vm, ctx, value);
            }
            *value = Zval::Double(d);
            Ok(())
        }
        None => validation_failed(vm, ctx, value),
    }
}

fn php_filter_validate_regexp(vm: &mut Vm, ctx: &Ctx, value: &mut Zval) -> FilterResult {
    let Some(regexp) = opt_str(&ctx.options, b"regexp") else {
        let f = vm.current_function_name();
        vm.value_error(format!("{f}(): \"regexp\" option is missing"));
        return validation_failed(vm, ctx, value);
    };
    let Some(re) = super::pcre::get_compiled(vm, regexp.as_bytes()) else {
        return validation_failed(vm, ctx, value);
    };
    let Zval::Str(s) = value else {
        return Ok(());
    };
    if super::pcre::regex_is_match(vm, &re, s) {
        Ok(())
    } else {
        validation_failed(vm, ctx, value)
    }
}

/// `php_filter_validate_domain_ex`
fn validate_domain_ex(domain: &[u8], flags: i64) -> bool {
    let hostname = flags & HOSTNAME != 0;
    let mut e = domain.len();
    // ignore trailing dot
    if e > 0 && domain[e - 1] == b'.' {
        e -= 1;
    }
    // the total length cannot exceed 253 characters (final dot not included)
    if e > 253 {
        return false;
    }
    let at = |k: usize| domain.get(k).copied().unwrap_or(0);
    // first char must be alphanumeric
    if at(0) == b'.' || (hostname && !at(0).is_ascii_alphanumeric()) {
        return false;
    }
    let mut i = 1u32;
    let mut s = 0usize;
    while s < e {
        if domain[s] == b'.' {
            // the first and the last character of a label must be alphanumeric
            if at(s + 1) == b'.'
                || (hostname
                    && (!at(s.wrapping_sub(1)).is_ascii_alphanumeric()
                        || !at(s + 1).is_ascii_alphanumeric()))
            {
                return false;
            }
            i = 1;
        } else {
            if i > 63
                || (hostname
                    && (domain[s] != b'-' || at(s + 1) == 0)
                    && !domain[s].is_ascii_alphanumeric())
            {
                return false;
            }
            i += 1;
        }
        s += 1;
    }
    true
}

fn php_filter_validate_domain(vm: &mut Vm, ctx: &Ctx, value: &mut Zval) -> FilterResult {
    let Zval::Str(s) = value else {
        return Ok(());
    };
    if validate_domain_ex(s.as_bytes(), ctx.flags) {
        Ok(())
    } else {
        validation_failed(vm, ctx, value)
    }
}

/// `is_userinfo_valid`
fn is_userinfo_valid(s: &[u8]) -> bool {
    const VALID: &[u8] = b"-._~!$&'()*+,;=:";
    let mut i = 0;
    while i < s.len() {
        let c = s[i];
        if c.is_ascii_alphabetic() || c.is_ascii_digit() || VALID.contains(&c) {
            i += 1;
        } else if c == b'%'
            && i + 2 < s.len()
            && s[i + 1].is_ascii_digit()
            && s[i + 2].is_ascii_hexdigit()
        {
            i += 3;
        } else {
            return false;
        }
    }
    true
}

/// `php_filter_is_valid_ipv6_hostname`
fn is_valid_ipv6_hostname(s: &[u8]) -> bool {
    s.first() == Some(&b'[') && s.last() == Some(&b']') && validate_ipv6(&s[1..s.len() - 1], None)
}

fn php_filter_validate_url(vm: &mut Vm, ctx: &Ctx, value: &mut Zval) -> FilterResult {
    let old_len = match value {
        Zval::Str(s) => s.len(),
        _ => return Ok(()),
    };
    // php_filter_validate_url first runs php_filter_url; a changed length means
    // characters the RFC forbids, which is a validation failure
    let _ = php_filter_url(vm, ctx, value);
    match value {
        Zval::Str(s) if s.len() == old_len => {}
        _ => return validation_failed(vm, ctx, value),
    }

    // the default parser is "parse_url"; an unknown class name has no parser
    let parser_is_parse_url = match opt_str(&ctx.options, b"uri_parser_class") {
        None => true,
        Some(name) => {
            let name = name.as_bytes();
            let known: [&[u8]; 3] = [b"parse_url", b"Uri\\Rfc3986\\Uri", b"Uri\\WhatWg\\Url"];
            if !known.contains(&name) {
                let f = vm.current_function_name();
                vm.value_error(format!(
                    "{f}(): \"uri_parser_class\" option has invalid value"
                ));
                return validation_failed(vm, ctx, value);
            }
            name == b"parse_url"
        }
    };

    let Zval::Str(s) = value else {
        return Ok(());
    };
    let Some(u) = super::string::url_parse(s.as_bytes()) else {
        return validation_failed(vm, ctx, value);
    };

    let ci_eq = |a: Option<&[u8]>, b: &[u8]| a.is_some_and(|v| v.eq_ignore_ascii_case(b));
    if ci_eq(u.scheme.as_deref(), b"http") || ci_eq(u.scheme.as_deref(), b"https") {
        let Some(host) = &u.host else {
            return validation_failed(vm, ctx, value);
        };
        if parser_is_parse_url
            && !is_valid_ipv6_hostname(host)
            && !validate_domain_ex(host, HOSTNAME)
        {
            return validation_failed(vm, ctx, value);
        }
    }

    let scheme = u.scheme.as_deref();
    let host_allowed_empty = scheme.is_some_and(|s| {
        s.eq_ignore_ascii_case(b"mailto")
            || s.eq_ignore_ascii_case(b"news")
            || s.eq_ignore_ascii_case(b"file")
    });
    if scheme.is_none()
        || (u.host.is_none() && !host_allowed_empty)
        || (ctx.flags & PATH_REQUIRED != 0 && u.path.is_none())
        || (ctx.flags & QUERY_REQUIRED != 0 && u.query.is_none())
    {
        return validation_failed(vm, ctx, value);
    }

    if parser_is_parse_url
        && (u.user.as_deref().is_some_and(|v| !is_userinfo_valid(v))
            || u.pass.as_deref().is_some_and(|v| !is_userinfo_valid(v)))
    {
        return validation_failed(vm, ctx, value);
    }
    Ok(())
}

/// The two email regexes from `php_filter_validate_email`, verbatim.
const EMAIL_RE_UNICODE: &str = "/^(?!(?:(?:\\x22?\\x5C[\\x00-\\x7E]\\x22?)|(?:\\x22?[^\\x5C\\x22]\\x22?)){255,})(?!(?:(?:\\x22?\\x5C[\\x00-\\x7E]\\x22?)|(?:\\x22?[^\\x5C\\x22]\\x22?)){65,}@)(?:(?:[\\x21\\x23-\\x27\\x2A\\x2B\\x2D\\x2F-\\x39\\x3D\\x3F\\x5E-\\x7E\\pL\\pN]+)|(?:\\x22(?:[\\x01-\\x08\\x0B\\x0C\\x0E-\\x1F\\x21\\x23-\\x5B\\x5D-\\x7F\\pL\\pN]|(?:\\x5C[\\x00-\\x7F]))*\\x22))(?:\\.(?:(?:[\\x21\\x23-\\x27\\x2A\\x2B\\x2D\\x2F-\\x39\\x3D\\x3F\\x5E-\\x7E\\pL\\pN]+)|(?:\\x22(?:[\\x01-\\x08\\x0B\\x0C\\x0E-\\x1F\\x21\\x23-\\x5B\\x5D-\\x7F\\pL\\pN]|(?:\\x5C[\\x00-\\x7F]))*\\x22)))*@(?:(?:(?!.*[^.]{64,})(?:(?:(?:xn--)?[a-z0-9]+(?:-+[a-z0-9]+)*\\.){1,126}){1,}(?:(?:[a-z][a-z0-9]*)|(?:(?:xn--)[a-z0-9]+))(?:-+[a-z0-9]+)*)|(?:\\[(?:(?:IPv6:(?:(?:[a-f0-9]{1,4}(?::[a-f0-9]{1,4}){7})|(?:(?!(?:.*[a-f0-9][:\\]]){7,})(?:[a-f0-9]{1,4}(?::[a-f0-9]{1,4}){0,5})?::(?:[a-f0-9]{1,4}(?::[a-f0-9]{1,4}){0,5})?)))|(?:(?:IPv6:(?:(?:[a-f0-9]{1,4}(?::[a-f0-9]{1,4}){5}:)|(?:(?!(?:.*[a-f0-9]:){5,})(?:[a-f0-9]{1,4}(?::[a-f0-9]{1,4}){0,3})?::(?:[a-f0-9]{1,4}(?::[a-f0-9]{1,4}){0,3}:)?)))?(?:(?:25[0-5])|(?:2[0-4][0-9])|(?:1[0-9]{2})|(?:[1-9]?[0-9]))(?:\\.(?:(?:25[0-5])|(?:2[0-4][0-9])|(?:1[0-9]{2})|(?:[1-9]?[0-9]))){3}))\\]))$/iDu";

const EMAIL_RE: &str = "/^(?!(?:(?:\\x22?\\x5C[\\x00-\\x7E]\\x22?)|(?:\\x22?[^\\x5C\\x22]\\x22?)){255,})(?!(?:(?:\\x22?\\x5C[\\x00-\\x7E]\\x22?)|(?:\\x22?[^\\x5C\\x22]\\x22?)){65,}@)(?:(?:[\\x21\\x23-\\x27\\x2A\\x2B\\x2D\\x2F-\\x39\\x3D\\x3F\\x5E-\\x7E]+)|(?:\\x22(?:[\\x01-\\x08\\x0B\\x0C\\x0E-\\x1F\\x21\\x23-\\x5B\\x5D-\\x7F]|(?:\\x5C[\\x00-\\x7F]))*\\x22))(?:\\.(?:(?:[\\x21\\x23-\\x27\\x2A\\x2B\\x2D\\x2F-\\x39\\x3D\\x3F\\x5E-\\x7E]+)|(?:\\x22(?:[\\x01-\\x08\\x0B\\x0C\\x0E-\\x1F\\x21\\x23-\\x5B\\x5D-\\x7F]|(?:\\x5C[\\x00-\\x7F]))*\\x22)))*@(?:(?:(?!.*[^.]{64,})(?:(?:(?:xn--)?[a-z0-9]+(?:-+[a-z0-9]+)*\\.){1,126}){1,}(?:(?:[a-z][a-z0-9]*)|(?:(?:xn--)[a-z0-9]+))(?:-+[a-z0-9]+)*)|(?:\\[(?:(?:IPv6:(?:(?:[a-f0-9]{1,4}(?::[a-f0-9]{1,4}){7})|(?:(?!(?:.*[a-f0-9][:\\]]){7,})(?:[a-f0-9]{1,4}(?::[a-f0-9]{1,4}){0,5})?::(?:[a-f0-9]{1,4}(?::[a-f0-9]{1,4}){0,5})?)))|(?:(?:IPv6:(?:(?:[a-f0-9]{1,4}(?::[a-f0-9]{1,4}){5}:)|(?:(?!(?:.*[a-f0-9]:){5,})(?:[a-f0-9]{1,4}(?::[a-f0-9]{1,4}){0,3})?::(?:[a-f0-9]{1,4}(?::[a-f0-9]{1,4}){0,3}:)?)))?(?:(?:25[0-5])|(?:2[0-4][0-9])|(?:1[0-9]{2})|(?:[1-9]?[0-9]))(?:\\.(?:(?:25[0-5])|(?:2[0-4][0-9])|(?:1[0-9]{2})|(?:[1-9]?[0-9]))){3}))\\]))$/iD";

fn php_filter_validate_email(vm: &mut Vm, ctx: &Ctx, value: &mut Zval) -> FilterResult {
    let Zval::Str(s) = value else {
        return Ok(());
    };
    // the maximum length of an e-mail address is 320 octets, per RFC 2821
    if s.len() > 320 {
        return validation_failed(vm, ctx, value);
    }
    let regex = if ctx.flags & EMAIL_UNICODE != 0 {
        EMAIL_RE_UNICODE
    } else {
        EMAIL_RE
    };
    let Some(re) = super::pcre::get_compiled(vm, regex.as_bytes()) else {
        return validation_failed(vm, ctx, value);
    };
    if super::pcre::regex_is_match(vm, &re, s) {
        Ok(())
    } else {
        validation_failed(vm, ctx, value)
    }
}

/// `_php_filter_validate_ipv4`
fn validate_ipv4(s: &[u8], mut ip: Option<&mut [i32]>) -> bool {
    let end = s.len();
    let mut i = 0usize;
    let mut n = 0usize;
    while i < end {
        if !s[i].is_ascii_digit() {
            return false;
        }
        let leading_zero = s[i] == b'0';
        let mut m = 1;
        let mut num = (s[i] - b'0') as i32;
        i += 1;
        while i < end && s[i].is_ascii_digit() {
            num = num * 10 + (s[i] - b'0') as i32;
            i += 1;
            m += 1;
            if num > 255 || m > 3 {
                return false;
            }
        }
        // don't allow a leading 0: that introduces octal numbers
        if leading_zero && (num != 0 || m > 1) {
            return false;
        }
        if let Some(o) = ip.as_deref_mut() {
            o[n] = num;
        }
        n += 1;
        if n == 4 {
            return i == end;
        } else if i >= end || s[i] != b'.' {
            return false;
        }
        i += 1;
    }
    false
}

/// `_php_filter_validate_ipv6`
fn validate_ipv6(s: &[u8], mut ip: Option<&mut [i32; 8]>) -> bool {
    if !s.contains(&b':') {
        return false;
    }
    let mut str_len = s.len();
    let mut ipv4 = false;
    let mut ip4elm = [0i32; 4];
    let mut blocks = 0usize;
    if let Some(mut start) = s.iter().position(|&c| c == b'.') {
        // the bundled IPv4 starts at the last ':' before the first dot
        while start > 0 && s[start - 1] != b':' {
            start -= 1;
        }
        if !validate_ipv4(&s[start..], Some(&mut ip4elm)) {
            return false;
        }
        ipv4 = true;
        str_len = start;
        if str_len < 2 {
            return false;
        }
        if s[start - 2] != b':' {
            // don't include the ':' before the ipv4 unless it is a "::"
            str_len -= 1;
        }
        blocks = 2;
    }

    let end = str_len;
    let mut i = 0usize;
    let mut compressed_pos: i64 = -1;
    while i < end {
        if s[i] == b':' {
            i += 1;
            if i >= end {
                // cannot end in ':' without a previous ':'
                return false;
            }
            if s[i] == b':' {
                if compressed_pos >= 0 {
                    return false;
                }
                if let Some(o) = ip.as_deref_mut()
                    && blocks < 8
                {
                    o[blocks] = -1;
                }
                compressed_pos = blocks as i64;
                blocks += 1;
                i += 1;
                if i == end {
                    if blocks > 8 {
                        return false;
                    }
                    return fixup_ipv6(ip, ipv4, &ip4elm, compressed_pos, blocks);
                }
            } else if i - 1 == 0 {
                // don't allow a leading ':' without another ':' following
                return false;
            }
        }
        let mut num: u32 = 0;
        let mut n = 0usize;
        while i < end {
            let v = match s[i] {
                b'0'..=b'9' => (s[i] - b'0') as u32,
                b'a'..=b'f' => (s[i] - b'a') as u32 + 10,
                b'A'..=b'F' => (s[i] - b'A') as u32 + 10,
                _ => break,
            };
            num = num.wrapping_mul(16).wrapping_add(v);
            n += 1;
            i += 1;
        }
        if let Some(o) = ip.as_deref_mut()
            && blocks < 8
        {
            o[blocks] = num as i32;
        }
        if !(1..=4).contains(&n) {
            return false;
        }
        blocks += 1;
        if blocks > 8 {
            return false;
        }
    }
    fixup_ipv6(ip, ipv4, &ip4elm, compressed_pos, blocks)
}

fn fixup_ipv6(
    ip: Option<&mut [i32; 8]>,
    ipv4: bool,
    ip4elm: &[i32; 4],
    compressed_pos: i64,
    blocks: usize,
) -> bool {
    if let Some(o) = ip {
        if ipv4 {
            for v in o.iter_mut().take(5) {
                *v = 0;
            }
            o[5] = 0xffff;
            o[6] = 256 * ip4elm[0] + ip4elm[1];
            o[7] = 256 * ip4elm[2] + ip4elm[3];
        } else if compressed_pos >= 0 && blocks <= 8 {
            let offset = (8 - blocks) as i64;
            let mut i = 7i64;
            while i > compressed_pos + offset {
                o[i as usize] = o[(i - offset) as usize];
                i -= 1;
            }
            let mut i = compressed_pos + offset;
            while i >= compressed_pos {
                o[i as usize] = 0;
                i -= 1;
            }
        }
    }
    (compressed_pos >= 0 && blocks <= 8) || blocks == 8
}

/// `ipv4_get_status_flags`: (handled, global, reserved, private)
fn ipv4_status(ip: &[i32; 8]) -> (bool, bool, bool, bool) {
    let (a, b, c) = (ip[0], ip[1], ip[2]);
    let (mut global, mut reserved, mut private) = (false, false, false);
    let handled = if a == 0 {
        reserved = true;
        true
    } else if a == 10 {
        private = true;
        true
    } else if a == 100 && (64..=127).contains(&b) {
        true
    } else if (a == 127) || (a == 169 && b == 254) {
        reserved = true;
        true
    } else if a == 172 && (16..=31).contains(&b) {
        private = true;
        true
    } else if (a == 192 && b == 0 && c == 0) || (a == 192 && b == 0 && c == 2) {
        true
    } else if a == 192 && b == 88 && c == 99 {
        global = true;
        true
    } else if a == 192 && b == 168 {
        private = true;
        true
    } else if (a == 198 && (18..=19).contains(&b))
        || (a == 198 && b == 51 && c == 100)
        || (a == 203 && b == 0 && c == 113)
    {
        true
    } else if a >= 240 {
        reserved = true;
        true
    } else {
        false
    };
    (handled, global, reserved, private)
}

/// `ipv6_get_status_flags`: (handled, global, reserved, private)
fn ipv6_status(ip: &[i32; 8]) -> (bool, bool, bool, bool) {
    let (mut global, mut reserved, mut private) = (false, false, false);
    let all = |vals: &[i32]| ip.iter().zip(vals).all(|(a, b)| a == b);
    let handled = if all(&[0, 0, 0, 0, 0, 0, 0, 0]) || all(&[0, 0, 0, 0, 0, 0, 0, 1]) {
        reserved = true;
        true
    } else if ip[0] == 0x0064 && ip[1] == 0xff9b {
        global = true;
        true
    } else if all(&[0, 0, 0, 0, 0, 0xffff, ip[6], ip[7]]) {
        reserved = true;
        true
    } else if (ip[0] == 0x0100 && ip[1] == 0 && ip[2] == 0 && ip[3] == 0)
        || (ip[0] == 0x2001 && ip[1] == 0x0000)
        || (ip[0] == 0x2001 && ip[1] <= 0x01ff)
        || (ip[0] == 0x2001 && ip[1] == 0x0002 && ip[2] == 0)
        || (ip[0] == 0x2001 && ip[1] == 0x0db8)
        || (ip[0] == 0x2001 && (0x0010..=0x001f).contains(&ip[1]))
        || (ip[0] == 0x2002)
    {
        true
    } else if (0xfc00..=0xfdff).contains(&ip[0]) {
        private = true;
        true
    } else if (0xfe80..=0xfebf).contains(&ip[0]) {
        reserved = true;
        true
    } else {
        false
    };
    (handled, global, reserved, private)
}

fn php_filter_validate_ip(vm: &mut Vm, ctx: &Ctx, value: &mut Zval) -> FilterResult {
    let Zval::Str(sv) = value else {
        return Ok(());
    };
    let s = sv.as_bytes();
    let is_v6 = s.contains(&b':');
    if !is_v6 && !s.contains(&b'.') {
        return validation_failed(vm, ctx, value);
    }
    // both flags set means either format is fine
    let both = ctx.flags & IPV4 != 0 && ctx.flags & IPV6 != 0;
    if !both && ctx.flags & IPV4 != 0 && is_v6 {
        return validation_failed(vm, ctx, value);
    }
    if !both && ctx.flags & IPV6 != 0 && !is_v6 {
        return validation_failed(vm, ctx, value);
    }

    let mut ip = [0i32; 8];
    let status = if is_v6 {
        if !validate_ipv6(s, Some(&mut ip)) {
            return validation_failed(vm, ctx, value);
        }
        ipv6_status(&ip)
    } else {
        if !validate_ipv4(s, Some(&mut ip)) {
            return validation_failed(vm, ctx, value);
        }
        ipv4_status(&ip)
    };
    let (handled, global, reserved, private) = status;
    if !handled {
        return Ok(()); // no special block
    }
    if ctx.flags & GLOBAL_RANGE != 0 && !global {
        return validation_failed(vm, ctx, value);
    }
    if ctx.flags & NO_PRIV_RANGE != 0 && private {
        return validation_failed(vm, ctx, value);
    }
    if ctx.flags & NO_RES_RANGE != 0 && reserved {
        return validation_failed(vm, ctx, value);
    }
    Ok(())
}

fn php_filter_validate_mac(vm: &mut Vm, ctx: &Ctx, value: &mut Zval) -> FilterResult {
    let Zval::Str(sv) = value else {
        return Ok(());
    };
    let input = sv.as_bytes();
    let exp_separator = opt_str(&ctx.options, b"separator");
    if let Some(ref sep) = exp_separator
        && sep.len() != 1
    {
        let f = vm.current_function_name();
        vm.value_error(format!(
            "{f}(): \"separator\" option must be one character long"
        ));
        return validation_failed(vm, ctx, value);
    }
    let (tokens, length, separator) = match input.len() {
        // EUI-64: four hexadecimal digits separated by dots
        14 => (3, 4, b'.'),
        // IEEE 802: six hexadecimal digits separated by hyphens or colons
        17 if input[2] == b'-' => (6, 2, b'-'),
        17 if input[2] == b':' => (6, 2, b':'),
        _ => return validation_failed(vm, ctx, value),
    };
    if exp_separator
        .as_ref()
        .is_some_and(|s| s.as_bytes()[0] != separator)
    {
        return validation_failed(vm, ctx, value);
    }
    for i in 0..tokens {
        let offset = i * (length + 1);
        if i < tokens - 1 && input[offset + length] != separator {
            return validation_failed(vm, ctx, value);
        }
        if parse_radix(&input[offset..offset + length], 16).is_none() {
            return validation_failed(vm, ctx, value);
        }
    }
    Ok(())
}

/// `php_filter_callback`
fn php_filter_callback(vm: &mut Vm, ctx: &Ctx, value: &mut Zval) -> FilterResult {
    let cb = ctx
        .options
        .as_ref()
        .and_then(|a| a.query_int(0, Zval::clone));
    if !cb.as_ref().is_some_and(|cb| vm.is_callable(cb, None)) {
        let f = vm.current_function_name();
        vm.type_error(format!("{f}(): Option must be a valid callback"));
        *value = Zval::Null;
        return Ok(());
    }
    let cb = cb.unwrap();
    let argv = std::mem::replace(value, Zval::Null);
    *value = vm.call_value(&cb, vec![argv]).unwrap_or(Zval::Null);
    Ok(())
}

// ---- filter.c ------------------------------------------------------------------------------

/// The per-filter dispatch, i.e. the `function` field of `filter_list[]`.
fn run_filter(vm: &mut Vm, id: i64, ctx: &Ctx, value: &mut Zval) -> FilterResult {
    match id {
        VALIDATE_INT => php_filter_int(vm, ctx, value),
        VALIDATE_BOOL => php_filter_boolean(vm, ctx, value),
        VALIDATE_FLOAT => php_filter_float(vm, ctx, value),
        VALIDATE_REGEXP => php_filter_validate_regexp(vm, ctx, value),
        VALIDATE_DOMAIN => php_filter_validate_domain(vm, ctx, value),
        VALIDATE_URL => php_filter_validate_url(vm, ctx, value),
        VALIDATE_EMAIL => php_filter_validate_email(vm, ctx, value),
        VALIDATE_IP => php_filter_validate_ip(vm, ctx, value),
        VALIDATE_MAC => php_filter_validate_mac(vm, ctx, value),
        SANITIZE_STRING => php_filter_string(vm, ctx, value),
        SANITIZE_ENCODED => php_filter_encoded(vm, ctx, value),
        SANITIZE_SPECIAL_CHARS => php_filter_special_chars(vm, ctx, value),
        SANITIZE_FULL_SPECIAL_CHARS => php_filter_full_special_chars(vm, ctx, value),
        SANITIZE_EMAIL => php_filter_email(vm, ctx, value),
        SANITIZE_URL => php_filter_url(vm, ctx, value),
        SANITIZE_NUMBER_INT => php_filter_number_int(vm, ctx, value),
        SANITIZE_NUMBER_FLOAT => php_filter_number_float(vm, ctx, value),
        SANITIZE_ADD_SLASHES => php_filter_add_slashes(vm, ctx, value),
        CALLBACK => php_filter_callback(vm, ctx, value),
        // FILTER_DEFAULT / FILTER_UNSAFE_RAW, and php_find_filter's fallback
        _ => php_filter_unsafe_raw(vm, ctx, value),
    }
}

/// `handle_default`: the `default` option replaces a failed scalar.
fn apply_default_option(value: &mut Zval, ctx: &Ctx) {
    let failed = if ctx.flags & NULL_ON_FAILURE != 0 {
        value.is_null()
    } else {
        matches!(value, Zval::Bool(false))
    };
    if failed && let Some(d) = ctx.options.as_ref().and_then(|a| a.get_str(b"default")) {
        *value = d.clone();
    }
}

/// `php_zval_filter`
fn zval_filter(vm: &mut Vm, value: &mut Zval, filter: i64, ctx: &Ctx) {
    // #49274: fail nicely for an object without __toString instead of a
    // recoverable fatal
    if let Zval::Obj(o) = value
        && o.ce().magic.tostring.is_none()
    {
        let class = o.class_name().to_string_lossy();
        if ctx.flags & THROW_ON_FAILURE != 0 {
            vm.throw_error(
                "Filter\\FilterFailedException",
                format!(
                    "filter validation failed: object of type {class} has no __toString() method"
                ),
            );
            *value = Zval::Null;
            return;
        }
        // #67167: doesn't return null on failure for objects
        *value = if ctx.flags & NULL_ON_FAILURE != 0 {
            Zval::Null
        } else {
            Zval::Bool(false)
        };
        apply_default_option(value, ctx);
        return;
    }

    // convert_to_string
    let Some(s) = vm.to_zstr(&value.deref()) else {
        *value = Zval::Null;
        return;
    };
    *value = Zval::Str(s);
    let copy_for_throwing = (ctx.flags & THROW_ON_FAILURE != 0).then(|| match value {
        Zval::Str(s) => s.clone(),
        _ => ZStr::empty(),
    });

    let result = run_filter(vm, filter, ctx, value);
    if let Some(copy) = copy_for_throwing
        && result.is_err()
    {
        vm.throw_error(
            "Filter\\FilterFailedException",
            format!(
                "filter validation failed: filter {} not satisfied by '{}'",
                filter_name(filter),
                copy.to_string_lossy()
            ),
        );
        return;
    }
    apply_default_option(value, ctx);
}

/// `php_zval_filter_recursive`
fn zval_filter_recursive(vm: &mut Vm, value: &mut Zval, filter: i64, ctx: &Ctx) {
    if vm.exception.is_some() || vm.stack_overflow() {
        return;
    }
    // ZVAL_DEREF: a reference element is followed and its target mutated, so
    // the variable the reference came from sees the filtered value
    if let Zval::Ref(r) = value {
        let mut v = r.get();
        zval_filter_recursive(vm, &mut v, filter, ctx);
        r.set(v);
        return;
    }
    if let Zval::Arr(a) = value {
        let arr = ArrayHandle::make_mut(a);
        arr.edit_private_values(|el| {
            if vm.exception.is_none() {
                zval_filter_recursive(vm, el, filter, ctx);
            }
            false
        });
        return;
    }
    zval_filter(vm, value, filter, ctx);
}

/// `php_filter_call`. `filter_args_ht` is the options array, `filter_args_long`
/// the scalar third argument; `-1` is "handler for array apply".
fn filter_call(
    vm: &mut Vm,
    filtered: &mut Zval,
    mut filter: i64,
    filter_args_ht: Option<&ZArray>,
    filter_args_long: i64,
    mut filter_flags: i64,
    options_arg_num: usize,
) {
    let mut options: Option<ZArray> = None;
    match filter_args_ht {
        None => {
            if filter != -1 {
                filter_flags = filter_args_long;
                if filter_flags & (REQUIRE_ARRAY | FORCE_ARRAY) == 0 {
                    filter_flags |= REQUIRE_SCALAR;
                }
            } else {
                filter = filter_args_long;
            }
        }
        Some(ht) => {
            if let Some(o) = ht.get_str(b"filter") {
                filter = to_long(&o);
            }
            if let Some(opt) = ht.query_str(b"options", Zval::deref) {
                if filter != CALLBACK {
                    if let Zval::Arr(a) = &opt {
                        options = Some((**a).clone());
                    }
                } else {
                    // FILTER_CALLBACK's options value is the callable itself
                    options = Some(ZArray::from_entries(vec![(Key::Int(0), opt)]));
                    filter_flags = 0;
                }
            }
            if let Some(o) = ht.get_str(b"flags") {
                filter_flags = to_long(&o);
                if filter_flags & (REQUIRE_ARRAY | FORCE_ARRAY) == 0 {
                    filter_flags |= REQUIRE_SCALAR;
                }
            }
        }
    }

    // cannot use both FILTER_NULL_ON_FAILURE and FILTER_THROW_ON_FAILURE
    if filter_flags & NULL_ON_FAILURE != 0 && filter_flags & THROW_ON_FAILURE != 0 {
        *filtered = Zval::Null;
        vm.arg_value_error(
            options_arg_num,
            "cannot use both FILTER_NULL_ON_FAILURE and FILTER_THROW_ON_FAILURE",
        );
        return;
    }

    let ctx = Ctx {
        flags: filter_flags,
        options,
    };

    if matches!(filtered, Zval::Arr(_)) {
        if filter_flags & REQUIRE_SCALAR != 0 {
            if filter_flags & THROW_ON_FAILURE != 0 {
                vm.throw_error(
                    "Filter\\FilterFailedException",
                    "filter validation failed: not a scalar value (got an array)",
                );
                *filtered = Zval::Null;
            } else {
                *filtered = if filter_flags & NULL_ON_FAILURE != 0 {
                    Zval::Null
                } else {
                    Zval::Bool(false)
                };
            }
            return;
        }
        zval_filter_recursive(vm, filtered, filter, &ctx);
        return;
    }
    if filter_flags & REQUIRE_ARRAY != 0 {
        if filter_flags & THROW_ON_FAILURE != 0 {
            let name = filtered.value_name();
            vm.throw_error(
                "Filter\\FilterFailedException",
                format!("filter validation failed: not an array (got {name})"),
            );
            *filtered = Zval::Null;
            return;
        }
        *filtered = if filter_flags & NULL_ON_FAILURE != 0 {
            Zval::Null
        } else {
            Zval::Bool(false)
        };
        return;
    }

    zval_filter(vm, filtered, filter, &ctx);
    // don't wrap in an array if we are throwing an exception
    if vm.exception.is_some() {
        return;
    }
    if filter_flags & FORCE_ARRAY != 0 {
        let tmp = std::mem::replace(filtered, Zval::Null);
        *filtered = Zval::arr(ZArray::from_list(vec![tmp]));
    }
}

/// `php_filter_array_handler`
fn filter_array_handler(
    vm: &mut Vm,
    input: &ZArray,
    op_ht: Option<&ZArray>,
    op_long: i64,
    add_empty: bool,
) -> Option<Zval> {
    let Some(op_ht) = op_ht else {
        let mut ret = Zval::arr(input.clone());
        filter_call(vm, &mut ret, -1, None, op_long, REQUIRE_ARRAY, 2);
        return Some(ret);
    };
    let mut out = ZArray::new();
    for (key, elm) in op_ht.iter() {
        let Key::Str(arg_key) = &*key else {
            vm.arg_type_error(2, "must contain only string keys");
            return None;
        };
        if arg_key.is_empty() {
            vm.arg_value_error(2, "cannot contain empty keys");
            return None;
        }
        let Some(tmp) = input.get_str(arg_key.as_bytes()) else {
            if add_empty {
                out.set(Key::Str(arg_key.clone()), Zval::Null);
            }
            continue;
        };
        let mut nval = crate::array::unref_copy(&tmp);
        let elm = elm.deref();
        let (ht, long) = match &elm {
            Zval::Arr(a) => (Some((**a).clone()), 0),
            other => {
                let id = to_long(other);
                if !id_exists(id) {
                    let f = vm.current_function_name();
                    vm.warn(format!("{f}(): Unknown filter with ID {id}"));
                }
                (None, id)
            }
        };
        filter_call(vm, &mut nval, -1, ht.as_ref(), long, REQUIRE_SCALAR, 2);
        if vm.exception.is_some() {
            return None;
        }
        out.set(Key::Str(arg_key.clone()), nval);
    }
    Some(Zval::arr(out))
}

// ---- the seven functions -------------------------------------------------------------------

/// Register a SAPI value in both the filter extension and the superglobal.
pub(crate) fn register_form_input(
    vm: &mut Vm,
    source: FormSource,
    target: &mut ZArray,
    name: &[u8],
    mut value: Zval,
) {
    if matches!(source, FormSource::Cookie) && target.contains_key(&Key::from_bytes(name)) {
        return;
    }
    if vm.extension_registry().builtin_enabled(b"filter") {
        let raw = vm.ext.filter_form_inputs[source as usize]
            .get_or_insert_with(|| ArrayHandle::new(ZArray::new()));
        super::string::register_variable(ArrayHandle::make_mut(raw), name, &value, 0);
        let filter = default_filter(vm);
        if filter != FILTER_DEFAULT && matches!(&value, Zval::Str(s) if !s.is_empty()) {
            let ctx = Ctx {
                flags: default_filter_flags(vm),
                options: None,
            };
            zval_filter(vm, &mut value, filter, &ctx);
        }
    }
    super::string::register_variable(target, name, &value, 0);
}

/// `php_filter_get_storage`.
fn get_storage(vm: &mut Vm, arg: i64) -> Result<Option<Zval>, ()> {
    let slot: &[u8] = match arg {
        INPUT_GET | INPUT_POST | INPUT_COOKIE => {
            return Ok(vm.ext.filter_form_inputs[arg as usize]
                .clone()
                .map(Zval::Arr));
        }
        INPUT_SERVER => b"_SERVER",
        INPUT_ENV => b"_ENV",
        _ => {
            vm.arg_value_error(1, "must be an INPUT_* constant");
            return Err(());
        }
    };
    // zend_is_auto_global: $_ENV is created at its first reference
    vm.activate_auto_global(slot);
    vm.create_jit_globals();
    Ok(match vm.var_get(0, slot) {
        Some(v @ Zval::Arr(_)) => Some(v),
        // storage not initialized
        _ => None,
    })
}

fn filter_has_var(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let input_type = to_long(&arg(a, 0));
    let var = vm.zval_to_bytes_silent(&arg(a, 1));
    match get_storage(vm, input_type) {
        Ok(Some(Zval::Arr(s))) => Zval::Bool(s.get_str(&var).is_some()),
        Ok(_) => Zval::Bool(false),
        Err(()) => Zval::Null,
    }
}

fn filter_input(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let fetch_from = to_long(&arg(a, 0));
    let var = vm.zval_to_bytes_silent(&arg(a, 1));
    let filter = if has_arg(a, 2) {
        to_long(&arg(a, 2))
    } else {
        FILTER_DEFAULT
    };
    let (filter_args_ht, filter_args_long) = match arg(a, 3).deref() {
        Zval::Arr(arr) => (Some((*arr).clone()), 0),
        v => (None, to_long(&v)),
    };

    if !id_exists(filter) {
        let f = vm.current_function_name();
        vm.warn(format!("{f}(): Unknown filter with ID {filter}"));
        return Zval::Bool(false);
    }
    let input = match get_storage(vm, fetch_from) {
        Ok(s) => s,
        Err(()) => return Zval::Null,
    };
    let found = match &input {
        Some(Zval::Arr(s)) => s.query_str(&var, Zval::clone),
        _ => None,
    };
    let Some(tmp) = found else {
        let filter_flags = match &filter_args_ht {
            None => filter_args_long,
            Some(ht) => ht.query_str(b"flags", to_long).unwrap_or(0),
        };
        if filter_flags & NULL_ON_FAILURE != 0 && filter_flags & THROW_ON_FAILURE != 0 {
            vm.arg_value_error(
                4,
                "cannot use both FILTER_NULL_ON_FAILURE and FILTER_THROW_ON_FAILURE",
            );
            return Zval::Null;
        }
        if filter_flags & THROW_ON_FAILURE != 0 {
            vm.throw_error(
                "Filter\\FilterFailedException",
                format!("input value '{}' not found", String::from_utf8_lossy(&var)),
            );
            return Zval::Null;
        }
        // FILTER_THROW_ON_FAILURE overrides defaults, so it is checked first
        if let Some(ht) = &filter_args_ht
            && let Some(Zval::Arr(opt)) = ht.query_str(b"options", Zval::deref)
            && let Some(def) = opt.get_str(b"default")
        {
            return def.clone();
        }
        // the flag inverts the usual return values of the function
        return if filter_flags & NULL_ON_FAILURE != 0 {
            Zval::Bool(false)
        } else {
            Zval::Null
        };
    };
    let mut ret = tmp;
    filter_call(
        vm,
        &mut ret,
        filter,
        filter_args_ht.as_ref(),
        filter_args_long,
        REQUIRE_SCALAR,
        4,
    );
    ret
}

fn filter_var(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let filter = if has_arg(a, 1) {
        to_long(&arg(a, 1))
    } else {
        FILTER_DEFAULT
    };
    let (filter_args_ht, filter_args_long) = match arg(a, 2).deref() {
        Zval::Arr(arr) => (Some((*arr).clone()), 0),
        v => (None, to_long(&v)),
    };
    if !id_exists(filter) {
        let f = vm.current_function_name();
        vm.warn(format!("{f}(): Unknown filter with ID {filter}"));
        return Zval::Bool(false);
    }
    let mut ret = arg(a, 0);
    filter_call(
        vm,
        &mut ret,
        filter,
        filter_args_ht.as_ref(),
        filter_args_long,
        REQUIRE_SCALAR,
        3,
    );
    ret
}

fn filter_input_array(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let fetch_from = to_long(&arg(a, 0));
    let (op_ht, op_long) = if !has_arg(a, 1) {
        (None, FILTER_DEFAULT)
    } else {
        match arg(a, 1).deref() {
            Zval::Arr(arr) => (Some((*arr).clone()), 0),
            v => (None, to_long(&v)),
        }
    };
    let add_empty = !has_arg(a, 2) || truthy(&arg(a, 2));

    if op_ht.is_none() && !id_exists(op_long) {
        let f = vm.current_function_name();
        vm.warn(format!("{f}(): Unknown filter with ID {op_long}"));
        return Zval::Bool(false);
    }
    let input = match get_storage(vm, fetch_from) {
        Ok(s) => s,
        Err(()) => return Zval::Null,
    };
    let Some(Zval::Arr(input)) = input else {
        return Zval::Null;
    };
    filter_array_handler(vm, &input, op_ht.as_ref(), op_long, add_empty).unwrap_or(Zval::Null)
}

fn filter_var_array(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Zval::Arr(input) = arg(a, 0) else {
        return Zval::Null;
    };
    let (op_ht, op_long) = if !has_arg(a, 1) {
        (None, FILTER_DEFAULT)
    } else {
        match arg(a, 1).deref() {
            Zval::Arr(arr) => (Some((*arr).clone()), 0),
            v => (None, to_long(&v)),
        }
    };
    let add_empty = !has_arg(a, 2) || truthy(&arg(a, 2));
    if op_ht.is_none() && !id_exists(op_long) {
        let f = vm.current_function_name();
        vm.warn(format!("{f}(): Unknown filter with ID {op_long}"));
        return Zval::Bool(false);
    }
    filter_array_handler(vm, &input, op_ht.as_ref(), op_long, add_empty).unwrap_or(Zval::Null)
}

fn filter_list(_vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    Zval::arr(FILTER_LIST.iter().map(|(n, _)| Zval::from(*n)).collect())
}

fn filter_id(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let name = vm.zval_to_bytes_silent(&arg(a, 0));
    match FILTER_LIST.iter().find(|(n, _)| n.as_bytes() == name) {
        Some((_, id)) => Zval::Long(*id),
        None => Zval::Bool(false),
    }
}

pub static FUNCS: &[crate::builtins::signatures::Function] = &[
    php_function!("filter", filter_has_var(php_param!(input_type: int), php_param!(var_name: string)) -> bool),
    php_function!("filter", filter_input(
        php_param!("type": int),
        php_param!(var_name: string),
        php_param!(filter: int = php_constant_default!(FILTER_DEFAULT)),
        php_param!(options: (int|array) = php_default!(0))
    ) -> mixed),
    php_function!("filter", filter_var(
        php_param!(value: mixed),
        php_param!(filter: int = php_constant_default!(FILTER_DEFAULT)),
        php_param!(options: (int|array) = php_default!(0))
    ) -> mixed),
    php_function!("filter", filter_input_array(
        php_param!("type": int),
        php_param!(options: (int|array) = php_constant_default!(FILTER_DEFAULT)),
        php_param!(add_empty: bool = php_default!(true))
    ) -> (null|false|array)),
    php_function!("filter", filter_var_array(
        php_param!(array: array),
        php_param!(options: (int|array) = php_constant_default!(FILTER_DEFAULT)),
        php_param!(add_empty: bool = php_default!(true))
    ) -> (null|false|array)),
    php_function!("filter", filter_list() -> array),
    php_function!("filter", filter_id(php_param!(name: string)) -> (false|int)),
];

// ---- INI -----------------------------------------------------------------------------------

/// `IF_G(default_filter)`, the id `UpdateDefaultFilter` resolved. An unknown
/// name falls back to FILTER_DEFAULT, as the C handler does.
pub fn default_filter(vm: &Vm) -> i64 {
    let Some(v) = vm.ini.get(b"filter.default".as_slice()) else {
        return FILTER_DEFAULT;
    };
    FILTER_LIST
        .iter()
        .find(|(n, _)| n.as_bytes().eq_ignore_ascii_case(v))
        .map_or(FILTER_DEFAULT, |(_, id)| *id)
}

/// `IF_G(default_filter_flags)`, `atoi()` of the value; NULL means
/// FILTER_FLAG_NO_ENCODE_QUOTES.
pub fn default_filter_flags(vm: &Vm) -> i64 {
    match vm.ini.get(b"filter.default_flags".as_slice()) {
        None => NO_ENCODE_QUOTES,
        Some(v) => crate::builtins::errfuncs::ini_atoi(v),
    }
}

/// `php_sapi_filter`'s PARSE_STRING half, which `parse_str` runs on each value.
/// Returns the value `zval_get_tmp_string` would produce.
pub fn sapi_filter_string(vm: &mut Vm, val: Vec<u8>) -> Vec<u8> {
    let def = default_filter(vm);
    if def == FILTER_DEFAULT {
        return val;
    }
    let flags = default_filter_flags(vm);
    let mut v = Zval::Str(ZStr::new(val));
    let ctx = Ctx {
        flags,
        options: None,
    };
    zval_filter(vm, &mut v, def, &ctx);
    match &v {
        Zval::Str(s) => s.to_vec(),
        // false and null both stringify to ""
        Zval::Bool(_) | Zval::Null | Zval::Undef => Vec::new(),
        other => vm.zval_to_bytes_silent(other),
    }
}
