//! ext/standard/html.c: `htmlentities()` / `html_entity_decode()`.
//!
//! The tables are generated from php-src's `ext/standard/html_tables`.

mod ents_html401;
mod ents_html5;
mod ents_html5_multi;
mod ents_xhtml;
mod map_cp866;
mod map_iso8859_1;
mod map_iso8859_15;
mod map_iso8859_5;
mod map_koi8r;
mod map_macroman;
mod map_win1251;
mod map_win1252;

use super::{arg, has_arg};
use crate::args::Arguments as CallArgs;
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

/// ENT_HTML_DOC_TYPE_MASK
const DOCTYPE_MASK: i64 = 48;
pub(crate) const QUOTE_SINGLE: i64 = 1;
pub(crate) const QUOTE_DOUBLE: i64 = 2;
const IGNORE_ERRORS: i64 = 4;
const SUBSTITUTE_ERRORS: i64 = 8;
const DISALLOWED: i64 = 128;

/// The multi-byte codesets, which only support the basic entities.
#[derive(Clone, Copy, PartialEq)]
enum Multi {
    Big5,
    Big5Hkscs,
    Gb2312,
    Sjis,
    EucJp,
}

/// The charsets `html.c` knows.
#[derive(Clone, Copy, PartialEq)]
enum Charset {
    Utf8,
    Latin1,
    Single(&'static [(u8, u32)]),
    Multi(Multi),
}

/// `charset_map` in html_tables.h: exact, case-insensitive codeset names.
const CHARSETS: &[(&str, Charset)] = &[
    ("ISO-8859-1", Charset::Latin1),
    ("ISO8859-1", Charset::Latin1),
    ("ISO-8859-15", Charset::Single(map_iso8859_15::MAP)),
    ("ISO8859-15", Charset::Single(map_iso8859_15::MAP)),
    ("utf-8", Charset::Utf8),
    ("cp1252", Charset::Single(map_win1252::MAP)),
    ("Windows-1252", Charset::Single(map_win1252::MAP)),
    ("1252", Charset::Single(map_win1252::MAP)),
    // the multi-byte codesets only support the basic entities; the decoder
    // below treats them as UTF-8, which is what their octet passthrough does
    ("BIG5", Charset::Multi(Multi::Big5)),
    ("950", Charset::Multi(Multi::Big5)),
    ("GB2312", Charset::Multi(Multi::Gb2312)),
    ("936", Charset::Multi(Multi::Gb2312)),
    ("BIG5-HKSCS", Charset::Multi(Multi::Big5Hkscs)),
    ("Shift_JIS", Charset::Multi(Multi::Sjis)),
    ("SJIS", Charset::Multi(Multi::Sjis)),
    ("932", Charset::Multi(Multi::Sjis)),
    ("SJIS-win", Charset::Multi(Multi::Sjis)),
    ("CP932", Charset::Multi(Multi::Sjis)),
    ("EUCJP", Charset::Multi(Multi::EucJp)),
    ("EUC-JP", Charset::Multi(Multi::EucJp)),
    ("eucJP-win", Charset::Multi(Multi::EucJp)),
    ("KOI8-R", Charset::Single(map_koi8r::MAP)),
    ("koi8-ru", Charset::Single(map_koi8r::MAP)),
    ("koi8r", Charset::Single(map_koi8r::MAP)),
    ("cp1251", Charset::Single(map_win1251::MAP)),
    ("Windows-1251", Charset::Single(map_win1251::MAP)),
    ("win-1251", Charset::Single(map_win1251::MAP)),
    ("iso8859-5", Charset::Single(map_iso8859_5::MAP)),
    ("iso-8859-5", Charset::Single(map_iso8859_5::MAP)),
    ("cp866", Charset::Single(map_cp866::MAP)),
    ("866", Charset::Single(map_cp866::MAP)),
    ("ibm866", Charset::Single(map_cp866::MAP)),
    ("MacRoman", Charset::Single(map_macroman::MAP)),
];

fn charset_of(hint: &[u8]) -> Option<Charset> {
    if hint.eq_ignore_ascii_case(b"UTF-8") {
        return Some(Charset::Utf8);
    }
    CHARSETS
        .iter()
        .find(|(n, _)| n.as_bytes().eq_ignore_ascii_case(hint))
        .map(|(_, c)| *c)
}

// XML and htmlspecialchars_decode use only the predefined entities.
const BASIC: &[(&str, u32, u32)] = &[
    ("amp", 38, 0),
    ("apos", 39, 0),
    ("gt", 62, 0),
    ("lt", 60, 0),
    ("quot", 34, 0),
];

fn table(flags: i64) -> &'static [(&'static str, u32, u32)] {
    match flags & DOCTYPE_MASK {
        16 => BASIC,
        32 => ents_xhtml::DECODE,
        48 => ents_html5::DECODE,
        _ => ents_html401::DECODE,
    }
}

fn encode_table(flags: i64) -> &'static [(u32, &'static str)] {
    match flags & DOCTYPE_MASK {
        16 => ents_xhtml::ENCODE,
        48 => ents_html5::ENCODE,
        _ => ents_html401::ENCODE,
    }
}

/// The five characters `htmlspecialchars()` always knows about.
#[inline]
fn basic(cp: u32, flags: i64) -> Option<&'static [u8]> {
    match cp {
        0x22 if flags & QUOTE_DOUBLE != 0 => Some(b"&quot;"),
        0x27 if flags & QUOTE_SINGLE != 0 => Some(if flags & DOCTYPE_MASK != 0 {
            b"&apos;"
        } else {
            b"&#039;"
        }),
        0x26 => Some(b"&amp;"),
        0x3C => Some(b"&lt;"),
        0x3E => Some(b"&gt;"),
        _ => None,
    }
}

/// `unicode_cp_is_allowed`.
fn cp_allowed(cp: u32, flags: i64) -> bool {
    match flags & DOCTYPE_MASK {
        48 => {
            (0x20..=0x7E).contains(&cp)
                || (0x9..=0xD).contains(&cp) && cp != 0xB
                || (0xA0..=0xD7FF).contains(&cp)
                || (0xE000..=0x10FFFF).contains(&cp)
                    && cp & 0xFFFF < 0xFFFE
                    && !(0xFDD0..=0xFDEF).contains(&cp)
        }
        16 | 32 => {
            (0x20..=0xD7FF).contains(&cp)
                || matches!(cp, 0x9 | 0xA | 0xD)
                || (0xE000..=0x10FFFF).contains(&cp) && !matches!(cp, 0xFFFE | 0xFFFF)
        }
        _ => {
            (0x20..=0x7E).contains(&cp)
                || matches!(cp, 0x9 | 0xA | 0xD)
                || (0xA0..=0xD7FF).contains(&cp)
                || (0xE000..=0x10FFFF).contains(&cp)
        }
    }
}

/// Generated single-byte maps have one ordered entry for each byte.
fn to_uni_exact(cs: Charset, byte: u8) -> u32 {
    let map = match cs {
        Charset::Latin1 => map_iso8859_1::MAP,
        Charset::Single(map) => map,
        Charset::Utf8 | Charset::Multi(_) => return byte as u32,
    };
    let (key, cp) = map[byte as usize];
    debug_assert_eq!(key, byte);
    cp
}

/// `map_from_unicode` for the multi-byte codesets: only ASCII round-trips.
fn from_multi(m: Multi, cp: u32) -> Option<u8> {
    // SJIS and EUC-JP read 0x5C as the yen sign, so it has no mapping
    let yen = matches!(m, Multi::Sjis | Multi::EucJp) && cp == 0x5C;
    ((0x20..=0x7D).contains(&cp) && !yen).then_some(cp as u8)
}

fn from_uni(cs: Charset, cp: u32) -> Option<u8> {
    match cs {
        Charset::Utf8 => (cp < 0x80).then_some(cp as u8),
        Charset::Latin1 => u8::try_from(cp).ok(),
        Charset::Single(map) => map.iter().find(|(_, c)| *c == cp).map(|(b, _)| *b),
        Charset::Multi(m) => from_multi(m, cp),
    }
}

/// `php_escape_html_entities_ex` with `ENT_QUOTES | ENT_SUBSTITUTE` in the
/// default charset.
pub fn escape_html(vm: &Vm, st: &[u8]) -> Vec<u8> {
    escape(
        st,
        QUOTE_SINGLE | QUOTE_DOUBLE | SUBSTITUTE_ERRORS,
        true,
        false,
        default_cs(vm),
    )
}

/// main.c's `escape_html()`: `ENT_COMPAT` (double quotes only), so an error
/// message's `'quoted'` fragments come out unchanged.
pub fn escape_html_compat(vm: &Vm, st: &[u8]) -> Vec<u8> {
    escape(
        st,
        QUOTE_DOUBLE | SUBSTITUTE_ERRORS,
        true,
        false,
        default_cs(vm),
    )
}

fn default_cs(vm: &Vm) -> Charset {
    charset_of(default_charset(vm)).unwrap_or(Charset::Utf8)
}

/// `php_escape_html_entities_ex` with `all = 1`, `charset_hint = NULL` and
/// `quiet = 0`, as ext/filter calls it.
pub(crate) fn escape_entities_ex(
    vm: &Vm,
    st: &[u8],
    all: bool,
    quotes: i64,
    double_encode: bool,
) -> Vec<u8> {
    escape(st, quotes, double_encode, all, default_cs(vm))
}

/// `php_escape_html_entities_ex`.
fn escape(st: &[u8], flags: i64, double_encode: bool, all: bool, cs: Charset) -> Vec<u8> {
    if crate::mem::demand_string_bytes(st.len()) {
        return Vec::new();
    }
    let enc = encode_table(flags);
    let mut out = Vec::with_capacity(st.len());
    let mut next_check = 65536usize;
    let mut i = 0;
    while i < st.len() {
        if out.len() >= next_check {
            if crate::mem::demand_string_bytes(out.len()) {
                return Vec::new();
            }
            next_check = out.len().saturating_add(65536);
        }
        // one character in the source charset
        let (cp, len) = match cs {
            Charset::Utf8 => match utf8_char(st, i) {
                Ok(v) => v,
                Err(n) => {
                    if flags & IGNORE_ERRORS != 0 {
                        i += n;
                        continue;
                    }
                    if flags & SUBSTITUTE_ERRORS != 0 {
                        out.extend_from_slice("\u{FFFD}".as_bytes());
                        i += n;
                        continue;
                    }
                    return Vec::new();
                }
            },
            Charset::Multi(m) => match multi_char(m, st, i) {
                Ok(v) => v,
                Err(n) => {
                    if flags & IGNORE_ERRORS != 0 {
                        i += n;
                        continue;
                    }
                    if flags & SUBSTITUTE_ERRORS != 0 {
                        out.extend_from_slice(b"&#xFFFD;");
                        i += n;
                        continue;
                    }
                    return Vec::new();
                }
            },
            Charset::Single(_) if all => {
                let cp = to_uni_exact(cs, st[i]);
                // A missing map entry preserves the original octet, even
                // when ENT_DISALLOWED filters real Unicode code points.
                if cp == 0xFFFF {
                    out.push(st[i]);
                    i += 1;
                    continue;
                }
                (cp, 1)
            }
            Charset::Latin1 | Charset::Single(_) => (st[i] as u32, 1),
        };
        if cp == b'&' as u32 {
            // a valid entity is copied whole, not re-encoded
            match (!double_encode)
                .then(|| valid_entity_at(&st[i + 1..], flags))
                .flatten()
            {
                Some(n) => {
                    out.extend_from_slice(&st[i..i + 1 + n]);
                    i += 1 + n;
                }
                None => {
                    out.extend_from_slice(b"&amp;");
                    i += 1;
                }
            }
            continue;
        }
        if (cp == 0x27 && flags & QUOTE_SINGLE == 0) || (cp == 0x22 && flags & QUOTE_DOUBLE == 0) {
            out.extend_from_slice(&st[i..i + len]);
            i += len;
            continue;
        }
        let html5 = all && flags & DOCTYPE_MASK == 48;
        if html5 {
            // the HTML5 stage-3 row, which may cover a following combining
            // character, takes precedence over the plain entity
            if let Some((e, used)) = multi_entity(cp, st, i + len, len) {
                out.push(b'&');
                out.extend_from_slice(e.as_bytes());
                out.push(b';');
                i += used;
                continue;
            }
        }
        if !all && let Some(entity) = basic(cp, flags) {
            out.extend_from_slice(entity);
            i += len;
            continue;
        }
        if all && let Ok(k) = enc.binary_search_by_key(&cp, |x| x.0) {
            out.push(b'&');
            out.extend_from_slice(enc[k].1.as_bytes());
            out.push(b';');
            i += len;
            continue;
        }
        // Without a Unicode mapping only ASCII control bytes can be checked.
        let bad = if all || matches!(cs, Charset::Utf8 | Charset::Latin1) {
            !cp_allowed(cp, flags)
        } else {
            st[i] <= 0x7D && !cp_allowed(st[i] as u32, flags)
        };
        if flags & DISALLOWED != 0 && bad {
            if cs == Charset::Utf8 {
                out.extend_from_slice("\u{FFFD}".as_bytes());
            } else {
                out.extend_from_slice(b"&#xFFFD;");
            }
            i += len;
            continue;
        }
        out.extend_from_slice(&st[i..i + len]);
        i += len;
    }
    out
}

/// `find_entity_for_char` for an HTML5 multi-code-point entity starting at
/// `cp`: the entity name and how many bytes of the source it consumed.
fn multi_entity(
    cp: u32,
    st: &[u8],
    next: usize,
    first_len: usize,
) -> Option<(&'static str, usize)> {
    let table = ents_html5_multi::MULTI;
    let lo = table.partition_point(|x| x.0 < cp);
    if table.get(lo).map(|x| x.0) != Some(cp) {
        return None;
    }
    // ascii next characters have no multi-byte decoding path
    let (second, len) = match st.get(next) {
        Some(&c) if c < 0x80 => (Some(c as u32), 1),
        _ => match utf8_at(st, next) {
            Some(v) => (Some(v.0), v.1),
            None => (None, 0),
        },
    };
    // only a specific second code point wins; the row's default entity comes
    // from the single-character encode table
    let sec = second?;
    let hi = table[lo..].partition_point(|x| x.0 == cp) + lo;
    table[lo..hi]
        .iter()
        .find(|x| x.1 != 0 && x.1 == sec)
        .map(|x| (x.2, first_len + len))
}

fn utf8_at(st: &[u8], i: usize) -> Option<(u32, usize)> {
    utf8_char(st, i)
        .ok()
        .filter(|_| st.get(i).is_some_and(|&b| b >= 0x80))
}

/// `get_next_char` for the multi-byte codesets; `Err` carries the consumed
/// byte count, like the UTF-8 decoder.
fn multi_char(m: Multi, st: &[u8], i: usize) -> Result<(u32, usize), usize> {
    let c = st[i];
    let at = |k: usize| st.get(i + k).copied();
    // On an invalid pair keep the second byte if it can begin a character,
    // including ASCII delimiters that must still be processed by the caller.
    let pair = |trail: fn(u8) -> bool, restart: fn(u8) -> bool| match at(1) {
        Some(n) if trail(n) => Ok(((c as u32) << 8 | n as u32, 2)),
        Some(n) if !restart(n) => Err(2),
        _ => Err(1),
    };
    match m {
        Multi::Big5 | Multi::Big5Hkscs => {
            if (0x81..=0xFE).contains(&c) {
                let trail = |n: u8| (0x40..=0x7E).contains(&n) || (0xA1..=0xFE).contains(&n);
                return if m == Multi::Big5 {
                    pair(trail, |_| true)
                } else {
                    pair(trail, |n| !matches!(n, 0x80 | 0xFF))
                };
            }
            Ok((c as u32, 1))
        }
        Multi::Gb2312 => {
            let valid = |n: u8| !matches!(n, 0x8E | 0x8F | 0xA0 | 0xFF);
            if (0xA1..=0xFE).contains(&c) {
                return pair(|n| (0xA1..=0xFE).contains(&n), valid);
            }
            if valid(c) { Ok((c as u32, 1)) } else { Err(1) }
        }
        Multi::Sjis => {
            if (0x81..=0x9F).contains(&c) || (0xE0..=0xFC).contains(&c) {
                return pair(
                    |n| (0x40..=0xFC).contains(&n) && n != 0x7F,
                    |n| n != 0x80 && n != 0xA0 && n < 0xFD,
                );
            }
            if c < 0x80 || (0xA1..=0xDF).contains(&c) {
                return Ok((c as u32, 1));
            }
            Err(1)
        }
        Multi::EucJp => match c {
            0xA1..=0xFE | 0x8E => {
                let ok = if c == 0x8E {
                    |n: u8| (0xA1..=0xDF).contains(&n)
                } else {
                    |n: u8| (0xA1..=0xFE).contains(&n)
                };
                match at(1) {
                    Some(n) if ok(n) => Ok(((c as u32) << 8 | n as u32, 2)),
                    Some(n) => Err(if n != 0xA0 && n != 0xFF { 1 } else { 2 }),
                    None => Err(1),
                }
            }
            0x8F => {
                let kanji = |n: u8| (0xA1..=0xFE).contains(&n);
                let (n1, n2) = (at(1), at(2));
                if n1.is_some_and(kanji) && n2.is_some_and(kanji) {
                    return Ok((
                        (c as u32) << 16 | (n1.unwrap() as u32) << 8 | n2.unwrap() as u32,
                        3,
                    ));
                }
                let filler = |n: Option<u8>| n.is_some_and(|n| n == 0xA0 || n == 0xFF);
                if n1.is_none() || !filler(n1) {
                    Err(1)
                } else if n2.is_none() || !filler(n2) {
                    Err(2)
                } else {
                    Err(3)
                }
            }
            0xA0 | 0xFF => Err(1),
            _ => Ok((c as u32, 1)),
        },
    }
}

/// `get_next_char` for UTF-8. On an illegal sequence the error carries how
/// many bytes were consumed: UTR #36 strategy 2 stops before a byte that
/// could start a valid character.
fn utf8_char(st: &[u8], i: usize) -> Result<(u32, usize), usize> {
    let c = *st.get(i).ok_or(1usize)?;
    if c < 0x80 {
        return Ok((c as u32, 1));
    }
    let avail = st.len() - i;
    let lead = |b: u8| b < 0x80 || (0xC2..=0xF4).contains(&b);
    let trail = |b: u8| (0x80..=0xBF).contains(&b);
    let (need, min) = match c {
        0xC2..=0xDF => (2, 0x80),
        0xE0..=0xEF => (3, 0x800),
        0xF0..=0xF4 => (4, 0x10000),
        _ => return Err(1),
    };
    if avail < need || (1..need).any(|k| !trail(st[i + k])) {
        // stop at the first byte past the end or the first lead byte
        return Err((1..need)
            .find(|&k| i + k >= st.len() || lead(st[i + k]))
            .unwrap_or(need));
    }
    let mut cp = (c as u32) & (0xFF >> (need + 1));
    for k in 1..need {
        cp = cp << 6 | (st[i + k] as u32 & 0x3F);
    }
    if cp < min || (0xD800..=0xDFFF).contains(&cp) || cp > 0x10FFFF {
        return Err(need);
    }
    Ok((cp, need))
}

/// Parse the bytes after '&'. Stop at the first non-name byte so a run of
/// ampersands cannot repeatedly scan the entire remaining input. The consumed
/// length includes the semicolon. Numeric references can have unlimited padding.
fn parse_entity(rest: &[u8], flags: i64, all: bool) -> Option<(u32, u32, usize)> {
    if rest.first() == Some(&b'#') {
        let hex = matches!(rest.get(1), Some(b'x' | b'X'));
        let start = if hex { 2 } else { 1 };
        let mut end = start;
        while let Some(byte) = rest.get(end) {
            if !(byte.is_ascii_digit() || hex && byte.is_ascii_hexdigit()) {
                break;
            }
            end += 1;
        }
        if start == end || rest.get(end) != Some(&b';') {
            return None;
        }
        let digits = std::str::from_utf8(&rest[start..end]).ok()?;
        let cp = u32::from_str_radix(digits, if hex { 16 } else { 10 }).ok()?;
        return (cp <= 0x10ffff).then_some((cp, 0, end + 1));
    }
    let end = rest.iter().position(|c| !c.is_ascii_alphanumeric())?;
    if end == 0 || rest[end] != b';' {
        return None;
    }
    let name = &rest[..end];
    let list = if all { table(flags) } else { BASIC };
    if !all && flags & DOCTYPE_MASK == 0 && name == b"apos" {
        return None;
    }
    let k = list.binary_search_by(|x| x.0.as_bytes().cmp(name)).ok()?;
    Some((list[k].1, list[k].2, end + 1))
}

fn valid_entity_at(rest: &[u8], flags: i64) -> Option<usize> {
    let (cp, _, used) = parse_entity(rest, flags, true)?;
    if rest[0] == b'#' && flags & DISALLOWED != 0 && !numeric_allowed(cp, flags) {
        return None;
    }
    Some(used)
}

/// Copy literal spans in bulk. Only a successful entity consumes more than
/// the ampersand, so a malformed prefix never hides a later valid entity.
fn decode(st: &[u8], flags: i64, all: bool, cs: Charset) -> Vec<u8> {
    let mut out = Vec::with_capacity(st.len());
    let mut start = 0;
    for i in memchr::memchr_iter(b'&', st) {
        let rest = &st[i + 1..];
        let Some((cp, cp2, used)) = parse_entity(rest, flags, all) else {
            continue;
        };
        if !quoted_ok(cp, flags) {
            continue;
        }
        if rest[0] == b'#'
            && (!cp_allowed(cp, flags)
                || flags & DOCTYPE_MASK == 48 && cp == 0xD
                || !all && !matches!(cp, 0x27 | 0x22 | 0x26 | 0x3C | 0x3E))
        {
            continue;
        }
        if cs == Charset::Utf8 {
            out.extend_from_slice(&st[start..i]);
            let mut buf = [0; 4];
            for code in [cp, cp2] {
                if code != 0 {
                    let ch = char::from_u32(code).unwrap_or(char::REPLACEMENT_CHARACTER);
                    out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
                }
            }
        } else if cp2 == 0
            && let Some(byte) = from_uni(cs, cp)
        {
            out.extend_from_slice(&st[start..i]);
            out.push(byte);
        } else {
            continue;
        }
        start = i + 1 + used;
    }
    out.extend_from_slice(&st[start..]);
    out
}

pub(super) fn decode_specialchars(st: ZStr, flags: i64) -> ZStr {
    if memchr::memchr(b'&', &st).is_none() {
        return st;
    }
    ZStr::new(decode(&st, flags, false, Charset::Utf8))
}

/// `numeric_entity_is_allowed`, less restrictive than `cp_allowed`.
fn numeric_allowed(cp: u32, flags: i64) -> bool {
    match flags & DOCTYPE_MASK {
        0 => cp <= 0x10FFFF,
        48 => {
            (0x20..=0x7E).contains(&cp)
                || (0x9..=0xC).contains(&cp) && cp != 0xB
                || (0xA0..=0x10FFFF).contains(&cp)
                    && cp & 0xFFFF < 0xFFFE
                    && !(0xFDD0..=0xFDEF).contains(&cp)
        }
        _ => cp_allowed(cp, flags),
    }
}

/// Entities for the quote characters respect the quote flags.
fn quoted_ok(cp: u32, flags: i64) -> bool {
    (cp != 0x27 || flags & QUOTE_SINGLE != 0) && (cp != 0x22 || flags & QUOTE_DOUBLE != 0)
}

/// `get_default_charset`: internal_encoding, then default_charset
fn default_charset<'a>(vm: &'a Vm) -> &'a [u8] {
    for k in [b"internal_encoding".as_slice(), b"default_charset"] {
        if let Some(v) = vm.ini.get(k).filter(|v| !v.is_empty()) {
            return v.as_bytes();
        }
    }
    b"UTF-8"
}

fn charset_hint<'a>(vm: &'a Vm, hint: &'a [u8]) -> &'a [u8] {
    // determine_charset reads a NUL-terminated hint and defaults an empty name.
    let hint = crate::zval::prefix_nul(hint);
    if hint.is_empty() {
        default_charset(vm)
    } else {
        hint
    }
}

fn charset_arg(vm: &mut Vm, args: &CallArgs) -> Charset {
    let arg = arg(args, 2);
    let converted;
    let hint = match &arg {
        Zval::Str(s) => s.as_bytes(),
        Zval::Null | Zval::Undef => b"",
        value => {
            converted = vm.zval_to_bytes_silent(value);
            &converted[..]
        }
    };
    let hint = charset_hint(vm, hint);
    if let Some(cs) = charset_of(hint) {
        return cs;
    }
    let m = format!(
        "Charset \"{}\" is not supported, assuming UTF-8",
        String::from_utf8_lossy(hint)
    );
    let f = vm.current_function_name();
    if vm.ini_on(b"html_errors") {
        vm.docref_warning(&f, &escape_html_compat(vm, m.as_bytes()));
    } else {
        vm.docref_warning(&f, m.as_bytes());
    }
    Charset::Utf8
}

/// `LIMIT_ALL`: partial charsets and XML 1.0 only get the basic entities.
fn limit_all(all: bool, flags: i64, cs: Charset) -> bool {
    all && !matches!(cs, Charset::Multi(_)) && flags & DOCTYPE_MASK != 16
}

/// `php_escape_html_entities_ex`'s notice for the partial charsets.
fn partial_notice(vm: &mut Vm, all: bool, cs: Charset) {
    if all && matches!(cs, Charset::Multi(_)) {
        let f = vm.current_function_name();
        let m = "Only basic entities substitution is supported for multi-byte encodings \
                 other than UTF-8; functionality is equivalent to htmlspecialchars";
        vm.notice(format!("{f}(): {m}"));
    }
}

/// No conversion or diagnostic may run while the VM lends us its operands.
pub(crate) fn fast_specialchars(vm: &Vm, args: &[&Zval]) -> Option<Zval> {
    let [Zval::Str(st), rest @ ..] = args else {
        return None;
    };
    let flags = match rest.first().copied() {
        None => QUOTE_SINGLE | QUOTE_DOUBLE | SUBSTITUTE_ERRORS,
        Some(Zval::Long(n)) => *n,
        _ => return None,
    };
    let hint = match rest.get(1).copied() {
        None | Some(Zval::Null) => b"".as_slice(),
        Some(Zval::Str(s)) => s.as_bytes(),
        _ => return None,
    };
    let double_encode = match rest.get(2).copied() {
        None => true,
        Some(Zval::Bool(b)) if rest.len() == 3 => *b,
        _ => return None,
    };
    if st.is_empty() {
        return Some(Zval::Str(ZStr::interned_empty()));
    }
    let cs = if hint.eq_ignore_ascii_case(b"UTF-8") {
        Charset::Utf8
    } else {
        charset_of(charset_hint(vm, hint))?
    };
    Some(specialchars_value(st, flags, double_encode, cs))
}

fn specialchars_value(st: &[u8], flags: i64, double_encode: bool, cs: Charset) -> Zval {
    // Only ASCII bytes can introduce an entity in valid UTF-8. Keep malformed
    // sequences, entity recognition and code-point filtering in the decoder.
    if cs != Charset::Utf8
        || !double_encode
        || flags & DISALLOWED != 0
        || st.len() > u32::MAX as usize / 6
        || !st.is_ascii() && std::str::from_utf8(st).is_err()
    {
        return Zval::Str(ZStr::new(escape(st, flags, double_encode, false, cs)));
    }
    let mut len = st.len();
    let mut first = st.len();
    for (i, &b) in st.iter().enumerate() {
        if let Some(entity) = basic(b as u32, flags) {
            first = first.min(i);
            len += entity.len() - 1;
        }
    }
    if crate::mem::demand_string_bytes(len) {
        return Zval::Str(ZStr::interned_empty());
    }
    // PHP allocates a distinct string even when no characters change.
    if first == st.len() {
        return Zval::Str(ZStr::from_slice(st));
    }
    let mut out = ZStr::with_capacity(len);
    let mut start = 0;
    for i in first..st.len() {
        if let Some(entity) = basic(st[i] as u32, flags) {
            out.extend_from_slice(&st[start..i]);
            out.extend_from_slice(entity);
            start = i + 1;
        }
    }
    out.extend_from_slice(&st[start..]);
    debug_assert_eq!(out.len(), len);
    Zval::Str(out)
}

fn htmlspecialchars(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let input = arg(args, 0);
    let converted;
    let st = match &input {
        Zval::Str(s) => s.as_bytes(),
        v => {
            converted = vm.zval_to_bytes_silent(v);
            &converted[..]
        }
    };
    if st.is_empty() {
        return Zval::Str(ZStr::interned_empty());
    }
    let flags = if has_arg(args, 1) {
        crate::vm::ops::to_long(&arg(args, 1))
    } else {
        QUOTE_SINGLE | QUOTE_DOUBLE | SUBSTITUTE_ERRORS
    };
    let de = !has_arg(args, 3) || crate::vm::ops::truthy(&arg(args, 3));
    let cs = charset_arg(vm, args);
    specialchars_value(st, flags, de, cs)
}

fn htmlentities(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let st = match arg(args, 0) {
        Zval::Str(s) => s,
        _ => ZStr::empty(),
    };
    if st.is_empty() {
        return Zval::Str(ZStr::interned_empty());
    }
    let flags = if has_arg(args, 1) {
        crate::vm::ops::to_long(&arg(args, 1))
    } else {
        3 | 8
    };
    let de = !has_arg(args, 3) || crate::vm::ops::truthy(&arg(args, 3));
    let cs = charset_arg(vm, args);
    partial_notice(vm, true, cs);
    let all = limit_all(true, flags, cs);
    Zval::Str(ZStr::new(escape(&st, flags, de, all, cs)))
}

fn html_entity_decode(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let st = match arg(args, 0) {
        Zval::Str(s) => s,
        _ => ZStr::empty(),
    };
    let flags = if has_arg(args, 1) {
        crate::vm::ops::to_long(&arg(args, 1))
    } else {
        3 | 8
    };
    if memchr::memchr(b'&', &st).is_none() {
        return Zval::Str(st);
    }
    let cs = charset_arg(vm, args);
    Zval::Str(ZStr::new(decode(&st, flags, true, cs)))
}

/// `write_octet_sequence`: the key bytes for a code point in this charset.
fn key_of(cs: Charset, cp: u32) -> Option<Vec<u8>> {
    match cs {
        Charset::Utf8 => char::from_u32(cp).map(|c| c.to_string().into_bytes()),
        Charset::Latin1 | Charset::Single(_) => from_uni(cs, cp).map(|b| vec![b]),
        Charset::Multi(m) => from_multi(m, cp).map(|b| vec![b]),
    }
}

fn get_html_translation_table(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let which = if has_arg(args, 0) {
        crate::vm::ops::to_long(&arg(args, 0))
    } else {
        0
    };
    let flags = if has_arg(args, 1) {
        crate::vm::ops::to_long(&arg(args, 1))
    } else {
        3 | 8
    };
    let cs = charset_arg(vm, args);
    let which = limit_all(which != 0, flags, cs) as i64;
    let mut a = crate::array::ZArray::new();
    let mut put = |key: Vec<u8>, e: &str| {
        a.set(
            crate::array::Key::from_bytes(&key),
            Zval::Str(ZStr::new(format!("&{e};").into_bytes())),
        );
    };
    let quoted = |cp: u32| {
        (cp != 0x27 || flags & QUOTE_SINGLE != 0) && (cp != 0x22 || flags & QUOTE_DOUBLE != 0)
    };
    if which == 0 {
        // the fixed special-character set, ordered by code point
        for (cp, e) in [(0x22, "quot"), (0x26, "amp"), (0x3C, "lt"), (0x3E, "gt")] {
            if quoted(cp)
                && let Some(k) = key_of(cs, cp)
            {
                put(k, e);
            }
        }
        if flags & QUOTE_SINGLE != 0 {
            let e = if flags & (16 | 32) != 0 {
                "apos"
            } else {
                "#039"
            };
            if let Some(k) = key_of(cs, 0x27) {
                put(k, e);
            }
        }
    } else {
        match cs {
            Charset::Utf8 => {
                for &(cp, e) in encode_table(flags) {
                    if quoted(cp) {
                        put(key_of(cs, cp).unwrap_or_default(), e);
                    }
                }
                // rows that also cover a following code point (HTML5 only)
                for &(first, second, e) in ents_html5_multi::MULTI {
                    if second == 0 || flags & DOCTYPE_MASK != 48 || !quoted(first) {
                        continue;
                    }
                    if let (Some(k1), Some(k2)) = (key_of(cs, first), key_of(cs, second)) {
                        put([k1, k2].concat(), e);
                    }
                }
            }
            Charset::Multi(_) => {
                // the table is limited to the basic entities
                for (cp, e) in [(0x22, "quot"), (0x26, "amp"), (0x3C, "lt"), (0x3E, "gt")] {
                    if quoted(cp) {
                        put(key_of(cs, cp).unwrap_or_default(), e);
                    }
                }
                if flags & QUOTE_SINGLE != 0 {
                    let e = if flags & (16 | 32) != 0 {
                        "apos"
                    } else {
                        "#039"
                    };
                    put(key_of(cs, 0x27).unwrap_or_default(), e);
                }
            }
            Charset::Latin1 | Charset::Single(_) => {
                for byte in 0..=0xFFu8 {
                    let cp = to_uni_exact(cs, byte);
                    if !quoted(cp) {
                        continue;
                    }
                    let enc = encode_table(flags);
                    if let Ok(k) = enc.binary_search_by_key(&cp, |x| x.0) {
                        put(vec![byte], enc[k].1);
                    }
                    // HTML5 rows may also cover a following code point
                    for &(first, second, e) in ents_html5_multi::MULTI {
                        if first != cp
                            || second == 0
                            || flags & DOCTYPE_MASK != 48
                            || !quoted(second)
                        {
                            continue;
                        }
                        if let Some(b) = from_uni(cs, second) {
                            put(vec![byte, b], e);
                        }
                    }
                }
            }
        }
    }
    Zval::arr(a)
}

pub static FUNCS: &[crate::builtins::signatures::Function] = &[
    php_function!("standard", htmlspecialchars(
        php_param!(string: string),
        php_param!(flags: int = ("ENT_QUOTES | ENT_SUBSTITUTE | ENT_HTML401", crate::constexpr::CExpr::Binary(php_ast::BinOp::BitOr, Box::new(crate::constexpr::CExpr::Binary(php_ast::BinOp::BitOr, Box::new(crate::constexpr::CExpr::Const { name: crate::zval::ZStr::from_slice(b"ENT_QUOTES"), fallback: None, line: 1 }), Box::new(crate::constexpr::CExpr::Const { name: crate::zval::ZStr::from_slice(b"ENT_SUBSTITUTE"), fallback: None, line: 1 }), 1)), Box::new(crate::constexpr::CExpr::Const { name: crate::zval::ZStr::from_slice(b"ENT_HTML401"), fallback: None, line: 1 }), 1))),
        php_param!(encoding: (null|string) = php_default!(null)),
        php_param!(double_encode: bool = php_default!(true))
    ) -> string),
    php_function!("standard", htmlentities(
        php_param!(string: string),
        php_param!(flags: int = ("ENT_QUOTES | ENT_SUBSTITUTE | ENT_HTML401", crate::constexpr::CExpr::Binary(php_ast::BinOp::BitOr, Box::new(crate::constexpr::CExpr::Binary(php_ast::BinOp::BitOr, Box::new(crate::constexpr::CExpr::Const { name: crate::zval::ZStr::from_slice(b"ENT_QUOTES"), fallback: None, line: 1 }), Box::new(crate::constexpr::CExpr::Const { name: crate::zval::ZStr::from_slice(b"ENT_SUBSTITUTE"), fallback: None, line: 1 }), 1)), Box::new(crate::constexpr::CExpr::Const { name: crate::zval::ZStr::from_slice(b"ENT_HTML401"), fallback: None, line: 1 }), 1))),
        php_param!(encoding: (null|string) = php_default!(null)),
        php_param!(double_encode: bool = php_default!(true))
    ) -> string),
    php_function!("standard", html_entity_decode(
        php_param!(string: string),
        php_param!(flags: int = ("ENT_QUOTES | ENT_SUBSTITUTE | ENT_HTML401", crate::constexpr::CExpr::Binary(php_ast::BinOp::BitOr, Box::new(crate::constexpr::CExpr::Binary(php_ast::BinOp::BitOr, Box::new(crate::constexpr::CExpr::Const { name: crate::zval::ZStr::from_slice(b"ENT_QUOTES"), fallback: None, line: 1 }), Box::new(crate::constexpr::CExpr::Const { name: crate::zval::ZStr::from_slice(b"ENT_SUBSTITUTE"), fallback: None, line: 1 }), 1)), Box::new(crate::constexpr::CExpr::Const { name: crate::zval::ZStr::from_slice(b"ENT_HTML401"), fallback: None, line: 1 }), 1))),
        php_param!(encoding: (null|string) = php_default!(null))
    ) -> string),
    php_function!("standard", get_html_translation_table(
        php_param!(table: int = php_constant_default!(HTML_SPECIALCHARS)),
        php_param!(flags: int = ("ENT_QUOTES | ENT_SUBSTITUTE | ENT_HTML401", crate::constexpr::CExpr::Binary(php_ast::BinOp::BitOr, Box::new(crate::constexpr::CExpr::Binary(php_ast::BinOp::BitOr, Box::new(crate::constexpr::CExpr::Const { name: crate::zval::ZStr::from_slice(b"ENT_QUOTES"), fallback: None, line: 1 }), Box::new(crate::constexpr::CExpr::Const { name: crate::zval::ZStr::from_slice(b"ENT_SUBSTITUTE"), fallback: None, line: 1 }), 1)), Box::new(crate::constexpr::CExpr::Const { name: crate::zval::ZStr::from_slice(b"ENT_HTML401"), fallback: None, line: 1 }), 1))),
        php_param!(encoding: string = ("'UTF-8'", crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"UTF-8")))))
    ) -> array),
];
