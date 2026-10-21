//! ext/standard/html.c: `htmlentities()` / `html_entity_decode()`.
//!
//! The tables are generated from php-src's `ext/standard/html_tables`.

mod ents_basic;
mod ents_basic_apos;
mod ents_html401;
mod ents_html5;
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
use crate::func::BuiltinFn;
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

/// ENT_HTML_DOC_TYPE_MASK
const DOCTYPE_MASK: i64 = 48;
const QUOTE_SINGLE: i64 = 1;
const QUOTE_DOUBLE: i64 = 2;
const IGNORE_ERRORS: i64 = 4;
const SUBSTITUTE_ERRORS: i64 = 8;
const DISALLOWED: i64 = 128;

/// The single-byte encodings `html.c` knows; `None` is UTF-8.
#[derive(Clone, Copy, PartialEq)]
enum Charset {
    Utf8,
    Single(&'static [(u8, u32)]),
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
        // the multi-byte codesets are recognised but only UTF-8 behaviour is
        // implemented (html.c's partial support falls back to byte-wise ops)
        ("BIG5", Charset::Utf8),
        ("950", Charset::Utf8),
        ("GB2312", Charset::Utf8),
        ("936", Charset::Utf8),
        ("BIG5-HKSCS", Charset::Utf8),
        ("Shift_JIS", Charset::Utf8),
        ("SJIS", Charset::Utf8),
        ("932", Charset::Utf8),
        ("SJIS-win", Charset::Utf8),
        ("CP932", Charset::Utf8),
        ("EUCJP", Charset::Utf8),
        ("EUC-JP", Charset::Utf8),
        ("eucJP-win", Charset::Utf8),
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

fn table(flags: i64) -> &'static [(&'static str, u32)] {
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

/// `unicode_cp_is_allowed` for the common document types.
fn cp_allowed(cp: u32, flags: i64) -> bool {
    if flags & DOCTYPE_MASK == 48 {
        // HTML5 disallows C0 controls other than tab/newline/CR
        return !(cp < 0x20 && cp != 0x9 && cp != 0xA && cp != 0xD) && cp != 0x7F;
    }
    cp == 0x9 || cp == 0xA || cp == 0xD || (0x20..=0xD7FF).contains(&cp)
}

fn to_uni(cs: Charset, byte: u8) -> u32 {
    match cs {
        Charset::Utf8 => byte as u32,
        Charset::Single(map) => map
            .iter()
            .find(|(b, _)| *b == byte)
            .map(|(_, cp)| *cp)
            .unwrap_or(0xFFFF),
    }
}

fn from_uni(cs: Charset, cp: u32) -> Option<u8> {
    match cs {
        Charset::Utf8 => (cp < 0x80).then_some(cp as u8),
        Charset::Single(map) => map.iter().find(|(_, c)| *c == cp).map(|(b, _)| *b),
    }
}

/// `php_escape_html_entities_ex`.
fn escape(st: &[u8], flags: i64, double_encode: bool, all: bool, cs: Charset) -> Vec<u8> {
    let enc = encode_table(flags);
    let mut out = Vec::with_capacity(st.len());
    let mut i = 0;
    while i < st.len() {
        let c = st[i];
        if c == b'&' {
            if double_encode || !valid_entity_at(st, i + 1, flags) {
                out.extend_from_slice(b"&amp;");
            } else {
                out.push(b'&');
            }
            i += 1;
            continue;
        }
        // one character in the source charset
        let (cp, len) = match cs {
            Charset::Utf8 if c >= 0x80 => match utf8_at(st, i) {
                Some(v) => v,
                None => {
                    if flags & IGNORE_ERRORS != 0 {
                        i += 1;
                        continue;
                    }
                    if flags & SUBSTITUTE_ERRORS != 0 {
                        out.extend_from_slice("\u{FFFD}".as_bytes());
                        i += 1;
                        continue;
                    }
                    return Vec::new();
                }
            },
            Charset::Utf8 => (c as u32, 1),
            Charset::Single(_) => (to_uni(cs, c), 1),
        };
        if cp == 0xFFFF {
            out.extend_from_slice(&st[i..i + len]);
            i += len;
            continue;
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
        if flags & DISALLOWED != 0 && !cp_allowed(cp, flags) {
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

fn utf8_at(st: &[u8], i: usize) -> Option<(u32, usize)> {
    let b = st[i];
    let len = match b {
        0xC2..=0xDF => 2,
        0xE0..=0xEF => 3,
        0xF0..=0xF4 => 4,
        _ => return None,
    };
    if i + len > st.len() {
        return None;
    }
    let s = std::str::from_utf8(&st[i..i + len]).ok()?;
    s.chars().next().map(|c| (c as u32, len))
}

/// `unescape_inverse_map`: is there a valid entity right after `&` at `at`?
fn valid_entity_at(st: &[u8], at: usize, flags: i64) -> bool {
    if at >= st.len() {
        return false;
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
        return i > start && st.get(i) == Some(&b';');
    }
    let Some(end) = st[at..].iter().position(|&c| c == b';').map(|p| at + p) else {
        return false;
    };
    let name = std::str::from_utf8(&st[at..end]).unwrap_or("");
    table(flags).binary_search_by(|x| x.0.cmp(name)).is_ok()
}

/// `html_entity_decode`.
fn decode(st: &[u8], flags: i64, cs: Charset) -> Vec<u8> {
    let list = table(flags);
    let mut out = Vec::with_capacity(st.len());
    let mut i = 0;
    while i < st.len() {
        if st[i] == b'&' {
            if let Some((cp, used)) = entity_at(st, i, flags, list) {
                match cs {
                    Charset::Utf8 => {
                        let ch = char::from_u32(cp).unwrap_or('\u{FFFD}');
                        out.extend_from_slice(ch.to_string().as_bytes());
                    }
                    Charset::Single(_) => match from_uni(cs, cp) {
                        Some(b) => out.push(b),
                        None => out.extend_from_slice(&st[i..i + used]),
                    },
                }
                i += used;
                continue;
            }
        }
        out.push(st[i]);
        i += 1;
    }
    out
}

fn entity_at(st: &[u8], i: usize, flags: i64, list: &[(&str, u32)]) -> Option<(u32, usize)> {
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
        let mut cp = u32::from_str_radix(digits, if hex { 16 } else { 10 }).ok()?;
        if flags & DISALLOWED != 0 && !cp_allowed(cp, flags) {
            cp = 0xFFFD;
        }
        return Some((cp, j + 1));
    }
    let end = rest.iter().position(|&c| c == b';')?;
    let name = std::str::from_utf8(&rest[1..end]).ok()?;
    if let Ok(k) = list.binary_search_by(|x| x.0.cmp(name)) {
        return Some((list[k].1, end + 1));
    }
    if name == "apos" && flags & (16 | 32) != 0 {
        return Some((0x27, end + 1));
    }
    None
}

fn charset_arg(vm: &mut Vm, args: &[Zval]) -> Charset {
    let hint = match args.get(2) {
        Some(Zval::Str(s)) if !s.is_empty() => s.to_vec(),
        Some(v) if !v.is_null() => vm.zval_to_bytes_silent(v),
        _ => match vm.ini.get(b"default_charset".as_slice()) {
            Some(v) if !v.is_empty() => v.to_vec(),
            _ => b"UTF-8".to_vec(),
        },
    };
    let cs = charset_of(&hint);
    if !known_charset(&hint) {
        // php_error_docref prefixes the calling function's name
        let m = format!(
            "Charset \"{}\" is not supported, assuming UTF-8",
            String::from_utf8_lossy(&hint)
        );
        let f = vm.current_function_name();
        vm.warn(&format!("{f}(): {m}"));
    }
    cs
}

fn htmlspecialchars(vm: &mut Vm, args: &mut [Zval]) -> Zval {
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

fn htmlentities(vm: &mut Vm, args: &mut [Zval]) -> Zval {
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
    Zval::Str(ZStr::new(escape(&st, flags, de, true, cs)))
}

fn html_entity_decode(vm: &mut Vm, args: &mut [Zval]) -> Zval {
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
    Zval::Str(ZStr::new(decode(&st, flags, cs)))
}

/// `write_octet_sequence`: the key bytes for a code point in this charset.
fn key_of(cs: Charset, cp: u32) -> Option<Vec<u8>> {
    match cs {
        Charset::Utf8 => char::from_u32(cp).map(|c| c.to_string().into_bytes()),
        Charset::Single(_) => from_uni(cs, cp).map(|b| vec![b]),
    }
}

fn get_html_translation_table(vm: &mut Vm, args: &mut [Zval]) -> Zval {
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
        // the fixed special-character set
        for (cp, e) in [(0x22, "quot"), (0x26, "amp"), (0x3C, "lt"), (0x3E, "gt")] {
            if let Some(k) = key_of(cs, cp) {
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
            }
            Charset::Single(_) => {
                for byte in 0..=0xFFu8 {
                    let cp = to_uni(cs, byte);
                    if cp == 0xFFFF || !quoted(cp) {
                        continue;
                    }
                    let enc = encode_table(flags);
                    if let Ok(k) = enc.binary_search_by_key(&cp, |x| x.0) {
                        put(vec![byte], enc[k].1);
                    }
                }
            }
        }
    }
    Zval::arr(a)
}

pub static FUNCS: &[(&str, BuiltinFn)] = &[
    ("htmlspecialchars", htmlspecialchars),
    ("htmlentities", htmlentities),
    ("html_entity_decode", html_entity_decode),
    ("get_html_translation_table", get_html_translation_table),
];
