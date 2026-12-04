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
    Single(&'static [(u8, u32)]),
    Multi(Multi),
}

/// `charset_map` in html_tables.h: exact, case-insensitive codeset names.
const CHARSETS: &[(&str, Charset)] = &[
    ("ISO-8859-1", Charset::Single(map_iso8859_1::MAP)),
    ("ISO8859-1", Charset::Single(map_iso8859_1::MAP)),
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

fn known_charset(hint: &[u8]) -> bool {
    let Ok(name) = std::str::from_utf8(hint) else {
        return false;
    };
    CHARSETS
        .iter()
        .any(|(n, _)| n.len() == hint.len() && n.eq_ignore_ascii_case(name))
}

fn charset_of(hint: &[u8]) -> Charset {
    let Ok(name) = std::str::from_utf8(hint) else {
        return Charset::Utf8;
    };
    CHARSETS
        .iter()
        .find(|(n, _)| n.len() == hint.len() && n.eq_ignore_ascii_case(name))
        .map(|(_, c)| *c)
        .unwrap_or(Charset::Utf8)
}

fn table(flags: i64) -> &'static [(&'static str, u32, u32)] {
    match flags & DOCTYPE_MASK {
        16 => ents_xhtml::DECODE, // ENT_XML1 shares the XHTML set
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
fn basic(cp: u32, flags: i64) -> Option<&'static str> {
    match cp {
        0x22 if flags & QUOTE_DOUBLE != 0 => Some("quot"),
        0x27 if flags & QUOTE_SINGLE != 0 => {
            if flags & (16 | 32) != 0 {
                Some("apos")
            } else {
                Some("#039")
            }
        }
        0x26 => Some("amp"),
        0x3C => Some("lt"),
        0x3E => Some("gt"),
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

fn to_uni(cs: Charset, byte: u8) -> u32 {
    match cs {
        Charset::Utf8 | Charset::Multi(_) => byte as u32,
        Charset::Single(map) => map
            .iter()
            .find(|(b, _)| *b == byte)
            .map(|(_, cp)| *cp)
            .unwrap_or(0xFFFF),
    }
}

/// `map_to_unicode` is a plain table lookup, so unmapped bytes come back as 0
/// rather than 0xFFFF.
fn to_uni_exact(cs: Charset, byte: u8) -> u32 {
    match cs {
        Charset::Single(map) => map
            .iter()
            .find(|(b, _)| *b == byte)
            .map_or(0, |(_, cp)| *cp),
        _ => to_uni(cs, byte),
    }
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
    match default_charset(vm).as_slice() {
        b"UTF-8" | b"utf-8" | b"" => Charset::Utf8,
        name => CHARSETS
            .iter()
            .find(|(n, _)| n.as_bytes().eq_ignore_ascii_case(name))
            .map_or(Charset::Utf8, |(_, c)| *c),
    }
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
            Charset::Single(_) if all => (to_uni_exact(cs, st[i]), 1),
            Charset::Single(_) => (to_uni(cs, st[i]), 1),
        };
        if cp == b'&' as u32 {
            // a valid entity is copied whole, not re-encoded
            match (!double_encode)
                .then(|| valid_entity_at(st, i + 1, flags, all, cs))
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
        let name = if all {
            basic(cp, flags).or_else(|| {
                enc.binary_search_by_key(&cp, |x| x.0)
                    .ok()
                    .map(|k| enc[k].1)
            })
        } else {
            basic(cp, flags)
        };
        if let Some(e) = name {
            out.push(b'&');
            out.extend_from_slice(e.as_bytes());
            out.push(b';');
            i += len;
            continue;
        }
        // an unmapped byte (0) or a disallowed code point becomes U+FFFD; for
        // a non-Unicode charset without entity lookup only ASCII is known
        let bad = if all || cs == Charset::Utf8 {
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
    // a lead byte with a valid trail, else the number of bytes to consume
    let pair = |trail: fn(u8) -> bool, lead: fn(u8) -> bool| match at(1) {
        Some(n) if trail(n) => Ok(((c as u32) << 8 | n as u32, 2)),
        Some(n) if lead(n) => Err(1),
        Some(_) => Err(2),
        None => Err(1),
    };
    match m {
        Multi::Big5 | Multi::Big5Hkscs => {
            let lead = |c: u8| (0x81..=0xFE).contains(&c);
            let trail = |c: u8| (0x40..=0x7E).contains(&c) || (0xA1..=0xFE).contains(&c);
            if lead(c) {
                return pair(trail, lead);
            }
            // BIG5-HKSCS rejects 0x80 and 0xFF outright, BIG5 passes them
            if m == Multi::Big5Hkscs && matches!(c, 0x80 | 0xFF) {
                return Err(1);
            }
            Ok((c as u32, 1))
        }
        Multi::Gb2312 => {
            let lead = |c: u8| (0xA1..=0xFE).contains(&c);
            if lead(c) {
                return pair(lead, lead);
            }
            if lead(c) || (c != 0x8E && c != 0x8F && c != 0xA0 && c != 0xFF) {
                return Ok((c as u32, 1));
            }
            Err(1)
        }
        Multi::Sjis => {
            let lead = |c: u8| (0x81..=0x9F).contains(&c) || (0xE0..=0xFC).contains(&c);
            let trail = |c: u8| (0x40..=0xFC).contains(&c) && c != 0x7F;
            if lead(c) {
                return pair(trail, lead);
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
    if avail < need {
        // stop at the first byte past the end or the first lead byte
        return Err((1..need)
            .find(|&k| i + k >= st.len() || lead(st[i + k]))
            .unwrap_or(need));
    }
    if let Some(k) = (1..need).find(|&k| !trail(st[i + k])) {
        return Err(if lead(st[i + k]) { k } else { need });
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

/// `unescape_inverse_map`: the length of a valid entity starting at the `&`
/// at `at`, or None.
fn valid_entity_at(st: &[u8], at: usize, flags: i64, _all: bool, _cs: Charset) -> Option<usize> {
    if at >= st.len() {
        return None;
    }
    if st[at] == b'#' {
        let mut i = at + 1;
        let hex = matches!(st.get(i), Some(b'x' | b'X'));
        if hex {
            i += 1;
        }
        let start = i;
        while i < st.len()
            && (if hex {
                st[i].is_ascii_hexdigit()
            } else {
                st[i].is_ascii_digit()
            })
        {
            i += 1;
        }
        if i == start || st.get(i) != Some(&b';') {
            return None;
        }
        let digits = std::str::from_utf8(&st[start..i]).ok()?;
        let cp = u32::from_str_radix(digits, if hex { 16 } else { 10 }).ok()?;
        // without ENT_DISALLOWED this only rejects out-of-range references
        if cp > 0x10FFFF || flags & DISALLOWED != 0 && !numeric_allowed(cp, flags) {
            return None;
        }
        return Some(i + 1 - at);
    }
    let end = st[at..].iter().position(|&c| c == b';').map(|p| at + p)?;
    let name = std::str::from_utf8(&st[at..end]).ok()?;
    table(flags)
        .binary_search_by(|x| x.0.cmp(name))
        .ok()
        .map(|_| end + 1 - at)
}

/// `html_entity_decode`.
fn decode(st: &[u8], flags: i64, all: bool, cs: Charset) -> Vec<u8> {
    let list = table(flags);
    let mut out = Vec::with_capacity(st.len());
    let mut i = 0;
    while i < st.len() {
        if st[i] == b'&'
            && let Some((cp, cp2, used)) = entity_at(st, i, flags, all, list)
        {
            match cs {
                Charset::Utf8 => {
                    for cp in [cp, cp2] {
                        if cp != 0 {
                            let ch = char::from_u32(cp).unwrap_or('\u{FFFD}');
                            out.extend_from_slice(ch.to_string().as_bytes());
                        }
                    }
                }
                Charset::Single(_) | Charset::Multi(_) => match from_uni(cs, cp) {
                    Some(b) if cp2 == 0 => out.push(b),
                    _ => out.extend_from_slice(&st[i..i + used]),
                },
            }
            i += used;
            continue;
        }
        out.push(st[i]);
        i += 1;
    }
    out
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

fn entity_at(
    st: &[u8],
    i: usize,
    flags: i64,
    all: bool,
    list: &[(&str, u32, u32)],
) -> Option<(u32, u32, usize)> {
    let rest = &st[i..];
    if rest.get(1) == Some(&b'#') {
        let hex = matches!(rest.get(2), Some(b'x' | b'X'));
        let start = if hex { 3 } else { 2 };
        let mut j = start;
        while j < rest.len()
            && (if hex {
                rest[j].is_ascii_hexdigit()
            } else {
                rest[j].is_ascii_digit()
            })
        {
            j += 1;
        }
        if j == start || rest.get(j) != Some(&b';') {
            return None;
        }
        let digits = std::str::from_utf8(&rest[start..j]).ok()?;
        let cp = u32::from_str_radix(digits, if hex { 16 } else { 10 }).ok()?;
        // decode uses the stricter rule; HTML5 alone rejects U+000D
        if !cp_allowed(cp, flags)
            || flags & DOCTYPE_MASK == 48 && cp == 0xD
            || !all && !(cp == 0x27 || cp == 0x22 || cp == 0x26 || cp == 0x3C || cp == 0x3E)
        {
            return None;
        }
        return quoted_ok(cp, flags).then_some((cp, 0, j + 1));
    }
    let end = rest.iter().position(|&c| c == b';')?;
    let name = std::str::from_utf8(&rest[1..end]).ok()?;
    let (cp, cp2) = match list.binary_search_by(|x| x.0.cmp(name)) {
        Ok(k) => (list[k].1, list[k].2),
        Err(_) if name == "apos" && flags & (16 | 32) != 0 => (0x27, 0),
        Err(_) => return None,
    };
    quoted_ok(cp, flags).then_some((cp, cp2, end + 1))
}

/// Entities for the quote characters respect the quote flags.
fn quoted_ok(cp: u32, flags: i64) -> bool {
    (cp != 0x27 || flags & QUOTE_SINGLE != 0) && (cp != 0x22 || flags & QUOTE_DOUBLE != 0)
}

/// `get_default_charset`: internal_encoding, then default_charset
fn default_charset(vm: &Vm) -> Vec<u8> {
    for k in [b"internal_encoding".as_slice(), b"default_charset"] {
        if let Some(v) = vm.ini.get(k).filter(|v| !v.is_empty()) {
            return v.to_vec();
        }
    }
    b"UTF-8".to_vec()
}

fn charset_arg(vm: &mut Vm, args: &CallArgs) -> Charset {
    // an empty hint falls back to default_charset
    let hint = match args.get(2).as_deref() {
        Some(Zval::Str(s)) if !s.is_empty() => s.to_vec(),
        Some(v) if !v.is_null() => match vm.zval_to_bytes_silent(v) {
            b if b.is_empty() => default_charset(vm),
            b => b,
        },
        _ => default_charset(vm),
    };
    let cs = charset_of(&hint);
    if !known_charset(&hint) {
        // php_error_docref prefixes the calling function's name
        let m = format!(
            "Charset \"{}\" is not supported, assuming UTF-8",
            String::from_utf8_lossy(&hint)
        );
        let f = vm.current_function_name();
        vm.warn(format!("{f}(): {m}"));
    }
    cs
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

fn htmlspecialchars(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let st = match arg(args, 0) {
        Zval::Str(s) => s.to_vec(),
        v => vm.zval_to_bytes_silent(&v),
    };
    let flags = if has_arg(args, 1) {
        crate::vm::ops::to_long(&arg(args, 1))
    } else {
        3 | 8
    };
    let de = !has_arg(args, 3) || crate::vm::ops::truthy(&arg(args, 3));
    let cs = charset_arg(vm, args);
    Zval::Str(ZStr::new(escape(&st, flags, de, false, cs)))
}

fn htmlentities(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let st = match arg(args, 0) {
        Zval::Str(s) => s,
        _ => ZStr::empty(),
    };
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
    let cs = charset_arg(vm, args);
    Zval::Str(ZStr::new(decode(&st, flags, true, cs)))
}

/// `write_octet_sequence`: the key bytes for a code point in this charset.
fn key_of(cs: Charset, cp: u32) -> Option<Vec<u8>> {
    match cs {
        Charset::Utf8 => char::from_u32(cp).map(|c| c.to_string().into_bytes()),
        Charset::Single(_) => from_uni(cs, cp).map(|b| vec![b]),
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
            Charset::Single(_) => {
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
