//! ext/mbstring.
//!
//! Decoding yields `(codepoint, byte span)` units so the character-oriented
//! functions can index and slice; the CJK tables live in `mb_tables`.
//!
//! `mb_output_handler()` reuses the same conversion machinery to transcode
//! the output buffer to `mb_http_output()`.

use super::mb_tables::{self, Info, Kind};
use super::{arg, has_arg};
use crate::args::Arguments as CallArgs;
use crate::array::ArrayHandle;
use crate::array::{Key, ZArray};
use crate::byte_buffer::{ByteBuffer, ByteOutput};
use crate::vm::Vm;
use crate::vm::ops::to_long;
use crate::zval::{ZStr, Zval};

pub type Enc = &'static Info;

/// PHP_OUTPUT_HANDLER_START / _FINAL
const OB_START: i64 = 1;
const OB_FINAL: i64 = 8;

/// marker for a byte sequence that is invalid in its encoding
const BAD: u32 = 0xFFFF_FFFF;

#[derive(Clone, Copy)]
pub enum Mode {
    None,
    /// substitute character for both bad input and unmappable output
    Char(u32),
    /// bad input uses the substitute character, output the `U+XXXX` marker
    Long(u32),
    /// bad input uses the substitute character, output the `&#xXXXX;` marker
    Entity(u32),
}

/// MBSTRG(current_filter_illegal_substchar), '?' until set
fn subst_char(vm: &Vm) -> u32 {
    match vm.ext.mb_subst_char {
        0 => 63,
        c => c,
    }
}

fn mode(vm: &Vm) -> Mode {
    match vm.ext.mb_substitute {
        0 | 63 => Mode::Char(63),
        -1 => Mode::None,
        -2 => Mode::Long(subst_char(vm)),
        -3 => Mode::Entity(subst_char(vm)),
        c => Mode::Char(c as u32),
    }
}

/// the substitute character for an illegal input unit, if any
fn bad_subst(m: Mode) -> Option<u32> {
    match m {
        Mode::None => None,
        Mode::Char(c) => Some(c),
        Mode::Long(c) | Mode::Entity(c) => Some(c),
    }
}

// Resolve common canonical names at compile time so changes to the
// generated table's order cannot silently select a different encoding.
macro_rules! canonical {
    ($name:literal) => {
        &mb_tables::ENCODINGS[const {
            let mut i = 0;
            while !matches!(mb_tables::ENCODINGS[i].name.as_bytes(), $name) {
                i += 1;
            }
            i
        }]
    };
}

/// `mbfl_name2encoding_ex`: canonical name, then MIME name, then aliases.
#[inline]
pub fn lookup(name: &[u8]) -> Option<Enc> {
    match name.len() {
        5 if name.eq_ignore_ascii_case(b"UTF-8") => Some(utf8()),
        4 if name.eq_ignore_ascii_case(b"UTF8") => Some(utf8()),
        5 if name.eq_ignore_ascii_case(b"ASCII") => Some(canonical!(b"ASCII")),
        4 if name.eq_ignore_ascii_case(b"8bit") => Some(canonical!(b"8bit")),
        10 if name.eq_ignore_ascii_case(b"ISO-8859-1") => Some(canonical!(b"ISO-8859-1")),
        _ => lookup_table(name),
    }
}

fn lookup_table(name: &[u8]) -> Option<Enc> {
    // the table is sorted by lowercased name: binary search, comparing
    // case-insensitively without allocating or hashing
    let i = ENCODING_MAP
        .binary_search_by(|(k, _)| {
            let a = k.as_bytes();
            let n = a.len().min(name.len());
            for i in 0..n {
                let o = a[i].cmp(&name[i].to_ascii_lowercase());
                if o != std::cmp::Ordering::Equal {
                    return o;
                }
            }
            a.len().cmp(&name.len())
        })
        .ok()?;
    Some(ENCODING_MAP[i].1)
}

/// Lowercased canonical names, MIME names and aliases, sorted for lookup.
/// Scanning the 80-entry table three times per call showed up in
/// conversion-heavy profiles.
static ENCODING_MAP: std::sync::LazyLock<Vec<(String, Enc)>> = std::sync::LazyLock::new(|| {
    let mut v: Vec<(String, Enc)> = Vec::new();
    let mut push = |k: &str, e: Enc| {
        if !v.iter().any(|(have, _)| have.eq_ignore_ascii_case(k)) {
            v.push((k.to_ascii_lowercase(), e));
        }
    };
    // canonical names win over MIME names, which win over aliases
    for e in mb_tables::ENCODINGS {
        push(e.name, e);
    }
    for e in mb_tables::ENCODINGS {
        if !e.mime.is_empty() {
            push(e.mime, e);
        }
    }
    for e in mb_tables::ENCODINGS {
        for a in e.aliases {
            push(a, e);
        }
    }
    v.sort_by(|a, b| a.0.cmp(&b.0));
    v
});

/// `mbfl_name2encoding`'s `strlen(name)`: the name stops at a NUL byte.
fn cstr(b: &[u8]) -> &[u8] {
    &b[..b.iter().position(|&c| c == 0).unwrap_or(b.len())]
}

type ReverseEncodingMap = Vec<(u32, u8)>;

/// `php_mb_get_encoding`: the name is read as a C string, and a bad one is a
/// ValueError. `None` means the caller must return without a value.
/// Reverse map (codepoint -> first byte) for a single-byte encoding table,
/// built once per table. The linear scan it replaces dominated conversion
/// profiles; the cache is a short vec keyed by table address because there are
/// only ~20 tables and a hash map cost more than the scan.
fn single_rev(t: &'static [u16; 256]) -> std::rc::Rc<ReverseEncodingMap> {
    thread_local! {
        static CACHE: std::cell::RefCell<Vec<(usize, std::rc::Rc<ReverseEncodingMap>)>> =
            const { std::cell::RefCell::new(Vec::new()) };
    }
    CACHE.with(|c| {
        let mut c = c.borrow_mut();
        let key = t.as_ptr() as usize;
        if let Some((_, m)) = c.iter().find(|(k, _)| *k == key) {
            return m.clone();
        }
        let mut m: ReverseEncodingMap = Vec::with_capacity(256);
        for (b, &cp) in t.iter().enumerate() {
            if cp != 0xFFFF {
                m.push((cp as u32, b as u8));
            }
        }
        m.sort_by_key(|&(cp, _)| cp);
        // first occurrence wins, like the `position` scan it replaces
        m.dedup_by_key(|&mut (cp, _)| cp);
        let m = std::rc::Rc::new(m);
        c.push((key, m.clone()));
        m
    })
}

/// First byte encoding `cp` in a `single_rev` map.
fn single_byte(m: &[(u32, u8)], cp: u32) -> Option<u8> {
    m.binary_search_by_key(&cp, |&(c, _)| c)
        .ok()
        .map(|i| m[i].1)
}

fn get_encoding(vm: &mut Vm, name: &[u8], argno: usize) -> Option<Enc> {
    let name = cstr(name);
    match lookup(name) {
        Some(e) => {
            deprecate_codec(vm, e);
            Some(e)
        }
        None => {
            vm.arg_error(
                "ValueError",
                argno,
                &format!(
                    "must be a valid encoding, \"{}\" given",
                    String::from_utf8_lossy(name)
                ),
            );
            None
        }
    }
}

fn utf8() -> Enc {
    canonical!(b"UTF-8")
}

#[test]
fn common_encodings_match_lookup_table() {
    for (name, enc) in ENCODING_MAP.iter() {
        for spelling in [name.clone(), name.to_ascii_uppercase()] {
            assert!(
                std::ptr::eq(lookup(spelling.as_bytes()).unwrap(), *enc),
                "{spelling}"
            );
        }
    }
}

/// `MBFL_ENCTYPE_GL_UNSAFE`: encodings flex cannot scan in place because
/// their bytes collide with the grammar's tokens.
pub fn gl_unsafe(e: Enc) -> bool {
    matches!(
        e.kind,
        Kind::Utf7
            | Kind::Utf7Imap
            | Kind::HtmlEntities
            | Kind::Base64
            | Kind::QPrint
            | Kind::Iso2022Jp
            // mbfl does not flag these GL-unsafe, but their NUL bytes make the
            // lexer scan them only after conversion
            | Kind::Utf16
            | Kind::Utf16Be
            | Kind::Utf16Le
            | Kind::Utf32
            | Kind::Utf32Be
            | Kind::Utf32Le
            | Kind::Ucs2
            | Kind::Ucs2Be
            | Kind::Ucs2Le
            | Kind::Ucs4
            | Kind::Ucs4Be
            | Kind::Ucs4Le
    ) || matches!(
        e.name,
        "SJIS"
            | "SJIS-win"
            | "SJIS-mac"
            | "SJIS-2004"
            | "SJIS-Mobile#DOCOMO"
            | "SJIS-Mobile#KDDI"
            | "SJIS-Mobile#SOFTBANK"
            | "CP932"
            | "JIS"
            | "ISO-2022-JP"
            | "ISO-2022-JP-2004"
            | "ISO-2022-JP-MS"
            | "ISO-2022-JP-MOBILE#KDDI"
            | "ISO-2022-KR"
            | "GB18030"
            | "GB18030-2022"
            | "CP936"
            | "BIG-5"
            | "CP950"
            | "HZ"
    )
}

/// `php_mb_encoding_converter`: convert between two encodings without a
/// VM (the scanner has none); bad input becomes `?`.
pub fn convert_script(from: Enc, to: Enc, input: &[u8]) -> Vec<u8> {
    if from.name == to.name {
        return input.to_vec();
    }
    let m = Mode::Char(b'?' as u32);
    if is_codec(from.kind) {
        let cps = codec_decode(from.kind, input);
        return if is_codec(to.kind) {
            codec_encode(to.kind, &cps)
        } else {
            encode_cps(to, &cps, m)
        };
    }
    if is_codec(to.kind) {
        let cps: Vec<u32> = units(from, input)
            .iter()
            .map(|u| if u.is_bad() { b'?' as u32 } else { u.cp })
            .collect();
        return codec_encode(to.kind, &cps);
    }
    encode(to, &units(from, input), m)
}

/// `php_get_internal_encoding`: internal_encoding, then default_charset,
/// then UTF-8. `mb_internal_encoding()` overrides both.
pub fn current(vm: &Vm) -> Enc {
    if let Some(e) = vm.ext.mb_internal {
        return e;
    }
    for k in [
        b"mbstring.internal_encoding".as_slice(),
        b"internal_encoding",
        b"default_charset",
    ] {
        if let Some(v) = vm.ini.get(k).filter(|v| !v.is_empty())
            && let Some(e) = lookup(v.as_bytes())
        {
            return e;
        }
    }
    utf8()
}

/// The encoding argument of the function `name`; None means a ValueError
/// was raised.
fn enc_arg(vm: &mut Vm, a: &CallArgs, idx: usize, argno: usize) -> Option<Enc> {
    match a.string_value(idx) {
        Some(s) => get_encoding(vm, s.as_bytes(), argno),
        _ => Some(current(vm)),
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Unit {
    pub(crate) cp: u32,
    pub(crate) start: usize,
    pub(crate) len: usize,
}

impl Unit {
    fn is_bad(&self) -> bool {
        self.cp == BAD
    }
}

// ---------------------------------------------------------------- decoding

fn jis0208(row: u32, cell: u32) -> u32 {
    if !(0x21..=0x7E).contains(&row) || !(0x21..=0x7E).contains(&cell) {
        return BAD;
    }
    let i = ((row - 0x21) * 94 + (cell - 0x21)) as usize;
    match mb_tables::JIS0208.get(i) {
        Some(&cp) if cp != 0 => cp as u32,
        _ => BAD,
    }
}

fn halfwidth(c: u32) -> bool {
    (0xFF61..=0xFF9F).contains(&c)
}

/// `mb_utf8_to_wchar`: an ill-formed sequence yields one bad unit per byte it
/// rejects, so a bad lead byte is re-examined from the next byte on.
fn utf8_units(s: &[u8]) -> Vec<Unit> {
    let mut out = Vec::new();
    let e = s.len();
    let mut p = 0;
    while p < e {
        let start = p;
        let c = s[p];
        p += 1;
        let cp = if c < 0x80 {
            c as u32
        } else if c < 0xC2 {
            BAD
        } else if c <= 0xDF {
            if p < e {
                let c2 = s[p];
                p += 1;
                if c2 & 0xC0 != 0x80 {
                    p -= 1;
                    BAD
                } else {
                    (((c & 0x1F) as u32) << 6) | (c2 & 0x3F) as u32
                }
            } else {
                BAD
            }
        } else if c <= 0xEF {
            if e - p >= 2 {
                let (c2, c3) = (s[p], s[p + 1]);
                p += 2;
                if c2 & 0xC0 != 0x80 || (c == 0xE0 && c2 < 0xA0) || (c == 0xED && c2 >= 0xA0) {
                    p -= 2;
                    BAD
                } else if c3 & 0xC0 != 0x80 {
                    p -= 1;
                    BAD
                } else {
                    (((c & 0xF) as u32) << 12) | (((c2 & 0x3F) as u32) << 6) | (c3 & 0x3F) as u32
                }
            } else {
                if p < e
                    && (c != 0xE0 || s[p] >= 0xA0)
                    && (c != 0xED || s[p] < 0xA0)
                    && (s[p] & 0xC0) == 0x80
                {
                    p += 1;
                    if p < e && (s[p] & 0xC0) == 0x80 {
                        p += 1;
                    }
                }
                BAD
            }
        } else if c <= 0xF4 {
            if e - p >= 3 {
                let (c2, c3, c4) = (s[p], s[p + 1], s[p + 2]);
                p += 3;
                if c2 & 0xC0 != 0x80 || (c == 0xF0 && c2 < 0x90) || (c == 0xF4 && c2 >= 0x90) {
                    p -= 3;
                    BAD
                } else if c3 & 0xC0 != 0x80 {
                    p -= 2;
                    BAD
                } else if c4 & 0xC0 != 0x80 {
                    p -= 1;
                    BAD
                } else {
                    (((c & 0x7) as u32) << 18)
                        | (((c2 & 0x3F) as u32) << 12)
                        | (((c3 & 0x3F) as u32) << 6)
                        | (c4 & 0x3F) as u32
                }
            } else {
                if p < e {
                    let c2 = s[p];
                    if (c == 0xF0 && c2 >= 0x90)
                        || (c == 0xF4 && c2 < 0x90)
                        || (0xF1..=0xF3).contains(&c)
                    {
                        while p < e && (s[p] & 0xC0) == 0x80 {
                            p += 1;
                        }
                    }
                }
                BAD
            }
        } else {
            BAD
        };
        out.push(Unit {
            cp,
            start,
            len: p - start,
        });
    }
    out
}

fn utf16_units(s: &[u8], le: bool) -> Vec<Unit> {
    let mut out = Vec::new();
    let mut i = 0;
    let u16at = |i: usize| -> u32 {
        let (a, b) = (s[i] as u32, s[i + 1] as u32);
        if le { a | (b << 8) } else { (a << 8) | b }
    };
    while i + 1 < s.len() {
        let u = u16at(i);
        if (0xD800..0xDC00).contains(&u) {
            if i + 3 < s.len() {
                let l = u16at(i + 2);
                if (0xDC00..0xE000).contains(&l) {
                    out.push(Unit {
                        cp: 0x10000 + ((u - 0xD800) << 10) + (l - 0xDC00),
                        start: i,
                        len: 4,
                    });
                    i += 4;
                    continue;
                }
            }
            out.push(Unit {
                cp: BAD,
                start: i,
                len: 2,
            });
        } else if (0xDC00..0xE000).contains(&u) {
            out.push(Unit {
                cp: BAD,
                start: i,
                len: 2,
            });
        } else {
            out.push(Unit {
                cp: u,
                start: i,
                len: 2,
            });
        }
        i += 2;
    }
    if i < s.len() {
        out.push(Unit {
            cp: BAD,
            start: i,
            len: s.len() - i,
        });
    }
    out
}

fn ucs2_units(s: &[u8], le: bool) -> Vec<Unit> {
    let mut out = Vec::new();
    let mut i = 0;
    while i + 1 < s.len() {
        let (a, b) = (s[i] as u32, s[i + 1] as u32);
        out.push(Unit {
            cp: if le { a | (b << 8) } else { (a << 8) | b },
            start: i,
            len: 2,
        });
        i += 2;
    }
    if i < s.len() {
        out.push(Unit {
            cp: BAD,
            start: i,
            len: 1,
        });
    }
    out
}

/// UCS-4/UTF-32 with no explicit byte order: a leading BOM picks one and is
/// consumed; without one the big-endian decoder is used.
fn utf32_bom(s: &[u8], ucs4: bool) -> Vec<Unit> {
    let mut le = false;
    let mut skip = 0;
    if s.len() >= 4 {
        match u32::from_be_bytes([s[0], s[1], s[2], s[3]]) {
            0xFFFE_0000 => {
                le = true;
                skip = 4;
            }
            0x0000_FEFF => skip = 4,
            _ => {}
        }
    }
    let mut out = utf32_units(&s[skip..], le, ucs4);
    for u in &mut out {
        u.start += skip;
    }
    out
}

fn utf32_units(s: &[u8], le: bool, ucs4: bool) -> Vec<Unit> {
    let mut out = Vec::new();
    let mut i = 0;
    while i + 3 < s.len() {
        let b = [
            s[i] as u32,
            s[i + 1] as u32,
            s[i + 2] as u32,
            s[i + 3] as u32,
        ];
        let cp = if le {
            b[0] | (b[1] << 8) | (b[2] << 16) | (b[3] << 24)
        } else {
            (b[0] << 24) | (b[1] << 16) | (b[2] << 8) | b[3]
        };
        // UCS-4 stores any 32-bit value; UTF-32 rejects surrogates and >0x10FFFF
        let ok = ucs4 || (cp < 0x110000 && !(0xD800..0xE000).contains(&cp));
        out.push(Unit {
            cp: if ok { cp } else { BAD },
            start: i,
            len: 4,
        });
        i += 4;
    }
    if i < s.len() {
        out.push(Unit {
            cp: BAD,
            start: i,
            len: s.len() - i,
        });
    }
    out
}

/// `SJIS_DECODE`: a Shift_JIS pair as 7-bit kuten row/cell.
fn sjis_kuten(lead: u8, trail: u8) -> u32 {
    let mut row = if lead < 0xA0 {
        ((lead as u32 - 0x81) << 1) + 0x21
    } else {
        ((lead as u32 - 0xC1) << 1) + 0x21
    };
    let mut cell = trail as u32;
    if trail < 0x9F {
        if trail < 0x7F {
            cell += 1;
        }
        cell -= 0x20;
    } else {
        row += 1;
        cell -= 0x7E;
    }
    (row - 0x21) * 94 + cell - 0x21
}

/// `mb_sjismac_to_wchar`: one Shift_JIS-mac character, which may decode to
/// several codepoints (the Apple gaiji entries). `None` is bad input.
fn sjismac_char(lead: u8, trail: u8) -> Option<Vec<u32>> {
    let s = sjis_kuten(lead, trail);
    let w = if s <= 0x89 {
        match s {
            0x1C => return Some(vec![0x2014]),
            0x1F => return Some(vec![0xFF3C]),
            0x20 => return Some(vec![0x301C]),
            0x21 => return Some(vec![0x2016]),
            0x3C => return Some(vec![0x2212]),
            0x50 => return Some(vec![0xA2]),
            0x51 => return Some(vec![0xA3]),
            0x89 => return Some(vec![0xAC]),
            _ => jis0208(s / 94 + 0x21, s % 94 + 0x21),
        }
    } else {
        let mut w = BAD;
        if (0x2F0..=0x3A3).contains(&s) {
            for &[a, b, base] in &mb_tables::MAC_CODE_TBL {
                if (a as u32..=b as u32).contains(&s) {
                    w = s - a as u32 + base as u32;
                    break;
                }
            }
        }
        if w == BAD && (0x340..=0x523).contains(&s) {
            for row in &mb_tables::MAC_CODE_TBL_M {
                if s == row[0] as u32 {
                    let n = match row[1] {
                        0xF860 => 3,
                        0xF861 => 4,
                        _ => 5,
                    };
                    return Some(row[1..=n].iter().map(|&c| c as u32).collect());
                }
            }
        }
        if w == BAD && (0x3AC..=0x20A5).contains(&s) {
            for (i, &[a, b]) in mb_tables::MAC_CODE_OFST_TBL.iter().enumerate() {
                if (a as u32..=b as u32).contains(&s) {
                    let maps: [&[u16]; 8] = [
                        &mb_tables::MAC_MAP1,
                        &mb_tables::MAC_MAP2,
                        &mb_tables::MAC_MAP3,
                        &mb_tables::MAC_MAP4,
                        &mb_tables::MAC_MAP5,
                        &mb_tables::MAC_MAP6,
                        &mb_tables::MAC_MAP7,
                        &mb_tables::MAC_MAP8,
                    ];
                    let w2 = maps[i][(s - a as u32) as usize] as u32;
                    if w2 == 0 {
                        return None;
                    }
                    let mut out = vec![w2];
                    if (0x43E..=0x441).contains(&s) {
                        out.push(0xF87A);
                    } else if s == 0x3B1 || s == 0x3B7 {
                        out.push(0xF87F);
                    } else if matches!(s, 0x4B8 | 0x4B9 | 0x4C4) {
                        out.push(0x20DD);
                    } else if matches!(
                        s,
                        0x1ED9 | 0x1EDA | 0x1EE8 | 0x1EF3 | 0x1F05 | 0x1F06 | 0x1F18
                    ) || (0x1EF5..=0x1EFB).contains(&s)
                        || (0x1FF2..=0x20A5).contains(&s)
                    {
                        out.push(0xF87E);
                    }
                    return Some(out);
                }
            }
        }
        if w == BAD {
            w = jis0208(s / 94 + 0x21, s % 94 + 0x21);
        }
        w
    };
    (w != BAD).then_some(vec![w])
}

/// `SJIS_ENCODE`: a 7-bit kuten row/cell as a Shift_JIS code.
fn sjis_code(row: u32, cell: u32) -> u32 {
    let lead = ((row - 1) >> 1) + if row < 0x5F { 0x71 } else { 0xB1 };
    let mut trail = cell;
    if row & 1 == 1 {
        if cell < 0x60 {
            trail -= 1;
        }
        trail += 0x20;
    } else {
        trail += 0x7E;
    }
    (lead << 8) | trail
}

/// One kuten index as the Shift_JIS pair the encoder writes.
fn kuten_code(s: u32) -> u32 {
    sjis_code(s / 94 + 0x21, s % 94 + 0x21)
}

fn mac_gaiji(cp: u32) -> Option<u32> {
    for &[a, b, base] in &mb_tables::MAC_R_TBL {
        if (a as u32..=b as u32).contains(&cp) {
            return Some(kuten_code(cp - a as u32 + base as u32));
        }
    }
    let maps: [&[u16]; 5] = [
        &mb_tables::MAC_R_MAP4,
        &mb_tables::MAC_R_MAP7,
        &mb_tables::MAC_R_MAP8,
        &mb_tables::MAC_R_MAP9,
        &mb_tables::MAC_R_MAP10,
    ];
    for (i, &[a, b]) in mb_tables::MAC_R_MAP.iter().enumerate() {
        if (a as u32..=b as u32).contains(&cp) {
            let s = maps[i][(cp - a as u32) as usize] as u32;
            return (s != 0).then(|| kuten_code(s));
        }
    }
    for &[a, b] in &mb_tables::MAC_WCHAR_TBL {
        if cp == a as u32 {
            return Some(kuten_code(b as u32));
        }
    }
    None
}

/// `mb_wchar_to_sjismac` for a codepoint with no combining form: the Shift_JIS
/// code, a single byte below 0x100.
fn mac_encode_cp(cp: u32) -> Option<u32> {
    match cp {
        0x5C => return Some(0x80),
        0xA9 => return Some(0xFD),
        0x2122 => return Some(0xFE),
        0x2014 => return Some(0x815C),
        0x2116 => return Some(sjis_code(0x2C, 0x1D)),
        0xA0 => return Some(0xA0),
        0xA5 => return Some(0x5C),
        0xFF3C => return Some(sjis_code(0x21, 0x40)),
        0x203E | 0xAF => return Some(sjis_code(0x21, 0x31)),
        0xFF5E => return Some(sjis_code(0x21, 0x41)),
        _ => {}
    }
    if cp < 0x80 {
        return Some(cp);
    }
    if halfwidth(cp) {
        return Some(cp - 0xFF61 + 0xA1);
    }
    if let Some((row, cell)) = jis_pos(cp) {
        return Some(sjis_code(row, cell));
    }
    mac_gaiji(cp)
}

/// `process_s_form`: the second codepoint of a combining pair. The groups are
/// the four trailing blocks of `s_form_tbl`.
fn mac_s_form(w: u32, w2: u32) -> Option<u32> {
    let (start, len) = match w2 {
        0xF87E => (0, 34),
        0xF87F => (34, 3),
        0x20DD => (37, 3),
        0xF87A => (40, 4),
        _ => return None,
    };
    mb_tables::MAC_S_FORM_TBL[start..start + len]
        .iter()
        .position(|&c| c as u32 == w)
        .map(|i| mb_tables::MAC_S_FORM_SJIS_TBL[start + i] as u32)
}

/// The `code_tbl_m` row an Apple transcoding hint starts.
fn mac_hint_row(w: u32, w2: u32) -> Option<&'static [u16; 6]> {
    mb_tables::MAC_CODE_TBL_M
        .iter()
        .find(|r| r[1] as u32 == w && r[2] as u32 == w2)
}

/// how many codepoints a transcoding hint sequence holds
fn mac_hint_width(w: u32) -> usize {
    (w - 0xF860) as usize + 3
}

fn sjis_units(s: &[u8], mac: bool) -> Vec<Unit> {
    if mac {
        return sjismac_units(s);
    }
    let mut out = Vec::new();
    let mut i = 0;
    while i < s.len() {
        let c = s[i];
        let mut unit = |cp: u32, len: usize| {
            out.push(Unit { cp, start: i, len });
        };
        if c < 0x80 {
            unit(c as u32, 1);
            i += 1;
        } else if (0xA1..=0xDF).contains(&c) {
            unit(0xFF61 + (c as u32 - 0xA1), 1);
            i += 1;
        } else {
            // SJIS only uses leads 0x81-0x9F and 0xE0-0xEF
            let lead = (0x81..=0x9F).contains(&c) || (0xE0..=0xEF).contains(&c);
            let Some(&t) = s.get(i + 1) else {
                unit(BAD, 1);
                i += 1;
                continue;
            };
            let idx = sjis_mobile_kuten(c, t);
            let w = if lead && (0..7808).contains(&idx) {
                jis0208_idx(idx as u32)
            } else {
                0
            };
            if w != 0 {
                unit(w, 2);
                i += 2;
            } else {
                // a bad lead byte is not consumed with its trail
                let n = if lead { 2 } else { 1 };
                unit(BAD, n);
                i += n;
            }
        }
    }
    out
}

/// `mb_sjismac_to_wchar`, the single-byte rules and pair decode. Every unit
/// covers the bytes it consumed; a bad trail byte is not consumed.
fn sjismac_units(s: &[u8]) -> Vec<Unit> {
    let mut out = Vec::new();
    let mut i = 0;
    let push = |out: &mut Vec<Unit>, cp: u32, start: usize, len: usize| {
        out.push(Unit { cp, start, len });
    };
    while i < s.len() {
        let c = s[i];
        let n = out.len();
        if c <= 0x80 || c == 0xA0 {
            let cp = match c {
                0x5C => 0xA5,
                0x80 => 0x5C,
                _ => c as u32,
            };
            push(&mut out, cp, i, 1);
            i += 1;
        } else if (0xA1..=0xDF).contains(&c) {
            push(&mut out, 0xFEC0 + c as u32, i, 1);
            i += 1;
        } else if c <= 0xED {
            if i + 1 >= s.len() {
                push(&mut out, BAD, i, 1);
                i += 1;
                continue;
            }
            // the trail byte is consumed even when it is invalid; the tables
            // then yield a kuten index past the end of JIS X 0208
            let t = s[i + 1];
            let valid_trail = (0x40..=0xFC).contains(&t) && t != 0x7F;
            match sjismac_char(c, t).filter(|_| valid_trail) {
                Some(cps) => {
                    for cp in cps {
                        push(&mut out, cp, i, 2);
                    }
                }
                None => push(&mut out, BAD, i, 2),
            }
            i += 2;
        } else if c == 0xFD {
            push(&mut out, 0xA9, i, 1);
            i += 1;
        } else if c == 0xFE {
            push(&mut out, 0x2122, i, 1);
            i += 1;
        } else if c == 0xFF {
            push(&mut out, 0x2026, i, 1);
            push(&mut out, 0xF87F, i, 1);
            i += 1;
        } else {
            push(&mut out, BAD, i, 1);
            i += 1;
        }
        debug_assert!(out.len() > n);
    }
    out
}

// ---- mobile phone (emoji) encodings: mbfilter_cjk.c / mbfilter_utf8.c

/// the two-emoji kuten index for a codepoint, from the vendor tables
fn emoji_uni2kuten(kind: Kind, c: u32) -> Option<u32> {
    let s = match (kind, c) {
        (Kind::SjisDocomo | Kind::Utf8Docomo, 0xA9) => 0x29B5,
        (Kind::SjisDocomo | Kind::Utf8Docomo, 0xAE) => 0x29BA,
        (Kind::SjisKddi | Kind::Utf8KddiA | Kind::Utf8KddiB | Kind::Iso2022JpKddi, 0xA9) => 0x27DC,
        (Kind::SjisKddi | Kind::Utf8KddiA | Kind::Utf8KddiB | Kind::Iso2022JpKddi, 0xAE) => 0x27DD,
        (Kind::SjisSb | Kind::Utf8Sb, 0xA9) => 0x2855,
        (Kind::SjisSb | Kind::Utf8Sb, 0xAE) => 0x2856,
        _ => emoji_uni2code(kind, c)?,
    };
    Some(s)
}

/// `NFLAGS`: an uppercase letter as its Regional Indicator codepoint.
fn nflags(c: u8) -> u32 {
    0x1F1A5 + c as u32
}

/// `nflags_s` (`mbfilter_cjk.c`): the country codes the vendors cover.
const NFLAGS_S: [[u8; 2]; 10] = [
    *b"CN", *b"DE", *b"ES", *b"FR", *b"GB", *b"IT", *b"JP", *b"KR", *b"RU", *b"US",
];
const NFLAGS_CODE_KDDI: [u32; 10] = [
    0x2549, 0x2546, 0x24C0, 0x2545, 0x2548, 0x2547, 0x2750, 0x254A, 0x24C1, 0x27F7,
];
const NFLAGS_CODE_SB: [u32; 10] = [
    0x2B0A, 0x2B05, 0x2B08, 0x2B04, 0x2B07, 0x2B06, 0x2B02, 0x2B0B, 0x2B09, 0x2B03,
];

fn flag_codes(table: &[u32; 10], w: u32, w2: u32) -> Option<u32> {
    if !(nflags(b'B')..=nflags(b'U')).contains(&w2) {
        return None;
    }
    (0..10)
        .find(|&i| w == nflags(NFLAGS_S[i][0]) && w2 == nflags(NFLAGS_S[i][1]))
        .map(|i| table[i])
}

/// `convert_emoji_cp`: the 16-bit tables store the low bits of the codepoint.
fn convert_emoji_cp(cp: u32) -> u32 {
    if cp > 0xF000 {
        cp + 0x10000
    } else if cp > 0xE000 {
        cp + 0xF0000
    } else {
        cp
    }
}

/// `mbfilter_conv_r_map_tbl`: a Private Use codepoint back to its kuten index.
fn pua_rev(c: u32, map: &[[u16; 3]]) -> Option<u32> {
    map.iter()
        .find(|r| {
            let (lo, hi, base) = (r[0] as u32, r[1] as u32, r[2] as u32);
            (base..=base + hi - lo).contains(&c)
        })
        .map(|r| c + r[0] as u32 - r[2] as u32)
}

/// `mbfilter_conv_map_tbl`: a kuten index as its Private Use codepoint.
fn pua_fwd(s: u32, map: &[[u16; 3]]) -> Option<u32> {
    map.iter()
        .find(|r| (r[0] as u32..=r[1] as u32).contains(&s))
        .map(|r| s - r[0] as u32 + r[2] as u32)
}

/// `mbfilter_conv_uni2code_tbl`: `c` with the vendor key/value tables.
fn uni2code(c: u32, keys: &[u16], codes: &[u16], shift: u32) -> Option<u32> {
    keys.binary_search_by(|&k| (k as u32).cmp(&(c - shift)))
        .ok()
        .map(|i| codes[i] as u32)
}

/// The vendor emoji kuten index for a codepoint (`mb_tbl_uni_<vendor>2code*`).
fn emoji_uni2code(vendor: Kind, c: u32) -> Option<u32> {
    let (k2, v2, k3, v3, k5, v5) = match vendor {
        Kind::SjisDocomo | Kind::Utf8Docomo => (
            mb_tables::EMOJI_UNI2CODE_DOCOMO2_KEY,
            mb_tables::EMOJI_UNI2CODE_DOCOMO2_CODE,
            mb_tables::EMOJI_UNI2CODE_DOCOMO3_KEY,
            mb_tables::EMOJI_UNI2CODE_DOCOMO3_CODE,
            mb_tables::EMOJI_UNI2CODE_DOCOMO5_KEY,
            mb_tables::EMOJI_UNI2CODE_DOCOMO5_CODE,
        ),
        Kind::SjisKddi | Kind::Utf8KddiA | Kind::Utf8KddiB | Kind::Iso2022JpKddi => (
            mb_tables::EMOJI_UNI2CODE_KDDI2_KEY,
            mb_tables::EMOJI_UNI2CODE_KDDI2_CODE,
            mb_tables::EMOJI_UNI2CODE_KDDI3_KEY,
            mb_tables::EMOJI_UNI2CODE_KDDI3_CODE,
            mb_tables::EMOJI_UNI2CODE_KDDI5_KEY,
            mb_tables::EMOJI_UNI2CODE_KDDI5_CODE,
        ),
        _ => (
            mb_tables::EMOJI_UNI2CODE_SB2_KEY,
            mb_tables::EMOJI_UNI2CODE_SB2_CODE,
            mb_tables::EMOJI_UNI2CODE_SB3_KEY,
            mb_tables::EMOJI_UNI2CODE_SB3_CODE,
            mb_tables::EMOJI_UNI2CODE_SB5_KEY,
            mb_tables::EMOJI_UNI2CODE_SB5_CODE,
        ),
    };
    if (0x2000..0x10000).contains(&c) {
        uni2code(c, k2, v2, 0)
    } else if (0x10000..0x20000).contains(&c) {
        uni2code(c, k3, v3, 0x10000)
    } else if c >= 0xF0000 {
        uni2code(c, k5, v5, 0xF0000)
    } else {
        None
    }
}

/// `mbfl_bisec_srch2` over the `mb_tbl_code2uni_*` arrays: `s` as a
/// codepoint, or None when it falls outside the vendor's emoji ranges.
fn emoji_code2uni(kind: Kind, s: u32) -> Option<u32> {
    use mb_tables::*;
    let table = match kind {
        Kind::SjisDocomo | Kind::Utf8Docomo => {
            if (EMOJI_DOCOMO1_MIN..=EMOJI_DOCOMO1_MAX).contains(&s) {
                return EMOJI_CODE2UNI_DOCOMO1
                    .get((s - EMOJI_DOCOMO1_MIN) as usize)
                    .map(|&c| c as u32);
            }
            return None;
        }
        Kind::SjisKddi | Kind::Utf8KddiA | Kind::Utf8KddiB | Kind::Iso2022JpKddi => {
            if (EMOJI_KDDI1_MIN..=EMOJI_KDDI1_MAX).contains(&s) {
                (EMOJI_CODE2UNI_KDDI1, EMOJI_KDDI1_MIN)
            } else if (EMOJI_KDDI2_MIN..=EMOJI_KDDI2_MAX).contains(&s) {
                (EMOJI_CODE2UNI_KDDI2, EMOJI_KDDI2_MIN)
            } else {
                return None;
            }
        }
        _ => {
            if (EMOJI_SB1_MIN..=EMOJI_SB1_MAX).contains(&s) {
                (EMOJI_CODE2UNI_SB1, EMOJI_SB1_MIN)
            } else if (EMOJI_SB2_MIN..=EMOJI_SB2_MAX).contains(&s) {
                (EMOJI_CODE2UNI_SB2, EMOJI_SB2_MIN)
            } else if (EMOJI_SB3_MIN..=EMOJI_SB3_MAX).contains(&s) {
                (EMOJI_CODE2UNI_SB3, EMOJI_SB3_MIN)
            } else {
                return None;
            }
        }
    };
    table.0.get((s - table.1) as usize).map(|&c| c as u32)
}

/// `mbfl_illegal_marker` as the decoder writes it: a kuten index of 0 means
/// the byte has no emoji mapping.
fn code2uni(kind: Kind, s: u32) -> Option<u32> {
    emoji_code2uni(kind, s).filter(|&c| c != 0)
}

/// `mbfilter_sjis_emoji_{docomo,kddi,sb}2unicode`: an emoji kuten index as
/// one or two codepoints, `(snd, w)`; the keypad and flag forms put the
/// combining mark or the first Regional Indicator in `snd`.
fn emoji_decode(kind: Kind, s: u32) -> Option<(u32, u32)> {
    use mb_tables::*;
    let keypad = |c: u32| Some((c, 0x20E3));
    let flag = |a: u8, b: u8| Some((nflags(a), nflags(b)));
    match kind {
        Kind::SjisDocomo | Kind::Utf8Docomo => {
            let c = code2uni(kind, s)?;
            if (0x2966..=0x296F).contains(&s) || s == 0x2964 {
                keypad(convert_emoji_cp(c))
            } else {
                Some((0, convert_emoji_cp(c)))
            }
        }
        Kind::SjisKddi | Kind::Utf8KddiA | Kind::Utf8KddiB | Kind::Iso2022JpKddi => match s {
            0x24C0 => flag(b'E', b'S'),
            0x24C1 => flag(b'R', b'U'),
            0x2545..=0x254A => {
                // nflags_kddi: FR DE IT GB CN KR
                let c = *b"FDIGCK".get((s - 0x2545) as usize)?;
                let i = NFLAGS_S.iter().position(|f| f[0] == c)?;
                flag(NFLAGS_S[i][0], NFLAGS_S[i][1])
            }
            0x25BC => keypad(b'#' as u32),
            0x2750 => flag(b'J', b'P'),
            0x27A6..=0x27AE => keypad(s - 0x27A6 + b'1' as u32),
            0x27F7 => flag(b'U', b'S'),
            0x2830 => keypad(b'0' as u32),
            _ => {
                let c = code2uni(kind, s)?;
                Some((0, convert_emoji_cp(c)))
            }
        },
        _ => {
            if (EMOJI_SB1_MIN..=EMOJI_SB1_MAX).contains(&s) {
                if s == 0x2817 || (0x2823..=0x282C).contains(&s) {
                    keypad(code2uni(kind, s)?)
                } else {
                    Some((0, convert_emoji_cp(code2uni(kind, s)?)))
                }
            } else if (EMOJI_SB2_MIN..=EMOJI_SB2_MAX).contains(&s) {
                Some((0, convert_emoji_cp(code2uni(kind, s)?)))
            } else if (EMOJI_SB3_MIN..=EMOJI_SB3_MAX).contains(&s) {
                if (0x2B02..=0x2B0B).contains(&s) {
                    let c = NFLAGS_SB[(s - 0x2B02) as usize];
                    flag(c[0], c[1])
                } else {
                    Some((0, convert_emoji_cp(code2uni(kind, s)?)))
                }
            } else {
                None
            }
        }
    }
}

/// `nflags_sb` (`mbfilter_cjk.c`): the SoftBank flag order.
const NFLAGS_SB: [[u8; 2]; 10] = [
    *b"JP", *b"US", *b"FR", *b"DE", *b"IT", *b"GB", *b"ES", *b"RU", *b"CN", *b"KR",
];

/// the kitei of a flag the vendor supports, as its kuten index
fn flag_kuten(kind: Kind, w: u32, w2: u32) -> Option<u32> {
    let table = match kind {
        Kind::SjisKddi | Kind::Utf8KddiA | Kind::Utf8KddiB | Kind::Iso2022JpKddi => {
            &NFLAGS_CODE_KDDI
        }
        _ => &NFLAGS_CODE_SB,
    };
    flag_codes(table, w, w2)
}

/// keypad emoji (digit or `#` followed by U+20E3) as its kuten index
fn keypad_kuten(kind: Kind, w: u32) -> u32 {
    let (hash, zero, one) = match kind {
        Kind::SjisDocomo | Kind::Utf8Docomo => (0x2964, 0x296F, 0x2966),
        Kind::SjisKddi | Kind::Utf8KddiA | Kind::Utf8KddiB | Kind::Iso2022JpKddi => {
            (0x25BC, 0x2830, 0x27A6)
        }
        _ => (0x2817, 0x282C, 0x2823),
    };
    match w {
        w if w == b'#' as u32 => hash,
        w if w == b'0' as u32 => zero,
        w => one + (w - b'1' as u32),
    }
}

/// the vendor emoji Private Use map (`mbfl_*2uni_pua`)
fn mob_pua(kind: Kind) -> &'static [[u16; 3]] {
    match kind {
        Kind::Utf8Docomo => mb_tables::PUA_DOCOMO,
        Kind::Utf8KddiA => mb_tables::PUA_KDDI_A,
        Kind::Utf8KddiB => mb_tables::PUA_KDDI_B,
        _ => mb_tables::PUA_SB,
    }
}

/// `sjis_mobile_decode_tbl1` + `sjis_decode_tbl2` as one kuten index; the
/// tables are `0xFFFF` outside their ranges, so the sum leaves them there.
fn sjis_mobile_kuten(lead: u8, trail: u8) -> i64 {
    let t1: i64 = if lead < 0x80 {
        0
    } else if lead == 0x80 || lead == 0xA0 || lead >= 0xFD {
        0xFFFF
    } else if lead <= 0x9F {
        (lead as i64 - 0x81) * 188
    } else {
        (lead as i64 - 0xC1) * 188
    };
    let t2: i64 = match trail {
        0x40..=0x7E => trail as i64 - 0x40,
        0x80..=0xFC => trail as i64 - 0x41,
        _ => 0xFFFF,
    };
    t1 + t2
}

/// the JIS X 0208 cell for a kuten index, 0 when unassigned
fn jis0208_idx(i: u32) -> u32 {
    match mb_tables::JIS0208.get(i as usize) {
        Some(&cp) => cp as u32,
        None => 0,
    }
}

fn cp932ext(t: &[u16], i: u32) -> Option<u32> {
    t.get(i as usize)
        .copied()
        .map(|c| c as u32)
        .filter(|&c| c != 0)
}

/// the first index `c` holds in a cp932 vendor table
fn ext_position(t: &[u16], c: u32) -> Option<u32> {
    t.iter().position(|&x| x as u32 == c).map(|i| i as u32)
}

/// `mb_sjis_docomo_to_wchar`: `s` is the kuten index of a character pair.
fn sjis_mobile_decode(kind: Kind, c: u8, c2: u8) -> Vec<u32> {
    let w = sjis_mobile_kuten(c, c2);
    let special = match w {
        31 => Some(0xFF3C),
        32 => Some(0xFF5E),
        33 => Some(0x2225),
        60 => Some(0xFF0D),
        80 => Some(0xFFE0),
        81 => Some(0xFFE1),
        137 => Some(0xFFE2),
        _ => None,
    };
    if let Some(cp) = special {
        return vec![cp];
    }
    let w = w as u32;
    use mb_tables::*;
    let emoji = || match kind {
        Kind::SjisDocomo => (EMOJI_DOCOMO1_MIN..=EMOJI_DOCOMO1_MAX).contains(&w),
        Kind::SjisKddi => (EMOJI_KDDI1_MIN..=EMOJI_KDDI2_MAX).contains(&w),
        _ => (EMOJI_SB1_MIN..=EMOJI_SB3_MAX).contains(&w),
    };
    let mut out = Vec::new();
    let w = if emoji() {
        match emoji_decode(kind, w) {
            Some((snd, w)) => {
                if snd != 0 {
                    out.push(snd);
                }
                w
            }
            // in the vendor range but unassigned: the kddi/sb decoders fall
            // back to cp932ext3 and the user area
            None => {
                if let Some(cp) = cp932ext(&mb_tables::CP932EXT3, w.wrapping_sub(10716)) {
                    cp
                } else if (8836..10716).contains(&w) {
                    w - 8836 + 0xE000
                } else {
                    0
                }
            }
        }
    } else if let Some(cp) = cp932ext(&mb_tables::CP932EXT1, w.wrapping_sub(1128)) {
        cp
    } else if w < 7808 {
        jis0208_idx(w)
    } else if let Some(cp) = cp932ext(&mb_tables::CP932EXT2, w.wrapping_sub(8272)) {
        cp
    } else if let Some(cp) = cp932ext(&mb_tables::CP932EXT3, w.wrapping_sub(10716)) {
        cp
    } else if (8836..10716).contains(&w) {
        w - 8836 + 0xE000
    } else {
        0
    };
    out.push(if w == 0 { BAD } else { w });
    out
}

/// `mb_sjis_{docomo,kddi,sb}_to_wchar`: ASCII, halfwidth kana, pairs and the
/// SoftBank escape sequences for its older emoji.
fn sjis_mobile_units(s: &[u8], kind: Kind) -> Vec<Unit> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < s.len() {
        let c = s[i];
        let push = |out: &mut Vec<Unit>, cp: u32, start: usize, len: usize| {
            out.push(Unit { cp, start, len });
        };
        if c == 0x1B && kind == Kind::SjisSb {
            // ESC $ [EGFO PQ] [0x21..] .. 0x0F
            let mut j = i + 1;
            let bad = |out: &mut Vec<Unit>, j: usize| {
                out.push(Unit {
                    cp: BAD,
                    start: i,
                    len: j - i,
                })
            };
            if j >= s.len() {
                bad(&mut out, j);
                i = j;
                continue;
            }
            let d = s[j];
            j += 1;
            if d != b'$' {
                bad(&mut out, j);
                i = j;
                continue;
            }
            if j >= s.len() {
                bad(&mut out, j);
                i = j;
                continue;
            }
            let e = s[j];
            j += 1;
            let (ku, max) = match e {
                b'E' => (0x8D, 0x7A),
                b'F' => (0x8E, 0x7A),
                b'G' => (0x91, 0x7A),
                b'O' => (0x92, 0x6D),
                b'P' => (0x95, 0x6C),
                b'Q' => (0x96, 0x5E),
                _ => {
                    bad(&mut out, j);
                    i = j;
                    continue;
                }
            };
            let base = (ku - 0x21) * 94;
            while j < s.len() {
                let c = s[j];
                j += 1;
                if c == 0x0F {
                    break;
                }
                let hit = if (0x21..=max).contains(&c) {
                    emoji_decode(Kind::SjisSb, base + c as u32 - 0x21)
                } else {
                    None
                };
                match hit {
                    Some((snd, w)) => {
                        if snd != 0 {
                            push(&mut out, snd, j - 1, 1);
                        }
                        push(&mut out, w, j - 1, 1);
                    }
                    None => {
                        push(&mut out, BAD, j - 1, 1);
                        break;
                    }
                }
            }
            i = j;
            continue;
        }
        if c <= 0x7F {
            push(&mut out, c as u32, i, 1);
            i += 1;
        } else if (0xA1..=0xDF).contains(&c) {
            push(&mut out, 0xFEC0 + c as u32, i, 1);
            i += 1;
        } else {
            if i + 1 >= s.len() {
                push(&mut out, BAD, i, 1);
                i += 1;
                continue;
            }
            for cp in sjis_mobile_decode(kind, c, s[i + 1]) {
                push(&mut out, cp, i, 2);
            }
            // an invalid lead byte leaves the second byte to be re-read
            i += if c == 0x80 || c == 0xA0 || c >= 0xFD {
                1
            } else {
                2
            };
        }
    }
    out
}

/// `mb_mobile_utf8_to_wchar`: UTF-8, then the vendor Private Use map and the
/// emoji it stands for.
fn mobile_utf8_units(s: &[u8], kind: Kind) -> Vec<Unit> {
    let map = mob_pua(kind);
    let mut out = Vec::new();
    for u in utf8_units(s) {
        let w = u.cp;
        if w == BAD {
            out.push(u);
            continue;
        }
        let Some(code) = pua_rev(w, map) else {
            out.push(u);
            continue;
        };
        match emoji_decode(kind, code) {
            Some((snd, c)) => {
                if snd != 0 {
                    out.push(Unit { cp: snd, ..u });
                }
                out.push(Unit { cp: c, ..u });
            }
            None => out.push(Unit { cp: BAD, ..u }),
        }
    }
    out
}

fn eucjp_units(s: &[u8]) -> Vec<Unit> {
    let mut out = Vec::new();
    let mut i = 0;
    let kanji = |c: u8| (0xA1..=0xFE).contains(&c);
    while i < s.len() {
        let c = s[i];
        let mut unit = |cp: u32, len: usize| {
            out.push(Unit { cp, start: i, len });
        };
        if c < 0x80 {
            unit(c as u32, 1);
            i += 1;
        } else if c == 0x8E {
            match s.get(i + 1) {
                Some(&t) if (0xA1..=0xDF).contains(&t) => {
                    unit(0xFF61 + (t as u32 - 0xA1), 2);
                    i += 2;
                }
                Some(_) => {
                    unit(BAD, 2);
                    i += 2;
                }
                None => {
                    unit(BAD, 1);
                    i += 1;
                }
            }
        } else if kanji(c) {
            match s.get(i + 1) {
                Some(&t) if kanji(t) => {
                    unit(jis0208(c as u32 - 0x80, t as u32 - 0x80), 2);
                    i += 2;
                }
                Some(_) => {
                    unit(BAD, 2);
                    i += 2;
                }
                None => {
                    unit(BAD, 1);
                    i += 1;
                }
            }
        } else if c == 0x8F {
            // JIS X 0212
            if s.len() - i < 3 {
                unit(BAD, 1);
                i = s.len();
                continue;
            }
            let (c2, c3) = (s[i + 1], s[i + 2]);
            unit(
                if kanji(c3) && kanji(c2) {
                    let idx = (c2 as usize - 0xA1) * 94 + c3 as usize - 0xA1;
                    match tbl_at(&mb_tables::JIS0212, idx) {
                        0 => BAD,
                        w => w,
                    }
                } else {
                    BAD
                },
                3,
            );
            i += 3;
        } else {
            unit(BAD, 1);
            i += 1;
        }
    }
    out
}

/// `mb_cp932_to_wchar`: CP932 ignores the JIS X 0208 disagreements and adds
/// the vendor rows and the user area.
fn cp932_units(s: &[u8]) -> Vec<Unit> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < s.len() {
        let c = s[i];
        let mut unit = |cp: u32, len: usize| {
            out.push(Unit { cp, start: i, len });
        };
        if c < 0x80 {
            unit(c as u32, 1);
            i += 1;
        } else if c > 0xA0 && c < 0xE0 {
            unit(0xFEC0 + c as u32, 1);
            i += 1;
        } else if i + 1 >= s.len() {
            unit(BAD, 1);
            i += 1;
        } else {
            let t = s[i + 1];
            match cp932_pair(c, t) {
                Some(w) => {
                    unit(w, 2);
                    i += 2;
                }
                None => {
                    // a bad lead byte is not consumed with its trail
                    let n = if c == 0x80 || c == 0xA0 || c >= 0xFD {
                        1
                    } else {
                        2
                    };
                    unit(BAD, n);
                    i += n;
                }
            }
        }
    }
    out
}

/// one CP932 pair; `None` when the byte pair is not a character
fn cp932_pair(c: u8, t: u8) -> Option<u32> {
    let s = sjis_mobile_kuten(c, t);
    let w: u32 = match s {
        31 => 0xFF3C,
        32 => 0xFF5E,
        33 => 0x2225,
        60 => 0xFF0D,
        80 => 0xFFE0,
        81 => 0xFFE1,
        137 => 0xFFE2,
        _ if (12 * 94..13 * 94).contains(&s) => {
            tbl_at(&mb_tables::CP932EXT1, (s - 12 * 94) as usize)
        }
        _ if (0..7808).contains(&s) => jis0208_idx(s as u32),
        _ if (88 * 94..92 * 94).contains(&s) => {
            tbl_at(&mb_tables::CP932EXT2, (s - 88 * 94) as usize)
        }
        _ if (114 * 94..114 * 94 + 388).contains(&s) => {
            tbl_at(&mb_tables::CP932EXT3, (s - 114 * 94) as usize)
        }
        // the user area 0xF040-0xF9FC maps to U+E000-E757
        _ if (94 * 94..114 * 94).contains(&s) => (s - 94 * 94) as u32 + 0xE000,
        _ => 0,
    };
    (w != 0).then_some(w)
}

/// `mb_sjis2004_to_wchar`: JIS X 0213 plane 1 and 2, with 0x5C/0x7E as
/// Yen/overline.
fn sjis2004_units(s: &[u8]) -> Vec<Unit> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < s.len() {
        let c = s[i];
        let mut unit = |cp: u32, len: usize| {
            out.push(Unit { cp, start: i, len });
        };
        if c <= 0x7F {
            unit(
                match c {
                    0x5C => 0xA5,
                    0x7E => 0x203E,
                    _ => c as u32,
                },
                1,
            );
            i += 1;
        } else if (0xA1..=0xDF).contains(&c) {
            unit(0xFEC0 + c as u32, 1);
            i += 1;
        } else if i + 1 >= s.len() {
            unit(BAD, 1);
            i += 1;
        } else {
            let t = s[i + 1];
            let s1 = sjis_mobile_kuten(c, t);
            match jis0213_plane1(s1 as u32) {
                Some((w1, w2)) => {
                    unit(w1, 2);
                    if let Some(w2) = w2 {
                        unit(w2, 2);
                    }
                }
                None => {
                    let n = if c == 0x80 || c == 0xA0 || c >= 0xFD {
                        1
                    } else {
                        2
                    };
                    unit(BAD, n);
                    i += n;
                    continue;
                }
            }
            i += 2;
        }
    }
    out
}

/// A Shift_JIS-2004 character as its codepoint(s): a combining form yields
/// two. `s` is the flat kuten index the byte tables produce.
fn jis0213_plane1(s: u32) -> Option<(u32, Option<u32>)> {
    if (0x170..=0x3F1).contains(&s)
        && let Some(k) = bisec2(s, &mb_tables::JISX0213_U2_KEY_B)
    {
        return Some((
            mb_tables::JISX0213_U2_TBL[2 * k] as u32,
            Some(mb_tables::JISX0213_U2_TBL[2 * k + 1] as u32),
        ));
    }
    let w = jis0213_at(s);
    (w != 0).then_some((w, None))
}

/// `jisx0213_ucs_table`, falling back to the extension B list.
fn jis0213_at(i: u32) -> u32 {
    let mut w = tbl_at(&mb_tables::JISX0213, i as usize);
    if w == 0
        && let Some(k) = bisec2(i, &mb_tables::JISX0213_JIS_U5_KEY)
    {
        w = mb_tables::JISX0213_JIS_U5_TBL[k] as u32 + 0x20000;
    }
    w
}

/// `mb_eucjpwin_to_wchar`
fn eucjpwin_units(s: &[u8]) -> Vec<Unit> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < s.len() {
        let c = s[i];
        let mut unit = |cp: u32, len: usize| {
            out.push(Unit { cp, start: i, len });
        };
        if c < 0x80 {
            unit(c as u32, 1);
            i += 1;
            continue;
        }
        let rest = &s[i + 1..];
        if c == 0x8E {
            let (cp, n) = match rest.first() {
                Some(&t) if (0xA1..=0xDF).contains(&t) => (0xFEC0 + t as u32, 2),
                Some(_) => (BAD, 2),
                None => (BAD, 1),
            };
            unit(cp, n);
            i += n;
        } else if c == 0x8F {
            if rest.len() < 2 {
                unit(BAD, if rest.is_empty() { 1 } else { 2 });
                i += if rest.is_empty() { 1 } else { 2 };
                continue;
            }
            let (c2, c3) = (rest[0], rest[1]);
            let w = if (0xA1..=0xFE).contains(&c2) && (0xA1..=0xFE).contains(&c3) {
                eucjpwin_212(c2, c3)
            } else {
                BAD
            };
            unit(w, 3);
            i += 3;
        } else if (0xA1..=0xFE).contains(&c) {
            match rest.first() {
                Some(&t) if (0xA1..=0xFE).contains(&t) => {
                    unit(eucjpwin_0208(c - 0x80, t - 0x80), 2);
                    i += 2;
                }
                Some(_) => {
                    unit(BAD, 2);
                    i += 2;
                }
                None => {
                    unit(BAD, 1);
                    i += 1;
                }
            }
        } else {
            unit(BAD, 1);
            i += 1;
        }
    }
    out
}

/// `mb_eucjpwin_to_wchar`'s JIS X 0208 row, plus the CP932 vendor row 13.
fn eucjpwin_0208(r: u8, c: u8) -> u32 {
    let s = (r as u32 - 0x21) * 94 + c as u32 - 0x21;
    let w = match s {
        31 => 0xFF3C,
        32 => 0xFF5E,
        33 => 0x2225,
        60 => 0xFF0D,
        80 => 0xFFE0,
        81 => 0xFFE1,
        137 => 0xFFE2,
        _ if (12 * 94..13 * 94).contains(&s) => {
            tbl_at(&mb_tables::CP932EXT1, (s - 12 * 94) as usize)
        }
        _ if s < 7808 => jis0208_idx(s),
        _ if (84 * 94..104 * 94).contains(&s) => s - 84 * 94 + 0xE000,
        _ => 0,
    };
    if w == 0 { BAD } else { w }
}

/// `mb_eucjpwin_to_wchar`'s JIS X 0212 row.
fn eucjpwin_212(c2: u8, c3: u8) -> u32 {
    let s = (c2 as u32 - 0xA1) * 94 + c3 as u32 - 0xA1;
    let w = if s < 7211 {
        match tbl_at(&mb_tables::JIS0212, s as usize) {
            0x7E => 0xFF5E,
            w => w,
        }
    } else if (82 * 94..84 * 94).contains(&s) {
        // the vendor rows 115-119 use the EUC byte pair as their key
        let key = ((c2 as u32) << 8) | c3 as u32;
        cp932ext3_eucjp(key).unwrap_or_default()
    } else if (84 * 94..94 * 94).contains(&s) {
        s - 84 * 94 + 0xE000 + 94 * 10
    } else {
        0
    };
    match w {
        0xA6 => 0xFFE4,
        0 => BAD,
        w => w,
    }
}

/// `cp932ext3_eucjp_table`/`cp932ext3_ucs_table` lookup by EUC byte pair.
fn cp932ext3_eucjp(key: u32) -> Option<u32> {
    const EUC: [u16; 388] = mb_tables::CP932EXT3_EUCJP;
    EUC.iter()
        .position(|&k| k as u32 == key)
        .map(|i| mb_tables::CP932EXT3[i] as u32)
}

/// `mb_cp51932_to_wchar`
fn cp51932_units(s: &[u8]) -> Vec<Unit> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < s.len() {
        let c = s[i];
        let mut unit = |cp: u32, len: usize| {
            out.push(Unit { cp, start: i, len });
        };
        if c < 0x80 {
            unit(c as u32, 1);
            i += 1;
        } else if (0xA1..=0xFE).contains(&c) {
            match s.get(i + 1) {
                Some(&t) if (0xA1..=0xFE).contains(&t) => {
                    let s1 = (c as u32 - 0xA1) * 94 + t as u32 - 0xA1;
                    let w = match s1 {
                        31 => 0xFF3C,
                        32 => 0xFF5E,
                        33 => 0x2225,
                        60 => 0xFF0D,
                        80 => 0xFFE0,
                        81 => 0xFFE1,
                        137 => 0xFFE2,
                        _ if (12 * 94..13 * 94).contains(&s1) => {
                            tbl_at(&mb_tables::CP932EXT1, (s1 - 12 * 94) as usize)
                        }
                        _ if s1 < 7808 => jis0208_idx(s1),
                        _ if (88 * 94..92 * 94).contains(&s1) => {
                            tbl_at(&mb_tables::CP932EXT2, (s1 - 88 * 94) as usize)
                        }
                        _ => 0,
                    };
                    unit(if w == 0 { BAD } else { w }, 2);
                    i += 2;
                }
                Some(_) => {
                    unit(BAD, 2);
                    i += 2;
                }
                None => {
                    unit(BAD, 1);
                    i += 1;
                }
            }
        } else if c == 0x8E {
            match s.get(i + 1) {
                Some(&t) if (0xA1..=0xDF).contains(&t) => {
                    unit(0xFEC0 + t as u32, 2);
                    i += 2;
                }
                Some(_) => {
                    unit(BAD, 2);
                    i += 2;
                }
                None => {
                    unit(BAD, 1);
                    i += 1;
                }
            }
        } else {
            unit(BAD, 1);
            i += 1;
        }
    }
    out
}

/// `mb_eucjp2004_to_wchar`
fn eucjp2004_units(s: &[u8]) -> Vec<Unit> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < s.len() {
        let c = s[i];
        let mut unit = |cp: u32, len: usize| {
            out.push(Unit { cp, start: i, len });
        };
        if c <= 0x7F {
            unit(c as u32, 1);
            i += 1;
            continue;
        }
        let rest = &s[i + 1..];
        if (0xA1..=0xFE).contains(&c) {
            match rest.first() {
                Some(&t) if t > 0xA0 && t != 0xFF => {
                    // the combining check uses the byte pair minus 0x80
                    let w1 = (((c as u32) - 0x80) << 8) | (t as u32 - 0x80);
                    let pairs = (0x2477..=0x2479).contains(&w1)
                        || (0x2479..=0x247B).contains(&w1)
                        || (0x2577..=0x257E).contains(&w1)
                        || w1 == 0x2678
                        || w1 == 0x2B44
                        || (0x2B48..=0x2B4F).contains(&w1)
                        || (0x2B65..=0x2B66).contains(&w1);
                    if pairs && let Some(k) = bisec2(w1, &mb_tables::JISX0213_U2_KEY) {
                        unit(mb_tables::JISX0213_U2_TBL[2 * k] as u32, 2);
                        unit(mb_tables::JISX0213_U2_TBL[2 * k + 1] as u32, 2);
                        i += 2;
                        continue;
                    }
                    let idx = (c as u32 - 0xA1) * 94 + t as u32 - 0xA1;
                    let w = jis0213_at(idx);
                    unit(if w == 0 { BAD } else { w }, 2);
                    i += 2;
                }
                Some(_) => {
                    unit(BAD, 2);
                    i += 2;
                }
                None => {
                    unit(BAD, 1);
                    i += 1;
                }
            }
        } else if c == 0x8E {
            let (cp, n) = match rest.first() {
                Some(&t) if (0xA1..=0xDF).contains(&t) => (0xFEC0 + t as u32, 2),
                Some(_) => (BAD, 2),
                None => (BAD, 1),
            };
            unit(cp, n);
            i += n;
        } else if c == 0x8F {
            match rest.first() {
                Some(&c2)
                    if c2 == 0xA1
                        || (0xA3..=0xA5).contains(&c2)
                        || c2 == 0xA8
                        || (0xAC..=0xAF).contains(&c2)
                        || (0xEE..=0xFE).contains(&c2) =>
                {
                    match rest.get(1) {
                        Some(&c3) if (0xA1..=0xFE).contains(&c3) => {
                            let w = jis0213_plane2(c2 as u32 - 0xA1, c3 as u32 - 0xA1);
                            unit(if w == 0 { BAD } else { w }, 3);
                            i += 3;
                        }
                        Some(_) => {
                            unit(BAD, 3);
                            i += 3;
                        }
                        None => {
                            unit(BAD, 2);
                            i += 2;
                        }
                    }
                }
                Some(_) => {
                    unit(BAD, 2);
                    i += 2;
                }
                None => {
                    unit(BAD, 1);
                    i += 1;
                }
            }
        } else {
            unit(BAD, 1);
            i += 1;
        }
    }
    out
}

/// A JIS X 0213 plane 2 kuten row/cell as a codepoint; 0 when unassigned.
fn jis0213_plane2(s1: u32, s2: u32) -> u32 {
    let ok = ((s1 <= 4 && s1 != 1) || s1 == 7 || (11..=14).contains(&s1) || (77..94).contains(&s1))
        && s2 < 94;
    if !ok {
        return 0;
    }
    let mut k = (0..mb_tables::JISX0213_P2_OFS.len())
        .find(|&k| s1 == mb_tables::JISX0213_P2_OFS[k] as u32)
        .unwrap_or(0);
    k -= mb_tables::JISX0213_P2_OFS[k] as usize;
    jis0213_at((s1 + 94 + k as u32) * 94 + s2)
}

/// GB2312 pair of 7-bit bytes, as `mb_hz_to_wchar` computes it.
fn hz_pair(c: u8, c2: u8) -> u32 {
    if !(c > 0x20 && c < 0x7F && c2 > 0x20 && c2 < 0x7F) {
        return BAD;
    }
    let s = (c as u32 - 1) * 192 + c2 as u32 + 0x40;
    let w = match s {
        0x1864 => 0x30FB,
        0x186A => 0x2015,
        0x186C => 0x2225,
        0x1920..=0x192A | 0x1963 | 0x1C60..=0x1C7F | 0x1DBB..=0x1DC4 => 0,
        _ => tbl_at(&mb_tables::CP936_UCS, s as usize),
    };
    if w == 0 { BAD } else { w }
}

fn hz_units(s: &[u8]) -> Vec<Unit> {
    let mut out = Vec::new();
    let mut i = 0;
    let mut gb = false;
    while i < s.len() {
        let c = s[i];
        let start = i;
        if c == b'~' {
            let Some(&c2) = s.get(i + 1) else {
                break;
            };
            i += 2;
            let cp = if c2 == b'}' && gb {
                gb = false;
                continue;
            } else if c2 == b'{' && !gb {
                gb = true;
                continue;
            } else if c2 == b'~' && !gb {
                b'~' as u32
            } else if c2 == b'\n' {
                continue;
            } else {
                BAD
            };
            out.push(Unit { cp, start, len: 2 });
            continue;
        }
        let two = gb && ((c > 0x20 && c <= 0x29) || (0x30..=0x77).contains(&c)) && i + 1 < s.len();
        if two {
            let cp = hz_pair(c, s[i + 1]);
            out.push(Unit { cp, start, len: 2 });
            i += 2;
        } else {
            let cp = if c < 0x80 && !gb { c as u32 } else { BAD };
            out.push(Unit { cp, start, len: 1 });
            i += 1;
        }
    }
    out
}

/// The ways a Base64 section can end (`utf7_helper.h`).
const DASH: u8 = 0xFC;
const DIRECT: u8 = 0xFD;
const ASCII: u8 = 0xFE;
const ILLEGAL: u8 = 0xFF;

/// A character `can_end_base64` in UTF-7.
fn can_end_base64(c: u8) -> bool {
    matches!(
        c,
        b' ' | b'\t' | b'\r' | b'\n' | b'\'' | b'(' | b')' | b',' | b'.' | b':' | b'?'
    )
}

fn is_optional_direct(c: u8) -> bool {
    matches!(
        c,
        b'!' | b'"'
            | b'#'
            | b'$'
            | b'%'
            | b'&'
            | b'*'
            | b';'
            | b'<'
            | b'='
            | b'>'
            | b'@'
            | b'['
            | b']'
            | b'^'
            | b'_'
            | b'`'
            | b'{'
            | b'|'
            | b'}'
    )
}

/// `should_direct_encode` of the UTF-7 encoder.
fn utf7_direct(w: u32) -> bool {
    (w < 0x80)
        && ((w as u8).is_ascii_alphanumeric()
            || w == 0
            || w == b'/' as u32
            || w == b'-' as u32
            || can_end_base64(w as u8))
}

/// libiconv's UTF-7 encoder (`citrus_utf7`), which iconv uses instead of
/// `mb_wchar_to_utf7`. It differs from mbstring's in three places: `+` is the
/// only special byte and `+-` escapes it, U+0000 is Base64 data rather than
/// direct, and a section is only closed with `-` when the next byte would read
/// back as Base64 data — a Base64 digit or `-`, exactly the set the section
/// would otherwise swallow. At end of input that means the trailing `-`
/// appears only when the run ends on a padding digit.
///
/// The second return value is the length of the end-of-input flush (a padding
/// digit plus the `-`), which `iconv_mime_encode` budgets apart from the run.
pub(crate) fn utf7_libiconv(cps: &[u32]) -> (Vec<u8>, usize) {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    // `FindLen(EI, c) >= 0` in citrus: a Base64 digit (including `+` and
    // `-`) would read back as more section data. The section enders
    // (`space`, `?`, ...) end it by themselves and need no `-`.
    let close = |w: u32| {
        w < 0x80
            && ((w as u8).is_ascii_alphanumeric()
                || w == b'+' as u32
                || w == b'/' as u32
                || w == b'-' as u32)
    };
    let mut out = Vec::with_capacity(cps.len() + cps.len() / 3 + 4);
    // inside a Base64 section, with 0, 2 or 4 pending bits in `cache`
    let (mut b64, mut nbits, mut cache) = (false, 0u32, 0u64);
    for &w in cps {
        // direct in citrus's sense: the Base64 set plus the section enders,
        // U+0000 excluded; `+` is special and written as the `+-` escape
        if w < 0x80
            && (w == b'+' as u32
                || (w as u8).is_ascii_alphanumeric()
                || w == b'/' as u32
                || w == b'-' as u32
                || can_end_base64(w as u8))
        {
            if b64 {
                if nbits != 0 {
                    out.push(T[((cache << (6 - nbits)) & 0x3F) as usize]);
                }
                if close(w) {
                    out.push(b'-');
                }
                b64 = false;
                nbits = 0;
                cache = 0;
            }
            out.push(w as u8);
            if w == b'+' as u32 {
                out.push(b'-');
            }
            continue;
        }
        if !b64 {
            out.push(b'+');
            b64 = true;
        }
        let (bits, add) = if w > 0xFFFF {
            let v = w - 0x10000;
            let pair = ((0xD800 + (v >> 10)) << 16) | (0xDC00 + (v & 0x3FF));
            (((cache << 32) | pair as u64), 32)
        } else {
            (((cache << 16) | w as u64), 16)
        };
        let mut n = nbits + add;
        while n >= 6 {
            out.push(T[((bits >> (n - 6)) & 0x3F) as usize]);
            n -= 6;
        }
        nbits = n;
        cache = bits & ((1u64 << n) - 1);
    }
    let mut trailer = 0;
    if b64 && nbits != 0 {
        out.push(T[((cache << (6 - nbits)) & 0x3F) as usize]);
        out.push(b'-');
        trailer = 2;
    }
    (out, trailer)
}

/// `decode_base64` of the fast decoder: a 6-bit value, or DASH/DIRECT/ASCII/
/// ILLEGAL for a byte which ends the section.
fn utf7_b64(c: u8, imap: bool) -> u8 {
    match c {
        b'A'..=b'Z' => c - 65,
        b'a'..=b'z' => c - 71,
        b'0'..=b'9' => c + 4,
        b'+' => 62,
        b'/' if !imap => 63,
        b',' if imap => 63,
        _ => {
            if c == b'-' {
                DASH
            } else if imap {
                ILLEGAL
            } else if can_end_base64(c) || is_optional_direct(c) || c == 0 {
                DIRECT
            } else if c <= 0x7F {
                ASCII
            } else {
                ILLEGAL
            }
        }
    }
}

fn is_base64_end(n: u8) -> bool {
    n >= DASH
}

/// The state of `mb_utf7_to_wchar` / `mb_utf7imap_to_wchar`.
struct Utf7Dec<'a> {
    s: &'a [u8],
    imap: bool,
    p: usize,
    /// inside a Base64 section
    base64: bool,
    /// first half of a surrogate pair still waiting for its second half
    surr: u32,
    out: Vec<Unit>,
}

impl Utf7Dec<'_> {
    fn at_end(&self) -> bool {
        self.p == self.s.len()
    }

    fn push(&mut self, cp: u32, start: usize) {
        self.out.push(Unit {
            cp,
            start,
            len: self.p - start,
        });
    }

    /// the next Base64 byte, which may be a section terminator
    fn b64(&mut self) -> u8 {
        let n = utf7_b64(self.s[self.p], self.imap);
        self.p += 1;
        n
    }

    /// `handle_base64_end`: report an abruptly ended section and leave the mode.
    fn b64_end(&mut self, n: u8, start: usize, abrupt: bool) {
        if self.imap {
            if abrupt || n == ILLEGAL || self.surr != 0 {
                self.push(BAD, start);
                self.surr = 0;
            }
        } else {
            if abrupt || self.surr != 0 {
                self.push(BAD, start);
                self.surr = 0;
            }
            if n == ILLEGAL {
                self.push(BAD, start);
            } else if n == DIRECT || n == ASCII {
                self.p -= 1; // unconsumed; handled as an ASCII character
            }
        }
        self.base64 = false;
    }

    /// `handle_utf16_cp`: fold a UTF-16 code unit into the output, keeping a
    /// high surrogate pending until its low half arrives.
    fn utf16_cp(&mut self, cp: u32, start: usize) {
        if self.surr != 0 {
            if (0xDC00..=0xDFFF).contains(&cp) {
                let s = ((self.surr & 0x3FF) << 10) + (cp & 0x3FF) + 0x10000;
                self.push(s, start);
                self.surr = 0;
            } else {
                // the pair was never completed; this unit is decoded again
                self.push(BAD, start);
                self.surr = 0;
                self.utf16_cp(cp, start);
            }
        } else if (0xD800..=0xDBFF).contains(&cp) {
            self.surr = cp;
        } else if (0xDC00..=0xDFFF).contains(&cp) {
            // the second half of a surrogate pair came first
            self.push(BAD, start);
        } else if self.imap && (0x20..=0x7E).contains(&cp) && cp != b'&' as u32 {
            // characters which can be written directly must not be Base64
            self.push(BAD, start);
        } else {
            self.push(cp, start);
        }
    }

    fn run(mut self) -> Vec<Unit> {
        let e = self.s.len();
        while self.p < e {
            let start = self.p;
            if self.base64 {
                let n1 = self.b64();
                if is_base64_end(n1) {
                    self.b64_end(n1, start, false);
                    continue;
                } else if self.at_end() {
                    self.b64_end(n1, start, true);
                    continue;
                }
                let n2 = self.b64();
                if is_base64_end(n2) || self.at_end() {
                    self.b64_end(n2, start, true);
                    continue;
                }
                let n3 = self.b64();
                if is_base64_end(n3) {
                    self.b64_end(n3, start, true);
                    continue;
                }
                let cp = ((n1 as u32) << 10) | ((n2 as u32) << 4) | ((n3 as u32 & 0x3C) >> 2);
                self.utf16_cp(cp, start);
                if self.at_end() {
                    if n3 & 0x3 != 0 || self.surr != 0 {
                        self.push(BAD, start);
                        self.surr = 0;
                    }
                    break;
                }

                let n4 = self.b64();
                if is_base64_end(n4) {
                    let abrupt = n3 & 0x3 != 0;
                    self.b64_end(n4, start, abrupt);
                    continue;
                } else if self.at_end() {
                    self.b64_end(n4, start, true);
                    continue;
                }
                let n5 = self.b64();
                if is_base64_end(n5) || self.at_end() {
                    self.b64_end(n5, start, true);
                    continue;
                }
                let n6 = self.b64();
                if is_base64_end(n6) {
                    self.b64_end(n6, start, true);
                    continue;
                }
                // the C code keeps this in a uint16_t, dropping the high bits
                let cp = (((n3 as u32) << 14)
                    | ((n4 as u32) << 8)
                    | ((n5 as u32) << 2)
                    | ((n6 as u32 & 0x30) >> 4))
                    & 0xFFFF;
                self.utf16_cp(cp, start);
                if self.at_end() {
                    if n6 & 0xF != 0 || self.surr != 0 {
                        self.push(BAD, start);
                        self.surr = 0;
                    }
                    break;
                }

                let n7 = self.b64();
                if is_base64_end(n7) {
                    let abrupt = n6 & 0xF != 0;
                    self.b64_end(n7, start, abrupt);
                    continue;
                } else if self.at_end() {
                    self.b64_end(n7, start, true);
                    continue;
                }
                let n8 = self.b64();
                if is_base64_end(n8) {
                    self.b64_end(n8, start, true);
                    continue;
                }
                // as above, the C code keeps this in a uint16_t
                let cp = (((n6 as u32) << 12) | ((n7 as u32) << 6) | n8 as u32) & 0xFFFF;
                self.utf16_cp(cp, start);
            } else {
                let c = self.s[self.p];
                self.p += 1;
                if c == if self.imap { b'&' } else { b'+' } {
                    if self.imap {
                        if self.p < e && self.s[self.p] == b'-' {
                            self.p += 1;
                            self.push(b'&' as u32, start);
                        } else {
                            self.base64 = true;
                        }
                    } else if self.p < e {
                        if self.s[self.p] == b'-' {
                            self.p += 1;
                            self.push(b'+' as u32, start);
                        } else {
                            self.base64 = true;
                        }
                    }
                    // a shift character at the very end of the input is ignored
                } else if if self.imap {
                    (0x20..=0x7E).contains(&c)
                } else {
                    c <= 0x7F
                } {
                    self.push(c as u32, start);
                } else {
                    self.push(BAD, start);
                }
            }
        }
        if self.p == e {
            // UTF-7: a high surrogate which never got its low half.
            // UTF7-IMAP: a string must not end inside a Base64 section.
            if if self.imap {
                self.base64
            } else {
                self.surr != 0
            } {
                self.out.push(Unit {
                    cp: BAD,
                    start: e,
                    len: 0,
                });
            }
        }
        self.out
    }
}

/// `mb_utf7_to_wchar` / `mb_utf7imap_to_wchar`: direct ASCII, `+`/`&` shifted
/// Base64 sections of UTF-16BE, `-` terminator.
fn utf7_units(s: &[u8], imap: bool) -> Vec<Unit> {
    Utf7Dec {
        s,
        imap,
        p: 0,
        base64: false,
        surr: 0,
        out: Vec::new(),
    }
    .run()
}

/// `can_encode_directly`: the bytes a UTF-7 string may hold outside a Base64
/// section.
fn utf7_can_encode_directly(c: u8) -> bool {
    utf7_direct(c as u32) || is_optional_direct(c) || c == 0
}

/// `mb_check_utf7` / `mb_check_utf7imap`: a stricter validator than decoding,
/// used by `mb_check_encoding` and encoding detection.
fn check_utf7(s: &[u8], imap: bool) -> bool {
    let e = s.len();
    let mut p = 0;
    let mut base64 = false;
    let mut surrogate = false;
    let end_valid = |n: u8, gap: bool, surr: bool| !(gap || surr || n == ASCII || n == ILLEGAL);
    let cp_valid = |cp: u32, surr: bool| {
        if surr {
            (0xDC00..=0xDFFF).contains(&cp)
        } else if (0xDC00..=0xDFFF).contains(&cp) {
            false
        } else {
            !imap || !(0x20..=0x7E).contains(&cp) || cp == b'&' as u32
        }
    };
    let has_surrogate = |cp: u32, surr: bool| !surr && (0xD800..=0xDBFF).contains(&cp);
    while p < e {
        if base64 {
            let n1 = utf7_b64(s[p], imap);
            p += 1;
            if is_base64_end(n1) {
                if !end_valid(n1, false, surrogate) {
                    return false;
                }
                base64 = false;
                continue;
            } else if p == e {
                return false;
            }
            let n2 = utf7_b64(s[p], imap);
            p += 1;
            if is_base64_end(n2) || p == e {
                return false;
            }
            let n3 = utf7_b64(s[p], imap);
            p += 1;
            if is_base64_end(n3) {
                return false;
            }
            let cp = ((n1 as u32) << 10) | ((n2 as u32) << 4) | ((n3 as u32 & 0x3C) >> 2);
            if !cp_valid(cp, surrogate) {
                return false;
            }
            surrogate = has_surrogate(cp, surrogate);
            if p == e {
                if imap {
                    return false;
                }
                return n3 & 0x3 == 0 && !surrogate;
            }

            let n4 = utf7_b64(s[p], imap);
            p += 1;
            if is_base64_end(n4) {
                if !end_valid(n4, n3 & 0x3 != 0, surrogate) {
                    return false;
                }
                base64 = false;
                continue;
            } else if p == e {
                return false;
            }
            let n5 = utf7_b64(s[p], imap);
            p += 1;
            if is_base64_end(n5) || p == e {
                return false;
            }
            let n6 = utf7_b64(s[p], imap);
            p += 1;
            if is_base64_end(n6) {
                return false;
            }
            let cp = (((n3 as u32) << 14)
                | ((n4 as u32) << 8)
                | ((n5 as u32) << 2)
                | ((n6 as u32 & 0x30) >> 4))
                & 0xFFFF;
            if !cp_valid(cp, surrogate) {
                return false;
            }
            surrogate = has_surrogate(cp, surrogate);
            if p == e {
                if imap {
                    return false;
                }
                return n6 & 0xF == 0 && !surrogate;
            }

            let n7 = utf7_b64(s[p], imap);
            p += 1;
            if is_base64_end(n7) {
                if !end_valid(n7, n6 & 0xF != 0, surrogate) {
                    return false;
                }
                base64 = false;
                continue;
            } else if p == e {
                return false;
            }
            let n8 = utf7_b64(s[p], imap);
            p += 1;
            if is_base64_end(n8) {
                return false;
            }
            let cp = (((n6 as u32) << 12) | ((n7 as u32) << 6) | n8 as u32) & 0xFFFF;
            if !cp_valid(cp, surrogate) {
                return false;
            }
            surrogate = has_surrogate(cp, surrogate);
        } else {
            let c = s[p];
            p += 1;
            if c == if imap { b'&' } else { b'+' } {
                if p == e {
                    if imap {
                        return false;
                    }
                    return !surrogate;
                }
                let n = utf7_b64(s[p], imap);
                if n == DASH {
                    p += 1;
                } else if if imap { n == ILLEGAL } else { n > DASH } {
                    return false;
                } else {
                    base64 = true;
                }
            } else if if imap {
                (0x20..=0x7E).contains(&c)
            } else {
                utf7_can_encode_directly(c)
            } {
                continue;
            } else {
                return false;
            }
        }
    }
    if imap { !base64 } else { !surrogate }
}

// ---------------------------------------------------------------- ISO-2022 family

/// table lookup that treats an out-of-range index as "unmapped"
fn tbl_at(t: &[u16], i: usize) -> u32 {
    t.get(i).copied().unwrap_or(0) as u32
}

/// `mbfl_bisec_srch2`: exact match in a sorted table of single values
fn bisec2(w: u32, t: &[u16]) -> Option<usize> {
    t.binary_search_by(|&v| (v as u32).cmp(&w)).ok()
}

/// `mbfl_bisec_srch`: match in a sorted table of inclusive ranges
fn bisec(w: u32, t: &[u16]) -> Option<usize> {
    (0..t.len() / 2).find(|&i| (t[2 * i] as u32) <= w && w <= (t[2 * i + 1] as u32))
}

const NFLAGS_KDDI: [&[u8; 2]; 6] = [b"FR", b"DE", b"IT", b"GB", b"CN", b"KR"];

/// `mbfilter_sjis_emoji_kddi2unicode`: the KDDI emoji code to codepoint, plus
/// the second codepoint of a two-codepoint emoji (flags, keypad digits).
fn kddi2unicode(s: u32) -> (u32, u32) {
    if (0x24B8..=0x25C6).contains(&s) {
        let flag = |c: &[u8; 2]| (nflags(c[1]), nflags(c[0]));
        match s {
            0x24C0 => return flag(b"ES"),
            0x24C1 => return flag(b"RU"),
            0x2545..=0x254A => return flag(NFLAGS_KDDI[(s - 0x2545) as usize]),
            0x25BC => return (0x20E3, b'#' as u32),
            _ => {
                return (
                    convert_emoji_cp(tbl_at(
                        mb_tables::EMOJI_CODE2UNI_KDDI1,
                        (s - 0x24B8) as usize,
                    )),
                    0,
                );
            }
        }
    }
    if (0x26EC..=0x2863).contains(&s) {
        match s {
            0x2750 => return (nflags(b'P'), nflags(b'J')),
            0x27A6..=0x27AE => return (0x20E3, (s - 0x27A6) + b'1' as u32),
            0x27F7 => return (nflags(b'S'), nflags(b'U')),
            0x2830 => return (0x20E3, b'0' as u32),
            _ => {
                return (
                    convert_emoji_cp(tbl_at(
                        mb_tables::EMOJI_CODE2UNI_KDDI2,
                        (s - 0x26EC) as usize,
                    )),
                    0,
                );
            }
        }
    }
    (0, 0)
}

/// `mb_iso2022jp_to_wchar`: shared by JIS and ISO-2022-JP.
fn iso2022jp_units(s: &[u8]) -> Vec<Unit> {
    const ASCII: u32 = 0;
    const LATIN: u32 = 1;
    const KANA: u32 = 2;
    const X0208: u32 = 3;
    const X0212: u32 = 4;
    let e = s.len();
    let (mut p, mut st) = (0usize, ASCII);
    let mut out = Vec::new();
    while p < e {
        let start = p;
        let c = s[p];
        p += 1;
        if c == 0x1B {
            if e - p < 2 {
                out.push(Unit {
                    cp: BAD,
                    start,
                    len: 1,
                });
                if p != e && (s[p] == b'$' || s[p] == b'(') {
                    p += 1;
                }
                continue;
            }
            let c2 = s[p];
            p += 1;
            if c2 == b'$' {
                let c3 = s[p];
                p += 1;
                if c3 == b'@' || c3 == b'B' {
                    st = X0208;
                } else if c3 == b'(' {
                    if p == e {
                        out.push(Unit {
                            cp: BAD,
                            start,
                            len: p - start,
                        });
                        break;
                    }
                    let c4 = s[p];
                    p += 1;
                    if c4 == b'@' || c4 == b'B' {
                        st = X0208;
                    } else if c4 == b'D' {
                        st = X0212;
                    } else {
                        // the '$' and '(' are data; the fourth byte is re-read
                        out.push(Unit {
                            cp: BAD,
                            start,
                            len: 1,
                        });
                        out.push(Unit {
                            cp: b'$' as u32,
                            start: start + 1,
                            len: 1,
                        });
                        out.push(Unit {
                            cp: b'(' as u32,
                            start: start + 2,
                            len: 1,
                        });
                        p -= 1;
                    }
                } else {
                    out.push(Unit {
                        cp: BAD,
                        start,
                        len: 1,
                    });
                    out.push(Unit {
                        cp: b'$' as u32,
                        start: start + 1,
                        len: 1,
                    });
                    p -= 1;
                }
            } else if c2 == b'(' {
                let c3 = s[p];
                p += 1;
                if c3 == b'B' || c3 == b'H' {
                    st = ASCII;
                } else if c3 == b'J' {
                    st = LATIN;
                } else if c3 == b'I' {
                    st = KANA;
                } else {
                    out.push(Unit {
                        cp: BAD,
                        start,
                        len: 1,
                    });
                    out.push(Unit {
                        cp: b'(' as u32,
                        start: start + 1,
                        len: 1,
                    });
                    p -= 1;
                }
            } else {
                out.push(Unit {
                    cp: BAD,
                    start,
                    len: 1,
                });
                p -= 1;
            }
        } else if c == 0xE {
            st = KANA;
        } else if c == 0xF {
            st = ASCII;
        } else if st == LATIN && c == 0x5C {
            out.push(Unit {
                cp: 0xA5,
                start,
                len: 1,
            });
        } else if st == LATIN && c == 0x7E {
            out.push(Unit {
                cp: 0x203E,
                start,
                len: 1,
            });
        } else if st == KANA && c > 0x20 && c < 0x60 {
            out.push(Unit {
                cp: 0xFF40 + c as u32,
                start,
                len: 1,
            });
        } else if st >= X0208 && c > 0x20 && c < 0x7F {
            if p == e {
                out.push(Unit {
                    cp: BAD,
                    start,
                    len: 1,
                });
                break;
            }
            let c2 = s[p];
            p += 1;
            let cp = if c2 > 0x20 && c2 < 0x7F {
                let i = (c as usize - 0x21) * 94 + c2 as usize - 0x21;
                let w = if st == X0208 {
                    tbl_at(&mb_tables::JIS0208, i)
                } else {
                    tbl_at(&mb_tables::JIS0212, i)
                };
                if w == 0 { BAD } else { w }
            } else {
                BAD
            };
            out.push(Unit { cp, start, len: 2 });
        } else if c < 0x80 {
            out.push(Unit {
                cp: c as u32,
                start,
                len: 1,
            });
        } else if (0xA1..=0xDF).contains(&c) {
            out.push(Unit {
                cp: 0xFEC0 + c as u32,
                start,
                len: 1,
            });
        } else {
            out.push(Unit {
                cp: BAD,
                start,
                len: 1,
            });
        }
    }
    out
}

/// `mb_iso2022jp2004_to_wchar`
fn iso2022jp2004_units(s: &[u8]) -> Vec<Unit> {
    const ASCII: u32 = 0;
    const X0208: u32 = 1;
    const PLANE1: u32 = 2;
    const PLANE2: u32 = 3;
    let e = s.len();
    let (mut p, mut st) = (0usize, ASCII);
    let mut out = Vec::new();
    while p < e {
        let start = p;
        let c = s[p];
        p += 1;
        if c > 0x7F {
            out.push(Unit {
                cp: BAD,
                start,
                len: 1,
            });
            continue;
        }
        if c == 0x1B {
            if e - p < 2 {
                out.push(Unit {
                    cp: BAD,
                    start,
                    len: 1,
                });
                break;
            }
            let c2 = s[p];
            let c3 = s[p + 1];
            p += 2;
            if c2 == b'$' {
                if c3 == b'B' {
                    st = X0208;
                } else if c3 == b'(' {
                    if p == e {
                        out.push(Unit {
                            cp: BAD,
                            start,
                            len: p - start,
                        });
                        break;
                    }
                    let c4 = s[p];
                    p += 1;
                    if c4 == b'Q' {
                        st = PLANE1;
                    } else if c4 == b'P' {
                        st = PLANE2;
                    } else {
                        out.push(Unit {
                            cp: BAD,
                            start,
                            len: p - start,
                        });
                    }
                } else {
                    out.push(Unit {
                        cp: BAD,
                        start,
                        len: p - start,
                    });
                }
            } else if c2 == b'(' {
                if c3 == b'B' {
                    st = ASCII;
                } else {
                    out.push(Unit {
                        cp: BAD,
                        start,
                        len: p - start,
                    });
                }
            } else {
                p -= 1;
                out.push(Unit {
                    cp: BAD,
                    start,
                    len: 1,
                });
            }
            continue;
        }
        if st < X0208 || c <= 0x20 || c >= 0x7F {
            out.push(Unit {
                cp: c as u32,
                start,
                len: 1,
            });
            continue;
        }
        if p == e {
            out.push(Unit {
                cp: BAD,
                start,
                len: 1,
            });
            break;
        }
        let c2 = s[p];
        p += 1;
        if !(0x21..=0x7E).contains(&c2) {
            out.push(Unit {
                cp: BAD,
                start,
                len: 2,
            });
            continue;
        }
        if st == PLANE1 {
            let w1 = ((c as u32) << 8) | c2 as u32;
            let comb = (0x2477..=0x2479).contains(&w1)
                || (0x2479..=0x247B).contains(&w1)
                || (0x2577..=0x257E).contains(&w1)
                || w1 == 0x2678
                || w1 == 0x2B44
                || (0x2B48..=0x2B4F).contains(&w1)
                || (0x2B65..=0x2B66).contains(&w1);
            if comb && let Some(k) = bisec2(w1, &mb_tables::JISX0213_U2_KEY) {
                for &u in &mb_tables::JISX0213_U2_TBL[2 * k..2 * k + 2] {
                    out.push(Unit {
                        cp: u as u32,
                        start,
                        len: 2,
                    });
                }
                continue;
            }
            let i = (c as usize - 0x21) * 94 + c2 as usize - 0x21;
            let mut w = tbl_at(&mb_tables::JISX0213, i);
            if w == 0
                && let Some(k) = bisec2(i as u32, &mb_tables::JISX0213_JIS_U5_KEY)
            {
                w = mb_tables::JISX0213_JIS_U5_TBL[k] as u32 + 0x20000;
            }
            out.push(Unit {
                cp: if w == 0 { BAD } else { w },
                start,
                len: 2,
            });
        } else if st == PLANE2 {
            let s1 = c as u32 - 0x21;
            let s2 = c2 as u32 - 0x21;
            let ok = ((s1 <= 4 && s1 != 1)
                || s1 == 7
                || (11..=14).contains(&s1)
                || (77..94).contains(&s1))
                && s2 < 94;
            if !ok {
                out.push(Unit {
                    cp: BAD,
                    start,
                    len: 2,
                });
                continue;
            }
            let mut k = (0..mb_tables::JISX0213_P2_OFS.len())
                .find(|&k| s1 == mb_tables::JISX0213_P2_OFS[k] as u32)
                .unwrap_or(0);
            k -= mb_tables::JISX0213_P2_OFS[k] as usize;
            let idx = (s1 as usize + 94 + k) * 94 + s2 as usize;
            let mut w = tbl_at(&mb_tables::JISX0213, idx);
            if w == 0
                && let Some(k) = bisec2(idx as u32, &mb_tables::JISX0213_JIS_U5_KEY)
            {
                w = mb_tables::JISX0213_JIS_U5_TBL[k] as u32 + 0x20000;
            }
            out.push(Unit {
                cp: if w == 0 { BAD } else { w },
                start,
                len: 2,
            });
        } else {
            let i = (c as usize - 0x21) * 94 + c2 as usize - 0x21;
            let w = tbl_at(&mb_tables::JIS0208, i);
            out.push(Unit {
                cp: if w == 0 { BAD } else { w },
                start,
                len: 2,
            });
        }
    }
    out
}

/// `mb_iso2022jpms_to_wchar`
fn iso2022jpms_units(s: &[u8]) -> Vec<Unit> {
    const ASCII: u32 = 0;
    const KANA: u32 = 0x20;
    const KANJI: u32 = 0x80;
    const UDC: u32 = 0xA0;
    let e = s.len();
    let (mut p, mut st) = (0usize, ASCII);
    let mut out = Vec::new();
    while p < e {
        let start = p;
        let c = s[p];
        p += 1;
        if c == 0x1B {
            if e - p < 2 {
                out.push(Unit {
                    cp: BAD,
                    start,
                    len: 1,
                });
                break;
            }
            let c2 = s[p];
            let c3 = s[p + 1];
            p += 2;
            if c2 == b'$' {
                if c3 == b'@' || c3 == b'B' {
                    st = KANJI;
                } else if c3 == b'(' && p < e {
                    let c4 = s[p];
                    p += 1;
                    if c4 == b'@' || c4 == b'B' {
                        st = KANJI;
                    } else if c4 == b'?' {
                        st = UDC;
                    } else {
                        out.push(Unit {
                            cp: BAD,
                            start,
                            len: p - start,
                        });
                    }
                } else {
                    out.push(Unit {
                        cp: BAD,
                        start,
                        len: p - start,
                    });
                }
            } else if c2 == b'(' {
                if c3 == b'B' || c3 == b'J' {
                    st = ASCII;
                } else if c3 == b'I' {
                    st = KANA;
                } else {
                    out.push(Unit {
                        cp: BAD,
                        start,
                        len: p - start,
                    });
                }
            } else {
                p -= 1;
                out.push(Unit {
                    cp: BAD,
                    start,
                    len: 1,
                });
            }
        } else if st == KANA && (0x21..=0x5F).contains(&c) {
            out.push(Unit {
                cp: 0xFF40 + c as u32,
                start,
                len: 1,
            });
        } else if (st == KANJI || st == UDC) && (0x21..=0x7F).contains(&c) {
            if p == e {
                out.push(Unit {
                    cp: BAD,
                    start,
                    len: 1,
                });
                break;
            }
            let c2 = s[p];
            p += 1;
            let cp = if (0x21..=0x7E).contains(&c2) {
                let i = (c as usize - 0x21) * 94 + c2 as usize - 0x21;
                let mut w = 0;
                if st == KANJI {
                    if i <= 137 {
                        w = match i {
                            31 => 0xFF3C,
                            32 => 0xFF5E,
                            33 => 0x2225,
                            60 => 0xFF0D,
                            80 => 0xFFE0,
                            81 => 0xFFE1,
                            137 => 0xFFE2,
                            _ => 0,
                        };
                    }
                    if w == 0 {
                        if (12 * 94..13 * 94).contains(&i) {
                            w = tbl_at(&mb_tables::CP932EXT1, i - 12 * 94);
                        } else if i < 7808 {
                            w = tbl_at(&mb_tables::JIS0208, i);
                        } else if (88 * 94..88 * 94 + 376).contains(&i) {
                            w = tbl_at(&mb_tables::CP932EXT2, i - 88 * 94);
                        }
                    }
                } else if (0x21..=0x34).contains(&c) {
                    w = 0xE000 + ((c as u32 - 0x21) * 94) + c2 as u32 - 0x21;
                }
                w
            } else {
                0
            };
            out.push(Unit {
                cp: if cp == 0 { BAD } else { cp },
                start,
                len: 2,
            });
        } else if c <= 0x7F {
            out.push(Unit {
                cp: c as u32,
                start,
                len: 1,
            });
        } else if (0xA1..=0xDF).contains(&c) {
            out.push(Unit {
                cp: 0xFEC0 + c as u32,
                start,
                len: 1,
            });
        } else {
            out.push(Unit {
                cp: BAD,
                start,
                len: 1,
            });
        }
    }
    out
}

/// `mb_iso2022jp_kddi_to_wchar`
fn kddi_units(s: &[u8]) -> Vec<Unit> {
    const ASCII: u32 = 0;
    const KANA: u32 = 0x20;
    const KANJI: u32 = 0x80;
    let e = s.len();
    let (mut p, mut st) = (0usize, ASCII);
    let mut out = Vec::new();
    while p < e {
        let start = p;
        let c = s[p];
        p += 1;
        if c == 0x1B {
            if e - p < 2 {
                out.push(Unit {
                    cp: BAD,
                    start,
                    len: 1,
                });
                break;
            }
            let c2 = s[p];
            let c3 = s[p + 1];
            p += 2;
            if c2 == b'$' {
                if c3 == b'@' || c3 == b'B' {
                    st = KANJI;
                } else if c3 == b'(' {
                    if p == e {
                        out.push(Unit {
                            cp: BAD,
                            start,
                            len: p - start,
                        });
                        break;
                    }
                    let c4 = s[p];
                    p += 1;
                    if c4 == b'@' || c4 == b'B' {
                        st = KANJI;
                    } else {
                        out.push(Unit {
                            cp: BAD,
                            start,
                            len: p - start,
                        });
                    }
                } else {
                    out.push(Unit {
                        cp: BAD,
                        start,
                        len: p - start,
                    });
                }
            } else if c2 == b'(' {
                if c3 == b'B' || c3 == b'J' {
                    st = ASCII;
                } else if c3 == b'I' {
                    st = KANA;
                } else {
                    out.push(Unit {
                        cp: BAD,
                        start,
                        len: p - start,
                    });
                }
            } else {
                p -= 1;
                out.push(Unit {
                    cp: BAD,
                    start,
                    len: 1,
                });
            }
        } else if st == KANA && (0x21..=0x5F).contains(&c) {
            out.push(Unit {
                cp: 0xFF40 + c as u32,
                start,
                len: 1,
            });
        } else if st == KANJI && (0x21..=0x7F).contains(&c) {
            if p == e {
                out.push(Unit {
                    cp: BAD,
                    start,
                    len: 1,
                });
                break;
            }
            let c2 = s[p];
            p += 1;
            let cp = if (0x21..=0x7E).contains(&c2) {
                let mut idx = (c as usize - 0x21) * 94 + c2 as usize - 0x21;
                let mut w = 0;
                if idx <= 137 {
                    w = match idx {
                        31 => 0xFF3C,
                        32 => 0xFF5E,
                        33 => 0x2225,
                        60 => 0xFF0D,
                        80 => 0xFFE0,
                        81 => 0xFFE1,
                        137 => 0xFFE2,
                        _ => 0,
                    };
                }
                let snd;
                if (84 * 94..91 * 94).contains(&idx) {
                    idx += 22 * 94;
                    let (a, b) = kddi2unicode(idx as u32);
                    w = a;
                    snd = b;
                    if w != 0 && snd != 0 {
                        out.push(Unit {
                            cp: snd,
                            start,
                            len: 2,
                        });
                    }
                }
                if w == 0 {
                    if (12 * 94..13 * 94).contains(&idx) {
                        w = tbl_at(&mb_tables::CP932EXT1, idx - 12 * 94);
                    } else if idx < 7808 {
                        w = tbl_at(&mb_tables::JIS0208, idx);
                    }
                }
                w
            } else {
                0
            };
            out.push(Unit {
                cp: if cp == 0 { BAD } else { cp },
                start,
                len: 2,
            });
        } else if c <= 0x7F {
            out.push(Unit {
                cp: c as u32,
                start,
                len: 1,
            });
        } else if (0xA1..=0xDF).contains(&c) {
            out.push(Unit {
                cp: 0xFEC0 + c as u32,
                start,
                len: 1,
            });
        } else {
            out.push(Unit {
                cp: BAD,
                start,
                len: 1,
            });
        }
    }
    out
}

/// `mb_cp5022x_to_wchar`
fn cp5022x_units(s: &[u8]) -> Vec<Unit> {
    const ASCII: u32 = 0;
    const LATIN: u32 = 1;
    const KANA: u32 = 2;
    const X0208: u32 = 3;
    const X0212: u32 = 4;
    let e = s.len();
    let (mut p, mut st) = (0usize, ASCII);
    let mut out = Vec::new();
    while p < e {
        let start = p;
        let c = s[p];
        p += 1;
        if c == 0x1B {
            if e - p < 2 {
                out.push(Unit {
                    cp: BAD,
                    start,
                    len: 1,
                });
                if p < e && (s[p] == b'(' || s[p] == b'$') {
                    p += 1;
                }
                continue;
            }
            let c2 = s[p];
            p += 1;
            if c2 == b'$' {
                let c3 = s[p];
                p += 1;
                if c3 == b'@' || c3 == b'B' {
                    st = X0208;
                } else if c3 == b'(' {
                    if p == e {
                        out.push(Unit {
                            cp: BAD,
                            start,
                            len: p - start,
                        });
                        break;
                    }
                    let c4 = s[p];
                    p += 1;
                    if c4 == b'@' || c4 == b'B' {
                        st = X0208;
                    } else if c4 == b'D' {
                        st = X0212;
                    } else {
                        out.push(Unit {
                            cp: BAD,
                            start,
                            len: 1,
                        });
                        out.push(Unit {
                            cp: b'$' as u32,
                            start: start + 1,
                            len: 1,
                        });
                        out.push(Unit {
                            cp: b'(' as u32,
                            start: start + 2,
                            len: 1,
                        });
                        p -= 1;
                    }
                } else {
                    out.push(Unit {
                        cp: BAD,
                        start,
                        len: 1,
                    });
                    out.push(Unit {
                        cp: b'$' as u32,
                        start: start + 1,
                        len: 1,
                    });
                    p -= 1;
                }
            } else if c2 == b'(' {
                let c3 = s[p];
                p += 1;
                if c3 == b'B' || c3 == b'H' {
                    st = ASCII;
                } else if c3 == b'J' {
                    st = LATIN;
                } else if c3 == b'I' {
                    st = KANA;
                } else {
                    out.push(Unit {
                        cp: BAD,
                        start,
                        len: 1,
                    });
                    out.push(Unit {
                        cp: b'(' as u32,
                        start: start + 1,
                        len: 1,
                    });
                    p -= 1;
                }
            } else {
                out.push(Unit {
                    cp: BAD,
                    start,
                    len: 1,
                });
                p -= 1;
            }
        } else if c == 0xE {
            st = KANA;
        } else if c == 0xF {
            st = ASCII;
        } else if st == LATIN && c == 0x5C {
            out.push(Unit {
                cp: 0xA5,
                start,
                len: 1,
            });
        } else if st == LATIN && c == 0x7E {
            out.push(Unit {
                cp: 0x203E,
                start,
                len: 1,
            });
        } else if st == KANA && c > 0x20 && c < 0x60 {
            out.push(Unit {
                cp: 0xFF40 + c as u32,
                start,
                len: 1,
            });
        } else if st >= X0208 && c > 0x20 && c <= 0x97 {
            if p == e {
                out.push(Unit {
                    cp: BAD,
                    start,
                    len: 1,
                });
                break;
            }
            let c2 = s[p];
            p += 1;
            let cp = if c2 > 0x20 && c2 < 0x7F {
                let i = (c as usize - 0x21) * 94 + c2 as usize - 0x21;
                let mut w = 0;
                if st == X0208 {
                    if (12 * 94..13 * 94).contains(&i) {
                        w = tbl_at(&mb_tables::CP932EXT1, i - 12 * 94);
                    } else if i < 7808 {
                        w = tbl_at(&mb_tables::JIS0208, i);
                    } else if (88 * 94..88 * 94 + 376).contains(&i) {
                        w = tbl_at(&mb_tables::CP932EXT2, i - 88 * 94);
                    } else if (114 * 94..114 * 94 + 388).contains(&i) {
                        w = tbl_at(&mb_tables::CP932EXT3, i - 114 * 94);
                    } else if (94 * 94..114 * 94).contains(&i) {
                        w = i as u32 - 94 * 94 + 0xE000;
                    }
                } else if i < 7211 {
                    w = tbl_at(&mb_tables::JIS0212, i);
                }
                w
            } else {
                0
            };
            out.push(Unit {
                cp: if cp == 0 { BAD } else { cp },
                start,
                len: 2,
            });
        } else if c < 0x80 {
            out.push(Unit {
                cp: c as u32,
                start,
                len: 1,
            });
        } else if (0xA1..=0xDF).contains(&c) {
            out.push(Unit {
                cp: 0xFEC0 + c as u32,
                start,
                len: 1,
            });
        } else {
            out.push(Unit {
                cp: BAD,
                start,
                len: 1,
            });
        }
    }
    out
}

/// `mb_iso2022kr_to_wchar`
fn iso2022kr_units(s: &[u8]) -> Vec<Unit> {
    const ASCII: u32 = 0;
    const KSC5601: u32 = 1;
    let e = s.len();
    let (mut p, mut st) = (0usize, ASCII);
    let mut out = Vec::new();
    while p < e {
        let start = p;
        let c = s[p];
        p += 1;
        if c == 0x1B {
            if e - p < 3 {
                out.push(Unit {
                    cp: BAD,
                    start,
                    len: 1,
                });
                if p < e {
                    let d = s[p];
                    p += 1;
                    if d == b'$' && p < e {
                        p += 1;
                    }
                }
                continue;
            }
            let c2 = s[p];
            let c3 = s[p + 1];
            let c4 = s[p + 2];
            p += 3;
            if c2 == b'$' && c3 == b')' && c4 == b'C' {
                st = ASCII;
            } else {
                if c3 != b')' {
                    p -= 1;
                    if c2 != b'$' {
                        p -= 1;
                    }
                }
                out.push(Unit {
                    cp: BAD,
                    start,
                    len: 1,
                });
            }
        } else if c == 0xF {
            st = ASCII;
        } else if c == 0xE {
            st = KSC5601;
        } else if (0x21..=0x7E).contains(&c) && st == KSC5601 {
            if p == e {
                out.push(Unit {
                    cp: BAD,
                    start,
                    len: 1,
                });
                break;
            }
            let c2 = s[p];
            p += 1;
            if !(0x21..=0x7E).contains(&c2) {
                out.push(Unit {
                    cp: BAD,
                    start,
                    len: 2,
                });
                continue;
            }
            let mut w = 0;
            if c < 0x47 {
                if c != 0x22 || c2 <= 0x65 {
                    let i = (c as usize - 1) * 190 + c2 as usize - 0x41 + 0x80;
                    w = tbl_at(&mb_tables::UHC1, i);
                }
            } else if c != 0x49 && c <= 0x7D {
                let i = (c as usize - 0x47) * 94 + c2 as usize - 0x21;
                w = tbl_at(&mb_tables::UHC3, i);
            }
            out.push(Unit {
                cp: if w == 0 { BAD } else { w },
                start,
                len: 2,
            });
        } else if c < 0x80 && st == ASCII {
            out.push(Unit {
                cp: c as u32,
                start,
                len: 1,
            });
        } else {
            out.push(Unit {
                cp: BAD,
                start,
                len: 1,
            });
        }
    }
    out
}

// ------------------------------------------------- Chinese and Korean legacy
//
// `mb_big5_to_wchar` and friends (`mbfilter_cjk.c`). Each one consumes bytes
// with a small lookahead: a lead byte with no room for its trail byte is bad
// input on its own, and the whole incomplete sequence is one bad unit.

fn unit(cp: u32, start: usize, len: usize) -> Unit {
    Unit { cp, start, len }
}

/// `mb_big5_to_wchar`
fn big5_units(s: &[u8]) -> Vec<Unit> {
    let mut out = Vec::new();
    let (mut p, e) = (0usize, s.len());
    // `e--`: the loop stops one byte short of the end so a pair can always be
    // read
    let last = e.saturating_sub(1);
    while p < last {
        let start = p;
        let c = s[p];
        p += 1;
        if c <= 0x7F {
            out.push(unit(c as u32, start, 1));
        } else if (0xA1..=0xF9).contains(&c) {
            let c2 = s[p];
            p += 1;
            if (0x40..=0x7E).contains(&c2) || (0xA1..=0xFE).contains(&c2) {
                let i = (c as usize - 0xA1) * 157 + c2 as usize
                    - if c2 <= 0x7E { 0x40 } else { 0xA1 - 0x3F };
                let w = tbl_at(&mb_tables::BIG5_UCS, i);
                if w == 0 {
                    // 0xC8 is never a valid lead byte; it is reprocessed alone
                    if c == 0xC8 {
                        p -= 1;
                        out.push(unit(BAD, start, 1));
                        continue;
                    }
                    out.push(unit(BAD, start, 2));
                } else {
                    out.push(unit(w, start, 2));
                }
            } else {
                out.push(unit(BAD, start, 2));
            }
        } else {
            out.push(unit(BAD, start, 1));
        }
    }
    if p == last && e > 0 {
        let c = s[p];
        out.push(unit(if c <= 0x7F { c as u32 } else { BAD }, p, 1));
    }
    out
}

/// `is_in_cp950_pua`
fn in_cp950_pua(c1: u8, c: u8) -> bool {
    let pair = (0x40..=0x7E).contains(&c) || (0xA1..=0xFE).contains(&c);
    match c1 {
        0xFA..=0xFE | 0x8E..=0xA0 | 0x81..=0x8D | 0xC7..=0xC8 => pair,
        0xC6 => (0xA1..=0xFE).contains(&c),
        _ => false,
    }
}

/// `mb_cp950_to_wchar`
fn cp950_units(s: &[u8]) -> Vec<Unit> {
    let mut out = Vec::new();
    let (mut p, e) = (0usize, s.len());
    while p < e {
        let start = p;
        let c = s[p];
        p += 1;
        if c <= 0x7F {
            out.push(unit(c as u32, start, 1));
        } else if c > 0x80 && c <= 0xFE && p < e {
            let c2 = s[p];
            p += 1;
            if !((0x40..=0x7E).contains(&c2) || (0xA1..=0xFE).contains(&c2)) {
                out.push(unit(BAD, start, 2));
                continue;
            }
            // CP950 also accepts private-use leads below Big5's first row.
            let mut w = if c >= 0xA1 {
                let i = (c as usize - 0xA1) * 157 + c2 as usize
                    - if c2 <= 0x7E { 0x40 } else { 0xA1 - 0x3F };
                tbl_at(&mb_tables::BIG5_UCS, i)
            } else {
                0
            };
            if in_cp950_pua(c, c2) {
                let sv = ((c as u32) << 8) | c2 as u32;
                let row = mb_tables::CP950_PUA
                    .iter()
                    .find(|r| (r[2] as u32) <= sv && sv <= r[3] as u32);
                if let Some(r) = row {
                    w = if (r[2] & 0xFF) == 0x40 {
                        // `157*(c1 - lead) + c - offset + base`
                        let lead = (r[2] >> 8) as u32;
                        157 * (c as u32 - lead) + c2 as u32 - if c2 >= 0xA1 { 0x62 } else { 0x40 }
                            + r[0] as u32
                    } else {
                        sv - r[2] as u32 + r[0] as u32
                    };
                }
            } else if c == 0xA1 {
                w = match c2 {
                    0x45 => 0x2027,
                    0x4E => 0xFE51,
                    0x5A => 0x2574,
                    0xC2 => 0x00AF,
                    0xC3 => 0xFFE3,
                    0xC5 => 0x02CD,
                    0xE3 => 0xFF5E,
                    0xF2 => 0x2295,
                    0xF3 => 0x2299,
                    0xFE => 0xFF0F,
                    _ => w,
                };
            } else if c == 0xA2 {
                w = match c2 {
                    0x40 => 0xFF3C,
                    0x41 => 0x2215,
                    0x42 => 0xFE68,
                    0x46 => 0xFFE0,
                    0x47 => 0xFFE1,
                    0xCC => 0x5341,
                    0xCE => 0x5345,
                    _ => w,
                };
            }
            out.push(unit(if w == 0 { BAD } else { w }, start, 2));
        } else {
            out.push(unit(BAD, start, 1));
        }
    }
    out
}

/// the CP936 pair-to-codepoint value shared by EUC-CN, CP936 and HZ, after
/// the fixed point overrides have been applied to `w`
fn cp936_pair(w: u32) -> u32 {
    if w >= 0x192B {
        if w <= 0x1EBE {
            return tbl_at(&mb_tables::CP936_PUA1, (w - 0x192B) as usize);
        } else if w >= 0x413A {
            if w <= 0x413E {
                return tbl_at(&mb_tables::CP936_PUA2, (w - 0x413A) as usize);
            }
            if (0x5DD0..=0x5E20).contains(&w) {
                let c = tbl_at(&mb_tables::CP936_PUA3, (w - 0x5DD0) as usize);
                if c != 0 {
                    return c;
                }
            }
        }
    }
    tbl_at(&mb_tables::CP936_UCS, w as usize)
}

/// `mb_euccn_to_wchar`: EUC-CN only accepts the GB2312 lead bytes and drops
/// the CP936 extensions of the shared table.
fn euccn_units(s: &[u8]) -> Vec<Unit> {
    let mut out = Vec::new();
    let (mut p, e) = (0usize, s.len());
    while p < e {
        let start = p;
        let c = s[p];
        p += 1;
        if c < 0x80 {
            out.push(unit(c as u32, start, 1));
        } else if ((0xA1..=0xA9).contains(&c) || (0xB0..=0xF7).contains(&c)) && p < e {
            let c2 = s[p];
            p += 1;
            if (0xA1..=0xFE).contains(&c2) {
                let w = (c as u32 - 0x81) * 192 + c2 as u32 - 0x40;
                let cp = match w {
                    0x1864 => 0x30FB,
                    0x186A => 0x2015,
                    0x1921..=0x192A | 0x1963 | 0x1C59..=0x1C7E | 0x1DBB..=0x1DC4 => 0,
                    _ => tbl_at(&mb_tables::CP936_UCS, w as usize),
                };
                out.push(unit(if cp == 0 { BAD } else { cp }, start, 2));
            } else {
                out.push(unit(BAD, start, 2));
            }
        } else {
            out.push(unit(BAD, start, 1));
        }
    }
    out
}

/// `mb_cp936_to_wchar`
fn gbk_units(s: &[u8]) -> Vec<Unit> {
    let mut out = Vec::new();
    let (mut p, e) = (0usize, s.len());
    while p < e {
        let start = p;
        let c = s[p];
        p += 1;
        if c < 0x80 {
            out.push(unit(c as u32, start, 1));
        } else if c == 0x80 {
            out.push(unit(0x20AC, start, 1));
        } else if c < 0xFF {
            if p >= e {
                out.push(unit(BAD, start, 1));
                continue;
            }
            let c2 = s[p];
            p += 1;
            if c2 < 0x40 || c2 == 0x7F || c2 == 0xFF {
                out.push(unit(BAD, start, 2));
                continue;
            }
            let cp = if ((0xAA..=0xAF).contains(&c) || (0xF8..=0xFE).contains(&c)) && c2 >= 0xA1 {
                94 * (if c >= 0xF8 {
                    c as u32 - 0xF2
                } else {
                    c as u32 - 0xAA
                }) + (c2 as u32 - 0xA1)
                    + 0xE000
            } else if (0xA1..=0xA7).contains(&c) && c2 < 0xA1 {
                96 * (c as u32 - 0xA1) + c2 as u32 - if c2 >= 0x80 { 0x41 } else { 0x40 } + 0xE4C6
            } else {
                cp936_pair((c as u32 - 0x81) * 192 + c2 as u32 - 0x40)
            };
            out.push(unit(cp, start, 2));
        } else {
            out.push(unit(0xF8F5, start, 1));
        }
    }
    out
}

/// the 4-byte BMP value of `mb_gb18030_to_wchar` for the 2022 revision
fn gb18030_2022_bmp(w: u32) -> u32 {
    match w {
        0x98A4 => 0xE78D,
        0x98A6 => 0xE78E,
        0x98A5 => 0xE78F,
        0x98A7..=0x98AD => w + (0xE790 - 0x98A7),
        0x1D21 => 0xE7C7,
        0x4A71 => 0xE81E,
        0x4A72 => 0xE826,
        0x4A73..=0x4A74 => w + (0xE82B - 0x4A73),
        0x4A75 => 0xE832,
        0x4A76 => 0xE843,
        0x4A77 => 0xE854,
        0x4A78 => 0xE864,
        w if w <= 0x99FB => {
            let i = bisec(w, &mb_tables::GB2UNI_TBL).unwrap_or(0);
            w + mb_tables::GB_UNI_OFST[i] as u32
        }
        _ => BAD,
    }
}

/// `mb_gb18030_to_wchar` / `mb_gb18030_2022_to_wchar`
fn gb18030_units(s: &[u8], rev2022: bool) -> Vec<Unit> {
    let mut out = Vec::new();
    let (mut p, e) = (0usize, s.len());
    while p < e {
        let start = p;
        let c = s[p];
        p += 1;
        if c < 0x80 {
            out.push(unit(c as u32, start, 1));
            continue;
        }
        if c == 0x80 || c == 0xFF {
            out.push(unit(BAD, start, 1));
            continue;
        }
        if p == e {
            out.push(unit(BAD, start, 1));
            break;
        }
        let c2 = s[p];
        p += 1;
        if ((0x81..=0x84).contains(&c) || (0x90..=0xE3).contains(&c)) && (0x30..=0x39).contains(&c2)
        {
            // a 4-byte code: the BMP and supplementary ranges differ only in
            // where the count starts
            if p == e {
                out.push(unit(BAD, start, p - start));
                break;
            }
            let c3 = s[p];
            p += 1;
            if !(0x81..=0xFE).contains(&c3) || p == e {
                out.push(unit(BAD, start, p - start));
                continue;
            }
            let c4 = s[p];
            p += 1;
            if !(0x30..=0x39).contains(&c4) {
                out.push(unit(BAD, start, p - start));
                continue;
            }
            let cp = if (0x90..=0xE3).contains(&c) {
                let w = (((c as u32 - 0x90) * 10 + (c2 as u32 - 0x30)) * 126 + (c3 as u32 - 0x81))
                    * 10
                    + (c4 as u32 - 0x30)
                    + 0x10000;
                if w > 0x10FFFF { BAD } else { w }
            } else {
                let w = (((c as u32 - 0x81) * 10 + (c2 as u32 - 0x30)) * 126 + (c3 as u32 - 0x81))
                    * 10
                    + (c4 as u32 - 0x30);
                if rev2022 {
                    gb18030_2022_bmp(w)
                } else if w <= 39419 {
                    let i = bisec(w, &mb_tables::GB2UNI_TBL).unwrap_or(0);
                    w + mb_tables::GB_UNI_OFST[i] as u32
                } else {
                    BAD
                }
            };
            out.push(unit(cp, start, 4));
        } else if ((0xAA..=0xAF).contains(&c) || (0xF8..=0xFE).contains(&c))
            && (0xA1..=0xFE).contains(&c2)
        {
            // UDA part 1, 2: U+E000-U+E4C5
            out.push(unit(
                94 * (if c >= 0xF8 {
                    c as u32 - 0xF2
                } else {
                    c as u32 - 0xAA
                }) + (c2 as u32 - 0xA1)
                    + 0xE000,
                start,
                2,
            ));
        } else if (0xA1..=0xA7).contains(&c) && (0x40..=0xA0).contains(&c2) && c2 != 0x7F {
            // UDA part 3: U+E4C6-U+E765
            out.push(unit(
                96 * (c as u32 - 0xA1) + c2 as u32 - if c2 >= 0x80 { 0x41 } else { 0x40 } + 0xE4C6,
                start,
                2,
            ));
        } else if c2 >= 0x40 && c2 != 0x7F && c2 != 0xFF {
            let w = (c as u32 - 0x81) * 192 + c2 as u32 - 0x40;
            let mut done = false;
            if w >= 0x192B {
                if w <= 0x1EBE {
                    if rev2022 {
                        if w != 0x1963
                            && w != 0x1DBF
                            && !(0x1E49..=0x1E55).contains(&w)
                            && w != 0x1E7F
                        {
                            out.push(unit(
                                tbl_at(&mb_tables::GB18030_2022_PUA1, (w - 0x192B) as usize),
                                start,
                                2,
                            ));
                            done = true;
                        }
                    } else if w != 0x1963
                        && w != 0x1DBF
                        && !(0x1E49..=0x1E55).contains(&w)
                        && w != 0x1E7F
                    {
                        out.push(unit(
                            tbl_at(&mb_tables::CP936_PUA1, (w - 0x192B) as usize),
                            start,
                            2,
                        ));
                        done = true;
                    }
                } else if w >= 0x413A {
                    if w <= 0x413E {
                        out.push(unit(
                            tbl_at(&mb_tables::CP936_PUA2, (w - 0x413A) as usize),
                            start,
                            2,
                        ));
                        done = true;
                    } else if (0x5DD0..=0x5E20).contains(&w) {
                        let t = if rev2022 {
                            &mb_tables::GB18030_2022_PUA3[..]
                        } else {
                            &mb_tables::GB18030_PUA3[..]
                        };
                        let cc = tbl_at(t, (w - 0x5DD0) as usize);
                        if cc != 0 {
                            out.push(unit(cc, start, 2));
                            done = true;
                        }
                    }
                }
            }
            if done {
                continue;
            }
            let cp = if (0x81..=0xA9).contains(&c)
                || ((0xB0..=0xF7).contains(&c) && c2 >= 0xA1)
                || ((0xAA..=0xFE).contains(&c) && c2 <= 0xA0)
            {
                tbl_at(&mb_tables::CP936_UCS, w as usize)
            } else {
                BAD
            };
            out.push(unit(cp, start, 2));
        } else {
            out.push(unit(BAD, start, 2));
        }
    }
    out
}

/// `mb_euctw_to_wchar`
fn euctw_units(s: &[u8]) -> Vec<Unit> {
    let mut out = Vec::new();
    let (mut p, e) = (0usize, s.len());
    while p < e {
        let start = p;
        let c = s[p];
        p += 1;
        if c < 0x80 {
            out.push(unit(c as u32, start, 1));
        } else if ((0xA1..=0xA6).contains(&c) || (0xC2..=0xFD).contains(&c)) && c != 0xC3 && p < e {
            let c2 = s[p];
            p += 1;
            if (0xA1..=0xFE).contains(&c2) {
                let i = (c as usize - 0xA1) * 94 + c2 as usize - 0xA1;
                let w = tbl_at(&mb_tables::CNS11643_1, i);
                out.push(unit(if w == 0 { BAD } else { w }, start, 2));
            } else {
                out.push(unit(BAD, start, 2));
            }
        } else if c == 0x8E && p < e {
            let c2 = s[p];
            p += 1;
            if let (0xA1 | 0xA2 | 0xAE, true) = (c2, p < e) {
                // the plane number is a byte of its own
                let plane = c2 as usize - 0xA1;
                let c3 = s[p];
                p += 1;
                let ok3 = (0xA1..=0xA6).contains(&c3) || (0xC2..=0xFD).contains(&c3);
                if ((plane == 0 && ok3 && c3 != 0xC3)
                    || (plane == 1 && (0xA1..=0xF2).contains(&c3))
                    || (plane == 13 && (0xA1..=0xE7).contains(&c3)))
                    && p < e
                {
                    let c4 = s[p];
                    p += 1;
                    if (0xA1..=0xFE).contains(&c4) {
                        let i = (c3 as usize - 0xA1) * 94 + c4 as usize - 0xA1;
                        let t = match plane {
                            0 => &mb_tables::CNS11643_1[..],
                            1 => &mb_tables::CNS11643_2[..],
                            _ => &mb_tables::CNS11643_14[..],
                        };
                        let w = tbl_at(t, i);
                        out.push(unit(if w == 0 { BAD } else { w }, start, p - start));
                        continue;
                    }
                }
            }
            out.push(unit(BAD, start, p - start));
        } else {
            out.push(unit(BAD, start, 1));
        }
    }
    out
}

/// `uhc1_ucs_table` / `uhc3_ucs_table` lookup shared by EUC-KR and UHC
fn uhc_pair(c: u8, c2: u8) -> u32 {
    if c <= 0xC6 {
        tbl_at(
            &mb_tables::UHC1,
            (c as usize - 0x81) * 190 + c2 as usize - 0x41,
        )
    } else if c2 >= 0xA1 {
        tbl_at(
            &mb_tables::UHC3,
            (c as usize - 0xC7) * 94 + c2 as usize - 0xA1,
        )
    } else {
        0
    }
}

/// `mb_euckr_to_wchar`
fn euckr_units(s: &[u8]) -> Vec<Unit> {
    let mut out = Vec::new();
    let (mut p, e) = (0usize, s.len());
    while p < e {
        let start = p;
        let c = s[p];
        p += 1;
        if c < 0x80 {
            out.push(unit(c as u32, start, 1));
        } else if ((0xA1..=0xAC).contains(&c) || (0xB0..=0xFD).contains(&c)) && c != 0xC9 && p < e {
            let c2 = s[p];
            p += 1;
            if c2 < 0xA1 || c2 == 0xFF {
                out.push(unit(BAD, start, 2));
                continue;
            }
            let w = uhc_pair(c, c2);
            out.push(unit(if w == 0 { BAD } else { w }, start, 2));
        } else {
            out.push(unit(BAD, start, 1));
        }
    }
    out
}

/// `mb_uhc_to_wchar`
fn uhc_units(s: &[u8]) -> Vec<Unit> {
    let mut out = Vec::new();
    let (mut p, e) = (0usize, s.len());
    let last = e.saturating_sub(1);
    while p < last {
        let start = p;
        let c = s[p];
        p += 1;
        if c < 0x80 {
            out.push(unit(c as u32, start, 1));
        } else if (0x81..=0xFD).contains(&c) {
            let c2 = s[p];
            p += 1;
            if c2 < 0x41 || c2 == 0xFF {
                out.push(unit(BAD, start, 2));
                continue;
            }
            let w = uhc_pair(c, c2);
            if w == 0 {
                // 0xC9 before a trail below 0xA1 belongs to the next character
                if c == 0xC9 {
                    p -= 1;
                    out.push(unit(BAD, start, 1));
                    continue;
                }
                out.push(unit(BAD, start, 2));
            } else {
                out.push(unit(w, start, 2));
            }
        } else {
            out.push(unit(BAD, start, 1));
        }
    }
    if p == last && e > 0 {
        let c = s[p];
        out.push(unit(if c < 0x80 { c as u32 } else { BAD }, p, 1));
    }
    out
}

pub(crate) fn units(enc: Enc, s: &[u8]) -> Vec<Unit> {
    match enc.kind {
        Kind::Utf8 => utf8_units(s),
        Kind::Utf8Docomo | Kind::Utf8KddiA | Kind::Utf8KddiB | Kind::Utf8Sb => {
            mobile_utf8_units(s, enc.kind)
        }
        Kind::Ascii | Kind::SevenBit => s
            .iter()
            .enumerate()
            .map(|(i, &c)| Unit {
                cp: if c < 0x80 { c as u32 } else { BAD },
                start: i,
                len: 1,
            })
            .collect(),
        Kind::EightBit => s
            .iter()
            .enumerate()
            .map(|(i, &c)| Unit {
                cp: c as u32,
                start: i,
                len: 1,
            })
            .collect(),
        Kind::Single(t) => s
            .iter()
            .enumerate()
            .map(|(i, &c)| {
                // undefined bytes decode to the substitute character
                let cp = match t[c as usize] {
                    0xFFFF => BAD,
                    cp => cp as u32,
                };
                Unit {
                    cp,
                    start: i,
                    len: 1,
                }
            })
            .collect(),
        Kind::Utf16 => {
            if s.starts_with(&[0xFE, 0xFF]) {
                utf16_units(&s[2..], false)
            } else if s.starts_with(&[0xFF, 0xFE]) {
                utf16_units(&s[2..], true)
            } else {
                utf16_units(s, false)
            }
        }
        Kind::Utf16Be => utf16_units(s, false),
        Kind::Utf16Le => utf16_units(s, true),
        // a leading BOM picks the byte order for UCS-2 (and is dropped)
        Kind::Ucs2 => {
            if s.starts_with(&[0xFF, 0xFE]) {
                ucs2_units(&s[2..], true)
            } else if s.starts_with(&[0xFE, 0xFF]) {
                ucs2_units(&s[2..], false)
            } else {
                ucs2_units(s, false)
            }
        }
        Kind::Ucs2Be => ucs2_units(s, false),
        Kind::Ucs2Le => ucs2_units(s, true),
        Kind::Utf32 => utf32_bom(s, false),
        Kind::Utf32Be => utf32_units(s, false, false),
        Kind::Utf32Le => utf32_units(s, true, false),
        Kind::Ucs4 => utf32_bom(s, true),
        Kind::Ucs4Be => utf32_units(s, false, true),
        Kind::Ucs4Le => utf32_units(s, true, true),
        Kind::Sjis => sjis_units(s, enc.name == "SJIS-mac"),
        Kind::Cp932 => cp932_units(s),
        Kind::Sjis2004 => sjis2004_units(s),
        Kind::SjisDocomo | Kind::SjisKddi | Kind::SjisSb => sjis_mobile_units(s, enc.kind),
        Kind::EucJp => eucjp_units(s),
        Kind::EucJpWin => eucjpwin_units(s),
        Kind::EucJp2004 => eucjp2004_units(s),
        Kind::Cp51932 => cp51932_units(s),
        Kind::Iso2022Jp | Kind::Jis => iso2022jp_units(s),
        Kind::Iso2022Jp2004 => iso2022jp2004_units(s),
        Kind::Iso2022JpMs => iso2022jpms_units(s),
        Kind::Iso2022JpKddi => kddi_units(s),
        Kind::Cp50220 | Kind::Cp50221 | Kind::Cp50222 => cp5022x_units(s),
        Kind::Iso2022Kr => iso2022kr_units(s),
        Kind::Gbk => gbk_units(s),
        Kind::Gb18030 => gb18030_units(s, false),
        Kind::Gb18030_2022 => gb18030_units(s, true),
        Kind::Big5 => big5_units(s),
        Kind::Cp950 => cp950_units(s),
        Kind::EucCn => euccn_units(s),
        Kind::EucTw => euctw_units(s),
        Kind::EucKr => euckr_units(s),
        Kind::Uhc => uhc_units(s),
        Kind::Hz => hz_units(s),
        Kind::Utf7 => utf7_units(s, false),
        Kind::Utf7Imap => utf7_units(s, true),
        // the codec filters decode to raw bytes; BASE64 flags a non-base64
        // character as bad input (`mb_base64_to_wchar`)
        Kind::Base64 => s
            .iter()
            .enumerate()
            .map(|(i, &c)| Unit {
                cp: if is_base64(c) { c as u32 } else { BAD },
                start: i,
                len: 1,
            })
            .collect(),
        Kind::Uuencode | Kind::QPrint | Kind::HtmlEntities | Kind::Unsupported => s
            .iter()
            .enumerate()
            .map(|(i, &c)| Unit {
                cp: c as u32,
                start: i,
                len: 1,
            })
            .collect(),
    }
}

/// `decode_base64`: the alphabet plus the whitespace and `=` it skips.
fn is_base64(c: u8) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, b'+' | b'/' | b'=' | b'\r' | b'\n' | b' ' | b'\t')
}

// ---------------------------------------------------------------- encoding

/// `mbfl_hexchar_table` digits of `cp`, upper case, without leading zeros
fn push_hex(out: &mut Vec<u32>, cp: u32) {
    let mut nonzero = false;
    for shift in (0..=28).rev().step_by(4) {
        let n = (cp >> shift) & 0xF;
        if n != 0 || nonzero {
            nonzero = true;
            out.push(b"0123456789ABCDEF"[n as usize] as u32);
        }
    }
    if !nonzero {
        out.push(b'0' as u32);
    }
}

/// the `kddi_code` shift shared by every KDDI emoji mapping
fn kddi_code(s1: u32) -> u32 {
    (((s1 / 94) + 0x21) << 8) + (s1 % 94) + 0x21 - 0x1600
}
// ------------------------------------------------- ISO-2022 family encoders

/// the encodings which share the ISO-2022 state machine
fn is_iso2022(k: Kind) -> bool {
    matches!(
        k,
        Kind::Jis
            | Kind::Iso2022Jp
            | Kind::Iso2022Jp2004
            | Kind::Iso2022JpMs
            | Kind::Iso2022JpKddi
            | Kind::Cp50220
            | Kind::Cp50221
            | Kind::Cp50222
            | Kind::Iso2022Kr
    )
}

const HANKANA2ZENKANA: [u8; 64] = [
    0x00, 0x02, 0x0C, 0x0D, 0x01, 0xFB, 0xF2, 0xA1, 0xA3, 0xA5, 0xA7, 0xA9, 0xE3, 0xE5, 0xE7, 0xC3,
    0xFC, 0xA2, 0xA4, 0xA6, 0xA8, 0xAA, 0xAB, 0xAD, 0xAF, 0xB1, 0xB3, 0xB5, 0xB7, 0xB9, 0xBB, 0xBD,
    0xBF, 0xC1, 0xC4, 0xC6, 0xC8, 0xCA, 0xCB, 0xCC, 0xCD, 0xCE, 0xCF, 0xD2, 0xD5, 0xD8, 0xDB, 0xDE,
    0xDF, 0xE0, 0xE1, 0xE2, 0xE4, 0xE6, 0xE8, 0xE9, 0xEA, 0xEB, 0xEC, 0xED, 0xEF, 0xF3, 0x9B, 0x9C,
];

const HANKANA2ZENHIRA: [u8; 64] = [
    0x00, 0x02, 0x0C, 0x0D, 0x01, 0xFB, 0x92, 0x41, 0x43, 0x45, 0x47, 0x49, 0x83, 0x85, 0x87, 0x63,
    0xFC, 0x42, 0x44, 0x46, 0x48, 0x4A, 0x4B, 0x4D, 0x4F, 0x51, 0x53, 0x55, 0x57, 0x59, 0x5B, 0x5D,
    0x5F, 0x61, 0x64, 0x66, 0x68, 0x6A, 0x6B, 0x6C, 0x6D, 0x6E, 0x6F, 0x72, 0x75, 0x78, 0x7B, 0x7E,
    0x7F, 0x80, 0x81, 0x82, 0x84, 0x86, 0x88, 0x89, 0x8A, 0x8B, 0x8C, 0x8D, 0x8F, 0x93, 0x9B, 0x9C,
];

const ZENKANA2HANKANA: [[u8; 2]; 84] = [
    [0x67, 0x00],
    [0x71, 0x00],
    [0x68, 0x00],
    [0x72, 0x00],
    [0x69, 0x00],
    [0x73, 0x00],
    [0x6A, 0x00],
    [0x74, 0x00],
    [0x6B, 0x00],
    [0x75, 0x00],
    [0x76, 0x00],
    [0x76, 0x9E],
    [0x77, 0x00],
    [0x77, 0x9E],
    [0x78, 0x00],
    [0x78, 0x9E],
    [0x79, 0x00],
    [0x79, 0x9E],
    [0x7A, 0x00],
    [0x7A, 0x9E],
    [0x7B, 0x00],
    [0x7B, 0x9E],
    [0x7C, 0x00],
    [0x7C, 0x9E],
    [0x7D, 0x00],
    [0x7D, 0x9E],
    [0x7E, 0x00],
    [0x7E, 0x9E],
    [0x7F, 0x00],
    [0x7F, 0x9E],
    [0x80, 0x00],
    [0x80, 0x9E],
    [0x81, 0x00],
    [0x81, 0x9E],
    [0x6F, 0x00],
    [0x82, 0x00],
    [0x82, 0x9E],
    [0x83, 0x00],
    [0x83, 0x9E],
    [0x84, 0x00],
    [0x84, 0x9E],
    [0x85, 0x00],
    [0x86, 0x00],
    [0x87, 0x00],
    [0x88, 0x00],
    [0x89, 0x00],
    [0x8A, 0x00],
    [0x8A, 0x9E],
    [0x8A, 0x9F],
    [0x8B, 0x00],
    [0x8B, 0x9E],
    [0x8B, 0x9F],
    [0x8C, 0x00],
    [0x8C, 0x9E],
    [0x8C, 0x9F],
    [0x8D, 0x00],
    [0x8D, 0x9E],
    [0x8D, 0x9F],
    [0x8E, 0x00],
    [0x8E, 0x9E],
    [0x8E, 0x9F],
    [0x8F, 0x00],
    [0x90, 0x00],
    [0x91, 0x00],
    [0x92, 0x00],
    [0x93, 0x00],
    [0x6C, 0x00],
    [0x94, 0x00],
    [0x6D, 0x00],
    [0x95, 0x00],
    [0x6E, 0x00],
    [0x96, 0x00],
    [0x97, 0x00],
    [0x98, 0x00],
    [0x99, 0x00],
    [0x9A, 0x00],
    [0x9B, 0x00],
    [0x9C, 0x00],
    [0x9C, 0x00],
    [0x72, 0x00],
    [0x74, 0x00],
    [0x66, 0x00],
    [0x9D, 0x00],
    [0x73, 0x9E],
];

// `translit_kana_jisx0201_jisx0208.h`
const HAN2ZEN_ALL: u32 = 0x1;
const HAN2ZEN_ALPHA: u32 = 0x2;
const HAN2ZEN_NUMERIC: u32 = 0x4;
const HAN2ZEN_SPACE: u32 = 0x8;
const HAN2ZEN_KATAKANA: u32 = 0x10;
const HAN2ZEN_HIRAGANA: u32 = 0x20;
const HAN2ZEN_SPECIAL: u32 = 0x40;
const HIRA2KATA: u32 = 0x80;
const ZEN2HAN_ALL: u32 = 0x100;
const ZEN2HAN_ALPHA: u32 = 0x200;
const ZEN2HAN_NUMERIC: u32 = 0x400;
const ZEN2HAN_SPACE: u32 = 0x800;
const ZEN2HAN_KATAKANA: u32 = 0x1000;
const ZEN2HAN_HIRAGANA: u32 = 0x2000;
const ZEN2HAN_SPECIAL: u32 = 0x4000;
const KATA2HIRA: u32 = 0x8000;
const HAN2ZEN_GLUE: u32 = 0x10000;

/// `mb_convert_kana_codepoint`: returns the converted codepoint, whether
/// `next` was consumed, and an optional second output codepoint.
fn convert_kana_codepoint(c: u32, next: u32, mode: u32) -> (u32, bool, u32) {
    let (mut second, consumed) = (0, false);
    let half = (0xFF61..=0xFF9F).contains(&c);
    if mode & HAN2ZEN_ALL != 0
        && (0x21..=0x7D).contains(&c)
        && c != '"' as u32
        && c != '\'' as u32
        && c != '\\' as u32
    {
        return (c + 0xFEE0, consumed, second);
    }
    if mode & HAN2ZEN_ALPHA != 0 && (c < 0x80 && (c as u8).is_ascii_alphabetic()) {
        return (c + 0xFEE0, consumed, second);
    }
    if mode & HAN2ZEN_NUMERIC != 0 && (c < 0x80 && (c as u8).is_ascii_digit()) {
        return (c + 0xFEE0, consumed, second);
    }
    if mode & HAN2ZEN_SPACE != 0 && c == ' ' as u32 {
        return (0x3000, consumed, second);
    }
    if mode & (HAN2ZEN_KATAKANA | HAN2ZEN_HIRAGANA) != 0 && half {
        let n = (c - 0xFF60) as usize;
        let glued = (0xFF61..=0xFF9F).contains(&next);
        let voiced = next == 0xFF9E && ((22..=36).contains(&n) || (42..=46).contains(&n));
        let semi = next == 0xFF9F && (42..=46).contains(&n);
        if mode & HAN2ZEN_KATAKANA != 0 && mode & HAN2ZEN_GLUE != 0 {
            if glued && voiced {
                return (0x3001 + HANKANA2ZENKANA[n] as u32, true, 0);
            }
            if glued && next == 0xFF9E && n == 19 {
                return (0x30F4, true, 0);
            }
            if glued && semi {
                return (0x3002 + HANKANA2ZENKANA[n] as u32, true, 0);
            }
            return (0x3000 + HANKANA2ZENKANA[n] as u32, false, 0);
        }
        if mode & HAN2ZEN_HIRAGANA != 0 && mode & HAN2ZEN_GLUE != 0 {
            if glued && voiced {
                return (0x3001 + HANKANA2ZENHIRA[n] as u32, true, 0);
            }
            if glued && semi {
                return (0x3002 + HANKANA2ZENHIRA[n] as u32, true, 0);
            }
            return (0x3000 + HANKANA2ZENHIRA[n] as u32, false, 0);
        }
        if mode & HAN2ZEN_KATAKANA != 0 {
            return (0x3000 + HANKANA2ZENKANA[n] as u32, false, 0);
        }
        if mode & HAN2ZEN_HIRAGANA != 0 {
            return (0x3000 + HANKANA2ZENHIRA[n] as u32, false, 0);
        }
    }
    if mode & HAN2ZEN_SPECIAL != 0 {
        match c {
            0x5C | 0xA5 => return (0xFFE5, consumed, second),
            0x7E | 0x203E => return (0xFFE3, consumed, second),
            0x27 => return (0x2019, consumed, second),
            0x22 => return (0x201D, consumed, second),
            _ => {}
        }
    }
    if mode & (ZEN2HAN_ALL | ZEN2HAN_ALPHA | ZEN2HAN_NUMERIC | ZEN2HAN_SPACE) != 0 {
        if mode & ZEN2HAN_ALL != 0
            && (0xFF01..=0xFF5D).contains(&c)
            && c != 0xFF02
            && c != 0xFF07
            && c != 0xFF3C
        {
            return (c - 0xFEE0, consumed, second);
        }
        if mode & ZEN2HAN_ALPHA != 0
            && ((0xFF21..=0xFF3A).contains(&c) || (0xFF41..=0xFF5A).contains(&c))
        {
            return (c - 0xFEE0, consumed, second);
        }
        if mode & ZEN2HAN_NUMERIC != 0 && (0xFF10..=0xFF19).contains(&c) {
            return (c - 0xFEE0, consumed, second);
        }
        if mode & ZEN2HAN_SPACE != 0 && c == 0x3000 {
            return (' ' as u32, consumed, second);
        }
        if mode & ZEN2HAN_ALL != 0 && c == 0x2212 {
            return ('-' as u32, consumed, second);
        }
    }
    if mode & (ZEN2HAN_KATAKANA | ZEN2HAN_HIRAGANA) != 0 {
        let n = if mode & ZEN2HAN_KATAKANA != 0 && (0x30A1..=0x30F4).contains(&c) {
            Some((c - 0x30A1) as usize)
        } else if mode & ZEN2HAN_HIRAGANA != 0 && (0x3041..=0x3093).contains(&c) {
            Some((c - 0x3041) as usize)
        } else {
            None
        };
        if let Some(n) = n {
            let t = ZENKANA2HANKANA[n];
            if t[1] != 0 {
                second = 0xFF00 + t[1] as u32;
            }
            return (0xFF00 + t[0] as u32, consumed, second);
        }
        match c {
            0x3001 => return (0xFF64, consumed, second),
            0x3002 => return (0xFF61, consumed, second),
            0x300C => return (0xFF62, consumed, second),
            0x300D => return (0xFF63, consumed, second),
            0x309B => return (0xFF9E, consumed, second),
            0x309C => return (0xFF9F, consumed, second),
            0x30FC => return (0xFF70, consumed, second),
            0x30FB => return (0xFF65, consumed, second),
            _ => {}
        }
    }
    if mode & (HIRA2KATA | KATA2HIRA) != 0 {
        if mode & HIRA2KATA != 0 && ((0x3041..=0x3093).contains(&c) || c == 0x309D || c == 0x309E) {
            return (c + 0x60, consumed, second);
        }
        if mode & KATA2HIRA != 0 && ((0x30A1..=0x30F3).contains(&c) || c == 0x30FD || c == 0x30FE) {
            return (c - 0x60, consumed, second);
        }
    }
    if mode & ZEN2HAN_SPECIAL != 0 {
        match c {
            0xFFE5 | 0xFF3C => return (0x5C, consumed, second),
            0xFFE3 | 0x203E => return (0x7E, consumed, second),
            0x2018 | 0x2019 => return (0x27, consumed, second),
            0x201C | 0x201D => return (0x22, consumed, second),
            _ => {}
        }
    }
    (c, consumed, second)
}

/// `mb_convert_kana_codepoint` with `MBFL_HAN2ZEN_KATAKANA|MBFL_HAN2ZEN_GLUE`:
/// halfwidth katakana becomes fullwidth, merging a following sound mark.
fn han2zen(c: u32, next: u32) -> (u32, bool) {
    let (w, consumed, _) = convert_kana_codepoint(c, next, HAN2ZEN_KATAKANA | HAN2ZEN_GLUE);
    (w, consumed)
}

/// the `ucs_*_jis_table` chain shared by the ISO-2022-JP encoders
fn ucs_jis(w: u32) -> u32 {
    let t = |tab: &[u16], min: u32| -> u32 {
        if w >= min && ((w - min) as usize) < tab.len() {
            tab[(w - min) as usize] as u32
        } else {
            0
        }
    };
    if w < 1120 {
        t(&mb_tables::UCS_A1_JIS, 0x0000)
    } else if (0x2000..0x2000 + 4352).contains(&w) {
        t(&mb_tables::UCS_A2_JIS, 0x2000)
    } else if (0x4E00..0x4E00 + 20992).contains(&w) {
        t(&mb_tables::UCS_I_JIS, 0x4E00)
    } else if (0xFF00..0xFF00 + 230).contains(&w) {
        t(&mb_tables::UCS_R_JIS, 0xFF00)
    } else {
        0
    }
}

/// the JIS X 0208 kuten code for a codepoint, as `lookup_wchar` finds it
fn lookup_wchar(w: u32) -> u32 {
    let mut s = if (0x2000..0x2000 + 4352).contains(&w) {
        0
    } else {
        ucs_jis(w)
    };
    if s == 0 && w == 0x203E {
        s = 0x1007E;
    }
    if s == 0 && (0x2000..0x2000 + 4352).contains(&w) {
        s = mb_tables::UCS_A2_JIS[(w - 0x2000) as usize] as u32;
    }
    if s == 0 && (0xE000..=0xE757).contains(&w) {
        let i = w - 0xE000;
        s = (((i / 94) + 0x7F) << 8) | ((i % 94) + 0x21);
    }
    if s == 0 {
        s = match w {
            0xA5 => 0x1005C,
            0xFF3C => 0x2140,
            0x2225 => 0x2142,
            0xFF0D => 0x215D,
            0xFFE0 => 0x2171,
            0xFFE1 => 0x2172,
            0xFFE2 => 0x224C,
            _ => 0,
        };
        if w == 0 {
            return 0;
        }
    }
    if s == 0 || s >= 0x8080 {
        for (i, &c) in mb_tables::CP932EXT1.iter().enumerate() {
            if c as u32 == w {
                return ((((i / 94) + 12 + 0x21) << 8) + (i % 94) + 0x21) as u32;
            }
        }
        for (i, &c) in mb_tables::CP932EXT2.iter().enumerate() {
            if c as u32 == w {
                return ((((i / 94) + 88 + 0x21) << 8) + (i % 94) + 0x21) as u32;
            }
        }
    }
    s
}

fn cp932ext1_index(w: u32) -> Option<usize> {
    mb_tables::CP932EXT1.iter().position(|&c| c as u32 == w)
}

fn sjistoidx(c1: i32, c2: i32) -> i32 {
    let base = if c1 > 0x9F {
        (c1 - 0xC1) * 188
    } else {
        (c1 - 0x81) * 188
    };
    base + c2 - if c2 > 0x7E { 0x41 } else { 0x40 }
}

/// `cp932ext3_cp932ext2_jis`
fn cp932ext3_jis(c: i32) -> u32 {
    let mut idx = sjistoidx(0xFA, 0x40) + c;
    if idx >= sjistoidx(0xFA, 0x5C) {
        idx -= sjistoidx(0xFA, 0x5C) - sjistoidx(0xED, 0x40);
    } else if idx >= sjistoidx(0xFA, 0x55) {
        idx -= sjistoidx(0xFA, 0x55) - sjistoidx(0xEE, 0xFA);
    } else if idx >= sjistoidx(0xFA, 0x40) {
        idx -= sjistoidx(0xFA, 0x40) - sjistoidx(0xEE, 0xEF);
    }
    ((((idx / 94) + 0x21) << 8) | ((idx % 94) + 0x21)) as u32
}

/// the index of a combining-form first codepoint in `jisx0213_u2_tbl`
fn u2_index(w: u32) -> Option<usize> {
    (0..mb_tables::JISX0213_U2_TBL.len() / 2)
        .find(|&k| mb_tables::JISX0213_U2_TBL[2 * k] as u32 == w)
}

/// the UHC kuten code for a codepoint
fn lookup_uhc(w: u32) -> u32 {
    let t = |tab: &[u16], min: u32| -> u32 {
        if w >= min && ((w - min) as usize) < tab.len() {
            tab[(w - min) as usize] as u32
        } else {
            0
        }
    };
    if w < 1106 {
        t(&mb_tables::UCS_A1_UHC, 0x0000)
    } else if (0x2000..0x2000 + 1646).contains(&w) {
        t(&mb_tables::UCS_A2_UHC, 0x2000)
    } else if (0x2F00..0x2F00 + 1246).contains(&w) {
        t(&mb_tables::UCS_A3_UHC, 0x2F00)
    } else if (0x4D00..0x4D00 + 21149).contains(&w) {
        t(&mb_tables::UCS_I_UHC, 0x4D00)
    } else if (0xAB00..0xAB00 + 11428).contains(&w) {
        t(&mb_tables::UCS_S_UHC, 0xAB00)
    } else if (0xF800..0xF800 + 524).contains(&w) {
        t(&mb_tables::UCS_R1_UHC, 0xF800)
    } else if (0xFF00..0xFF00 + 231).contains(&w) {
        t(&mb_tables::UCS_R2_UHC, 0xFF00)
    } else {
        0
    }
}

/// the JIS X 0213 plane 1/2 code for a codepoint (`mb_wchar_to_iso2022jp2004`)
fn jis2004_s(w: u32) -> u32 {
    let mut s = 0;
    for (tab, lo, hi) in [
        (&mb_tables::UCS_A1_JISX0213[..], 0x0000u32, 0x045Fu32),
        (&mb_tables::UCS_HK_JISX0213[..], 0x3000, 0x30FF),
        (&mb_tables::UCS_I_JISX0213[..], 0x4E00, 0x9FFF),
        (&mb_tables::UCS_R_JISX0213[..], 0xFF00, 0xFFE5),
        (&mb_tables::UCS_R2_JISX0213[..], 0xFA0F, 0xFA6A),
    ] {
        if (lo..=hi).contains(&w) {
            s = tab.get((w - lo) as usize).copied().unwrap_or(0) as u32;
            break;
        }
    }
    if s == 0
        && (0x1E00..=0x4DBF).contains(&w)
        && let Some(k) = bisec(w, &mb_tables::UCS_C1_JISX0213_TBL)
    {
        s = mb_tables::UCS_C1_JISX0213_OFS[k] as u32 + w
            - mb_tables::UCS_C1_JISX0213_TBL[2 * k] as u32;
    }
    if s == 0
        && (0x2000B..=0x2A6B2).contains(&w)
        && let Some(k) = bisec2(w - 0x20000, &mb_tables::JISX0213_U5_JIS_KEY)
    {
        s = mb_tables::JISX0213_U5_JIS_TBL[k] as u32;
    }
    if s == 0 {
        if w == 0xFE45 {
            s = 0x233E;
        } else if w == 0xFE46 {
            s = 0x233D;
        } else if (0xF91D..=0xF9DC).contains(&w)
            && let Some(k) = bisec2(w, &mb_tables::UCS_R2B_JISX0213_CMAP_KEY)
        {
            s = mb_tables::UCS_R2B_JISX0213_CMAP_VAL[k] as u32;
        }
    }
    s
}

fn jis_index(cp: u32) -> Option<usize> {
    use std::collections::HashMap;
    use std::sync::OnceLock;
    static REV: OnceLock<HashMap<u32, usize>> = OnceLock::new();
    let rev = REV.get_or_init(|| {
        let mut m = HashMap::new();
        for (i, &c) in mb_tables::JIS0208.iter().enumerate() {
            if c != 0 {
                m.entry(c as u32).or_insert(i);
            }
        }
        m
    });
    rev.get(&cp).copied()
}

/// the shared prefix of the CP936-based encoders: U+0000, U+2000 and U+3000,
/// plus the CJK block
fn cjk_bmp(k: Kind, w: u32) -> u32 {
    match k {
        Kind::EucCn => {
            if w < 0x452 {
                if matches!(w, 0xB7 | 0x144 | 0x148 | 0x251 | 0x261) {
                    return 0;
                }
                tbl_at(&mb_tables::UCS_A1_CP936, w as usize)
            } else if (0x2000..0x2000 + 1603).contains(&w) {
                if w == 0x2015 {
                    0xA1AA
                } else if w == 0x2014 || (0x2170..=0x2179).contains(&w) {
                    0
                } else {
                    tbl_at(&mb_tables::UCS_A2_CP936, (w - 0x2000) as usize)
                }
            } else if (0x3000..0x3000 + 982).contains(&w) {
                if w == 0x30FB {
                    0xA1A4
                } else {
                    tbl_at(&mb_tables::UCS_A3_CP936, (w - 0x3000) as usize)
                }
            } else if (0x4E00..0x4E00 + 20992).contains(&w) {
                tbl_at(&mb_tables::UCS_I_CP936, (w - 0x4E00) as usize)
            } else if (0xFF00..=0xFFFF).contains(&w) {
                cp936_hff(w)
            } else {
                0
            }
        }
        Kind::Gbk => {
            if w < 0x452 {
                tbl_at(&mb_tables::UCS_A1_CP936, w as usize)
            } else if (0x2000..0x2000 + 1603).contains(&w) {
                match w {
                    0x203E => 0xA3FE,
                    0x2218 => 0xA1E3,
                    0x223C => 0xA1AB,
                    _ => tbl_at(&mb_tables::UCS_A2_CP936, (w - 0x2000) as usize),
                }
            } else if (0x3000..0x3000 + 982).contains(&w) {
                tbl_at(&mb_tables::UCS_A3_CP936, (w - 0x3000) as usize)
            } else if (0x4E00..0x4E00 + 20992).contains(&w) {
                tbl_at(&mb_tables::UCS_I_CP936, (w - 0x4E00) as usize)
            } else if (0xE000..=0xE864).contains(&w) {
                cp936_pua(w, &mb_tables::CP936_PUA)
            } else if w == 0xF8F5 {
                0xFF
            } else if (0xF900..0xFA2F).contains(&w) {
                tbl_at(&mb_tables::UCS_CI_CP936, (w - 0xF900) as usize)
            } else if (0xFE30..0xFE30 + 32).contains(&w) {
                tbl_at(&mb_tables::UCS_CF_CP936, (w - 0xFE30) as usize)
            } else if (0xFE50..0xFE50 + 32).contains(&w) {
                tbl_at(&mb_tables::UCS_SFV_CP936, (w - 0xFE50) as usize)
            } else if (0xFF00..=0xFFFF).contains(&w) {
                cp936_hff(w)
            } else {
                0
            }
        }
        _ => 0,
    }
}

/// the code `mb_wchar_to_*` gives a codepoint, or `None` when it has none
fn cjk_code(k: Kind, w: u32) -> Option<u32> {
    let s = match k {
        Kind::Big5 | Kind::Cp950 => {
            let mut s = [
                (0x0000u32, &mb_tables::UCS_A1_BIG5[..]),
                (0x2000, &mb_tables::UCS_A2_BIG5[..]),
                (0x2F00, &mb_tables::UCS_A3_BIG5[..]),
                (0x4D00, &mb_tables::UCS_I_BIG5[..]),
                (0xFA00, &mb_tables::UCS_R1_BIG5[..]),
                (0xFE00, &mb_tables::UCS_R2_BIG5[..]),
            ]
            .iter()
            .find_map(|(lo, t)| {
                (w >= *lo && ((w - lo) as usize) < t.len()).then(|| t[(w - lo) as usize] as u32)
            })
            .unwrap_or(0);
            if k == Kind::Cp950 {
                if (0xE000..=0xF848).contains(&w) {
                    let r = mb_tables::CP950_PUA.iter().find(|r| w <= r[1] as u32)?;
                    let c1 = w - r[0] as u32;
                    s = if (r[2] & 0xFF) == 0x40 {
                        let m = c1 % 157;
                        ((c1 / 157 + (r[2] >> 8) as u32) << 8)
                            | (m + if m >= 0x3F { 0x62 } else { 0x40 })
                    } else {
                        c1 + r[2] as u32
                    };
                } else if cp950_unmapped(w) {
                    s = 0;
                } else {
                    s = match w {
                        0xAF => 0xA1C2,
                        0x2CD => 0xA1C5,
                        0x2027 => 0xA145,
                        0x2215 => 0xA241,
                        0x2295 => 0xA1F2,
                        0x2299 => 0xA1F3,
                        0x2574 => 0xA15A,
                        0xFE51 => 0xA14E,
                        0xFE68 => 0xA242,
                        0xFF3C => 0xA240,
                        0xFF5E => 0xA1E3,
                        0xFFE0 => 0xA246,
                        0xFFE1 => 0xA247,
                        0xFFE3 => 0xA1C3,
                        0xFF0F => 0xA1FE,
                        _ => s,
                    };
                }
            }
            s
        }
        Kind::EucCn => {
            let mut s = cjk_bmp(k, w);
            // `mb_wchar_to_euccn` drops the CP936 extensions
            if (s >> 8) & 0xFF < 0xA1 || s & 0xFF < 0xA1 {
                s = 0;
            }
            if s == 0 && w < 0x80 {
                return Some(w);
            }
            s
        }
        Kind::Gbk => cjk_bmp(k, w),
        Kind::Gb18030 | Kind::Gb18030_2022 => {
            let rev = k == Kind::Gb18030_2022;
            let mut s = if w < 0x452 {
                if w == 0x1F9 {
                    0xA8BF
                } else {
                    tbl_at(&mb_tables::UCS_A1_CP936, w as usize)
                }
            } else if (0x2000..0x2000 + 1603).contains(&w) {
                if w == 0x20AC {
                    0xA2E3
                } else {
                    tbl_at(&mb_tables::UCS_A2_CP936, (w - 0x2000) as usize)
                }
            } else if (0x3000..0x3000 + 982).contains(&w) {
                tbl_at(&mb_tables::UCS_A3_CP936, (w - 0x3000) as usize)
            } else if rev && (0x9FB4..=0x9FBB).contains(&w) {
                // newly mapped in GB18030-2022
                [
                    0xFE59, 0xFE61, 0xFE66, 0xFE67, 0xFE6D, 0xFE7E, 0xFE90, 0xFEA0,
                ][(w - 0x9FB4) as usize]
            } else if (0x4E00..0x4E00 + 20992).contains(&w) {
                tbl_at(&mb_tables::UCS_I_CP936, (w - 0x4E00) as usize)
            } else if (0xF900..0xFA2F).contains(&w) {
                match w {
                    0xF92C => 0xFD9C,
                    0xF979 => 0xFD9D,
                    0xF995 => 0xFD9E,
                    0xF9E7 => 0xFD9F,
                    0xF9F1 => 0xFDA0,
                    0xFA0C..=0xFA29 => tbl_at(&mb_tables::UCS_CI_S_CP936, (w - 0xFA0C) as usize),
                    _ => 0,
                }
            } else if (0xFE30..0xFE30 + 32).contains(&w) {
                tbl_at(&mb_tables::UCS_CF_CP936, (w - 0xFE30) as usize)
            } else if (0xFE50..0xFE50 + 32).contains(&w) {
                tbl_at(&mb_tables::UCS_SFV_CP936, (w - 0xFE50) as usize)
            } else if (0xFF00..=0xFFFF).contains(&w) {
                cp936_hff(w)
            } else if (0xE000..=0xE864).contains(&w) {
                cp936_pua(
                    w,
                    if rev {
                        &mb_tables::GB18030_2022_PUA
                    } else {
                        &mb_tables::GB18030_PUA
                    },
                )
            } else if rev && (0xFE10..=0xFE19).contains(&w) {
                match w {
                    0xFE11 => 0xA6DB,
                    0xFE12 => 0xA6DA,
                    0xFE10..=0xFE16 => w - (0xFE10 - 0xA6D9),
                    0xFE17..=0xFE18 => w - (0xFE17 - 0xA6EC),
                    _ => 0xA6F3,
                }
            } else if rev && w == 0x1E3F {
                0xA8BC
            } else {
                0
            };
            if s == 0
                && w >= mb_tables::GB18030_C_TBL_KEY[0] as u32
                && let Some(i) = bisec2(w, &mb_tables::GB18030_C_TBL_KEY)
            {
                s = mb_tables::GB18030_C_TBL_VAL[i] as u32;
            }
            // 4-byte codes: the BMP ranges count upwards from 0x81308130
            if s == 0 && (0x80..=0xFFFF).contains(&w) {
                let (tbl, ofst) = if rev {
                    (
                        &mb_tables::UNI2GB2022_TBL[..],
                        &mb_tables::GB2022_UNI_OFST[..],
                    )
                } else {
                    (&mb_tables::UNI2GB_TBL[..], &mb_tables::GB_UNI_OFST[..])
                };
                if let Some(i) = bisec(w, tbl) {
                    s = gb18030_4byte(w - ofst[i] as u32, 0x81);
                }
            } else if (0x10000..=0x10FFFF).contains(&w) {
                s = gb18030_4byte(w - 0x10000, 0x90);
            }
            s
        }
        Kind::EucTw => [
            (0x0000u32, &mb_tables::UCS_A1_CNS11643[..]),
            (0x2000, &mb_tables::UCS_A2_CNS11643[..]),
            (0x2F00, &mb_tables::UCS_A3_CNS11643[..]),
            (0x4D00, &mb_tables::UCS_I_CNS11643[..]),
            (0xFE00, &mb_tables::UCS_R_CNS11643[..]),
        ]
        .iter()
        .find_map(|(lo, t)| {
            (w >= *lo && ((w - lo) as usize) < t.len()).then(|| t[(w - lo) as usize])
        })
        .unwrap_or(0),
        Kind::EucKr => {
            let mut s = lookup_uhc(w);
            // `mb_wchar_to_euckr` excludes the UHC extension area
            if (s >> 8) & 0xFF < 0xA1 || s & 0xFF < 0xA1 {
                s = 0;
            }
            if s == 0 && w < 0x80 {
                return Some(w);
            }
            s
        }
        Kind::Uhc => lookup_uhc(w),
        _ => 0,
    };
    // `s == 0` is both "unmapped" and the code of U+0000, which every
    // encoder writes out
    if s == 0 {
        return (w == 0).then_some(0);
    }
    Some(s)
}

/// a GB18030 4-byte code: `c1` counts up from `lead`
fn gb18030_4byte(mut c1: u32, lead: u32) -> u32 {
    let mut s = (c1 % 10) + 0x30;
    c1 /= 10;
    s |= ((c1 % 126) + 0x81) << 8;
    c1 /= 126;
    s |= ((c1 % 10) + 0x30) << 16;
    c1 /= 10;
    s | ((c1 + lead) << 24)
}

/// the CP936 PUA range of `mb_wchar_to_cp936`, or 0
fn cp936_pua(w: u32, tbl: &[[u16; 3]]) -> u32 {
    if w < 0xE766 {
        return if w < 0xE4C6 {
            let mut c1 = w - 0xE000;
            let mut s = (c1 % 94) + 0xA1;
            c1 /= 94;
            s |= (if c1 < 0x06 { c1 + 0xAA } else { c1 + 0xF2 }) << 8;
            s
        } else {
            let mut c1 = w - 0xE4C6;
            let mut s = ((c1 / 96) + 0xA1) << 8;
            c1 %= 96;
            s |= c1 + if c1 >= 0x3F { 0x41 } else { 0x40 };
            s
        };
    }
    match tbl.iter().find(|r| (r[0] as u32) <= w && w <= r[1] as u32) {
        Some(r) => w - r[0] as u32 + r[2] as u32,
        None => 0,
    }
}

/// `ucs_hff_cp936_table` (U+FF00-U+FFFF): only the fullwidth forms are mapped
fn cp936_hff(w: u32) -> u32 {
    match w {
        0xFF04 => 0xA1E7,
        0xFF5E => 0xA1AB,
        0xFF01..=0xFF5D => w - 0xFF01 + 0xA3A1,
        0xFFE0..=0xFFE5 => tbl_at(&mb_tables::UCS_HFF_S_CP936, (w - 0xFFE0) as usize),
        _ => 0,
    }
}

/// codepoints `mb_wchar_to_cp950` deliberately leaves unmapped
fn cp950_unmapped(w: u32) -> bool {
    matches!(
        w,
        0xA2 | 0xA3 | 0x401 | 0x451 | 0x2022 | 0x203E | 0x223C | 0x2609 | 0x2641 | 0x3005 | 0xFF64
    ) || (0x414..=0x41C).contains(&w)
        || (0x423..=0x44F).contains(&w)
        || (0x2460..=0x247D).contains(&w)
        || (0x302A..=0x30FF).contains(&w)
}

fn jis_pos(cp: u32) -> Option<(u32, u32)> {
    let i = jis_index(cp)?;
    Some((0x21 + (i / 94) as u32, 0x21 + (i % 94) as u32))
}

/// Encodes to GB2312 as `mb_wchar_to_hz` does, returning `s` with the 0x80
/// bits stripped.
fn gbk_pos(cp: u32) -> Option<u32> {
    let s = if cp < 0x452 {
        if matches!(
            cp,
            0xB7 | 0x144 | 0x148 | 0x251 | 0x261 | 0x2CA | 0x2CB | 0x2D9
        ) {
            0
        } else {
            tbl_at(&mb_tables::UCS_A1_CP936, cp as usize)
        }
    } else if (0x2000..0x2000 + 1603).contains(&cp) {
        if cp == 0x2015 {
            0xA1AA
        } else if matches!(
            cp,
            0x2010
                | 0x2013
                | 0x2014
                | 0x2016
                | 0x2025
                | 0x2035
                | 0x2105
                | 0x2109
                | 0x2121
                | 0x2215
                | 0x221F
                | 0x2223
                | 0x2252
                | 0x2266
                | 0x2267
                | 0x2295
                | 0x22BF
                | 0x2609
                | 0x25BC
                | 0x25BD
        ) || (0x2170..=0x2179).contains(&cp)
            || (0x2196..=0x2199).contains(&cp)
            || (0x2550..=0x2573).contains(&cp)
            || (0x2581..=0x258F).contains(&cp)
            || (0x2593..=0x2595).contains(&cp)
            || (0x25E2..=0x25E5).contains(&cp)
        {
            0
        } else {
            tbl_at(&mb_tables::UCS_A2_CP936, (cp - 0x2000) as usize)
        }
    } else if (0x3000..0x3000 + 982).contains(&cp) {
        if cp == 0x30FB {
            0xA1A4
        } else if matches!(cp, 0x3006 | 0x3007 | 0x3012 | 0x3231 | 0x32A3)
            || cp >= 0x3300
            || (0x3018..=0x3040).contains(&cp)
            || (0x309B..=0x309E).contains(&cp)
            || (0x30FC..=0x30FE).contains(&cp)
        {
            0
        } else {
            tbl_at(&mb_tables::UCS_A3_CP936, (cp - 0x3000) as usize)
        }
    } else if (0x4E00..0x4E00 + 20904).contains(&cp) {
        tbl_at(&mb_tables::UCS_I_GB2312, (cp - 0x4E00) as usize)
    } else if (0xFF00..=0xFFFF).contains(&cp) {
        match cp {
            0xFF04 => 0xA1E7,
            0xFF5E => 0xA1AB,
            0xFF01..=0xFF5D => cp - 0xFF01 + 0xA3A1,
            0xFFE0 | 0xFFE1 | 0xFFE3 | 0xFFE5 => {
                tbl_at(&mb_tables::UCS_HFF_S_CP936, (cp - 0xFFE0) as usize)
            }
            _ => 0,
        }
    } else {
        0
    };
    let s = s & !0x8080;
    if (s == 0 && cp != 0) || (0x80..0x2121).contains(&s) {
        return None;
    }
    Some(s)
}

/// the first codepoint of a JIS X 0213 combining form
fn combines_2004(w: u32) -> bool {
    w == 0xE6
        || (0x254..=0x2E9).contains(&w)
        || (0x304B..=0x3053).contains(&w)
        || (0x30AB..=0x30C8).contains(&w)
        || w == 0x31F7
}

fn jis_to_sjis(row: u32, cell: u32) -> (u8, u8) {
    let half = (row - 0x21) / 2;
    let lead = if half <= 0x1E {
        half + 0x81
    } else {
        half + 0xC1
    };
    let trail = if row % 2 == 1 {
        let t = cell - 0x21 + 0x40;
        if t >= 0x7F { t + 1 } else { t }
    } else {
        cell - 0x21 + 0x9F
    };
    (lead as u8, trail as u8)
}

#[derive(Clone)]
struct Encoder {
    enc: Enc,
    mode: Mode,
    out: Vec<u8>,
    /// reverse table of a single-byte encoding, resolved once per encoder
    rev: Option<std::rc::Rc<ReverseEncodingMap>>,
    /// the ISO-2022 state of the current encoding (`buf->state`)
    iso: u32,
    /// the codepoints of the current `from_wchar` call
    buf: Vec<u32>,
    /// ISO-2022-JP-2004: the pending combining-form index
    u2: Option<usize>,
    /// CP50220: the halfwidth katakana held back for the next call
    pend: Option<u32>,
    /// HZ: currently in the GB2312 state
    gb: bool,
    /// UTF-7: inside a Base64 section
    b64: bool,
    /// UTF-7: cached bits, 0, 2 or 4
    nbits: u8,
    /// UTF-7: the cached bits themselves
    cache: u32,
    /// MBSTRG(illegalchars) contribution
    errors: usize,
    /// SJIS-mac: codepoints held back while a combining form or an Apple
    /// transcoding hint is still incomplete
    mac_pend: Vec<u32>,
    /// mobile encodings: a keypad digit or `#` waiting for U+20E3
    mob_keypad: Option<u32>,
    /// mobile encodings: the first of a Regional Indicator pair
    mob_flag: Option<u32>,
    /// SJIS-2004/EUC-JP-2004: codepoints held back for a combining form
    jis2004_pend: Vec<u32>,
}

/// The `mb_convert_buf` side of `mb_decode_mimeheader`: a codec output is
/// collected and encoded by the `end` pass at finish. UUEncode still opens
/// its stream there, so even empty input produces the `begin` line.
#[derive(Default)]
struct UuencodeStream {
    out: Vec<u8>,
    started: bool,
    bytes_encoded: usize,
    n_cached_bits: u8,
    cached_bits: u32,
}

impl UuencodeStream {
    fn feed(&mut self, input: &[u32], end: bool) {
        let mut idx = 0usize;
        let mut len = input.len();
        if !self.started {
            self.out.extend_from_slice(b"begin 0644 filename\n");
            self.out.push((len.min(45) as u8) + 32);
            self.started = true;
        } else if len == 0 && end && self.bytes_encoded == 0 && self.n_cached_bits == 0 {
            self.out.pop();
            return;
        } else {
            let mut back = (self.bytes_encoded * 4 / 3) + 1;
            if self.n_cached_bits != 0 {
                back += if self.n_cached_bits == 2 { 1 } else { 2 };
            }
            let pos = self.out.len() - back;
            let cached_bytes = match self.n_cached_bits {
                0 => 0,
                2 => 1,
                _ => 2,
            };
            self.out[pos] = ((self.bytes_encoded + len + cached_bytes).min(45) as u8) + 32;

            if self.n_cached_bits != 0 {
                if self.n_cached_bits == 2 {
                    let w = self.cached_bits;
                    let w2 = if len > 0 {
                        len -= 1;
                        let v = input[idx];
                        idx += 1;
                        v
                    } else {
                        0
                    };
                    let w3 = if len > 0 {
                        len -= 1;
                        let v = input[idx];
                        idx += 1;
                        v
                    } else {
                        0
                    };
                    self.out.push(uuenc(((w << 4) + ((w2 >> 4) & 0xF)) as u8));
                    self.out
                        .push(uuenc((((w2 & 0xF) << 2) + ((w3 >> 6) & 0x3)) as u8));
                    self.out.push(uuenc((w3 & 0x3F) as u8));
                } else {
                    let w2 = self.cached_bits;
                    let w3 = if len > 0 {
                        len -= 1;
                        let v = input[idx];
                        idx += 1;
                        v
                    } else {
                        0
                    };
                    self.out.push(uuenc(((w2 << 2) + ((w3 >> 6) & 0x3)) as u8));
                    self.out.push(uuenc((w3 & 0x3F) as u8));
                }
                self.n_cached_bits = 0;
                self.cached_bits = 0;
                self.bytes_encoded += 3;
                if self.bytes_encoded >= 45 {
                    self.out.push(b'\n');
                    if len > 0 || !end {
                        self.out.push((len.min(45) as u8) + 32);
                    }
                    self.bytes_encoded = 0;
                }
            }
        }

        while len > 0 {
            let w = input[idx];
            idx += 1;
            len -= 1;
            if len == 0 && !end {
                self.out.push(uuenc(((w >> 2) & 0x3F) as u8));
                self.cached_bits = w & 0x3;
                self.n_cached_bits = 2;
                break;
            }
            let w2 = if len > 0 {
                len -= 1;
                let v = input[idx];
                idx += 1;
                v
            } else {
                0
            };
            if len == 0 && !end {
                self.out.push(uuenc(((w >> 2) & 0x3F) as u8));
                self.out
                    .push(uuenc((((w & 0x3) << 4) + ((w2 >> 4) & 0xF)) as u8));
                self.cached_bits = w2 & 0xF;
                self.n_cached_bits = 4;
                break;
            }
            let w3 = if len > 0 {
                len -= 1;
                let v = input[idx];
                idx += 1;
                v
            } else {
                0
            };
            self.out.push(uuenc(((w >> 2) & 0x3F) as u8));
            self.out
                .push(uuenc((((w & 0x3) << 4) + ((w2 >> 4) & 0xF)) as u8));
            self.out
                .push(uuenc((((w2 & 0xF) << 2) + ((w3 >> 6) & 0x3)) as u8));
            self.out.push(uuenc((w3 & 0x3F) as u8));
            self.bytes_encoded += 3;
            if self.bytes_encoded >= 45 {
                self.out.push(b'\n');
                if len > 0 || !end {
                    self.out.push((len.min(45) as u8) + 32);
                }
                self.bytes_encoded = 0;
            }
        }

        if self.bytes_encoded > 0 && end {
            self.out.push(b'\n');
        }
    }
}

struct CodecOut {
    inner: Encoder,
    /// the bytes (base64/qprint) or codepoints (entities) to encode
    pend: Vec<u32>,
    uu: UuencodeStream,
}

impl CodecOut {
    fn new(enc: Enc, mode: Mode) -> CodecOut {
        CodecOut {
            inner: Encoder::new(enc, mode),
            pend: Vec::new(),
            uu: UuencodeStream::default(),
        }
    }

    fn push_chunk(&mut self, cps: &[u32]) {
        match self.inner.enc.kind {
            Kind::Uuencode => self.uu.feed(cps, false),
            Kind::Base64 | Kind::QPrint | Kind::HtmlEntities => self.pend.extend_from_slice(cps),
            _ => {
                for &cp in cps {
                    self.inner.push(cp);
                }
            }
        }
    }

    fn finish(self) -> Vec<u8> {
        let kind = self.inner.enc.kind;
        if !is_codec(kind) {
            return self.inner.finish();
        }
        let CodecOut {
            mut inner,
            pend,
            mut uu,
        } = self;
        if kind == Kind::Uuencode {
            uu.feed(&[], true);
            return uu.out;
        }
        inner.out.extend_from_slice(&codec_encode(kind, &pend));
        inner.finish()
    }
}

impl Encoder {
    fn new(enc: Enc, mode: Mode) -> Encoder {
        Encoder {
            enc,
            mode,
            out: Vec::new(),
            rev: match enc.kind {
                Kind::Single(t) => Some(single_rev(t)),
                _ => None,
            },
            iso: 0,
            buf: Vec::new(),
            u2: None,
            pend: None,
            gb: false,
            b64: false,
            nbits: 0,
            cache: 0,
            errors: 0,
            mac_pend: Vec::new(),
            mob_keypad: None,
            mob_flag: None,
            jis2004_pend: Vec::new(),
        }
    }

    fn push(&mut self, cp: u32) {
        if is_iso2022(self.enc.kind) {
            // the ISO-2022 family sees the whole buffer so it can look ahead
            self.buf.push(cp);
        } else if self.enc.name == "SJIS-mac" {
            self.mac_pend.push(cp);
            self.mac_step();
        } else {
            match self.enc.kind {
                Kind::SjisDocomo | Kind::SjisKddi | Kind::SjisSb => self.mob_sjis_push(cp),
                Kind::Utf8Docomo | Kind::Utf8KddiA | Kind::Utf8KddiB | Kind::Utf8Sb => {
                    self.mob_utf8_push(cp)
                }
                // JIS X 0213 has combining forms that need the next codepoint
                Kind::Sjis2004 | Kind::EucJp2004 => {
                    self.jis2004_pend.push(cp);
                    self.jis2004_step();
                }
                _ => {
                    if cp == BAD {
                        self.subst(BAD);
                    } else if self.raw(cp).is_none() {
                        self.subst(cp);
                    }
                }
            }
        }
    }

    /// `mb_wchar_to_sjis_*`: a keypad digit or `#` and the first of a
    /// Regional Indicator pair wait for the next codepoint (`buf->state`).
    fn mob_sjis_push(&mut self, cp: u32) {
        let keypad = cp == b'#' as u32 || (b'0' as u32..=b'9' as u32).contains(&cp);
        if let Some(c1) = self.mob_keypad.take() {
            if cp == 0x20E3 {
                let k = keypad_kuten(self.enc.kind, c1);
                self.write_code(kuten_code(k));
                return;
            }
            self.mob_emit_keypad(c1);
        }
        if let Some(c1) = self.mob_flag.take() {
            match flag_kuten(self.enc.kind, c1, cp) {
                Some(k) => {
                    self.write_code(kuten_code(k));
                    return;
                }
                // an unmatched Regional Indicator has no representation
                None => self.subst(c1),
            }
        }
        if keypad {
            self.mob_keypad = Some(cp);
        } else if cp >= nflags(b'C') && cp <= nflags(b'U') && self.enc.kind != Kind::SjisDocomo {
            self.mob_flag = Some(cp);
        } else if cp == BAD {
            self.subst(BAD);
        } else if self.mob_sjis_cp(cp).is_none() {
            self.subst(cp);
        }
    }

    /// a held-back digit or `#` is ASCII in Shift_JIS
    fn mob_emit_keypad(&mut self, c: u32) {
        self.out.push(c as u8);
    }

    fn mob_utf8_push(&mut self, cp: u32) {
        let kind = self.enc.kind;
        let keypad = cp == b'#' as u32 || (b'0' as u32..=b'9' as u32).contains(&cp);
        if let Some(c1) = self.mob_keypad.take() {
            if cp == 0x20E3 {
                let k = keypad_kuten(kind, c1);
                if let Some(c) = pua_fwd(k, mob_pua(kind)) {
                    self.mob_write_utf8(c);
                    return;
                }
            }
            self.mob_write_utf8(c1);
        }
        if let Some(c1) = self.mob_flag.take() {
            if cp >= nflags(b'B')
                && cp <= nflags(b'U')
                && let Some(k) = flag_kuten(kind, c1, cp)
                && let Some(c) = pua_fwd(k, mob_pua(kind))
            {
                self.mob_write_utf8(c);
                return;
            }
            self.subst(c1);
        }
        if keypad {
            self.mob_keypad = Some(cp);
        } else if cp >= nflags(b'C') && cp <= nflags(b'U') && kind != Kind::Utf8Docomo {
            self.mob_flag = Some(cp);
        } else if cp == BAD {
            self.subst(BAD);
        } else if self.mob_utf8_cp(cp).is_none() {
            self.subst(cp);
        }
    }

    fn mob_write_utf8(&mut self, cp: u32) -> Option<()> {
        let c = char::from_u32(cp)?;
        let mut buf = [0u8; 4];
        self.out
            .extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
        Some(())
    }

    /// the held-back codepoints are written before the flush, and an
    /// unmatched Regional Indicator is an error (`mb_wchar_to_sjis_*_flush`,
    /// `mb_wchar_to_utf8_*` at the end of the input).
    fn mob_flush(&mut self) {
        if let Some(c1) = self.mob_keypad.take() {
            match self.enc.kind {
                Kind::SjisDocomo | Kind::SjisKddi | Kind::SjisSb => self.mob_emit_keypad(c1),
                _ => {
                    self.mob_write_utf8(c1);
                }
            }
        }
        if let Some(c1) = self.mob_flag.take() {
            self.subst(c1);
        }
    }

    /// A kuten code as EUC bytes; JIS X 0212 rows are three bytes.
    fn write_euc(&mut self, s: u32) {
        if s < 0x80 {
            self.out.push(s as u8);
        } else if s < 0x100 {
            self.out.push(0x8E);
            self.out.push(s as u8);
        } else if s < 0x8080 {
            self.out.push(((s >> 8) & 0xFF) as u8 | 0x80);
            self.out.push((s & 0xFF) as u8 | 0x80);
        } else {
            self.out.push(0x8F);
            self.out.push(((s >> 8) & 0xFF) as u8 | 0x80);
            self.out.push((s & 0xFF) as u8 | 0x80);
        }
    }

    /// a Shift_JIS byte pair, as `write_code` takes it
    fn write_code(&mut self, s: u32) {
        if s < 0x100 {
            self.out.push(s as u8);
        } else {
            self.out.push((s >> 8) as u8);
            self.out.push(s as u8);
        }
    }

    /// `mb_wchar_to_sjis`, `_sjiswin`, `_cp932`, `_cp51932`, `_eucjp` and
    /// `_eucjpwin`: write the bytes for one codepoint, `None` when unmapped.
    fn jp_write(&mut self, w: u32) -> Option<()> {
        let k = self.enc.kind;
        // `SJIS-win` shares CP932's tables but keeps the older A5/203E rules
        let sjiswin = self.enc.name == "SJIS-win";
        let euc = matches!(
            k,
            Kind::EucJp | Kind::EucJpWin | Kind::Cp51932 | Kind::EucJp2004
        );
        let mut s = match k {
            Kind::EucJp | Kind::EucJpWin if w == 0xAF => 0xA2B4,
            Kind::EucJpWin if w == 0x203E => 0x7E,
            Kind::Cp932 if !sjiswin && w == 0x203E => 0x7E,
            _ => ucs_jis(w),
        };
        // the CP932 user area sits at 0xE000..0xE758, eucJP-win's below it
        let mut user = false;
        if s == 0 && k == Kind::Cp932 && (0xE000..0xE000 + 20 * 94).contains(&w) {
            let i = w - 0xE000;
            s = ((i / 94 + 0x7F) << 8) | (i % 94 + 0x21);
            user = true;
        }
        if s == 0 && k == Kind::EucJpWin {
            s = if (0xE000..0xE000 + 10 * 94).contains(&w) {
                let i = w - 0xE000;
                ((i / 94 + 0x75) << 8) | (i % 94 + 0x21)
            } else if (0xE000 + 10 * 94..0xE000 + 20 * 94).contains(&w) {
                let i = w - (0xE000 + 10 * 94);
                ((i / 94 + 0xF5) << 8) | (i % 94 + 0xA1)
            } else {
                0
            };
        }
        if s == 0xA2F1 && k == Kind::EucJpWin {
            s = 0x2D62;
        }
        // JIS X 0212 codes only exist in EUC-JP and eucJP-win
        if s >= 0x8080 && !user && (k == Kind::Cp51932 || !euc) {
            s = 0;
        }
        if s == 0 {
            let cp932 = k == Kind::Cp932 && !sjiswin;
            s = match w {
                0xA5 if k == Kind::EucJp => 0,
                0xA5 if k == Kind::EucJpWin || cp932 => 0x5C,
                0xA5 => 0x216F,
                0x2014 if k == Kind::EucJpWin => 0x213D,
                0xAF | 0x203E if !cp932 => 0x2131,
                0xFF3C => 0x2140,
                0x2225 => 0x2142,
                0xFF0D => 0x215D,
                0xFFE0 => 0x2171,
                0xFFE1 => 0x2172,
                0xFFE2 => 0x224C,
                _ => 0,
            };
        }
        if s == 0 && w != 0 {
            s = self.jp_vendor(w)?;
        }
        if euc {
            self.write_euc(s);
        } else if s < 0x100 {
            self.out.push(s as u8);
        } else {
            let (lead, trail) = jis_to_sjis((s >> 8) & 0xFF, s & 0xFF);
            self.out.push(lead);
            self.out.push(trail);
        }
        Some(())
    }

    /// `mb_wchar_to_sjis2004`/`_eucjp2004`: a combining form needs the next
    /// codepoint, so one is held back until the input ends.
    fn jis2004_step(&mut self) {
        loop {
            let Some(&w) = self.jis2004_pend.first() else {
                return;
            };
            if combines_2004(w)
                && let Some(k) = u2_index(w)
            {
                if self.jis2004_pend.len() < 2 {
                    return;
                }
                let w2 = self.jis2004_pend[1];
                let mut k2 = k;
                if matches!(w, 0x254 | 0x28C | 0x259 | 0x25A) && w2 == 0x301 {
                    k2 += 1;
                }
                if w2 == mb_tables::JISX0213_U2_TBL[2 * k2 + 1] as u32 {
                    self.jis2004_pend.drain(..2);
                    self.write_2004(mb_tables::JISX0213_U2_KEY[k2] as u32);
                } else {
                    // the first codepoint falls back, the second is retried
                    self.jis2004_pend.drain(..1);
                    self.write_2004(mb_tables::JISX0213_U2_FB_TBL[k] as u32);
                }
                continue;
            }
            self.jis2004_pend.drain(..1);
            match jis2004_s(w) {
                s if s != 0 || w == 0 => self.write_2004(s),
                _ => self.subst(w),
            }
        }
    }

    /// the flush of the JIS X 0213 encoders: a lone combining form takes its
    /// fallback codepoint
    fn jis2004_flush(&mut self) {
        if self.jis2004_pend.len() == 1 {
            let w = self.jis2004_pend[0];
            if let Some(k) = u2_index(w) {
                self.jis2004_pend.clear();
                self.write_2004(mb_tables::JISX0213_U2_FB_TBL[k] as u32);
            }
        }
        self.jis2004_step();
    }

    /// A JIS X 0213 kuten code as SJIS-2004 or EUC-JP-2004 bytes.
    fn write_2004(&mut self, s: u32) {
        let sjis = self.enc.kind == Kind::Sjis2004;
        if s < 0x80 {
            self.out.push(s as u8);
        } else if s < 0x100 {
            if sjis {
                if (0xA1..=0xDF).contains(&s) {
                    self.out.push(s as u8);
                } else {
                    self.subst(s);
                }
            } else {
                self.out.push(0x8E);
                self.out.push(s as u8);
            }
        } else if s < 0x7F00 {
            if sjis {
                let (lead, trail) = jis_to_sjis((s >> 8) & 0xFF, s & 0xFF);
                self.out.push(lead);
                self.out.push(trail);
            } else {
                self.out.push(((s >> 8) & 0xFF) as u8 | 0x80);
                self.out.push((s & 0xFF) as u8 | 0x80);
            }
        } else if sjis {
            let (lead, trail) = jis_to_sjis((s >> 8) & 0xFF, s & 0xFF);
            self.out.push(lead);
            self.out.push(trail);
        } else {
            let k = (((s >> 8) & 0xFF) - 0x7F) as usize;
            let s1 = mb_tables::JISX0213_P2_OFS[k] as u32 + 0x21;
            self.out.push(0x8F);
            self.out.push(s1 as u8 | 0x80);
            self.out.push((s & 0xFF) as u8 | 0x80);
        }
    }

    /// the CP932 vendor rows an encoding adds after JIS X 0208
    fn jp_vendor(&self, w: u32) -> Option<u32> {
        match self.enc.kind {
            Kind::Sjis | Kind::EucJp => None,
            Kind::Cp932 => {
                if let Some(i) = ext_position(&mb_tables::CP932EXT1, w) {
                    return Some(((i / 94 + 0x2D) << 8) + (i % 94) + 0x21);
                }
                ext_position(&mb_tables::CP932EXT3, w)
                    .map(|i| ((i / 94 + 0x93) << 8) + (i % 94) + 0x21)
            }
            Kind::Cp51932 => {
                if let Some(i) = ext_position(&mb_tables::CP932EXT1, w) {
                    return Some(((i / 94 + 0x2D) << 8) + (i % 94) + 0x21);
                }
                ext_position(&mb_tables::CP932EXT2, w)
                    .map(|i| ((i / 94 + 0x79) << 8) + (i % 94) + 0x21)
            }
            Kind::EucJpWin => {
                if let Some(i) = ext_position(&mb_tables::CP932EXT1, w) {
                    return Some(((i / 94 + 0x2D) << 8) + (i % 94) + 0x21);
                }
                (0..mb_tables::CP932EXT3.len())
                    .find(|&i| mb_tables::CP932EXT3[i] as u32 == w)
                    .map(|i| mb_tables::CP932EXT3_EUCJP[i] as u32)
            }
            _ => None,
        }
    }

    /// `mb_wchar_to_sjismac`: a `s_form_tbl` codepoint waits for the next one
    /// (a combining form), and U+F860..U+F862 start a gaiji sequence of up to
    /// five codepoints.
    fn mac_step(&mut self) {
        loop {
            let Some(&w) = self.mac_pend.first() else {
                return;
            };
            if w >= 0x2000 {
                if let Some(i) = mb_tables::MAC_S_FORM_TBL
                    .iter()
                    .position(|&c| c as u32 == w)
                {
                    let Some(&w2) = self.mac_pend.get(1) else {
                        return;
                    };
                    if let Some(s) = mac_s_form(w, w2) {
                        self.write_code(s);
                        self.mac_pend.drain(..2);
                    } else {
                        self.write_code(mb_tables::MAC_S_FORM_FALLBACK_TBL[i] as u32);
                        self.mac_pend.drain(..1);
                    }
                    continue;
                }
                if (0xF860..=0xF862).contains(&w) {
                    let Some(&w2) = self.mac_pend.get(1) else {
                        return;
                    };
                    let Some(row) = mac_hint_row(w, w2) else {
                        self.subst(w);
                        self.mac_pend.drain(..1);
                        continue;
                    };
                    let width = mac_hint_width(w);
                    let mut index = 3;
                    while index <= width {
                        let Some(&c) = self.mac_pend.get(index - 1) else {
                            return;
                        };
                        if c != row[index] as u32 {
                            // the hint and everything matched so far are errors
                            for &unit in &row[1..index] {
                                self.subst(unit as u32);
                            }
                            self.subst(c);
                            self.mac_pend.drain(..index);
                            break;
                        }
                        index += 1;
                    }
                    if index > width {
                        self.write_code(kuten_code(row[0] as u32));
                        self.mac_pend.drain(..width);
                    }
                    continue;
                }
            }
            match mac_encode_cp(w) {
                Some(s) => self.write_code(s),
                None => self.subst(w),
            }
            self.mac_pend.drain(..1);
        }
    }

    /// the encoder's flush: incomplete combining forms use their fallback,
    /// incomplete gaiji sequences report the codepoints they held back.
    fn mac_flush(&mut self) {
        while let Some(&w) = self.mac_pend.first() {
            if w >= 0x2000 {
                if let Some(i) = mb_tables::MAC_S_FORM_TBL
                    .iter()
                    .position(|&c| c as u32 == w)
                {
                    if self.mac_pend.len() == 1 {
                        self.write_code(mb_tables::MAC_S_FORM_FALLBACK_TBL[i] as u32);
                        self.mac_pend.clear();
                        continue;
                    }
                } else if (0xF860..=0xF862).contains(&w) {
                    // a lone hint has no sequence to complete
                    let row = match self.mac_pend.get(1) {
                        Some(&w2) => mac_hint_row(w, w2),
                        None => None,
                    };
                    match row {
                        // the hint and every codepoint held back so far are errors
                        Some(_) => {
                            let pend = std::mem::take(&mut self.mac_pend);
                            for c in pend {
                                self.subst(c);
                            }
                        }
                        None => {
                            self.subst(w);
                            self.mac_pend.drain(..1);
                        }
                    }
                    continue;
                }
            }
            // a lone s_form codepoint is handled above; anything else is final
            self.subst(w);
            self.mac_pend.drain(..1);
        }
    }

    /// `mb_wchar_to_utf7{,imap}`: direct ASCII, `+`/`&` Base64 sections of
    /// UTF-16BE, `-` terminator (left out when the next character ends a
    /// section by itself).
    fn utf7(&mut self, w: u32, imap: bool) {
        const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let b64char = |i: u32| if imap && i == 63 { b',' } else { T[i as usize] };
        let direct = if imap {
            (0x20..=0x7E).contains(&w)
        } else {
            utf7_direct(w)
        };
        if self.b64 {
            if direct {
                self.b64 = false;
                if self.nbits != 0 {
                    let i = (self.cache << (6 - self.nbits)) & 0x3F;
                    self.out.push(b64char(i));
                }
                self.nbits = 0;
                self.cache = 0;
                if imap || !can_end_base64(w as u8) {
                    self.out.push(b'-');
                }
            } else {
                let (bits, add) = if w >= 0x10000 {
                    let w = w - 0x10000;
                    (
                        ((self.cache as u64) << 32)
                            | 0xD800DC00
                            | (((w & 0xFFC00) as u64) << 6)
                            | (w & 0x3FF) as u64,
                        32,
                    )
                } else {
                    (((self.cache as u64) << 16) | w as u64, 16)
                };
                let mut nbits = self.nbits + add;
                while nbits >= 6 {
                    self.out
                        .push(b64char(((bits >> (nbits - 6)) & 0x3F) as u32));
                    nbits -= 6;
                }
                self.nbits = nbits;
                self.cache = bits as u32;
                return;
            }
        }
        if direct {
            if imap && w == b'&' as u32 {
                self.out.extend_from_slice(b"&-");
            } else {
                self.out.push(w as u8);
            }
        } else {
            self.out.push(if imap { b'&' } else { b'+' });
            self.b64 = true;
            self.utf7(w, imap);
        }
    }

    /// `from_wchar(..., end = true)`: encode the whole buffer and close the
    /// shift state
    fn iso_flush(&mut self, cps: &[u32]) {
        let k = self.enc.kind;
        self.iso_encode(k, cps, true);
    }

    fn iso_encode(&mut self, k: Kind, cps: &[u32], end: bool) {
        match k {
            Kind::Cp50220 => self.enc_cp50220(cps, end),
            Kind::Cp50221 => self.enc_cp50221(cps, end),
            Kind::Cp50222 => self.enc_cp50222(cps, end),
            Kind::Iso2022Kr => self.enc_kr(cps, end),
            Kind::Jis => self.enc_jis(cps, end),
            Kind::Iso2022JpMs => self.enc_jpms(cps, end),
            Kind::Iso2022Jp2004 => self.enc_2004(cps, end),
            Kind::Iso2022JpKddi => self.enc_kddi(cps, end),
            _ => self.enc_2022jp(cps, end),
        }
    }

    /// the substitute character / marker for an error
    fn subst(&mut self, bad_cp: u32) {
        self.errors += 1;
        let mut text: Option<String> = None;
        let mut ch = None;
        match self.mode {
            Mode::None => return,
            Mode::Char(c) => ch = Some(c),
            Mode::Long(c) | Mode::Entity(c) if bad_cp == BAD => ch = Some(c),
            Mode::Long(_) => text = Some(format!("U+{bad_cp:X}")),
            Mode::Entity(_) => text = Some(format!("&#x{bad_cp:X};")),
        }
        match text {
            Some(s) => {
                for b in s.bytes() {
                    self.raw(b as u32);
                }
            }
            None => {
                // the substitute character, falling back to '?' then dropping
                let c = ch.unwrap_or(63);
                if self.raw(c).is_none() && c != 63 {
                    self.raw(63);
                }
            }
        }
    }

    /// `mb_wchar_to_sjis_{docomo,kddi,sb}`: JIS X 0208, the vendor cp932 rows
    /// and the vendor emoji, as Shift_JIS bytes.
    fn mob_sjis_cp(&mut self, w: u32) -> Option<()> {
        let kind = self.enc.kind;
        if w < 0x80 {
            self.out.push(w as u8);
            return Some(());
        }
        if halfwidth(w) {
            self.out.push((w - 0xFF61 + 0xA1) as u8);
            return Some(());
        }
        if w == 0 {
            // the tables' own entry for U+0000 is a NUL byte
            self.out.push(0);
            return Some(());
        }
        let mut s = match w {
            0x203E | 0xAF => Some(0x2131),
            0xFF5E => Some(0x2141),
            0xE000..0xE758 => {
                let i = w - 0xE000;
                Some((((i / 94) + 0x7F) << 8) | ((i % 94) + 0x21))
            }
            _ => jis_pos(w).map(|(row, cell)| (row << 8) | cell),
        };
        if s.is_none() {
            s = match w {
                0xA5 => Some(0x216F),
                0xFF3C => Some(0x2140),
                0x2225 => Some(0x2142),
                0xFF0D => Some(0x215D),
                0xFFE0 => Some(0x2171),
                0xFFE1 => Some(0x2172),
                0xFFE2 => Some(0x224C),
                _ => None,
            };
        }
        // cp932 vendor rows: ext1 in row 0x2D, ext2 from row 0x79
        if s.is_none() {
            if let Some(i) = ext_position(&mb_tables::CP932EXT1, w) {
                s = Some((((i / 94) + 0x2D) << 8) | ((i % 94) + 0x21));
            } else if let Some(i) = ext_position(&mb_tables::CP932EXT2, w) {
                s = Some((((i / 94) + 0x79) << 8) | ((i % 94) + 0x21));
            }
        }
        if let Some(k) = emoji_uni2kuten(kind, w) {
            s = Some((((k / 94) + 0x21) << 8) | ((k % 94) + 0x21));
        }
        let s = s?;
        let (lead, trail) = jis_to_sjis(s >> 8, s & 0xFF);
        self.out.push(lead);
        self.out.push(trail);
        Some(())
    }

    /// `mb_wchar_to_utf8_{docomo,kddi,sb}`: the emoji become their Private
    /// Use codepoints, everything else is plain UTF-8.
    fn mob_utf8_cp(&mut self, w: u32) -> Option<()> {
        if w >= 0x110000 {
            return None;
        }
        let kind = self.enc.kind;
        let mapped = emoji_uni2kuten(kind, w)
            .and_then(|s| pua_fwd(s, mob_pua(kind)))
            .unwrap_or(w);
        self.mob_write_utf8(mapped)
    }

    /// the 4-byte little/big-endian codepoint used by UCS-4 and UTF-32
    fn write32(&mut self, cp: u32) {
        if matches!(self.enc.kind, Kind::Utf32Le | Kind::Ucs4Le) {
            self.out.extend_from_slice(&cp.to_le_bytes());
        } else {
            self.out.extend_from_slice(&cp.to_be_bytes());
        }
    }

    /// encode one codepoint without error substitution
    fn raw(&mut self, cp: u32) -> Option<()> {
        let e = self.enc;
        match e.kind {
            Kind::Utf8 => {
                // surrogates may come from UCS-2/4 or numeric entities; they
                // are not valid UTF-8 and become an error, unlike the
                // Docomo/KDDI/SoftBank variants which pass them through
                if cp >= 0x110000 || (0xD800..0xE000).contains(&cp) {
                    return None;
                }
                append_utf8(&mut self.out, cp);
                Some(())
            }
            // the substitute character, written without the emoji lookahead
            Kind::SjisDocomo | Kind::SjisKddi | Kind::SjisSb => self.mob_sjis_cp(cp),
            Kind::Utf8Docomo | Kind::Utf8KddiA | Kind::Utf8KddiB | Kind::Utf8Sb => {
                self.mob_utf8_cp(cp)
            }
            Kind::Utf7 => (cp < 0x110000).then(|| self.utf7(cp, false)),
            Kind::Utf7Imap => (cp < 0x110000).then(|| self.utf7(cp, true)),
            Kind::Ascii | Kind::SevenBit => (cp < 0x80).then(|| self.out.push(cp as u8)),
            Kind::EightBit => (cp < 0x100).then(|| self.out.push(cp as u8)),
            // `mb_wchar_to_armscii8` maps 0x28..0x2F through its own table
            // before the reverse lookup
            Kind::Single(_) if e.name == "ArmSCII-8" => {
                const UCS_ARMSCII8: [u8; 8] = [0xA5, 0xA4, 0x2A, 0x2B, 0xAB, 0xAC, 0xA9, 0x2F];
                if (0x28..=0x2F).contains(&cp) {
                    self.out.push(UCS_ARMSCII8[(cp - 0x28) as usize]);
                    Some(())
                } else if cp < 0xA0 {
                    self.out.push(cp as u8);
                    Some(())
                } else {
                    let rev = self.rev.clone().unwrap_or_default();
                    single_byte(&rev, cp).map(|b| self.out.push(b))
                }
            }
            Kind::Single(_) => {
                let rev = self.rev.clone().unwrap_or_default();
                single_byte(&rev, cp).map(|b| self.out.push(b))
            }
            Kind::Utf16 | Kind::Utf16Be | Kind::Utf16Le => {
                let le = e.kind == Kind::Utf16Le;
                if cp < 0x10000 {
                    let u = cp as u16;
                    if le {
                        self.out.extend_from_slice(&u.to_le_bytes());
                    } else {
                        self.out.extend_from_slice(&u.to_be_bytes());
                    }
                } else if cp <= 0x10FFFF {
                    let c = cp - 0x10000;
                    for u in [0xD800 + (c >> 10) as u16, 0xDC00 + (c & 0x3FF) as u16] {
                        if le {
                            self.out.extend_from_slice(&u.to_le_bytes());
                        } else {
                            self.out.extend_from_slice(&u.to_be_bytes());
                        }
                    }
                } else {
                    return None;
                }
                Some(())
            }
            Kind::Ucs2 | Kind::Ucs2Be | Kind::Ucs2Le => {
                let u = u16::try_from(cp).ok()?;
                if e.kind == Kind::Ucs2Le {
                    self.out.extend_from_slice(&u.to_le_bytes());
                } else {
                    self.out.extend_from_slice(&u.to_be_bytes());
                }
                Some(())
            }
            Kind::Utf32 | Kind::Utf32Be | Kind::Utf32Le => {
                // MBFL_WCSPLANE_UTF32MAX
                if cp >= 0x110000 {
                    return None;
                }
                self.write32(cp);
                Some(())
            }
            // UCS-4 writes any codepoint but the bad-input marker
            Kind::Ucs4 | Kind::Ucs4Be | Kind::Ucs4Le => {
                self.write32(cp);
                Some(())
            }
            Kind::Sjis | Kind::Cp932 | Kind::EucJp | Kind::Cp51932 | Kind::EucJpWin => {
                self.jp_write(cp)
            }
            // the substitute character, without the combining lookahead
            Kind::Sjis2004 | Kind::EucJp2004 => {
                if cp == BAD {
                    return None;
                }
                let s = jis2004_s(cp);
                if s == 0 && cp != 0 {
                    return None;
                }
                self.write_2004(s);
                Some(())
            }
            Kind::Iso2022Jp
            | Kind::Jis
            | Kind::Iso2022Jp2004
            | Kind::Iso2022JpMs
            | Kind::Iso2022JpKddi
            | Kind::Cp50220
            | Kind::Cp50221
            | Kind::Cp50222
            | Kind::Iso2022Kr => {
                self.buf.push(cp);
                Some(())
            }
            Kind::Hz => {
                let s = gbk_pos(cp)?;
                if s < 0x80 {
                    if self.gb {
                        self.out.extend_from_slice(b"~}");
                        self.gb = false;
                    }
                    if s == b'~' as u32 {
                        self.out.push(b'~');
                    }
                    self.out.push(s as u8);
                } else {
                    if !self.gb {
                        self.out.extend_from_slice(b"~{");
                        self.gb = true;
                    }
                    self.out.push(((s >> 8) & 0x7F) as u8);
                    self.out.push((s & 0x7F) as u8);
                }
                Some(())
            }
            Kind::Gbk
            | Kind::Gb18030
            | Kind::Gb18030_2022
            | Kind::Big5
            | Kind::Cp950
            | Kind::EucCn
            | Kind::EucTw
            | Kind::EucKr
            | Kind::Uhc => {
                let s = cjk_code(e.kind, cp)?;
                match e.kind {
                    // `mb_wchar_to_euctw`: only planes 2+ take the 0x8E form
                    Kind::EucTw if s > 0x1FFFF => {
                        self.out.extend_from_slice(&[
                            0x8E,
                            0xA0 + (s >> 16) as u8,
                            ((s >> 8) & 0xFF) as u8 | 0x80,
                            (s & 0xFF) as u8 | 0x80,
                        ]);
                    }
                    Kind::EucTw if s >= 0x80 => {
                        self.out.extend_from_slice(&[
                            ((s >> 8) & 0xFF) as u8 | 0x80,
                            (s & 0xFF) as u8 | 0x80,
                        ]);
                    }
                    _ if s > 0xFFFFFF => {
                        self.out.extend_from_slice(&[
                            (s >> 24) as u8,
                            (s >> 16) as u8,
                            (s >> 8) as u8,
                            s as u8,
                        ]);
                    }
                    _ if s > 0xFF => {
                        self.out.push((s >> 8) as u8);
                        self.out.push(s as u8);
                    }
                    _ => self.out.push(s as u8),
                }
                Some(())
            }
            Kind::Base64
            | Kind::Uuencode
            | Kind::QPrint
            | Kind::HtmlEntities
            | Kind::Unsupported => (cp < 0x100).then(|| self.out.push(cp as u8)),
        }
    }

    /// `mb_illegal_output`: encode the marker for `bad` through the encoder
    fn illegal(&mut self, bad: u32, k: Kind) {
        self.errors += 1;
        let saved = self.mode;
        let mut temp = Vec::new();
        match saved {
            Mode::None => {}
            Mode::Char(c) => temp.push(c),
            Mode::Long(c) => {
                if bad == BAD {
                    temp.push(c);
                } else {
                    temp.extend(b"U+".iter().map(|&b| b as u32));
                    push_hex(&mut temp, bad);
                }
            }
            Mode::Entity(c) => {
                if bad == BAD {
                    temp.push(c);
                } else {
                    temp.extend(b"&#x".iter().map(|&b| b as u32));
                    push_hex(&mut temp, bad);
                    temp.push(b';' as u32);
                }
            }
        }
        // avoid an infinite loop when the substitute character cannot be encoded
        self.mode = if matches!(saved, Mode::Char(c) if c != 63) {
            Mode::Char(63)
        } else {
            Mode::None
        };
        match k {
            Kind::Jis => self.enc_jis(&temp, false),
            Kind::Iso2022Jp2004 => self.enc_2004(&temp, false),
            Kind::Iso2022JpMs => self.enc_jpms(&temp, false),
            Kind::Iso2022JpKddi => self.enc_kddi(&temp, false),
            Kind::Cp50220 | Kind::Cp50221 => self.enc_cp50221(&temp, false),
            Kind::Cp50222 => self.enc_cp50222(&temp, false),
            Kind::Iso2022Kr => self.enc_kr(&temp, false),
            _ => self.enc_2022jp(&temp, false),
        }
        self.mode = saved;
    }

    fn esc3(&mut self, a: u8, b: u8) {
        self.out.extend_from_slice(&[0x1B, a, b]);
    }

    fn esc4(&mut self, a: u8, b: u8, c: u8) {
        self.out.extend_from_slice(&[0x1B, a, b, c]);
    }

    /// `mb_wchar_to_iso2022jp`
    fn enc_2022jp(&mut self, cps: &[u32], end: bool) {
        for &w in cps {
            let mut s = ucs_jis(w);
            if s == 0 {
                s = match w {
                    0xA5 => 0x1005C,
                    0xFF3C => 0x2140,
                    0x2225 => 0x2142,
                    0xFF0D => 0x215D,
                    0xFFE0 => 0x2171,
                    0xFFE1 => 0x2172,
                    0xFFE2 => 0x224C,
                    _ => 0,
                };
                if s == 0 && w != 0 {
                    self.illegal(w, Kind::Iso2022Jp);
                    continue;
                }
            } else if (0x80..0x2121).contains(&s) || s > 0x8080 {
                self.illegal(w, Kind::Iso2022Jp);
                continue;
            }
            if s < 0x80 {
                if self.iso != 0 {
                    self.esc3(b'(', b'B');
                    self.iso = 0;
                }
                self.out.push(s as u8);
            } else if s < 0x8080 {
                if self.iso != 3 {
                    self.esc3(b'$', b'B');
                    self.iso = 3;
                }
                self.out.push(((s >> 8) & 0x7F) as u8);
                self.out.push((s & 0x7F) as u8);
            } else if s < 0x10000 {
                if self.iso != 4 {
                    self.esc4(b'$', b'(', b'D');
                    self.iso = 4;
                }
                self.out.push(((s >> 8) & 0x7F) as u8);
                self.out.push((s & 0x7F) as u8);
            } else {
                if self.iso != 1 {
                    self.esc3(b'(', b'J');
                    self.iso = 1;
                }
                self.out.push((s & 0x7F) as u8);
            }
        }
        if end && self.iso != 0 {
            self.esc3(b'(', b'B');
        }
    }

    /// `mb_wchar_to_jis`
    fn enc_jis(&mut self, cps: &[u32], end: bool) {
        for &w in cps {
            let mut s = if (0x2000..0x2000 + 4352).contains(&w) {
                0
            } else {
                ucs_jis(w)
            };
            if s == 0 && w == 0x203E {
                s = 0x1007E;
            }
            if s == 0 && (0x2000..0x2000 + 4352).contains(&w) {
                s = mb_tables::UCS_A2_JIS[(w - 0x2000) as usize] as u32;
            }
            if s == 0 {
                s = match w {
                    0xA5 => 0x1005C,
                    0xFF3C => 0x2140,
                    0x2225 => 0x2142,
                    0xFF0D => 0x215D,
                    0xFFE0 => 0x2171,
                    0xFFE1 => 0x2172,
                    0xFFE2 => 0x224C,
                    _ => 0,
                };
                if s == 0 && w != 0 {
                    self.illegal(w, Kind::Jis);
                    continue;
                }
            }
            if s < 0x80 {
                if self.iso != 0 {
                    self.esc3(b'(', b'B');
                    self.iso = 0;
                }
                self.out.push(s as u8);
            } else if (0xA1..=0xDF).contains(&s) {
                if self.iso != 2 {
                    self.esc3(b'(', b'I');
                    self.iso = 2;
                }
                self.out.push((s & 0x7F) as u8);
            } else if s < 0x8080 {
                if self.iso != 3 {
                    self.esc3(b'$', b'B');
                    self.iso = 3;
                }
                self.out.push(((s >> 8) & 0x7F) as u8);
                self.out.push((s & 0x7F) as u8);
            } else if s < 0x10000 {
                if self.iso != 4 {
                    self.esc4(b'$', b'(', b'D');
                    self.iso = 4;
                }
                self.out.push(((s >> 8) & 0x7F) as u8);
                self.out.push((s & 0x7F) as u8);
            } else {
                if self.iso != 1 {
                    self.esc3(b'(', b'J');
                    self.iso = 1;
                }
                self.out.push((s & 0x7F) as u8);
            }
        }
        if end && self.iso != 0 {
            self.esc3(b'(', b'B');
        }
    }

    /// `mb_wchar_to_iso2022jp_kddi`
    fn enc_kddi(&mut self, cps: &[u32], end: bool) {
        let mut i = 0;
        while i < cps.len() {
            let w = cps[i];
            i += 1;
            let mut s = ucs_jis(w);
            if s == 0 {
                s = match w {
                    0xA5 => 0x216F,
                    0xFF3C => 0x2140,
                    0x2225 => 0x2142,
                    0xFF0D => 0x215D,
                    0xFFE0 => 0x2171,
                    0xFFE1 => 0x2172,
                    0xFFE2 => 0x224C,
                    _ => 0,
                };
            }
            if (w == b'#' as u32 || (b'0' as u32..=b'9' as u32).contains(&w)) && i < cps.len() {
                let w2 = cps[i];
                i += 1;
                if w2 == 0x20E3 {
                    let s1 = if w == b'#' as u32 {
                        0x25BC
                    } else if w == b'0' as u32 {
                        0x2830
                    } else {
                        0x27A6 + (w - b'1' as u32)
                    };
                    s = kddi_code(s1);
                } else {
                    i -= 1;
                }
            } else if (nflags(b'C')..=nflags(b'U')).contains(&w) && i < cps.len() {
                let w2 = cps[i];
                i += 1;
                if (nflags(b'B')..=nflags(b'U')).contains(&w2) {
                    for (n, code) in NFLAGS_S.iter().zip(NFLAGS_CODE_KDDI.iter()) {
                        if w == nflags(n[0]) && w2 == nflags(n[1]) {
                            s = kddi_code(*code);
                            break;
                        }
                    }
                } else {
                    i -= 1;
                }
            }
            if w == 0xA9 {
                s = kddi_code(0x27DC);
            } else if w == 0xAE {
                s = kddi_code(0x27DD);
            } else if (0x2002..=0x3299).contains(&w) {
                if let Some(k) = bisec2(w, mb_tables::EMOJI_UNI2CODE_KDDI2_KEY) {
                    s = kddi_code(mb_tables::EMOJI_UNI2CODE_KDDI2_CODE[k] as u32);
                }
            } else if (0x1F004..=0x1F6C0).contains(&w) {
                if let Some(k) = bisec2(w - 0x10000, mb_tables::EMOJI_UNI2CODE_KDDI3_KEY) {
                    s = kddi_code(mb_tables::EMOJI_UNI2CODE_KDDI3_CODE[k] as u32);
                }
            } else if (0xFE82D..=0xFEE4A).contains(&w)
                && let Some(k) = bisec2(w - 0xF0000, mb_tables::EMOJI_UNI2CODE_KDDI5_KEY)
            {
                s = kddi_code(mb_tables::EMOJI_UNI2CODE_KDDI5_CODE[k] as u32);
            }
            if s == 0 || s >= 0xA1A1 {
                s = 0;
                if let Some(k) = cp932ext1_index(w) {
                    s = ((((k / 94) + 0x2D) << 8) + (k % 94) + 0x21) as u32;
                }
                if w == 0 {
                    s = 0;
                }
            }
            if s == 0 && w != 0 {
                self.illegal(w, Kind::Iso2022JpKddi);
            } else if s <= 0x7F {
                if self.iso != 0 {
                    self.esc3(b'(', b'B');
                    self.iso = 0;
                }
                self.out.push(s as u8);
            } else if (0xA1..=0xDF).contains(&s) {
                if self.iso != 2 {
                    self.esc3(b'(', b'I');
                    self.iso = 2;
                }
                self.out.push((s & 0x7F) as u8);
            } else if s <= 0x7E7E {
                if self.iso != 3 {
                    self.esc3(b'$', b'B');
                    self.iso = 3;
                }
                self.out.push(((s >> 8) & 0xFF) as u8);
                self.out.push((s & 0xFF) as u8);
            } else {
                self.illegal(w, Kind::Iso2022JpKddi);
            }
        }
        if end && self.iso != 0 {
            self.esc3(b'(', b'B');
        }
    }

    /// `mb_wchar_to_iso2022jpms`
    fn enc_jpms(&mut self, cps: &[u32], end: bool) {
        for &w in cps {
            let mut s = ucs_jis(w);
            if s == 0 && (0xE000..0xE000 + 20 * 94).contains(&w) {
                s = ((((w - 0xE000) / 94) + 0x7F) << 8) | (((w - 0xE000) % 94) + 0x21);
            }
            if s == 0 {
                s = match w {
                    0xA5 => 0x216F,
                    0xFF3C => 0x2140,
                    0x2225 => 0x2142,
                    0xFF0D => 0x215D,
                    0xFFE0 => 0x2171,
                    0xFFE1 => 0x2172,
                    0xFFE2 => 0x224C,
                    _ => 0,
                };
            }
            if s >= 0xA1A1 {
                s = 0;
            }
            if s == 0 && w != 0 {
                if let Some(k) = cp932ext1_index(w) {
                    s = ((((k / 94) + 0x2D) << 8) + (k % 94) + 0x21) as u32;
                }
                if s == 0
                    && let Some(k) = mb_tables::CP932EXT3.iter().position(|&c| c as u32 == w)
                {
                    s = cp932ext3_jis(k as i32);
                }
            }
            if s == 0 && w != 0 {
                self.illegal(w, Kind::Iso2022JpMs);
            } else if s <= 0x7F {
                if self.iso != 0 {
                    self.esc3(b'(', b'B');
                    self.iso = 0;
                }
                self.out.push(s as u8);
            } else if (0xA1..=0xDF).contains(&s) {
                if self.iso != 2 {
                    self.esc3(b'(', b'I');
                    self.iso = 2;
                }
                self.out.push((s & 0x7F) as u8);
            } else if s <= 0x7E7E {
                if self.iso != 3 {
                    self.esc3(b'$', b'B');
                    self.iso = 3;
                }
                self.out.push(((s >> 8) & 0xFF) as u8);
                self.out.push((s & 0x7F) as u8);
            } else if s < 0x927F {
                if self.iso != 5 {
                    self.esc4(b'$', b'(', b'?');
                    self.iso = 5;
                }
                self.out.push((((s >> 8) - 0x5E) & 0x7F) as u8);
                self.out.push((s & 0x7F) as u8);
            } else {
                self.illegal(w, Kind::Iso2022JpMs);
            }
        }
        if end && self.iso != 0 {
            self.esc3(b'(', b'B');
        }
    }

    /// `mb_wchar_to_iso2022jp2004`
    fn enc_2004(&mut self, cps: &[u32], end: bool) {
        let mut i = 0;
        let mut cached = self.u2.take();
        loop {
            let w = match cached.take() {
                Some(k) => mb_tables::JISX0213_U2_TBL[2 * k] as u32,
                None => {
                    if i >= cps.len() {
                        break;
                    }
                    i += 1;
                    cps[i - 1]
                }
            };
            let mut s = 0;
            if (w == 0xE6
                || (0x254..=0x2E9).contains(&w)
                || (0x304B..=0x3053).contains(&w)
                || (0x30AB..=0x30C8).contains(&w)
                || w == 0x31F7)
                && let Some(k) = u2_index(w)
            {
                if i == cps.len() {
                    if !end {
                        self.u2 = Some(k);
                        return;
                    }
                } else {
                    let w2 = cps[i];
                    i += 1;
                    let mut k = k;
                    if matches!(w, 0x254 | 0x28C | 0x259 | 0x25A) && w2 == 0x301 {
                        k += 1;
                    }
                    if w2 == mb_tables::JISX0213_U2_TBL[2 * k + 1] as u32 {
                        s = mb_tables::JISX0213_U2_KEY[k] as u32;
                    } else {
                        i -= 1;
                        s = mb_tables::JISX0213_U2_FB_TBL[k] as u32;
                    }
                }
            }
            if s == 0 {
                s = jis2004_s(w);
            }
            if s == 0 && w != 0 {
                self.illegal(w, Kind::Iso2022Jp2004);
                continue;
            }
            self.put_2004(s, w);
        }
        if end && self.iso != 0 {
            self.esc3(b'(', b'B');
        }
    }

    fn put_2004(&mut self, s: u32, w: u32) {
        if s <= 0x7F {
            if self.iso != 0 {
                self.esc3(b'(', b'B');
                self.iso = 0;
            }
            self.out.push(s as u8);
        } else if s <= 0xFF {
            self.illegal(w, Kind::Iso2022Jp2004);
        } else if s <= 0x7EFF {
            if self.iso != 6 {
                self.esc4(b'$', b'(', b'Q');
                self.iso = 6;
            }
            self.out.push(((s >> 8) & 0xFF) as u8);
            self.out.push((s & 0xFF) as u8);
        } else {
            if self.iso != 7 {
                self.esc4(b'$', b'(', b'P');
                self.iso = 7;
            }
            let s2 = s & 0xFF;
            let k = (((s >> 8) & 0xFF) - 0x7F) as usize;
            let s1 = mb_tables::JISX0213_P2_OFS[k] as u32 + 0x21;
            self.out.push(s1 as u8);
            self.out.push(s2 as u8);
        }
    }

    /// `mb_wchar_to_cp50220`
    fn enc_cp50220(&mut self, cps: &[u32], end: bool) {
        let mut i = 0;
        let mut cached = self.pend.take();
        loop {
            let w = match cached.take() {
                Some(w) => w,
                None => {
                    if i >= cps.len() {
                        break;
                    }
                    i += 1;
                    cps[i - 1]
                }
            };
            if (0xFF61..=0xFF9F).contains(&w) && i >= cps.len() && !end {
                self.pend = Some(w);
                break;
            }
            let next = if i < cps.len() { cps[i] } else { 0 };
            let (w, consumed) = han2zen(w, next);
            if consumed {
                i += 1;
            }
            let s = lookup_wchar(w);
            if s == 0 && w != 0 {
                self.illegal(w, Kind::Cp50221);
            } else if s < 0x80 {
                if self.iso != 0 {
                    self.esc3(b'(', b'B');
                    self.iso = 0;
                }
                self.out.push(s as u8);
            } else if (0xA0..0xE0).contains(&s) {
                if self.iso != 2 {
                    self.esc3(b'(', b'I');
                    self.iso = 2;
                }
                self.out.push((s - 0x80) as u8);
            } else if s <= 0x927E {
                if self.iso != 3 {
                    self.esc3(b'$', b'B');
                    self.iso = 3;
                }
                self.out.push(((s >> 8) & 0xFF) as u8);
                self.out.push((s & 0xFF) as u8);
            } else if s >= 0x10000 {
                if self.iso != 1 {
                    self.esc3(b'(', b'J');
                    self.iso = 1;
                }
                self.out.push((s & 0x7F) as u8);
            } else {
                self.illegal(w, Kind::Cp50221);
            }
        }
        if end && self.iso != 0 {
            self.esc3(b'(', b'B');
        }
    }

    /// `mb_wchar_to_cp50221`
    fn enc_cp50221(&mut self, cps: &[u32], end: bool) {
        for &w in cps {
            let s = lookup_wchar(w);
            if s == 0 && w != 0 {
                self.illegal(w, Kind::Cp50221);
            } else if s < 0x80 {
                if self.iso != 0 {
                    self.esc3(b'(', b'B');
                    self.iso = 0;
                }
                self.out.push(s as u8);
            } else if (0xA0..0xE0).contains(&s) {
                if self.iso != 2 {
                    self.esc3(b'(', b'I');
                    self.iso = 2;
                }
                self.out.push((s - 0x80) as u8);
            } else if s <= 0x927E {
                if self.iso != 3 {
                    self.esc3(b'$', b'B');
                    self.iso = 3;
                }
                self.out.push(((s >> 8) & 0xFF) as u8);
                self.out.push((s & 0xFF) as u8);
            } else if s >= 0x10000 {
                if self.iso != 1 {
                    self.esc3(b'(', b'J');
                    self.iso = 1;
                }
                self.out.push((s & 0x7F) as u8);
            } else {
                self.illegal(w, Kind::Cp50221);
            }
        }
        if end && self.iso != 0 {
            self.esc3(b'(', b'B');
        }
    }

    /// `mb_wchar_to_cp50222`
    fn enc_cp50222(&mut self, cps: &[u32], end: bool) {
        for &w in cps {
            let s = lookup_wchar(w);
            if s == 0 && w != 0 {
                self.illegal(w, Kind::Cp50222);
            } else if s < 0x80 {
                if self.iso == 2 {
                    self.out.push(0xF);
                    self.iso = 0;
                } else if self.iso != 0 {
                    self.esc3(b'(', b'B');
                    self.iso = 0;
                }
                self.out.push(s as u8);
            } else if (0xA0..0xE0).contains(&s) {
                if self.iso != 2 {
                    self.out.push(0xE);
                    self.iso = 2;
                }
                self.out.push((s - 0x80) as u8);
            } else if s <= 0x927E {
                if self.iso == 2 {
                    self.out.push(0xF);
                }
                if self.iso != 3 {
                    self.esc3(b'$', b'B');
                    self.iso = 3;
                }
                self.out.push(((s >> 8) & 0xFF) as u8);
                self.out.push((s & 0xFF) as u8);
            } else if s >= 0x10000 {
                if self.iso == 2 {
                    self.out.push(0xF);
                }
                if self.iso != 1 {
                    self.esc3(b'(', b'J');
                    self.iso = 1;
                }
                self.out.push((s & 0x7F) as u8);
            } else {
                self.illegal(w, Kind::Cp50222);
            }
        }
        if end {
            if self.iso == 2 {
                self.out.push(0xF);
            } else if self.iso != 0 {
                self.esc3(b'(', b'B');
            }
        }
    }

    /// `mb_wchar_to_iso2022kr`
    fn enc_kr(&mut self, cps: &[u32], end: bool) {
        if !cps.is_empty() && self.iso & 0x10 == 0 {
            self.out.extend_from_slice(b"\x1b$)C");
            self.iso |= 0x10;
        }
        for &w in cps {
            let mut s = lookup_uhc(w);
            if ((s >> 8) & 0xFF) < 0xA1 || (s & 0xFF) < 0xA1 {
                s = w;
            } else {
                s -= 0x8080;
            }
            if (0x80..0x2121).contains(&s) || s > 0x8080 {
                self.illegal(w, Kind::Iso2022Kr);
            } else if s < 0x80 {
                if self.iso & 1 != 0 {
                    self.out.push(0xF);
                    self.iso &= !1;
                }
                self.out.push(s as u8);
            } else {
                if self.iso & 1 == 0 {
                    self.out.push(0xE);
                    self.iso |= 1;
                }
                self.out.push(((s >> 8) & 0xFF) as u8);
                self.out.push((s & 0xFF) as u8);
            }
        }
        if end && self.iso & 1 != 0 {
            self.out.push(0xF);
        }
    }

    fn finish(mut self) -> Vec<u8> {
        self.mac_flush();
        self.mob_flush();
        self.jis2004_flush();
        if is_iso2022(self.enc.kind) {
            let buf = std::mem::take(&mut self.buf);
            self.iso_flush(&buf);
        }
        if self.enc.kind == Kind::Hz && self.gb {
            self.out.extend_from_slice(b"~}");
            self.gb = false;
        }
        if matches!(self.enc.kind, Kind::Utf7 | Kind::Utf7Imap) {
            if self.nbits != 0 {
                let i = (self.cache << (6 - self.nbits)) & 0x3F;
                let imap = self.enc.kind == Kind::Utf7Imap;
                self.out.push(if imap && i == 63 {
                    b','
                } else {
                    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/"[i as usize]
                });
            }
            if self.b64 {
                self.out.push(b'-');
            }
        }
        self.out
    }
}

/// `mb_convert_buf_init` / `mb_convert_buf_ensure`.
///
/// The output buffer starts at `initsize` bytes and grows by half until the
/// encoded result fits (`newsize = oldsize + MAX(oldsize >> 1, needed)`).
/// A huge growth checks `new_size - old_size` (`mm_realloc_huge`); that
/// delta is the fatal's "tried to allocate". The walk is a dry run, so a
/// conversion that fits does not move `memory_get_peak_usage`.
fn mb_convert_buf_oom(initsize: usize, out_len: usize) -> bool {
    const MAX_LARGE: usize = 2 * 1024 * 1024 - 4096;
    let request = |len: usize| len.saturating_add(25).saturating_add(7) & !7;
    if initsize == 0
        || (request(initsize) <= MAX_LARGE && request(out_len.max(initsize)) <= MAX_LARGE)
    {
        return false;
    }
    let page = crate::mem::real_page();
    let align_page = |n: usize| n.saturating_add(page - 1) & !(page - 1);
    let limit = crate::mem::limit();
    let mut real = crate::mem::real_usage_now();
    let mut logical = initsize;
    let mut current_req = request(logical);
    let mut mapped = align_page(current_req);
    if current_req > MAX_LARGE {
        if mapped > limit.saturating_sub(real) {
            return crate::mem::demand(current_req);
        }
        real = real.saturating_add(mapped);
    }
    while logical < out_len {
        let new_logical = logical.saturating_add((logical >> 1).max(1));
        if new_logical == logical {
            break;
        }
        let new_req = request(new_logical);
        if current_req > MAX_LARGE && new_req > MAX_LARGE {
            let new_mapped = align_page(new_req);
            if new_mapped > mapped {
                let delta = new_mapped - mapped;
                if delta > limit.saturating_sub(real) {
                    // The buffer PHP already owns has to be in the model
                    // before the failing growth is checked.
                    crate::mem::note_alloc(initsize);
                    let mut held = initsize;
                    while held < logical && !crate::mem::overflow_pending() {
                        let next = held.saturating_add((held >> 1).max(1));
                        crate::mem::note_reallocation(0, held, 0, next, false);
                        held = next;
                    }
                    if crate::mem::overflow_pending() {
                        return true;
                    }
                    return crate::mem::demand_add(delta);
                }
                real = real.saturating_add(delta);
            }
            mapped = new_mapped;
        } else if new_req > MAX_LARGE {
            let new_mapped = align_page(new_req);
            if new_mapped > limit.saturating_sub(real) {
                return crate::mem::demand(new_req);
            }
            real = real.saturating_add(new_mapped);
            mapped = new_mapped;
        }
        logical = new_logical;
        current_req = new_req;
    }
    false
}

/// One `mb_convert_buf_ensure` on a buffer whose logical capacity is `capacity`.
/// `needed` is the byte count of the write that does not fit. A jump from a
/// large run to a huge block reports the new mapping (`mm_realloc_slow`).
fn mb_convert_buf_ensure_oom(capacity: usize, needed: usize) -> bool {
    const MAX_LARGE: usize = 2 * 1024 * 1024 - 4096;
    if needed == 0 {
        return false;
    }
    let request = |len: usize| len.saturating_add(25).saturating_add(7) & !7;
    let new_cap = capacity.saturating_add((capacity >> 1).max(needed));
    let old_req = request(capacity);
    let new_req = request(new_cap);
    if new_req <= old_req {
        return false;
    }
    let page = crate::mem::real_page();
    let align_page = |n: usize| n.saturating_add(page - 1) & !(page - 1);
    if old_req > MAX_LARGE && new_req > MAX_LARGE {
        let delta = align_page(new_req).saturating_sub(align_page(old_req));
        if delta == 0 {
            return false;
        }
        crate::mem::note_alloc(capacity);
        if crate::mem::overflow_pending() {
            return true;
        }
        return crate::mem::demand_add(delta);
    }
    if new_req > MAX_LARGE {
        return crate::mem::demand(new_req);
    }
    false
}

/// `array_finit_size_packed`: `nTableSize * sizeof(zval) + HT_HASH_SIZE(HT_MIN_MASK)`.
/// The whole table is requested before any element is stored.
fn demand_packed_array(count: usize) -> bool {
    const HT_MIN_SIZE: usize = 8;
    const HT_MAX_SIZE: usize = 0x4000_0000;
    if count == 0 || count > HT_MAX_SIZE {
        return false;
    }
    let entries = count.max(HT_MIN_SIZE).next_power_of_two();
    crate::mem::demand_raw(entries * 16 + 8)
}

/// `mb_convert_buf_result`: output produced for UTF-8 is flagged valid
/// (`IS_STR_VALID_UTF8`), even when it contains encoded surrogates.
fn out_zstr(enc: Enc, bytes: Vec<u8>) -> ZStr {
    if enc.kind == Kind::Utf8 {
        ZStr::new_valid_utf8(bytes)
    } else {
        ZStr::new(bytes)
    }
}

fn encode_counted(enc: Enc, units: &[Unit], mode: Mode) -> (Vec<u8>, usize) {
    let mut e = Encoder::new(enc, mode);
    for u in units {
        e.push(u.cp);
    }
    // the held-back codepoints are flushed as errors only at the end
    e.mac_flush();
    e.mob_flush();
    e.jis2004_flush();
    // the ISO-2022 encoders only report an error when they emit a marker, but
    // `mb_illegal_output` counts every unmappable codepoint
    let extra = if is_iso2022(enc.kind) {
        let cps: Vec<u32> = units.iter().map(|u| u.cp).collect();
        let mut probe = Encoder::new(enc, Mode::None);
        probe.iso_encode(enc.kind, &cps, true);
        probe.errors
    } else {
        0
    };
    let errors = e.errors + extra;
    (e.finish(), errors)
}

fn encode(enc: Enc, units: &[Unit], mode: Mode) -> Vec<u8> {
    encode_counted(enc, units, mode).0
}

pub(crate) fn encode_cps_counted(enc: Enc, cps: &[u32], mode: Mode) -> (Vec<u8>, usize) {
    let mut e = Encoder::new(enc, mode);
    for &c in cps {
        e.push(c);
    }
    e.mac_flush();
    e.mob_flush();
    e.jis2004_flush();
    let extra = if is_iso2022(enc.kind) {
        let mut probe = Encoder::new(enc, Mode::None);
        probe.iso_encode(enc.kind, cps, true);
        probe.errors
    } else {
        0
    };
    let errors = e.errors + extra;
    (e.finish(), errors)
}

fn encode_cps(enc: Enc, cps: &[u32], mode: Mode) -> Vec<u8> {
    encode_cps_counted(enc, cps, mode).0
}

fn is_codec(k: Kind) -> bool {
    matches!(
        k,
        Kind::Base64 | Kind::Uuencode | Kind::QPrint | Kind::HtmlEntities
    )
}

/// `remove_non_encodings_from_elist`: "byte encodings" (no_encoding at or
/// below mbfl_no_encoding_charset_min) never take part in detection.
fn is_non_encoding(e: Enc) -> bool {
    is_codec(e.kind) || matches!(e.kind, Kind::SevenBit | Kind::EightBit)
}

// ---- the encodings which carry their own `check` (mbfilter_utf7.c,
// mbfilter_utf7imap.c, mbfilter_cjk.c); `count_demerits` and
// `php_mb_check_encoding` both go through them.

/// `mb_check_iso2022jp`
fn check_iso2022jp(s: &[u8]) -> bool {
    #[derive(PartialEq)]
    enum St {
        Ascii,
        Jisx0208,
        Latin,
    }
    let (mut p, e) = (0usize, s.len());
    let mut state = St::Ascii;
    while p < e {
        let c = s[p];
        p += 1;
        if c == 0x1B {
            if e - p < 2 {
                return false;
            }
            let c2 = s[p];
            p += 1;
            let c3 = s[p];
            p += 1;
            if c2 == b'$' {
                if c3 == b'@' || c3 == b'B' {
                    state = St::Jisx0208;
                } else {
                    return false;
                }
            } else if c2 == b'(' {
                if c3 == b'B' {
                    state = St::Ascii;
                } else if c3 == b'J' {
                    state = St::Latin;
                } else {
                    return false;
                }
            } else {
                return false;
            }
        } else if c == 0xE || c == 0xF {
            return false;
        } else if state == St::Jisx0208 && c > 0x20 && c < 0x7F {
            if p == e {
                return false;
            }
            let c2 = s[p];
            p += 1;
            if !(c2 > 0x20 && c2 < 0x7F) {
                return false;
            }
            let idx = (c as u32 - 0x21) * 94 + c2 as u32 - 0x21;
            if jis0208(0x21 + (idx / 94), 0x21 + (idx % 94)) == BAD {
                return false;
            }
        } else if c < 0x80 {
            continue;
        } else {
            return false;
        }
    }
    state == St::Ascii
}

/// `mb_check_jis`: like `mb_check_iso2022jp` but it also accepts JIS X 0212,
/// ESC ( H, Shift In/Out and GR-invoked kana.
fn check_jis(s: &[u8]) -> bool {
    #[derive(PartialEq)]
    enum St {
        Ascii,
        Latin,
        Kana,
        So,
        X0208,
        X0212,
    }
    let (mut p, e) = (0usize, s.len());
    let mut state = St::Ascii;
    while p < e {
        let c = s[p];
        p += 1;
        if c == 0x1B {
            if state == St::So || e - p < 2 {
                return false;
            }
            let c2 = s[p];
            p += 1;
            if c2 == b'$' {
                let c3 = s[p];
                p += 1;
                if c3 == b'@' || c3 == b'B' {
                    state = St::X0208;
                } else if c3 == b'(' {
                    if p == e {
                        return false;
                    }
                    let c4 = s[p];
                    p += 1;
                    if c4 == b'@' || c4 == b'B' {
                        state = St::X0208;
                    } else if c4 == b'D' {
                        state = St::X0212;
                    } else {
                        return false;
                    }
                } else {
                    return false;
                }
            } else if c2 == b'(' {
                let c3 = s[p];
                p += 1;
                if c3 == b'B' || c3 == b'H' {
                    state = St::Ascii;
                } else if c3 == b'J' {
                    state = St::Latin;
                } else if c3 == b'I' {
                    state = St::Kana;
                } else {
                    return false;
                }
            } else {
                return false;
            }
        } else if c == 0xE {
            if state != St::Ascii {
                return false;
            }
            state = St::So;
        } else if c == 0xF {
            if state != St::So {
                return false;
            }
            state = St::Ascii;
        } else if (state == St::X0208 || state == St::X0212) && (0x20 < c && c < 0x7F) {
            if p == e {
                return false;
            }
            let c2 = s[p];
            p += 1;
            if !(0x20 < c2 && c2 < 0x7F) {
                return false;
            }
            let i = (c as usize - 0x21) * 94 + c2 as usize - 0x21;
            let tab = if state == St::X0208 {
                &mb_tables::JIS0208[..]
            } else {
                &mb_tables::JIS0212[..]
            };
            if tab.get(i).copied().unwrap_or(0) == 0 {
                return false;
            }
        } else if c < 0x80 || (0xA1..=0xDF).contains(&c) {
            continue;
        } else {
            return false;
        }
    }
    state == St::Ascii
}

/// The encoding's own `mb_check_fn`, when it has one.
fn enc_check(e: Enc, s: &[u8]) -> Option<bool> {
    match e.name {
        "UTF-8" => Some(std::str::from_utf8(s).is_ok()),
        "UTF-7" => Some(check_utf7(s, false)),
        "UTF7-IMAP" => Some(check_utf7(s, true)),
        "JIS" => Some(check_jis(s)),
        "ISO-2022-JP" => Some(check_iso2022jp(s)),
        _ => None,
    }
}

/// `php_mb_convert_encoding_ex`: decode to codepoints, then encode.
/// `mb_fast_convert` sizes its buffer at the input length.
fn convert(vm: &mut Vm, from: Enc, to: Enc, input: &[u8]) -> Vec<u8> {
    let m = mode(vm);
    let out = if is_codec(from.kind) {
        let cps = codec_decode(from.kind, input);
        if is_codec(to.kind) {
            codec_encode(to.kind, &cps)
        } else {
            let (out, err) = encode_cps_counted(to, &cps, m);
            vm.ext.mb_illegal_chars += err as i64;
            out
        }
    } else if is_codec(to.kind) {
        let cps = conversion_codepoints(from, input, m);
        codec_encode(to.kind, &cps)
    } else {
        let (out, err) = encode_counted(to, &units(from, input), m);
        vm.ext.mb_illegal_chars += err as i64;
        out
    };
    if mb_convert_buf_oom(input.len(), out.len()) {
        Vec::new()
    } else {
        out
    }
}

fn conversion_codepoints(from: Enc, input: &[u8], mode: Mode) -> Vec<u32> {
    let substitute = bad_subst(mode);
    units(from, input)
        .iter()
        .filter_map(|unit| {
            if unit.is_bad() {
                substitute
            } else {
                Some(unit.cp)
            }
        })
        .collect()
}

fn codec_decode(k: Kind, input: &[u8]) -> Vec<u32> {
    let bytes = match k {
        Kind::Base64 => crate::builtins::hash::base64_decode(input, false).unwrap_or_default(),
        Kind::QPrint => qprint_decode(input),
        Kind::Uuencode => uuencode_decode(input),
        Kind::HtmlEntities => return html_decode(input),
        _ => input.to_vec(),
    };
    bytes.into_iter().map(|b| b as u32).collect()
}

fn codec_encode(k: Kind, cps: &[u32]) -> Vec<u8> {
    let bytes: Vec<u8> = cps.iter().map(|&c| (c & 0xFF) as u8).collect();
    match k {
        Kind::Base64 => {
            use base64::Engine;
            let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
            let mut out = Vec::with_capacity(b64.len() + b64.len() / 19);
            let mut chars = 0;
            for group in b64.as_bytes().chunks(4) {
                if chars > 72 {
                    out.extend_from_slice(b"\r\n");
                    chars = 0;
                }
                out.extend_from_slice(group);
                chars += 4;
            }
            out
        }
        Kind::QPrint => qprint_encode(&bytes),
        Kind::Uuencode => uuencode_encode(&bytes),
        Kind::HtmlEntities => html_encode(cps),
        _ => bytes,
    }
}

/// `mb_wchar_to_qprint`: a soft break once 72 characters are on the line.
fn qprint_encode(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut n = 0;
    for &b in bytes {
        if b == 0 {
            out.push(0);
            n = 0;
        } else if b == b'\n' {
            out.extend_from_slice(b"\r\n");
            n = 0;
        } else if b == b'\r' {
            // dropped
        } else {
            if n >= 72 {
                out.extend_from_slice(b"=\r\n");
                n = 0;
            }
            if b >= 0x80 || b == b'=' {
                out.extend_from_slice(format!("={b:02X}").as_bytes());
                n += 3;
            } else {
                out.push(b);
                n += 1;
            }
        }
    }
    out
}

/// `mb_qprint_to_wchar`.
fn qprint_decode(src: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut p = 0;
    while p < src.len() {
        let c = src[p];
        p += 1;
        if c != b'=' || p == src.len() {
            out.push(c);
            continue;
        }
        let c2 = src[p];
        p += 1;
        if hex_val(c2 as u32).is_some() && p < src.len() {
            let c3 = src[p];
            p += 1;
            match hex_val(c3 as u32) {
                Some(v) => out.push((hex_val(c2 as u32).unwrap() << 4 | v) as u8),
                None => out.extend_from_slice(&[b'=', c2, c3]),
            }
        } else if c2 == b'\r' && p < src.len() {
            let c3 = src[p];
            p += 1;
            if c3 != b'\n' {
                out.push(c3);
            }
        } else if c2 != b'\n' {
            out.extend_from_slice(&[b'=', c2]);
        }
    }
    out
}

fn uuenc(c: u8) -> u8 {
    if c != 0 { (c & 0o77) + b' ' } else { b'`' }
}

/// `mb_wchar_to_uuencode` for a whole string: a `begin` line, then 45 input
/// bytes per line as a length byte plus 4 characters per 3 bytes.
fn uuencode_encode(bytes: &[u8]) -> Vec<u8> {
    if bytes.is_empty() {
        return Vec::new();
    }
    let mut out = b"begin 0644 filename\n".to_vec();
    for line in bytes.chunks(45) {
        out.push(line.len() as u8 + 32);
        for g in line.chunks(3) {
            let c0 = g[0] as u32;
            let c1 = *g.get(1).unwrap_or(&0) as u32;
            let c2 = *g.get(2).unwrap_or(&0) as u32;
            out.push(uuenc(((c0 >> 2) & 0x3F) as u8));
            out.push(uuenc((((c0 & 3) << 4) + (c1 >> 4)) as u8));
            out.push(uuenc((((c1 & 0xF) << 2) + (c2 >> 6)) as u8));
            out.push(uuenc((c2 & 0x3F) as u8));
        }
        out.push(b'\n');
    }
    out
}

/// `mb_uuencode_to_wchar`: unlike `convert_uudecode` this skips anything before
/// a `begin ` line and does not need the terminating empty line.
fn uuencode_decode(src: &[u8]) -> Vec<u8> {
    let dec = |c: u8| (c.wrapping_sub(b' ') & 0o77) as u32;
    let mut out = Vec::new();
    let mut p = 0;
    let mut size = 0u32;
    // 0 = looking for `begin `, 1 = reading the length byte, 2 = reading a group,
    // 3 = skipping the newline which ends a line
    let mut state = 0u8;
    while p < src.len() {
        let c = src[p];
        p += 1;
        match state {
            0 => {
                if c == b'b' && src.len() - p >= 5 && &src[p..p + 5] == b"egin " {
                    p += 5;
                    while p < src.len() && src[p] != b'\n' {
                        p += 1;
                    }
                    p += 1;
                    state = 1;
                }
            }
            1 => {
                size = dec(c);
                state = 2;
            }
            3 => state = 1,
            _ => {
                if src.len() - p < 4 {
                    break;
                }
                let a = dec(c);
                let b = dec(src[p]);
                let c2 = dec(src[p + 1]);
                let d = dec(src[p + 2]);
                p += 3;
                if size > 0 {
                    out.push((((a << 2) | (b >> 4)) & 0xFF) as u8);
                    size -= 1;
                }
                if size > 0 {
                    out.push((((b << 4) | (c2 >> 2)) & 0xFF) as u8);
                    size -= 1;
                }
                if size > 0 {
                    out.push((((c2 << 6) | d) & 0xFF) as u8);
                    size -= 1;
                }
                state = if size > 0 { 2 } else { 3 };
            }
        }
    }
    out
}

fn html_entity(cp: u32) -> Option<&'static str> {
    mb_tables::HTML_ENTITIES
        .iter()
        .find(|(_, c)| *c == cp)
        .map(|(n, _)| *n)
}

/// `mb_wchar_to_htmlent`: only bytes >= 0x80 are entity-encoded.
fn html_encode<B: ByteOutput + Default>(cps: &[u32]) -> B {
    let mut out = B::default();
    for &cp in cps {
        if cp < 0x80 {
            out.push(cp as u8);
            continue;
        }
        out.push(b'&');
        match html_entity(cp) {
            Some(n) => out.extend_from_slice(n.as_bytes()),
            None => {
                out.push(b'#');
                out.extend_from_slice(cp.to_string().as_bytes());
            }
        }
        out.push(b';');
    }
    out
}

/// `mb_htmlent_to_wchar`: `&name;`, `&#ddd;` and `&#xhh;`.
fn html_decode(input: &[u8]) -> Vec<u32> {
    let name_char = |c: u8, first: bool| c.is_ascii_alphanumeric() || (first && c == b'#');
    let mut out = Vec::new();
    let mut i = 0;
    while i < input.len() {
        if input[i] != b'&' {
            out.push(input[i] as u32);
            i += 1;
            continue;
        }
        let start = i + 1;
        let mut j = start;
        while j < input.len() && j - start < 14 && name_char(input[j], j == start) {
            j += 1;
        }
        let name = &input[start..j];
        let closed = j < input.len() && input[j] == b';' && j - start < 14;
        let cp = if !closed {
            None
        } else if name.first() == Some(&b'#') {
            let (digits, radix) = match name.get(1) {
                Some(b'x' | b'X') => (&name[2..], 16),
                _ => (&name[1..], 10),
            };
            let ok = !digits.is_empty()
                && digits.iter().all(|c| {
                    if radix == 16 {
                        c.is_ascii_hexdigit()
                    } else {
                        c.is_ascii_digit()
                    }
                });
            ok.then(|| u32::from_str_radix(std::str::from_utf8(digits).unwrap(), radix).ok())
                .flatten()
                .filter(|&c| c < 0x110000)
        } else {
            mb_tables::HTML_ENTITIES
                .iter()
                .find(|(n, _)| n.as_bytes() == name)
                .map(|(_, c)| *c)
        };
        match cp {
            Some(c) => {
                out.push(c);
                i = j + 1;
            }
            None => {
                out.push(b'&' as u32);
                i = start;
            }
        }
    }
    out
}

// ---------------------------------------------------------------- helpers

fn bytes_arg(vm: &mut Vm, a: &CallArgs, i: usize) -> Vec<u8> {
    match a.get(i).as_deref() {
        Some(Zval::Str(s)) => s.to_vec(),
        Some(v) => vm.zval_to_bytes_silent(v),
        None => Vec::new(),
    }
}

/// `php_mb_get_encoding`'s deprecation, suppressed while the same name is
/// used repeatedly (MBSTRG(last_used_encoding_name)).
fn deprecate_codec(vm: &mut Vm, enc: Enc) {
    let name = enc.name.as_bytes();
    if vm
        .ext
        .mb_last_encoding
        .as_deref()
        .is_some_and(|l| l.eq_ignore_ascii_case(name))
    {
        return;
    }
    vm.ext.mb_last_encoding = Some(name.to_vec());
    let msg = match enc.kind {
        Kind::Base64 => {
            "Handling Base64 via mbstring is deprecated; use base64_encode/base64_decode instead"
        }
        Kind::QPrint => {
            "Handling QPrint via mbstring is deprecated; use quoted_printable_encode/quoted_printable_decode instead"
        }
        Kind::HtmlEntities => {
            "Handling HTML entities via mbstring is deprecated; use htmlspecialchars, htmlentities, or mb_encode_numericentity/mb_decode_numericentity instead"
        }
        Kind::Uuencode => {
            "Handling Uuencode via mbstring is deprecated; use convert_uuencode/convert_uudecode instead"
        }
        _ => return,
    };
    let f = vm.current_function_name();
    vm.deprecated(format!("{f}(): {msg}"));
}

/// `php_mb_parse_encoding_list` in INI context (`arg_num == 0`): a bad name
/// warns and the setting keeps its old value. `startup` picks the message
/// prefix, like every other startup diagnostic.
pub(crate) fn ini_encoding_list(vm: &mut Vm, text: &[u8], startup: bool) -> Option<Vec<Enc>> {
    if text.is_empty() {
        return None;
    }
    let mut out = Vec::new();
    for n in text.split(|&c| c == b',') {
        let n = n.trim_ascii();
        // `p1_length == strlen("auto")`: an empty token is not "auto"
        // (GH-23958). It is an invalid encoding name.
        if !n.is_empty() && n.eq_ignore_ascii_case(b"auto") {
            out.extend(detect_order(vm));
        } else if let Some(e) = lookup(n) {
            out.push(e);
        } else {
            let msg = format!(
                "INI setting contains invalid encoding \"{}\"",
                String::from_utf8_lossy(cstr(n))
            );
            if startup {
                vm.error_at(
                    crate::vm::E::WARNING,
                    &format!("PHP Startup: {msg}"),
                    ZStr::from("Unknown"),
                    0,
                );
            } else {
                vm.warn(format!("{}(): {msg}", vm.current_function_name()));
            }
            return None;
        }
    }
    (!out.is_empty()).then_some(out)
}

fn detect_order(vm: &Vm) -> Vec<Enc> {
    if let Some(list) = &vm.ext.mb_detect_order {
        return list.clone();
    }
    let lang = vm
        .ini
        .get(b"mbstring.language".as_slice())
        .map(|v| v.as_bytes().to_ascii_lowercase())
        .unwrap_or_default();
    let dflt: &[&[u8]] = match lang.as_slice() {
        b"japanese" | b"ja" => &[b"ASCII", b"JIS", b"UTF-8", b"EUC-JP", b"SJIS"],
        b"korean" | b"ko" => &[b"ASCII", b"UTF-8", b"EUC-KR", b"UHC"],
        b"simplified chinese" | b"zh-cn" => &[b"ASCII", b"UTF-8", b"EUC-CN", b"CP936"],
        b"traditional chinese" | b"zh-tw" => &[b"ASCII", b"UTF-8", b"EUC-TW", b"BIG-5"],
        b"russian" | b"ru" => &[b"ASCII", b"UTF-8", b"KOI8-R", b"Windows-1251", b"CP866"],
        b"armenian" | b"hy" => &[b"ASCII", b"UTF-8", b"ArmSCII-8"],
        b"turkish" | b"tr" => &[b"ASCII", b"UTF-8", b"Windows-1254", b"ISO-8859-9"],
        b"ukrainian" | b"ua" => &[b"ASCII", b"UTF-8", b"KOI8-U"],
        _ => &[b"ASCII", b"UTF-8"],
    };
    dflt.iter().filter_map(|n| lookup(n)).collect()
}

fn parse_encoding_list(vm: &mut Vm, v: &Zval, argno: usize, pname: &str) -> Option<Vec<Enc>> {
    // an array entry is read with `zval_try_get_tmp_string` (warning on an
    // array, __toString on an object) and as a C string, so it stops at a NUL
    // byte; the comma-separated form is split first. Names are checked one at
    // a time, so the first bad one ends the walk.
    let mut out = Vec::new();
    let mut add = |vm: &mut Vm, n: &[u8]| -> bool {
        if n.eq_ignore_ascii_case(b"auto") {
            out.extend(detect_order(vm));
            true
        } else if let Some(e) = lookup(n) {
            out.push(e);
            true
        } else {
            let f = vm.current_function_name();
            vm.value_error(format!(
                "{f}(): Argument #{argno} (${pname}) contains invalid encoding \"{}\"",
                String::from_utf8_lossy(cstr(n))
            ));
            false
        }
    };
    match v {
        Zval::Arr(arr) => {
            for entry in arr.entry_cursors() {
                let s = vm.array_entry_to_zstr(&entry)?;
                let b = s.as_bytes();
                let n = &b[..b.iter().position(|&c| c == 0).unwrap_or(b.len())];
                if !add(vm, n) {
                    return None;
                }
            }
        }
        other => {
            let text = vm.zval_to_bytes_silent(other);
            if text.is_empty() {
                return Some(Vec::new());
            }
            for n in text.split(|&c| c == b',') {
                // An empty token is not "auto" (GH-23958).
                let n = n.trim_ascii();
                if !add(vm, n) {
                    return None;
                }
            }
        }
    }
    Some(out)
}

/// Whether `$encodings` is exactly `mb_list_encodings()`'s list, in order:
/// php-src compares the array pointer against its cached list.
fn list_is_all_encodings(v: &Zval) -> bool {
    let Zval::Arr(arr) = v else {
        return false;
    };
    arr.len() == mb_tables::ENCODINGS.len()
        && arr
            .values()
            .zip(mb_tables::ENCODINGS)
            .all(|(v, e)| matches!(v.deref(), Zval::Str(s) if s.as_bytes() == e.name.as_bytes()))
}

/// `estimate_demerits`: 40 for non-BMP, 6 for ASCII punctuation, 30 for
/// codepoints in `common_codepoints.txt`'s complement, 1 otherwise.
fn estimate_demerits(w: u32) -> u64 {
    if w > 0xFFFF {
        40
    } else if (0x21..=0x2F).contains(&w) {
        6
    } else if (mb_tables::RARE_CP[(w >> 5) as usize] >> (w & 0x1F)) & 1 != 0 {
        30
    } else {
        1
    }
}

/// `mb_guess_encoding_for_strings`: strict mode drops candidates that decode
/// with bad input; otherwise each candidate collects demerits over all the
/// strings. `order_significant` weights earlier candidates more heavily.
fn guess_many(
    strings: &[&[u8]],
    list: &[Enc],
    strict: bool,
    order_significant: bool,
) -> Option<Enc> {
    if list.is_empty() {
        return None;
    }
    if list.len() == 1 {
        // `php_mb_check_encoding`: the encoding's own check, else a decode
        // pass looking for bad input
        if strict && strings.iter().any(|s| !valid(list[0], s)) {
            return None;
        }
        return Some(list[0]);
    }
    if strings.len() == 1 && strings[0].is_empty() {
        return Some(list[0]);
    }
    // init_candidate_array: a candidate whose own check() rejects a string
    // is dropped (strict) or given 500 demerits (non-strict) before scoring.
    let mut cands: Vec<(Enc, u64)> = Vec::with_capacity(list.len());
    for e in list {
        let mut pre = 0;
        let mut drop = false;
        for s in strings {
            if enc_check(e, s) == Some(false) {
                if strict {
                    drop = true;
                    break;
                }
                pre += 500;
            }
        }
        if !drop {
            cands.push((*e, pre));
        }
    }
    if cands.is_empty() {
        return None;
    }
    let mut best: Option<(usize, u64)> = None;
    for (i, (e, pre)) in cands.iter().enumerate() {
        let mut demerits = *pre;
        for s in strings {
            for x in units(e, skip_bom(e, s)) {
                if x.is_bad() {
                    if strict {
                        demerits = u64::MAX;
                        break;
                    }
                    demerits += 1000;
                } else {
                    demerits += estimate_demerits(x.cp);
                }
            }
        }
        if demerits == u64::MAX {
            continue;
        }
        let multiplier = if order_significant {
            1.0 + (0.3 * i as f64) / cands.len() as f64
        } else {
            1.0
        };
        let score = (demerits as f64 * multiplier) as u64;
        if best.is_none_or(|(_, bs)| score < bs) {
            best = Some((i, score));
        }
    }
    best.map(|(i, _)| cands[i].0)
}

/// `start_string`: UTF-8 and the explicit-endian UTF-16 candidates skip their
/// own byte order mark before scoring.
fn skip_bom(e: Enc, s: &[u8]) -> &[u8] {
    match e.kind {
        Kind::Utf8 if s.starts_with(&[0xEF, 0xBB, 0xBF]) => &s[3..],
        Kind::Utf16Be if s.starts_with(&[0xFE, 0xFF]) => &s[2..],
        Kind::Utf16Le if s.starts_with(&[0xFF, 0xFE]) => &s[2..],
        _ => s,
    }
}

fn guess(s: &[u8], list: &[Enc], strict: bool, order_significant: bool) -> Option<Enc> {
    guess_many(&[s], list, strict, order_significant)
}

// ---------------------------------------------------------------- functions

fn ini_on(vm: &Vm, k: &[u8]) -> bool {
    vm.ini.get(k).is_some_and(|v| {
        let v = v.as_bytes();
        !(v.is_empty()
            || v.eq_ignore_ascii_case(b"0")
            || v.eq_ignore_ascii_case(b"off")
            || v.eq_ignore_ascii_case(b"false"))
    })
}

fn mb_get_info(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let ty = match a.first().as_deref() {
        Some(Zval::Str(s)) => s.as_bytes().to_ascii_lowercase(),
        _ => b"all".to_vec(),
    };
    let lang = vm
        .ini
        .get(b"mbstring.language".as_slice())
        .map(|v| v.as_bytes().to_ascii_lowercase())
        .unwrap_or_default();
    let http_in = vm.ext.mb_http_input_identify.map(|e| ZStr::from(e.name));
    let translation = if vm.ext.mb_encoding_translation {
        "On"
    } else {
        "Off"
    };
    // mail charset, header encoding, body encoding (libmbfl/nls)
    let (mail, header, body): (&str, &str, &str) = match lang.as_slice() {
        b"japanese" | b"ja" => ("ISO-2022-JP", "BASE64", "7bit"),
        b"korean" | b"ko" => ("ISO-2022-KR", "BASE64", "7bit"),
        b"simplified chinese" | b"zh-cn" => ("HZ", "BASE64", "7bit"),
        b"traditional chinese" | b"zh-tw" => ("BIG-5", "BASE64", "8bit"),
        b"russian" | b"ru" => ("KOI8-R", "Quoted-Printable", "8bit"),
        b"ukrainian" | b"ua" => ("KOI8-U", "Quoted-Printable", "8bit"),
        b"armenian" | b"hy" => ("ArmSCII-8", "Quoted-Printable", "8bit"),
        b"turkish" | b"tr" => ("ISO-8859-9", "Quoted-Printable", "8bit"),
        b"english" | b"en" => ("ISO-8859-1", "Quoted-Printable", "8bit"),
        b"german" | b"de" => ("ISO-8859-15", "Quoted-Printable", "8bit"),
        _ => ("UTF-8", "BASE64", "BASE64"),
    };
    let subst = || match mode(vm) {
        Mode::None => Zval::Str(ZStr::from("none")),
        Mode::Long(_) => Zval::Str(ZStr::from("long")),
        Mode::Entity(_) => Zval::Str(ZStr::from("entity")),
        Mode::Char(c) => Zval::Long(c as i64),
    };
    let detect = || {
        Zval::arr(ZArray::from_list(
            detect_order(vm)
                .iter()
                .map(|e| Zval::Str(ZStr::from(e.name)))
                .collect(),
        ))
    };
    let http_out = || match http_output_encoding(vm) {
        Some(e) => e,
        None => ZStr::from("pass"),
    };
    let strict = ini_on(vm, b"mbstring.strict_detection");
    let key = ty.as_slice();
    if key != b"all" {
        return match key {
            b"internal_encoding" => Zval::Str(ZStr::from(current(vm).name)),
            b"http_input" => match http_in {
                Some(n) => Zval::Str(n),
                None => Zval::Null,
            },
            b"http_output" => Zval::Str(http_out()),
            b"http_output_conv_mimetypes" => Zval::Str(
                vm.ini
                    .get(b"mbstring.http_output_conv_mimetypes".as_slice())
                    .cloned()
                    .unwrap_or_else(ZStr::empty),
            ),
            b"mail_charset" => Zval::Str(ZStr::from(mail)),
            b"mail_header_encoding" => Zval::Str(ZStr::from(header)),
            b"mail_body_encoding" => Zval::Str(ZStr::from(body)),
            b"illegal_chars" => Zval::Long(vm.ext.mb_illegal_chars),
            b"encoding_translation" => Zval::Str(ZStr::from(translation)),
            b"language" => Zval::Str(
                vm.ini
                    .get(b"mbstring.language".as_slice())
                    .cloned()
                    .unwrap_or_else(|| ZStr::from("neutral")),
            ),
            b"detect_order" => detect(),
            b"substitute_character" => subst(),
            b"strict_detection" => Zval::Str(ZStr::from(if strict { "On" } else { "Off" })),
            _ => {
                vm.warn("mb_get_info(): argument #1 ($type) must be a valid type");
                Zval::Bool(false)
            }
        };
    }
    let mut out = ZArray::new();
    // "http_input" is only present once something was detected
    let mut entries: Vec<(&str, Zval)> =
        vec![("internal_encoding", Zval::Str(ZStr::from(current(vm).name)))];
    if let Some(n) = http_in.clone() {
        entries.push(("http_input", Zval::Str(n)));
    }
    entries.extend([
        ("http_output", Zval::Str(http_out())),
        (
            "http_output_conv_mimetypes",
            Zval::Str(
                vm.ini
                    .get(b"mbstring.http_output_conv_mimetypes".as_slice())
                    .cloned()
                    .unwrap_or_else(ZStr::empty),
            ),
        ),
        ("mail_charset", Zval::Str(ZStr::from(mail))),
        ("mail_header_encoding", Zval::Str(ZStr::from(header))),
        ("mail_body_encoding", Zval::Str(ZStr::from(body))),
        ("illegal_chars", Zval::Long(vm.ext.mb_illegal_chars)),
        ("encoding_translation", Zval::Str(ZStr::from(translation))),
        (
            "language",
            Zval::Str(
                vm.ini
                    .get(b"mbstring.language".as_slice())
                    .cloned()
                    .unwrap_or_else(|| ZStr::from("neutral")),
            ),
        ),
        ("detect_order", detect()),
        ("substitute_character", subst()),
        (
            "strict_detection",
            Zval::Str(ZStr::from(if strict { "On" } else { "Off" })),
        ),
    ]);
    for (k, v) in entries {
        out.set(Key::Str(ZStr::from(k)), v);
    }
    Zval::arr(out)
}

fn mb_internal_encoding(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    match a.first().as_deref() {
        Some(Zval::Str(s)) => match lookup(s.as_bytes()) {
            Some(e) => {
                vm.ext.mb_internal = Some(e);
                Zval::Bool(true)
            }
            None => {
                vm.value_error(format!(
                    "mb_internal_encoding(): Argument #1 ($encoding) must be a valid encoding, \"{}\" given",
                    String::from_utf8_lossy(s.as_bytes())
                ));
                Zval::Bool(false)
            }
        },
        Some(Zval::Null) | None => Zval::Str(ZStr::from(current(vm).name)),
        _ => Zval::Bool(false),
    }
}

fn mb_substitute_character(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    match a.first().as_deref() {
        None | Some(Zval::Null) => match mode(vm) {
            Mode::None => Zval::Str(ZStr::from("none")),
            Mode::Long(_) => Zval::Str(ZStr::from("long")),
            Mode::Entity(_) => Zval::Str(ZStr::from("entity")),
            Mode::Char(c) => Zval::Long(c as i64),
        },
        Some(Zval::Str(s)) => {
            vm.ext.mb_substitute = match s.to_ascii_lowercase().as_bytes() {
                b"none" => -1,
                b"long" => -2,
                b"entity" => -3,
                _ => {
                    vm.value_error(
                        "mb_substitute_character(): Argument #1 ($substitute_character) must be \"none\", \"long\", \"entity\" or a valid codepoint",
                    );
                    return Zval::Bool(false);
                }
            };
            Zval::Bool(true)
        }
        Some(v) => {
            let c = to_long(v);
            if !(0..0x110000).contains(&c) || (0xD800..0xE000).contains(&c) {
                vm.value_error(
                    "mb_substitute_character(): Argument #1 ($substitute_character) is not a valid codepoint",
                );
                return Zval::Bool(false);
            }
            vm.ext.mb_substitute = c;
            vm.ext.mb_subst_char = c as u32;
            Zval::Bool(true)
        }
    }
}

/// `mbfl_language_ptr_table`: long name, short name and aliases.
pub(crate) fn language_name(v: &[u8]) -> Option<&'static str> {
    const LANGS: &[(&str, &str, &[&str])] = &[
        ("uni", "uni", &["universal"]),
        ("Japanese", "ja", &[]),
        ("Korean", "ko", &[]),
        ("Simplified Chinese", "zh-cn", &[]),
        ("Traditional Chinese", "zh-tw", &[]),
        ("English", "en", &[]),
        ("German", "de", &["Deutsch"]),
        ("Russian", "ru", &[]),
        ("Ukrainian", "ua", &[]),
        ("Armenian", "hy", &[]),
        ("Turkish", "tr", &[]),
        ("neutral", "neutral", &[]),
    ];
    let eq = |a: &str| a.as_bytes().eq_ignore_ascii_case(v);
    LANGS
        .iter()
        .find(|(n, _, _)| eq(n))
        .or_else(|| LANGS.iter().find(|(_, s, _)| eq(s)))
        .or_else(|| LANGS.iter().find(|(_, _, al)| al.iter().any(|a| eq(a))))
        .map(|(n, _, _)| *n)
}

fn language(vm: &Vm) -> &'static str {
    vm.ext.mb_language.unwrap_or("neutral")
}

fn mb_language(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let set = match a.first().as_deref() {
        Some(Zval::Str(s)) => Some(s.to_vec()),
        _ => None,
    };
    match set {
        Some(name) => match language_name(&name) {
            Some(n) => {
                vm.ext.mb_language = Some(n);
                vm.ini
                    .insert(ZStr::from("mbstring.language"), ZStr::new(name));
                Zval::Bool(true)
            }
            None => {
                vm.ext.mb_language = None;
                vm.value_error(format!(
                    "mb_language(): Argument #1 ($language) must be a valid language, \"{}\" given",
                    String::from_utf8_lossy(&name)
                ));
                Zval::Bool(false)
            }
        },
        None => Zval::Str(ZStr::from(language(vm))),
    }
}

/// `mb_send_mail`: encode the subject and body per the mbstring language,
/// add the MIME headers php-src's implementation always writes, then hand the
/// lot to `mail()`. ZPP's `Z_PARAM_PATH` rejects null bytes first.
#[cfg(not(target_os = "wasi"))]
fn mb_send_mail(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    for i in 0..5 {
        if !has_arg(a, i) {
            continue;
        }
        if let Zval::Str(s) = arg(a, i)
            && s.as_bytes().contains(&0)
        {
            vm.arg_value_error(i + 1, "must not contain any null bytes");
            return Zval::Null;
        }
    }
    if !has_arg(a, 2) {
        return Zval::Null;
    }
    let (tran_cs, head_enc, body_enc) = mail_language_encodings(vm);
    let line_sep: &[u8] = if vm.ini_on(b"mail.mixed_lf_and_crlf") {
        b"\n"
    } else {
        b"\r\n"
    };

    // headers: an array builds the block, a string is trimmed of trailing
    // whitespace (mbstring.c:4602)
    let mut headers = match a.get(3).as_deref() {
        Some(Zval::Arr(h)) => match super::mail::build_headers(vm, h) {
            Some(s) => s,
            None => return Zval::Null,
        },
        Some(Zval::Str(s)) if !s.is_empty() => super::mail::rtrim_ws(s.as_bytes()),
        _ => Vec::new(),
    };
    let fields = parse_mail_headers(&headers);

    let mut suppress_ct = false;
    let mut tran_cs = tran_cs;
    if let Some(v) = find_header(&fields, b"content-type") {
        suppress_ct = true;
        // "; charset=..." in the Content-Type overrides the language's charset
        if let Some(p) = v.iter().position(|&c| c == b';') {
            // php_strtok_r(p, "= "): the parameter name, then its value
            let rest = String::from_utf8_lossy(&v[p + 1..]).into_owned();
            let mut it = rest
                .split(['=', ' ', '"'])
                .filter(|s| !s.is_empty())
                .skip(1);
            if let Some(charset) = it.next() {
                tran_cs = match lookup(charset.as_bytes()) {
                    Some(e) => e,
                    None => {
                        vm.warn(format!(
                            "mb_send_mail(): Unsupported charset \"{charset}\" - will be regarded as ascii"
                        ));
                        lookup(b"ASCII").unwrap_or(tran_cs)
                    }
                };
            }
        }
    }
    let mut suppress_cte = false;
    let mut body_enc = body_enc;
    if let Some(v) = find_header(&fields, b"content-transfer-encoding") {
        suppress_cte = true;
        body_enc = match lookup(v) {
            Some(e) if matches!(e.kind, Kind::Base64 | Kind::SevenBit | Kind::EightBit) => e,
            _ => {
                vm.warn(format!(
                    "mb_send_mail(): Unsupported transfer encoding \"{}\" - will be regarded as 8bit",
                    String::from_utf8_lossy(v)
                ));
                lookup(b"8bit").unwrap_or(body_enc)
            }
        };
    }

    let to = vm.zval_to_bytes_silent(&arg(a, 0));
    let subject = vm.zval_to_bytes_silent(&arg(a, 1));
    let message = vm.zval_to_bytes_silent(&arg(a, 2));

    let subject = mime_header_encode(
        &subject,
        current(vm),
        tran_cs,
        head_enc.kind == Kind::Base64,
        line_sep,
        ("Subject: [PHP-jp nnnnnnnn]".len() + line_sep.len()) as i64,
    );
    let message = convert_script(current(vm), tran_cs, &message);
    let message = convert_script(lookup(b"8bit").unwrap_or(tran_cs), body_enc, &message);

    // strip one trailing line break, then append the generated headers
    let mut len = headers.len();
    if headers.last() == Some(&b'\n') {
        len -= 1;
    }
    if headers.get(len.wrapping_sub(1)) == Some(&b'\r') && len > 0 {
        len -= 1;
    }
    headers.truncate(len);
    let mut empty = headers.is_empty();
    let mut push = |headers: &mut Vec<u8>, line: &[u8]| {
        if !empty {
            headers.extend_from_slice(line_sep);
        }
        headers.extend_from_slice(line);
        empty = false;
    };
    if find_header(&fields, b"mime-version").is_none() {
        push(&mut headers, b"MIME-Version: 1.0");
    }
    if !suppress_ct {
        push(&mut headers, b"Content-Type: text/plain");
        if !tran_cs.mime.is_empty() {
            let line = format!("; charset={}", tran_cs.mime);
            headers.extend_from_slice(line.as_bytes());
        }
    }
    if !suppress_cte {
        let name = if body_enc.mime.is_empty() {
            "7bit"
        } else {
            body_enc.mime
        };
        push(
            &mut headers,
            format!("Content-Transfer-Encoding: {name}").as_bytes(),
        );
    }

    let mut call = CallArgs::from([
        Zval::Str(ZStr::from(to)),
        Zval::Str(ZStr::from(subject)),
        Zval::Str(ZStr::from(message)),
        Zval::Str(ZStr::from(headers)),
    ]);
    if has_arg(a, 4) {
        let extra = arg(a, 4);
        let mut v = call.to_values();
        v.push(extra);
        return super::mail::mail_call(vm, &mut CallArgs::from(v));
    }
    super::mail::mail_call(vm, &mut call)
}

/// `mbfl_language`'s mail parameters: `(transfer charset, header encoding,
/// body encoding)`.
#[cfg(not(target_os = "wasi"))]
fn mail_language_encodings(vm: &Vm) -> (Enc, Enc, Enc) {
    let lang = vm
        .ini
        .get(b"mbstring.language".as_slice())
        .map(|v| v.as_bytes().to_ascii_lowercase())
        .unwrap_or_default();
    let (cs, head, body): (&[u8], &[u8], &[u8]) = match lang.as_slice() {
        b"japanese" | b"ja" => (b"ISO-2022-JP", b"BASE64", b"7bit"),
        b"korean" | b"ko" => (b"ISO-2022-KR", b"BASE64", b"7bit"),
        b"simplified chinese" | b"zh-cn" => (b"HZ", b"BASE64", b"7bit"),
        b"traditional chinese" | b"zh-tw" => (b"BIG-5", b"BASE64", b"8bit"),
        b"russian" | b"ru" => (b"KOI8-R", b"Quoted-Printable", b"8bit"),
        b"ukrainian" | b"ua" => (b"KOI8-U", b"Quoted-Printable", b"8bit"),
        b"armenian" | b"hy" => (b"ArmSCII-8", b"Quoted-Printable", b"8bit"),
        b"turkish" | b"tr" => (b"ISO-8859-9", b"Quoted-Printable", b"8bit"),
        b"english" | b"en" => (b"ISO-8859-1", b"Quoted-Printable", b"8bit"),
        b"german" | b"de" => (b"ISO-8859-15", b"Quoted-Printable", b"8bit"),
        _ => (b"UTF-8", b"BASE64", b"BASE64"),
    };
    let get = |n: &[u8]| lookup(n).unwrap_or_else(|| lookup(b"UTF-8").unwrap());
    (get(cs), get(head), get(body))
}

/// `_php_mbstr_parse_mail_headers`: lowercased field name to value.
#[cfg(not(target_os = "wasi"))]
fn parse_mail_headers(s: &[u8]) -> Vec<(Vec<u8>, Vec<u8>)> {
    let mut out = Vec::new();
    for line in s.split(|&c| c == b'\n') {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if line.is_empty() {
            continue;
        }
        match line.iter().position(|&c| c == b':') {
            Some(i) => {
                let name = line[..i].trim_ascii().to_ascii_lowercase();
                let val = line[i + 1..].trim_ascii().to_vec();
                out.push((name, val));
            }
            // a folded continuation line belongs to the previous value
            None => {
                if let Some(last) = out.last_mut() {
                    last.1.push(b' ');
                    last.1.extend_from_slice(line.trim_ascii());
                }
            }
        }
    }
    out
}

#[cfg(not(target_os = "wasi"))]
fn find_header<'a>(fields: &'a [(Vec<u8>, Vec<u8>)], name: &[u8]) -> Option<&'a [u8]> {
    fields
        .iter()
        .find(|(n, _)| n.as_slice() == name)
        .map(|(_, v)| v.as_slice())
}

/// `_php_mb_encoding_handler_ex` for `PARSE_STRING`.
fn mb_parse_str(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let input = bytes_arg(vm, a, 0);
    let output = a.get(1);
    let Some(Zval::Ref(r)) = output.as_deref() else {
        return Zval::Null;
    };
    let mut arr = ZArray::new();
    let detected = parse_str_encoding(vm, &input, &mut arr);
    *r.borrow_mut() = Zval::Arr(ArrayHandle::new(arr));
    vm.ext.mb_http_input_identify = detected;
    Zval::Bool(detected.is_some())
}

fn parse_str_encoding(vm: &mut Vm, input: &[u8], target: &mut ZArray) -> Option<Enc> {
    if input.is_empty() {
        return None;
    }
    let sep = vm
        .ini
        .get(b"arg_separator.input".as_slice())
        .map(|v| v.to_vec())
        .unwrap_or_else(|| b"&".to_vec());
    let max_vars = vm
        .ini
        .get(b"max_input_vars".as_slice())
        .and_then(|v| std::str::from_utf8(v).ok()?.parse::<i64>().ok())
        .unwrap_or(1000);
    // `_php_mb_encoding_handler_ex` fecallocs name/value pointer lists
    // before the max_input_vars check. `num` is `(separators + 1) * 2`.
    let mut slots = 1usize;
    for &c in input {
        if sep.contains(&c) {
            slots += 1;
        }
    }
    slots = slots.saturating_mul(2);
    if crate::mem::demand_raw(slots.saturating_mul(std::mem::size_of::<*const u8>())) {
        return None;
    }
    let mut pairs: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
    for pair in input.split(|&c| sep.contains(&c)) {
        if pair.is_empty() {
            continue;
        }
        let (name, value) = match pair.iter().position(|&c| c == b'=') {
            Some(e) => (
                super::string::url_decode(&pair[..e], true),
                super::string::url_decode(&pair[e + 1..], true),
            ),
            None => (super::string::url_decode(pair, true), Vec::new()),
        };
        pairs.push((name, value));
    }
    if pairs.len() as i64 > max_vars {
        let m = format!(
            "Input variables exceeded {max_vars}. To increase the limit change \
             max_input_vars in php.ini."
        );
        let f = vm.current_function_name();
        vm.warn(format!("{f}(): {m}"));
        return None;
    }
    // `pass` converts nothing but is still "detected"
    let list = mb_http_input_list(vm);
    let from = match list.len() {
        0 => None,
        1 => lookup(list[0].as_bytes()),
        _ => {
            let encs: Vec<Enc> = list.iter().filter_map(|n| lookup(n.as_bytes())).collect();
            let mut strs: Vec<&[u8]> = Vec::with_capacity(pairs.len() * 2);
            for (n, v) in &pairs {
                strs.push(n);
                strs.push(v);
            }
            let strict = ini_on(vm, b"mbstring.strict_detection");
            match guess_many(&strs, &encs, strict, false) {
                Some(e) => Some(e),
                None => {
                    let f = vm.current_function_name();
                    vm.warn(format!("{f}(): Unable to detect encoding"));
                    None
                }
            }
        }
    };
    for (name, value) in pairs {
        // mb_fast_convert also validates when both sides name one encoding
        let (name, value) = match from {
            Some(f) => (
                convert(vm, f, current(vm), &name),
                convert(vm, f, current(vm), &value),
            ),
            None => (name, value),
        };
        super::string::register_variable(target, &name, &Zval::Str(ZStr::new(value)), 0);
    }
    from
}

fn mb_http_input(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    // no argument: the encoding mb_parse_str() last detected
    let input = a.first();
    let Some(Zval::Str(s)) = input.as_deref() else {
        return match vm.ext.mb_http_input_identify {
            Some(e) => Zval::Str(ZStr::from(e.name)),
            None => Zval::Bool(false),
        };
    };
    if s.len() != 1 || !b"GgPpCcSsIiLl".contains(&s.as_bytes()[0]) {
        vm.value_error(
            "mb_http_input(): Argument #1 ($type) must be one of \"G\", \"P\", \"C\", \"S\", \"I\", or \"L\"",
        );
        return Zval::Null;
    }
    match s.as_bytes()[0] {
        // only mb_parse_str() records a detection: it is the string form
        b'S' | b's' => match vm.ext.mb_http_input_identify {
            Some(e) => Zval::Str(ZStr::from(e.name)),
            None => Zval::Bool(false),
        },
        b'G' | b'g' | b'P' | b'p' | b'C' | b'c' => Zval::Bool(false),
        b'I' | b'i' => Zval::arr(ZArray::from_list(
            mb_http_input_list(vm).into_iter().map(Zval::Str).collect(),
        )),
        // 'L': the list as a comma-separated string, false when unset
        _ => {
            let list = mb_http_input_list(vm);
            if list.is_empty() {
                return Zval::Bool(false);
            }
            let mut out = Vec::new();
            for (i, n) in list.iter().enumerate() {
                if i > 0 {
                    out.push(b',');
                }
                out.extend_from_slice(n.as_bytes());
            }
            Zval::Str(ZStr::new(out))
        }
    }
}

/// `MBSTRG(http_input_list)`: the encodings mbstring.http_input holds, else
/// the one `php_get_input_encoding()` names. An unknown name leaves it empty
/// (`_php_mb_ini_mbstring_http_input_set` fails and the list stays unset).
pub(crate) fn mb_http_input_list(vm: &Vm) -> Vec<ZStr> {
    if let Some(list) = &vm.ext.mb_http_input {
        return list.clone();
    }
    match encoding_or_pass(input_encoding_name(vm)) {
        Some(Some(name)) => vec![name],
        // `pass` is only listed when mbstring.http_input named it itself
        _ => Vec::new(),
    }
}

/// `_php_mb_ini_mbstring_http_input_set(php_get_input_encoding())`, run at
/// startup: an unknown name warns.
pub(crate) fn startup_http_input(vm: &mut Vm) {
    // the list handler trims spaces around each entry
    let name = cstr(input_encoding_name(vm)).trim_ascii();
    if encoding_or_pass(name).is_none() {
        vm.error_at(
            crate::vm::E::WARNING,
            &format!(
                "PHP Startup: INI setting contains invalid encoding \"{}\"",
                String::from_utf8_lossy(name)
            ),
            ZStr::from("Unknown"),
            0,
        );
    }
}

/// `php_get_input_encoding`: input_encoding, then default_charset, then UTF-8.
pub(crate) fn input_encoding_name<'a>(vm: &'a Vm<'_>) -> &'a [u8] {
    for k in [b"input_encoding".as_slice(), b"default_charset"] {
        if let Some(v) = vm.ini.get(k).filter(|v| !v.is_empty()) {
            return v.as_bytes();
        }
    }
    b"UTF-8"
}

/// `mbstring_internal_encoding_changed_hook`: a core encoding directive
/// changed, so re-derive the mbstring side from it — an unknown name warns
/// (internal encoding) or reports an invalid list (input encoding).
pub(crate) fn encoding_changed(vm: &mut Vm, startup: bool) {
    // MBSTRG(internal_encoding_set) / (http_input_set) are only set by the
    // deprecated mbstring.* directives, which take precedence
    if !vm
        .ini
        .contains_key(b"mbstring.internal_encoding".as_slice())
    {
        let name = internal_encoding_name(vm).to_vec();
        if !name.is_empty() {
            set_internal_encoding(vm, &name, startup);
        }
    }
    if !vm.ini.contains_key(b"mbstring.http_input".as_slice()) {
        let name = input_encoding_name(vm).to_vec();
        if !name.is_empty() && lookup(&name).is_none() {
            ini_encoding_list(vm, &name, startup);
        }
    }
}

/// `_php_mb_ini_mbstring_internal_encoding_set`: an unknown name falls back
/// to UTF-8 with a warning.
pub(crate) fn set_internal_encoding(vm: &mut Vm, name: &[u8], startup: bool) {
    match lookup(name) {
        Some(e) => vm.ext.mb_internal = Some(e),
        None => {
            let msg = format!(
                "Unknown encoding \"{}\" in ini setting",
                String::from_utf8_lossy(cstr(name))
            );
            if startup {
                vm.error_at(
                    crate::vm::E::WARNING,
                    &format!("PHP Startup: {msg}"),
                    ZStr::from("Unknown"),
                    0,
                );
            } else {
                vm.warn(format!("{}(): {msg}", vm.current_function_name()));
            }
            vm.ext.mb_internal = Some(utf8());
        }
    }
}

/// `php_get_internal_encoding` by name: internal_encoding, default_charset,
/// then UTF-8.
pub(crate) fn internal_encoding_name<'a>(vm: &'a Vm<'_>) -> &'a [u8] {
    for k in [b"internal_encoding".as_slice(), b"default_charset"] {
        if let Some(v) = vm.ini.get(k).filter(|v| !v.is_empty()) {
            return v.as_bytes();
        }
    }
    b"UTF-8"
}

fn mb_list_encodings(_vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    Zval::arr(ZArray::from_list(
        mb_tables::ENCODINGS
            .iter()
            .map(|e| Zval::Str(ZStr::from(e.name)))
            .collect(),
    ))
}

fn mb_encoding_aliases(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let name = bytes_arg(vm, a, 0);
    let Some(e) = lookup(&name) else {
        vm.value_error(format!(
            "mb_encoding_aliases(): Argument #1 ($encoding) must be a valid encoding, \"{}\" given",
            String::from_utf8_lossy(&name)
        ));
        return Zval::Bool(false);
    };
    deprecate_codec(vm, e);
    Zval::arr(ZArray::from_list(
        e.aliases
            .iter()
            .map(|a| Zval::Str(ZStr::from(*a)))
            .collect(),
    ))
}

fn mb_preferred_mime_name(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let name = bytes_arg(vm, a, 0);
    match lookup(&name) {
        Some(e) => {
            deprecate_codec(vm, e);
            if e.mime.is_empty() {
                vm.warn(format!(
                    "mb_preferred_mime_name(): No MIME preferred name corresponding to \"{}\"",
                    String::from_utf8_lossy(&name)
                ));
                Zval::Bool(false)
            } else {
                Zval::Str(ZStr::from(e.mime))
            }
        }
        None => {
            vm.value_error(format!(
                "mb_preferred_mime_name(): Argument #1 ($encoding) must be a valid encoding, \"{}\" given",
                String::from_utf8_lossy(&name)
            ));
            Zval::Bool(false)
        }
    }
}

fn mb_detect_order(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    match a.first() {
        Some(v) if !matches!(&*v, Zval::Null) => {
            let Some(list) = parse_encoding_list(vm, &v, 1, "encoding") else {
                return Zval::Bool(false);
            };
            if list.is_empty() {
                vm.value_error(
                    "mb_detect_order(): Argument #1 ($encoding) must specify at least one encoding",
                );
                return Zval::Bool(false);
            }
            vm.ext.mb_detect_order = Some(list);
            Zval::Bool(true)
        }
        _ => Zval::arr(ZArray::from_list(
            detect_order(vm)
                .iter()
                .map(|e| Zval::Str(ZStr::from(e.name)))
                .collect(),
        )),
    }
}

fn mb_strlen(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let st = a
        .string_value(0)
        .unwrap_or_else(|| ZStr::new(bytes_arg(vm, a, 0)));
    let Some(e) = enc_arg(vm, a, 1, 2) else {
        return Zval::Long(0);
    };
    let len = if e.kind == Kind::Utf8 {
        utf8_strlen(&st)
    } else {
        strlen_of(e, &st)
    };
    Zval::Long(len as i64)
}

/// A PHP UTF-8 flag can also cover mbstring output containing surrogates.
/// Count non-continuation bytes without constructing an unchecked Rust str.
fn utf8_strlen(st: &ZStr) -> usize {
    if !st.known_utf8() {
        if st.is_ascii() {
            return st.len();
        }
        // Share validation with subsequent checks on this byte owner.
        if !st.check_utf8() {
            return malformed_utf8_len(st);
        }
    }
    // Each byte beginning with 10 contributes one set bit at its
    // high position. No carries cross byte boundaries.
    let (words, tail) = st.as_bytes().as_chunks::<8>();
    let continuations = words
        .iter()
        .map(|word| {
            let bits = u64::from_ne_bytes(*word);
            (bits & !(bits << 1) & 0x8080_8080_8080_8080).count_ones() as usize
        })
        .sum::<usize>();
    st.len() - continuations - tail.iter().filter(|&&b| (b as i8) < -64).count()
}

// Like mb_utf8_to_wchar, each invalid chunk consumes the longest valid
// prefix of an incomplete sequence, or one invalid lead.
fn malformed_utf8_len(st: &[u8]) -> usize {
    st.utf8_chunks()
        .map(|chunk| chunk.valid().chars().count() + usize::from(!chunk.invalid().is_empty()))
        .sum()
}

fn utf8_byte_slice_len(st: &[u8]) -> usize {
    if st.is_ascii() {
        return st.len();
    }
    match std::str::from_utf8(st) {
        Ok(text) => text.chars().count(),
        Err(_) => malformed_utf8_len(st),
    }
}

/// `mb_get_strlen`: fixed-width encodings just divide the byte length.
fn strlen_of(e: Enc, st: &[u8]) -> usize {
    if e.kind == Kind::Utf8 {
        return utf8_byte_slice_len(st);
    }
    match fixed_width(e) {
        Some(w) => st.len() / w,
        None => units(e, st).len(),
    }
}

fn mb_substr(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let st = a
        .string_value(0)
        .unwrap_or_else(|| ZStr::new(bytes_arg(vm, a, 0)));
    let Some(e) = enc_arg(vm, a, 3, 4) else {
        return Zval::Str(ZStr::empty());
    };
    let start = to_long(&arg(a, 1));
    if start == i64::MIN {
        vm.value_error("mb_substr(): Argument #2 ($start) must be between -9223372036854775807 and 9223372036854775807");
        return Zval::Str(ZStr::empty());
    }
    let length = match a.get(2).map(|v| v.deref()) {
        None | Some(Zval::Null) => None,
        Some(v) => {
            let l = to_long(&v);
            if l == i64::MIN {
                vm.value_error("mb_substr(): Argument #3 ($length) must be between -9223372036854775807 and 9223372036854775807");
                return Zval::Str(ZStr::empty());
            }
            Some(l)
        }
    };
    if e.kind == Kind::Utf8
        && let Ok(text) = std::str::from_utf8(&st)
    {
        // Negative offsets can start at the end without counting the
        // entire string or constructing a table of character positions.
        let tail = &text[utf8_offset(text, start)..];
        let end = length.map_or(tail.len(), |len| utf8_offset(tail, len));
        return Zval::Str(ZStr::from_slice(&tail.as_bytes()[..end]));
    }
    // MBFL_SUBSTR_UNTIL_END: the length when none is given
    let until_end = usize::MAX;
    let mblen = if start < 0 || length.is_some_and(|l| l < 0) {
        strlen_of(e, &st)
    } else {
        0
    };
    let real_from = if start >= 0 {
        start as usize
    } else if (-start as u64) < mblen as u64 {
        mblen - (-start) as usize
    } else {
        0
    };
    let real_len = match length {
        None => until_end,
        Some(l) if l >= 0 => l as usize,
        Some(l) => {
            let back = (-l) as usize;
            if real_from < mblen && back < mblen - real_from {
                mblen - real_from - back
            } else {
                0
            }
        }
    };
    Zval::Str(ZStr::new(get_substr(e, &st, real_from, real_len, mode(vm))))
}

fn utf8_offset(text: &str, offset: i64) -> usize {
    let n = usize::try_from(offset.unsigned_abs()).unwrap_or(usize::MAX);
    if offset < 0 {
        if n > text.len() {
            return 0;
        }
        text.char_indices().nth_back(n - 1).map_or(0, |(i, _)| i)
    } else if n >= text.len() {
        text.len()
    } else {
        text.char_indices().nth(n).map_or(text.len(), |(i, _)| i)
    }
}

/// `mb_get_substr`: fixed-width encodings are sliced on raw bytes, the rest
/// are decoded and re-encoded.
fn get_substr(e: Enc, st: &[u8], from: usize, len: usize, m: Mode) -> Vec<u8> {
    if len == 0 || (from >= st.len() && e.name != "SJIS-mac") {
        return Vec::new();
    }
    if let Some(w) = fixed_width(e) {
        let mut from = from * w;
        let mut len = len.saturating_mul(w);
        if from >= st.len() {
            return Vec::new();
        }
        from = from.min(st.len());
        len = len.min(st.len() - from);
        return st[from..from + len].to_vec();
    }
    let u = units(e, st);
    if from >= u.len() {
        return Vec::new();
    }
    let end = u.len().min(from.saturating_add(len));
    encode(e, &u[from..end], m)
}

/// `MBFL_ENCTYPE_SBCS`/`WCS2`/`WCS4`: the bytes per codepoint, if fixed.
fn fixed_width(e: Enc) -> Option<usize> {
    match e.kind {
        Kind::Utf32 | Kind::Utf32Be | Kind::Utf32Le | Kind::Ucs4 | Kind::Ucs4Be | Kind::Ucs4Le => {
            Some(4)
        }
        // UTF-16 also permits surrogate pairs and needs the decoder.
        Kind::Ucs2 | Kind::Ucs2Be | Kind::Ucs2Le => Some(2),
        _ => None,
    }
}

/// Raw byte slice ending on a character boundary: `mb_cut_utf8`.
fn cut_utf8(st: &[u8], from: usize, len: usize) -> Vec<u8> {
    let mut start = from;
    while start > 0 && start < st.len() && (0x80..0xC0).contains(&st[start]) {
        start -= 1;
    }
    if start + len >= st.len() {
        return st[start..].to_vec();
    }
    let mut end = start + len;
    while end > start && (0x80..0xC0).contains(&st[end]) {
        end -= 1;
    }
    st[start..end].to_vec()
}

/// `mb_cut_utf16be`/`le`: don't split a surrogate pair at either end.
fn cut_utf16(st: &[u8], from: usize, len: usize, le: bool) -> Vec<u8> {
    let total = st.len();
    let len = len.min(total - from.min(total)) & !1;
    let from = from & !1;
    if len < 2 || total - from < 2 {
        return Vec::new();
    }
    let mut start = from;
    let unit = |i: usize| -> u32 {
        if le {
            (st[i + 1] as u32) << 8 | st[i] as u32
        } else {
            (st[i] as u32) << 8 | st[i + 1] as u32
        }
    };
    if from > 0
        && (0xDC00..=0xDFFF).contains(&unit(start))
        && (0xD800..=0xDBFF).contains(&unit(start - 2))
    {
        start -= 2;
    }
    let mut end = (from + len).min(total);
    if (0xD800..=0xDBFF).contains(&unit(end - 2)) {
        end -= 2;
    }
    st[start..end].to_vec()
}

/// `step_through_gb18030_str`, and `mb_cut_gb18030`.
fn cut_gb18030(st: &[u8], from: usize, len: usize) -> Vec<u8> {
    fn step(p: &[u8], mut i: usize, limit: usize) -> usize {
        while i < limit {
            let c = p[i];
            if c < 0x81 || c == 0xFF {
                i += 1;
            } else {
                if limit - i == 1 {
                    break;
                }
                let w = if (0x30..=0x39).contains(&p[i + 1]) {
                    4
                } else {
                    2
                };
                if limit - i < w {
                    break;
                }
                i += w;
            }
        }
        i
    }
    let start = step(st, 0, from);
    let mut len = len;
    if from + len > st.len() {
        len = st.len() - from;
    }
    let end = if start + len >= st.len() {
        st.len()
    } else {
        step(st, start, start + len)
    };
    st[start..end].to_vec()
}

// ------------------------------------------ mbfl_strcut's streaming filters
//
// `mbfl_strcut` drives the legacy per-byte conversion filters rather than the
// `to_wchar`/`from_wchar` pair, and the two disagree on unmappable characters:
// the ISO-2022-JP encoder drops them silently and errors surface mid-stream.
// It chains one decoding filter into one encoding filter, so a backup covers
// both filters plus the output position.

/// the two filters `mbfl_strcut` chains, minus the output device
#[derive(Clone)]
struct Filt {
    /// the byte decoder's `status` and `cache`
    dst: u32,
    dcache: u32,
    /// the codepoint encoder's `status` and `cache`
    est: u32,
    ecache: u32,
    /// the codepoint encoder's `illegal_mode` and `illegal_substchar`
    mode: Mode,
    subst: u32,
}

struct Scut {
    kind: Kind,
    f: Filt,
    out: Vec<u8>,
}

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
const B64_IMAP: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+,";

impl Scut {
    fn new(kind: Kind) -> Scut {
        Scut {
            kind,
            f: Filt {
                dst: 0,
                dcache: 0,
                est: 0,
                ecache: 0,
                mode: Mode::Char(63),
                subst: 63,
            },
            out: Vec::new(),
        }
    }

    /// one byte through the decoding filter; `to_enc` also drains its
    /// codepoints into the encoding filter
    fn dec_feed(&mut self, b: u8, to_enc: bool) {
        let mut cps = [0u32; 8];
        let n = dec_step(self.kind, &mut self.f, b as u32, &mut cps);
        if to_enc {
            for &cp in cps.iter().take(n) {
                self.enc_step(cp);
            }
        }
    }

    /// `encoder->filter_flush`, which chains into the encoding filter's flush
    fn flush(&mut self) {
        self.dec_flush();
        self.enc_flush();
    }

    /// every decoding filter but UTF-7 reports a truncated sequence
    fn dec_flush(&mut self) {
        match self.kind {
            Kind::Utf7 => {
                if self.f.dcache != 0 {
                    self.f.dcache = 0;
                    self.enc_step(BAD);
                }
            }
            Kind::Utf7Imap => {
                if self.f.dst != 0 {
                    self.f.dst = 0;
                    self.enc_step(BAD);
                }
            }
            _ => {
                if self.f.dst & 0xF != 0 {
                    self.enc_step(BAD);
                }
                self.f.dst = 0;
            }
        }
    }

    fn esc3(&mut self, a: u8, b: u8) {
        self.out.extend_from_slice(&[0x1b, a, b]);
    }

    fn esc4(&mut self, a: u8, b: u8, c: u8) {
        self.out.extend_from_slice(&[0x1b, a, b, c]);
    }

    fn enc_flush(&mut self) {
        match self.kind {
            Kind::Iso2022JpKddi => {
                if self.f.est & 0xFF00 != 0 {
                    self.esc3(b'(', b'B');
                }
                let c = self.f.ecache;
                if self.f.est & 0xFF == 1
                    && (c == b'#' as u32 || (b'0' as u32..=b'9' as u32).contains(&c))
                {
                    self.out.push(c as u8);
                }
                self.f.est = 0;
                self.f.ecache = 0;
            }
            Kind::Iso2022Jp2004 => {
                let k = self.f.ecache as usize;
                self.f.ecache = 0;
                if (self.f.est & 0xf) == 1 && k < mb_tables::JISX0213_U2_FB_TBL.len() {
                    let s = mb_tables::JISX0213_U2_FB_TBL[k] as u32;
                    if self.f.est & 0xff00 != 0x200 {
                        self.esc4(b'$', b'(', b'Q');
                    }
                    self.f.est = 0x200;
                    self.out.push(((s >> 8) & 0x7f) as u8);
                    self.out.push((s & 0x7f) as u8);
                }
                if self.f.est & 0xff00 != 0 {
                    self.esc3(b'(', b'B');
                }
                self.f.est = 0;
            }
            Kind::Cp50220 => {
                if self.f.ecache != 0 {
                    let (s, _) = han2zen(self.f.ecache, 0);
                    self.enc_cp50221(s);
                    self.f.ecache = 0;
                }
                self.any_jis_flush();
            }
            Kind::Cp50222 => {
                if self.f.est & 0xff00 == 0x500 {
                    self.out.push(0x0f);
                } else if self.f.est & 0xff00 != 0 {
                    self.esc3(b'(', b'B');
                }
                self.f.est = 0;
            }
            Kind::Iso2022Kr => {
                if self.f.est & 0xF != 0 {
                    self.out.push(0xFF);
                }
                if self.f.est & 0x10 != 0 {
                    self.out.push(0x0f);
                }
                self.f.est = 0;
                self.f.ecache = 0;
            }
            Kind::Utf7 | Kind::Utf7Imap => {
                let b64 = if self.kind == Kind::Utf7Imap {
                    B64_IMAP
                } else {
                    B64
                };
                let s = self.f.ecache;
                let st = self.f.est;
                self.f.est = 0;
                self.f.ecache = 0;
                match st {
                    1 => {
                        self.out.push(b64[((s >> 10) & 0x3f) as usize]);
                        self.out.push(b64[((s >> 4) & 0x3f) as usize]);
                        self.out.push(b64[((s << 2) & 0x3c) as usize]);
                        self.out.push(b'-');
                    }
                    2 => {
                        self.out.push(b64[((s >> 14) & 0x3f) as usize]);
                        self.out.push(b64[((s >> 8) & 0x3f) as usize]);
                        self.out.push(b64[((s >> 2) & 0x3f) as usize]);
                        self.out.push(b64[((s << 4) & 0x30) as usize]);
                        self.out.push(b'-');
                    }
                    3 => {
                        self.out.push(b64[((s >> 12) & 0x3f) as usize]);
                        self.out.push(b64[((s >> 6) & 0x3f) as usize]);
                        self.out.push(b64[(s & 0x3f) as usize]);
                        self.out.push(b'-');
                    }
                    _ => {}
                }
            }
            _ => self.any_jis_flush(),
        }
    }

    fn any_jis_flush(&mut self) {
        if self.f.est & 0xff00 != 0 {
            self.esc3(b'(', b'B');
        }
        self.f.est = 0;
    }

    /// `mbfl_filt_conv_illegal_output`
    fn enc_illegal(&mut self, c: u32) {
        let mode = self.f.mode;
        let subst = self.f.subst;
        if matches!(mode, Mode::Char(s) if s != 63) {
            self.f.subst = 63;
        } else {
            self.f.mode = Mode::None;
        }
        let digits = |this: &mut Scut, head: &[u8], tail: &[u8]| {
            let mut v: Vec<u32> = head.iter().map(|&b| b as u32).collect();
            push_hex(&mut v, c);
            v.extend(tail.iter().map(|&b| b as u32));
            for d in v {
                this.enc_retry(d);
            }
        };
        match mode {
            Mode::None => {}
            Mode::Char(_) => self.enc_retry(subst),
            Mode::Long(_) if c == BAD => self.enc_retry(subst),
            Mode::Long(_) => digits(self, b"U+", b""),
            Mode::Entity(_) if c == BAD => self.enc_retry(subst),
            Mode::Entity(_) => digits(self, b"&#x", b";"),
        }
        self.f.mode = mode;
        self.f.subst = subst;
    }

    /// the illegal character fed back through the filter function
    fn enc_retry(&mut self, c: u32) {
        if self.kind == Kind::Cp50220 {
            self.enc_cp50221(c);
        } else {
            self.enc_step(c);
        }
    }

    fn enc_step(&mut self, c: u32) {
        match self.kind {
            Kind::Jis => self.enc_jis(c),
            Kind::Iso2022Jp => self.enc_2022jp(c),
            Kind::Iso2022JpMs => self.enc_jpms(c),
            Kind::Iso2022JpKddi => self.enc_kddi(c),
            Kind::Iso2022Jp2004 => self.enc_2004(c),
            Kind::Cp50220 => self.enc_cp50220(c),
            Kind::Cp50221 => self.enc_cp50221(c),
            Kind::Cp50222 => self.enc_cp50222(c),
            Kind::Iso2022Kr => self.enc_kr(c),
            Kind::Utf7 => self.enc_utf7(c, false),
            Kind::Utf7Imap => self.enc_utf7(c, true),
            _ => {}
        }
    }

    /// `mbfl_filt_conv_wchar_jis`
    fn enc_jis(&mut self, c: u32) {
        let mut s = if (0x2000..0x2000 + 4352).contains(&c) {
            0
        } else {
            ucs_jis(c)
        } as i64;
        if s == 0 && c == 0x203E {
            s = 0x1007E;
        }
        if s == 0 && (0x2000..0x2000 + 4352).contains(&c) {
            s = mb_tables::UCS_A2_JIS[(c - 0x2000) as usize] as i64;
        }
        if s <= 0 {
            s = match c {
                0xA5 => 0x1005C,
                0xFF3C => 0x2140,
                0x2225 => 0x2142,
                0xFF0D => 0x215D,
                0xFFE0 => 0x2171,
                0xFFE1 => 0x2172,
                0xFFE2 => 0x224C,
                _ => 0,
            };
            if c == 0 {
                s = 0;
            } else if s <= 0 {
                s = -1;
            }
        }
        if s < 0 {
            self.enc_illegal(c);
            return;
        }
        let s = s as u32;
        if s < 0x80 {
            if self.f.est & 0xff00 != 0 {
                self.esc3(b'(', b'B');
            }
            self.f.est = 0;
            self.out.push(s as u8);
        } else if s < 0x8080 {
            if self.f.est & 0xff00 != 0x200 {
                self.esc3(b'$', b'B');
            }
            self.f.est = 0x200;
            self.out.push(((s >> 8) & 0x7F) as u8);
            self.out.push((s & 0x7F) as u8);
        } else if s < 0x10000 {
            if self.f.est & 0xff00 != 0x300 {
                self.esc4(b'$', b'(', b'D');
            }
            self.f.est = 0x300;
            self.out.push(((s >> 8) & 0x7F) as u8);
            self.out.push((s & 0x7F) as u8);
        } else {
            if self.f.est & 0xff00 != 0x400 {
                self.esc3(b'(', b'J');
            }
            self.f.est = 0x400;
            self.out.push((s & 0x7F) as u8);
        }
    }

    /// `mbfl_filt_conv_wchar_2022jp`: an unmappable codepoint is dropped
    /// without any error marker
    fn enc_2022jp(&mut self, c: u32) {
        let mut s = ucs_jis(c) as i64;
        if s <= 0 {
            s = match c {
                0xA5 => 0x1005C,
                0xFF3C => 0x2140,
                0x2225 => 0x2142,
                0xFF0D => 0x215D,
                0xFFE0 => 0x2171,
                0xFFE1 => 0x2172,
                0xFFE2 => 0x224C,
                _ => 0,
            };
            if c == 0 {
                s = 0;
            } else if s <= 0 {
                s = -1;
            }
        } else if (0x80..0x2121).contains(&s) || s > 0x8080 {
            s = -1;
        }
        if s < 0 {
            return;
        }
        let s = s as u32;
        if s < 0x80 {
            if self.f.est & 0xff00 != 0 {
                self.esc3(b'(', b'B');
            }
            self.f.est = 0;
            self.out.push(s as u8);
        } else if s < 0x10000 {
            if self.f.est & 0xff00 != 0x200 {
                self.esc3(b'$', b'B');
            }
            self.f.est = 0x200;
            self.out.push(((s >> 8) & 0x7F) as u8);
            self.out.push((s & 0x7F) as u8);
        } else {
            if self.f.est & 0xff00 != 0x400 {
                self.esc3(b'(', b'J');
            }
            self.f.est = 0x400;
            self.out.push((s & 0x7F) as u8);
        }
    }

    /// `mbfl_filt_conv_wchar_2022jpms`
    fn enc_jpms(&mut self, c: u32) {
        let mut s1 = ucs_jis(c) as i64;
        if s1 == 0 && (0xE000..0xE000 + 20 * 94).contains(&c) {
            let s = c - 0xE000;
            s1 = ((((s / 94) + 0x7f) << 8) | ((s % 94) + 0x21)) as i64;
        }
        if s1 <= 0 {
            s1 = match c {
                0xA5 => 0x216F,
                0xFF3C => 0x2140,
                0x2225 => 0x2142,
                0xFF0D => 0x215D,
                0xFFE0 => 0x2171,
                0xFFE1 => 0x2172,
                0xFFE2 => 0x224C,
                _ => 0,
            };
        }
        if s1 <= 0 || s1 >= 0xA1A1 {
            s1 = -1;
            if let Some(k) = cp932ext1_index(c) {
                s1 = ((((k / 94) + 0x2D) << 8) + (k % 94) + 0x21) as i64;
            }
            if s1 <= 0
                && let Some(k) = mb_tables::CP932EXT3.iter().position(|&x| x as u32 == c)
            {
                s1 = cp932ext3_jis(k as i32) as i64;
            }
            if c == 0 {
                s1 = 0;
            }
        }
        if s1 < 0 {
            self.enc_illegal(c);
            return;
        }
        let s1 = s1 as u32;
        if s1 < 0x80 {
            if self.f.est & 0xFF00 != 0 {
                self.esc3(b'(', b'B');
            }
            self.out.push(s1 as u8);
            self.f.est = 0;
        } else if s1 > 0xA0 && s1 < 0xE0 {
            if self.f.est & 0xFF00 != 0x100 {
                self.esc3(b'(', b'I');
            }
            self.f.est = 0x100;
            self.out.push((s1 & 0x7F) as u8);
        } else if s1 < 0x7E7F {
            if self.f.est & 0xFF00 != 0x200 {
                self.esc3(b'$', b'B');
            }
            self.f.est = 0x200;
            self.out.push(((s1 >> 8) & 0xFF) as u8);
            self.out.push((s1 & 0x7F) as u8);
        } else if s1 < 0x927F {
            if self.f.est & 0xFF00 != 0x800 {
                self.esc4(b'$', b'(', b'?');
            }
            self.f.est = 0x800;
            self.out.push((((s1 >> 8) - 0x5E) & 0x7F) as u8);
            self.out.push((s1 & 0x7F) as u8);
        }
    }

    /// `mbfilter_unicode2sjis_emoji_kddi`: true when `c` was a KDDI emoji code
    fn unicode2sjis_kddi(&mut self, c: u32, s1: &mut i64) -> bool {
        if self.f.est & 0xf == 1 {
            let c1 = self.f.ecache;
            self.f.ecache = 0;
            self.f.est &= !0xFF;
            if c == 0x20E3 {
                *s1 = if c1 == b'#' as u32 {
                    0x25BC
                } else if c1 == b'0' as u32 {
                    0x2830
                } else {
                    0x27A6 + (c1 - b'1' as u32)
                } as i64;
                return true;
            }
            if self.f.est & 0xFF00 != 0 {
                self.esc3(b'(', b'B');
            }
            self.out.push(c1 as u8);
            self.f.est = 0;
        }
        if c == b'#' as u32 || (b'0' as u32..=b'9' as u32).contains(&c) {
            self.f.est |= 1;
            self.f.ecache = c;
            return false;
        }
        if c == 0xA9 {
            *s1 = 0x27DC;
            return true;
        }
        if c == 0xAE {
            *s1 = 0x27DD;
            return true;
        }
        let hit = if (0x2002..=0x3299).contains(&c) {
            bisec2(c, mb_tables::EMOJI_UNI2CODE_KDDI2_KEY)
                .map(|k| mb_tables::EMOJI_UNI2CODE_KDDI2_CODE[k])
        } else if (0x1F004..=0x1F6C0).contains(&c) {
            bisec2(c - 0x10000, mb_tables::EMOJI_UNI2CODE_KDDI3_KEY)
                .map(|k| mb_tables::EMOJI_UNI2CODE_KDDI3_CODE[k])
        } else if (0xFE82D..=0xFEE4A).contains(&c) {
            bisec2(c - 0xF0000, mb_tables::EMOJI_UNI2CODE_KDDI5_KEY)
                .map(|k| mb_tables::EMOJI_UNI2CODE_KDDI5_CODE[k])
        } else {
            None
        };
        match hit {
            Some(v) => {
                *s1 = v as i64;
                true
            }
            None => false,
        }
    }

    /// `mbfl_filt_conv_wchar_2022jp_mobile`
    fn enc_kddi(&mut self, c: u32) {
        let mut s1 = ucs_jis(c) as i64;
        if s1 <= 0 {
            s1 = match c {
                0xA5 => 0x216F,
                0xFF3C => 0x2140,
                0x2225 => 0x2142,
                0xFF0D => 0x215D,
                0xFFE0 => 0x2171,
                0xFFE1 => 0x2172,
                0xFFE2 => 0x224C,
                _ => 0,
            };
        }
        if self.unicode2sjis_kddi(c, &mut s1) {
            s1 = kddi_code(s1 as u32) as i64;
        } else if self.f.est & 0xFF == 1 && self.f.ecache != 0 {
            // still waiting for the second half of a keypad emoji
            return;
        }
        if s1 <= 0 || s1 >= 0xA1A1 {
            s1 = -1;
            if let Some(k) = cp932ext1_index(c) {
                s1 = ((((k / 94) + 0x2D) << 8) + (k % 94) + 0x21) as i64;
            }
            if c == 0 {
                s1 = 0;
            }
        }
        if s1 < 0 {
            self.enc_illegal(c);
            return;
        }
        let s1 = s1 as u32;
        if s1 < 0x80 {
            if self.f.est & 0xFF00 != 0 {
                self.esc3(b'(', b'B');
            }
            self.out.push(s1 as u8);
            self.f.est = 0;
        } else if s1 > 0xA0 && s1 < 0xE0 {
            if self.f.est & 0xFF00 != 0x100 {
                self.esc3(b'(', b'I');
            }
            self.f.est = 0x100;
            self.out.push((s1 & 0x7F) as u8);
        } else if s1 < 0x7E7F {
            if self.f.est & 0xFF00 != 0x200 {
                self.esc3(b'$', b'B');
            }
            self.f.est = 0x200;
            self.out.push(((s1 >> 8) & 0xFF) as u8);
            self.out.push((s1 & 0x7F) as u8);
        }
    }

    /// `mbfl_filt_conv_wchar_jis2004`, ISO-2022-JP-2004 destination
    fn enc_2004(&mut self, c: u32) {
        loop {
            let mut s1: i64 = 0;
            if self.f.est & 0xf == 0
                && (c == 0xE6
                    || (0x254..=0x2E9).contains(&c)
                    || (0x304B..=0x3053).contains(&c)
                    || (0x30AB..=0x30C8).contains(&c)
                    || c == 0x31F7)
                && let Some(k) = u2_index(c)
            {
                self.f.est += 1;
                self.f.ecache = k as u32;
                return;
            }
            if self.f.est & 0xf == 1
                && (self.f.ecache as usize) <= mb_tables::JISX0213_U2_TBL.len() / 2
            {
                let mut k = self.f.ecache as usize;
                self.f.est &= !0xf;
                self.f.ecache = 0;
                let c1 = mb_tables::JISX0213_U2_TBL[2 * k] as u32;
                if matches!(c1, 0x254 | 0x28C | 0x259 | 0x25A) && c == 0x301 {
                    k += 1;
                }
                if c == mb_tables::JISX0213_U2_TBL[2 * k + 1] as u32 {
                    s1 = mb_tables::JISX0213_U2_KEY[k] as i64;
                } else {
                    let s = mb_tables::JISX0213_U2_FB_TBL[k] as u32;
                    if self.f.est != 0x200 {
                        self.esc4(b'$', b'(', b'Q');
                    }
                    self.f.est = 0x200;
                    self.out.push(((s >> 8) & 0xff) as u8);
                    self.out.push((s & 0xff) as u8);
                    continue;
                }
            }
            if s1 <= 0 {
                s1 = jis2004_s(c) as i64;
            }
            if s1 <= 0 {
                s1 = if c == 0 { 0 } else { -1 };
            }
            if s1 < 0 {
                self.enc_illegal(c);
            } else {
                let s1 = s1 as u32;
                if s1 < 0x80 {
                    if self.f.est & 0xff00 != 0 {
                        self.esc3(b'(', b'B');
                    }
                    self.f.est = 0;
                    self.out.push(s1 as u8);
                } else if s1 < 0x100 {
                    self.enc_illegal(c);
                } else if s1 < 0x7f00 {
                    if self.f.est & 0xff00 != 0x200 {
                        self.esc4(b'$', b'(', b'Q');
                    }
                    self.f.est = 0x200;
                    self.out.push(((s1 >> 8) & 0xff) as u8);
                    self.out.push((s1 & 0xff) as u8);
                } else {
                    let s2 = s1 & 0xff;
                    let k = (((s1 >> 8) & 0xff) - 0x7f) as usize;
                    let s1 = mb_tables::JISX0213_P2_OFS[k] as u32 + 0x21;
                    if self.f.est & 0xff00 != 0x300 {
                        self.esc4(b'$', b'(', b'P');
                    }
                    self.f.est = 0x300;
                    self.out.push(s1 as u8);
                    self.out.push(s2 as u8);
                }
            }
            return;
        }
    }

    /// `mbfl_filt_conv_wchar_cp50220`: halfwidth katakana are held back so a
    /// following sound mark can be merged
    fn enc_cp50220(&mut self, c: u32) {
        if self.f.ecache != 0 {
            let (s, consumed) = han2zen(self.f.ecache, c);
            self.f.ecache = if consumed { 0 } else { c };
            self.enc_cp50221(s);
            if c == 0 && !consumed {
                self.out.push(0);
            }
        } else if c == 0 {
            self.out.push(0);
        } else {
            self.f.ecache = c;
        }
    }

    /// `mbfl_filt_conv_wchar_cp50221`
    fn enc_cp50221(&mut self, c: u32) {
        let s = lookup_wchar(c);
        if s == 0 && c != 0 {
            self.enc_illegal(c);
            return;
        }
        if s < 0x80 {
            if self.f.est & 0xff00 != 0 {
                self.esc3(b'(', b'B');
                self.f.est = 0;
            }
            self.out.push(s as u8);
        } else if (0xA0..0xE0).contains(&s) {
            if self.f.est & 0xff00 != 0x500 {
                self.esc3(b'(', b'I');
                self.f.est = 0x500;
            }
            self.out.push((s - 0x80) as u8);
        } else if s <= 0x927E {
            if self.f.est & 0xff00 != 0x200 {
                self.esc3(b'$', b'B');
                self.f.est = 0x200;
            }
            self.out.push(((s >> 8) & 0xff) as u8);
            self.out.push((s & 0xff) as u8);
        } else if s < 0x10000 {
            self.enc_illegal(c);
        } else {
            if self.f.est & 0xff00 != 0x400 {
                self.esc3(b'(', b'J');
            }
            self.f.est = 0x400;
            self.out.push((s & 0x7f) as u8);
        }
    }

    /// `mbfl_filt_conv_wchar_cp50222`
    fn enc_cp50222(&mut self, c: u32) {
        let s = lookup_wchar(c);
        if s == 0 && c != 0 {
            self.enc_illegal(c);
            return;
        }
        if s < 0x80 {
            if self.f.est & 0xff00 == 0x500 {
                self.out.push(0x0f);
                self.f.est = 0;
            } else if self.f.est & 0xff00 != 0 {
                self.esc3(b'(', b'B');
                self.f.est = 0;
            }
            self.out.push(s as u8);
        } else if (0xA0..0xE0).contains(&s) {
            if self.f.est & 0xff00 != 0x500 {
                self.out.push(0x0e);
                self.f.est = 0x500;
            }
            self.out.push((s - 0x80) as u8);
        } else if s <= 0x927E {
            if self.f.est & 0xff00 == 0x500 {
                self.out.push(0x0f);
                self.f.est = 0;
            }
            if self.f.est & 0xff00 != 0x200 {
                self.esc3(b'$', b'B');
                self.f.est = 0x200;
            }
            self.out.push(((s >> 8) & 0xff) as u8);
            self.out.push((s & 0xff) as u8);
        } else if s < 0x10000 {
            self.enc_illegal(c);
        } else {
            if self.f.est & 0xff00 == 0x500 {
                self.out.push(0x0f);
                self.f.est = 0;
            }
            if self.f.est & 0xff00 != 0x400 {
                self.esc3(b'(', b'J');
            }
            self.f.est = 0x400;
            self.out.push((s & 0x7f) as u8);
        }
    }

    /// `mbfl_filt_conv_wchar_2022kr`
    fn enc_kr(&mut self, c: u32) {
        if self.f.est & 0x100 == 0 {
            self.out.extend_from_slice(b"\x1b$)C");
            self.f.est |= 0x100;
        }
        let mut s = lookup_uhc(c);
        let (c1, c2) = ((s >> 8) & 0xff, s & 0xff);
        if c1 < 0xa1 || c2 < 0xa1 {
            s = c;
        } else if s & 0x8000 != 0 {
            s -= 0x8080;
        }
        if s == 0 && c != 0 {
            self.enc_illegal(c);
            return;
        }
        if (0x80..0x2121).contains(&s) || s > 0x8080 {
            self.enc_illegal(c);
            return;
        }
        if s < 0x80 {
            if self.f.est & 0x10 != 0 {
                self.out.push(0x0f);
                self.f.est &= !0x10;
            }
            self.out.push(s as u8);
        } else {
            if self.f.est & 0x10 == 0 {
                self.out.push(0x0e);
                self.f.est |= 0x10;
            }
            self.out.push(((s >> 8) & 0xff) as u8);
            self.out.push((s & 0xff) as u8);
        }
    }

    /// `mbfl_filt_conv_wchar_utf7` / `_utf7imap`
    fn enc_utf7(&mut self, c: u32, imap: bool) {
        let mut n = 0;
        if imap {
            if c == b'&' as u32 {
                n = 1;
            } else if (0x20..=0x7e).contains(&c) || c == 0 {
                n = 2;
            }
        } else if c < 0x80 {
            let alnum = (b'A' as u32..=b'Z' as u32).contains(&c)
                || (b'a' as u32..=b'z' as u32).contains(&c)
                || (b'0' as u32..=b'9' as u32).contains(&c);
            if alnum || c == 0 || c == b'/' as u32 || c == b'-' as u32 {
                n = 1;
            } else if matches!(
                c,
                0x20 | 0x09 | 0x0d | 0x0a | 0x27 | 0x28 | 0x29 | 0x2c | 0x2e | 0x3a | 0x3f
            ) {
                n = 2;
            }
        }
        if (0x10000..0x110000).contains(&c) {
            self.enc_step(((c >> 10) - 0x40) | 0xd800);
            self.enc_step((c & 0x3ff) | 0xdc00);
            return;
        }
        if c >= 0x110000 {
            self.enc_illegal(c);
            return;
        }
        let b64 = if imap { B64_IMAP } else { B64 };
        let shift = if imap { b'&' } else { b'+' };
        let s = self.f.ecache;
        match self.f.est {
            0 => {
                if n != 0 {
                    self.out.push(c as u8);
                    if imap && n == 1 {
                        self.out.push(b'-');
                    }
                } else {
                    self.out.push(shift);
                    self.f.est = 1;
                    self.f.ecache = c;
                }
            }
            1 => {
                self.out.push(b64[((s >> 10) & 0x3f) as usize]);
                self.out.push(b64[((s >> 4) & 0x3f) as usize]);
                if n != 0 {
                    self.out.push(b64[((s << 2) & 0x3c) as usize]);
                    if imap {
                        self.out.push(b'-');
                        self.out.push(c as u8);
                        if n == 1 {
                            self.out.push(b'-');
                        }
                    } else {
                        if n == 1 {
                            self.out.push(b'-');
                        }
                        self.out.push(c as u8);
                    }
                    self.f.est = 0;
                } else {
                    self.f.est = 2;
                    self.f.ecache = ((s & 0xf) << 16) | c;
                }
            }
            2 => {
                self.out.push(b64[((s >> 14) & 0x3f) as usize]);
                self.out.push(b64[((s >> 8) & 0x3f) as usize]);
                self.out.push(b64[((s >> 2) & 0x3f) as usize]);
                if n != 0 {
                    self.out.push(b64[((s << 4) & 0x30) as usize]);
                    if imap {
                        self.out.push(b'-');
                        self.out.push(c as u8);
                        if n == 1 {
                            self.out.push(b'-');
                        }
                    } else {
                        if n == 1 {
                            self.out.push(b'-');
                        }
                        self.out.push(c as u8);
                    }
                    self.f.est = 0;
                } else {
                    self.f.est = 3;
                    self.f.ecache = ((s & 0x3) << 16) | c;
                }
            }
            _ => {
                self.out.push(b64[((s >> 12) & 0x3f) as usize]);
                self.out.push(b64[((s >> 6) & 0x3f) as usize]);
                self.out.push(b64[(s & 0x3f) as usize]);
                if n != 0 {
                    if imap {
                        self.out.push(b'-');
                        self.out.push(c as u8);
                        if n == 1 {
                            self.out.push(b'-');
                        }
                    } else {
                        if n == 1 {
                            self.out.push(b'-');
                        }
                        self.out.push(c as u8);
                    }
                    self.f.est = 0;
                } else {
                    self.f.est = 1;
                    self.f.ecache = c;
                }
            }
        }
    }
}

/// the byte decoding filters, one byte at a time; returns the number of
/// codepoints written to `out`
fn dec_step(kind: Kind, f: &mut Filt, c: u32, out: &mut [u32; 8]) -> usize {
    let mut n = 0;
    match kind {
        Kind::Jis | Kind::Iso2022Jp => dec_jis(f, c, out, &mut n, false),
        Kind::Cp50220 | Kind::Cp50221 | Kind::Cp50222 => dec_jis(f, c, out, &mut n, true),
        Kind::Iso2022JpMs => dec_jpms(f, c, out, &mut n),
        Kind::Iso2022JpKddi => dec_kddi(f, c, out, &mut n),
        Kind::Iso2022Jp2004 => dec_2004(f, c, out, &mut n),
        Kind::Iso2022Kr => dec_kr(f, c, out, &mut n),
        Kind::Utf7 => dec_utf7(f, c, out, &mut n, false),
        Kind::Utf7Imap => dec_utf7(f, c, out, &mut n, true),
        _ => {
            out[0] = c;
            n = 1;
        }
    }
    n
}

/// `mbfl_filt_conv_jis_wchar`, also used by the CP5022x encodings
fn dec_jis(f: &mut Filt, c: u32, out: &mut [u32; 8], n: &mut usize, cp5022x: bool) {
    loop {
        match f.dst & 0xf {
            0 => {
                if c == 0x1B {
                    f.dst += 2;
                } else if c == 0x0E {
                    f.dst = 0x20;
                } else if c == 0x0F {
                    f.dst = 0;
                } else if f.dst == 0x10 && c == 0x5C {
                    out[*n] = 0xA5;
                    *n += 1;
                } else if f.dst == 0x10 && c == 0x7E {
                    out[*n] = 0x203E;
                    *n += 1;
                } else if f.dst == 0x20 && c > 0x20 && c < 0x60 {
                    out[*n] = 0xFF40 + c;
                    *n += 1;
                } else if (f.dst == 0x80 || f.dst == 0x90)
                    && c > 0x20
                    && (if cp5022x { c <= 0x97 } else { c < 0x7F })
                {
                    f.dcache = c;
                    f.dst += 1;
                } else if c < 0x80 {
                    out[*n] = c;
                    *n += 1;
                } else if c > 0xA0 && c < 0xE0 {
                    out[*n] = 0xFEC0 + c;
                    *n += 1;
                } else {
                    out[*n] = BAD;
                    *n += 1;
                }
                return;
            }
            1 => {
                f.dst &= !0xf;
                let c1 = f.dcache as usize;
                let mut w = 0;
                if c > 0x20 && c < 0x7F {
                    let s = (c1 - 0x21) * 94 + c as usize - 0x21;
                    if f.dst == 0x80 {
                        if cp5022x {
                            if (12 * 94..13 * 94).contains(&s) {
                                w = tbl_at(&mb_tables::CP932EXT1, s - 12 * 94);
                            } else if s < 7808 {
                                w = tbl_at(&mb_tables::JIS0208, s);
                            } else if (88 * 94..88 * 94 + 376).contains(&s) {
                                w = tbl_at(&mb_tables::CP932EXT2, s - 88 * 94);
                            } else if (114 * 94..114 * 94 + 388).contains(&s) {
                                w = tbl_at(&mb_tables::CP932EXT3, s - 114 * 94);
                            } else if (94 * 94..114 * 94).contains(&s) {
                                w = s as u32 - 94 * 94 + 0xE000;
                            }
                        } else if s < 7808 {
                            w = tbl_at(&mb_tables::JIS0208, s);
                        }
                    } else if s < 7211 {
                        w = tbl_at(&mb_tables::JIS0212, s);
                    }
                }
                out[*n] = if w == 0 { BAD } else { w };
                *n += 1;
                return;
            }
            2 => {
                if c == 0x24 {
                    f.dst += 1;
                    return;
                }
                if c == 0x28 {
                    f.dst += 3;
                    return;
                }
                f.dst &= !0xf;
                out[*n] = BAD;
                *n += 1;
            }
            3 => {
                if c == 0x40 || c == 0x42 {
                    f.dst = 0x80;
                    return;
                }
                if c == 0x28 {
                    f.dst += 1;
                    return;
                }
                f.dst &= !0xf;
                out[*n] = BAD;
                *n += 1;
                out[*n] = 0x24;
                *n += 1;
            }
            4 => {
                if c == 0x40 || c == 0x42 {
                    f.dst = 0x80;
                    return;
                }
                if c == 0x44 {
                    f.dst = 0x90;
                    return;
                }
                f.dst &= !0xf;
                out[*n] = BAD;
                *n += 1;
                out[*n] = 0x24;
                *n += 1;
                out[*n] = 0x28;
                *n += 1;
            }
            _ => {
                if c == 0x42 || c == 0x48 {
                    f.dst = 0;
                    return;
                }
                if c == 0x4A {
                    f.dst = 0x10;
                    return;
                }
                if c == 0x49 {
                    f.dst = 0x20;
                    return;
                }
                f.dst &= !0xf;
                out[*n] = BAD;
                *n += 1;
                out[*n] = 0x28;
                *n += 1;
            }
        }
    }
}

/// `mbfl_filt_conv_2022jpms_wchar`
fn dec_jpms(f: &mut Filt, c: u32, out: &mut [u32; 8], n: &mut usize) {
    match f.dst & 0xF {
        0 => {
            if c == 0x1B {
                f.dst += 2;
            } else if f.dst == 0x20 && c > 0x20 && c < 0x60 {
                out[*n] = 0xFF40 + c;
                *n += 1;
            } else if (f.dst == 0x80 || f.dst == 0xA0) && c > 0x20 && c < 0x80 {
                f.dcache = c;
                f.dst += 1;
            } else if c < 0x80 {
                out[*n] = c;
                *n += 1;
            } else if c > 0xA0 && c < 0xE0 {
                out[*n] = 0xFEC0 + c;
                *n += 1;
            } else {
                out[*n] = BAD;
                *n += 1;
            }
        }
        1 => {
            let mut w = 0;
            f.dst &= !0xF;
            let c1 = f.dcache as usize;
            if c > 0x20 && c < 0x7F {
                let s = (c1 - 0x21) * 94 + c as usize - 0x21;
                if s <= 137 {
                    w = match s {
                        31 => 0xFF3C,
                        32 => 0xFF5E,
                        33 => 0x2225,
                        60 => 0xFF0D,
                        80 => 0xFFE0,
                        81 => 0xFFE1,
                        137 => 0xFFE2,
                        _ => 0,
                    };
                }
                if f.dst == 0x80 {
                    if w == 0 {
                        if (12 * 94..13 * 94).contains(&s) {
                            w = tbl_at(&mb_tables::CP932EXT1, s - 12 * 94);
                        } else if s < 7808 {
                            w = tbl_at(&mb_tables::JIS0208, s);
                        } else if (88 * 94..88 * 94 + 376).contains(&s) {
                            w = tbl_at(&mb_tables::CP932EXT2, s - 88 * 94);
                        }
                    }
                } else {
                    // the UDC area
                    w = if (0x21..0x35).contains(&c1) {
                        0xE000 + ((c1 as u32 - 0x21) * 94) + c - 0x21
                    } else {
                        BAD
                    };
                }
            }
            out[*n] = if w == 0 { BAD } else { w };
            *n += 1;
        }
        2 => {
            if c == 0x24 {
                f.dst += 1;
            } else if c == 0x28 {
                f.dst += 3;
            } else {
                f.dst &= !0xF;
                out[*n] = BAD;
                *n += 1;
            }
        }
        3 => {
            if c == 0x40 || c == 0x42 {
                f.dst = 0x80;
            } else if c == 0x28 {
                f.dst += 1;
            } else {
                f.dst &= !0xF;
                out[*n] = BAD;
                *n += 1;
            }
        }
        4 => {
            if c == 0x40 || c == 0x42 {
                f.dst = 0x80;
            } else if c == 0x3F {
                f.dst = 0xA0;
            } else {
                f.dst &= !0xF;
                out[*n] = BAD;
                *n += 1;
            }
        }
        _ => {
            if c == 0x42 || c == 0x4A {
                f.dst = 0;
            } else if c == 0x49 {
                f.dst = 0x20;
            } else {
                f.dst &= !0xF;
                out[*n] = BAD;
                *n += 1;
            }
        }
    }
}

/// `mbfl_filt_conv_2022jp_mobile_wchar`
fn dec_kddi(f: &mut Filt, c: u32, out: &mut [u32; 8], n: &mut usize) {
    match f.dst & 0xF {
        0 => {
            if c == 0x1B {
                f.dst += 2;
            } else if f.dst == 0x20 && c > 0x20 && c < 0x60 {
                out[*n] = 0xFF40 + c;
                *n += 1;
            } else if f.dst == 0x80 && c > 0x20 && c < 0x80 {
                f.dcache = c;
                f.dst += 1;
            } else if c < 0x80 {
                out[*n] = c;
                *n += 1;
            } else if c > 0xA0 && c < 0xE0 {
                out[*n] = 0xFEC0 + c;
                *n += 1;
            } else {
                out[*n] = BAD;
                *n += 1;
            }
        }
        1 => {
            let mut w = 0;
            f.dst &= !0xF;
            let c1 = f.dcache as usize;
            if c > 0x20 && c < 0x7F {
                let mut s = (c1 - 0x21) * 94 + c as usize - 0x21;
                if s <= 137 {
                    w = match s {
                        31 => 0xFF3C,
                        32 => 0xFF5E,
                        33 => 0x2225,
                        60 => 0xFF0D,
                        80 => 0xFFE0,
                        81 => 0xFFE1,
                        137 => 0xFFE2,
                        _ => 0,
                    };
                }
                if (84 * 94..91 * 94).contains(&s) {
                    s += 22 * 94;
                    let (a, b) = kddi2unicode(s as u32);
                    w = a;
                    if w > 0 && b > 0 {
                        out[*n] = b;
                        *n += 1;
                    }
                }
                if w == 0 {
                    if (12 * 94..13 * 94).contains(&s) {
                        w = tbl_at(&mb_tables::CP932EXT1, s - 12 * 94);
                    } else if s < 7808 {
                        w = tbl_at(&mb_tables::JIS0208, s);
                    }
                }
            }
            out[*n] = if w == 0 { BAD } else { w };
            *n += 1;
        }
        2 => {
            if c == 0x24 {
                f.dst += 1;
            } else if c == 0x28 {
                f.dst += 3;
            } else {
                f.dst &= !0xF;
                out[*n] = BAD;
                *n += 1;
            }
        }
        3 => {
            if c == 0x40 || c == 0x42 {
                f.dst = 0x80;
            } else if c == 0x28 {
                f.dst += 1;
            } else {
                f.dst &= !0xF;
                out[*n] = BAD;
                *n += 1;
            }
        }
        4 => {
            if c == 0x40 || c == 0x42 {
                f.dst = 0x80;
            } else {
                f.dst &= !0xF;
                out[*n] = BAD;
                *n += 1;
            }
        }
        _ => {
            if c == 0x42 || c == 0x4A {
                f.dst = 0;
            } else if c == 0x49 {
                f.dst = 0x20;
            } else {
                f.dst &= !0xF;
                out[*n] = BAD;
                *n += 1;
            }
        }
    }
}

/// `mbfl_filt_conv_jis2004_wchar`, ISO-2022-JP-2004 source
fn dec_2004(f: &mut Filt, c: u32, out: &mut [u32; 8], n: &mut usize) {
    match f.dst & 0xf {
        0 => {
            if c < 0x80 {
                if c == 0x1B {
                    f.dst += 6;
                } else if (f.dst == 0x80 || f.dst == 0x90 || f.dst == 0xA0) && c > 0x20 && c < 0x7F
                {
                    f.dcache = c;
                    if f.dst == 0x90 {
                        f.dst += 1;
                    } else if f.dst == 0xA0 {
                        f.dst += 4;
                    } else {
                        f.dst += 5;
                    }
                } else {
                    out[*n] = c;
                    *n += 1;
                }
            } else {
                out[*n] = BAD;
                *n += 1;
            }
        }
        1 => {
            f.dst &= !0xf;
            let c1 = f.dcache;
            if !(0x21..=0x7E).contains(&c) {
                out[*n] = BAD;
                *n += 1;
                return;
            }
            let w1 = (c1 << 8) | c;
            let mut w = 0;
            if ((0x2477..=0x2479).contains(&w1)
                || (0x2479..=0x247B).contains(&w1)
                || (0x2577..=0x257E).contains(&w1)
                || w1 == 0x2678
                || w1 == 0x2B44
                || (0x2B48..=0x2B4F).contains(&w1)
                || (0x2B65..=0x2B66).contains(&w1))
                && let Some(k) = bisec2(w1, &mb_tables::JISX0213_U2_KEY)
            {
                out[*n] = mb_tables::JISX0213_U2_TBL[2 * k] as u32;
                *n += 1;
                w = mb_tables::JISX0213_U2_TBL[2 * k + 1] as u32;
            }
            let idx = (c1 as usize - 0x21) * 94 + c as usize - 0x21;
            if w == 0 {
                w = tbl_at(&mb_tables::JISX0213, idx);
            }
            if w == 0
                && let Some(k) = bisec2(idx as u32, &mb_tables::JISX0213_JIS_U5_KEY)
            {
                w = mb_tables::JISX0213_JIS_U5_TBL[k] as u32 + 0x20000;
            }
            out[*n] = if w == 0 { BAD } else { w };
            *n += 1;
        }
        4 => {
            f.dst &= !0xF;
            let c1 = f.dcache;
            if !(0x21..=0x7E).contains(&c) {
                out[*n] = BAD;
                *n += 1;
                return;
            }
            let s1 = c1 - 0x21;
            let s2 = c - 0x21;
            let ok = ((s1 <= 4 && s1 != 1)
                || s1 == 7
                || (11..=14).contains(&s1)
                || (77..94).contains(&s1))
                && s2 < 94;
            if !ok {
                out[*n] = BAD;
                *n += 1;
                return;
            }
            let mut k = (0..mb_tables::JISX0213_P2_OFS.len())
                .find(|&k| s1 == mb_tables::JISX0213_P2_OFS[k] as u32)
                .unwrap_or(0);
            k -= mb_tables::JISX0213_P2_OFS[k] as usize;
            let idx = (s1 as usize + 94 + k) * 94 + s2 as usize;
            let mut w = tbl_at(&mb_tables::JISX0213, idx);
            if w == 0
                && let Some(k) = bisec2(idx as u32, &mb_tables::JISX0213_JIS_U5_KEY)
            {
                w = mb_tables::JISX0213_JIS_U5_TBL[k] as u32 + 0x20000;
            }
            out[*n] = if w == 0 { BAD } else { w };
            *n += 1;
        }
        5 => {
            f.dst &= !0xf;
            let c1 = f.dcache as usize;
            let mut w = 0;
            if c > 0x20 && c < 0x7F {
                let s = (c1 - 0x21) * 94 + c as usize - 0x21;
                if s < 7808 {
                    w = tbl_at(&mb_tables::JIS0208, s);
                }
            }
            out[*n] = if w == 0 { BAD } else { w };
            *n += 1;
        }
        6 => {
            if c == 0x24 {
                f.dst += 1;
            } else if c == 0x28 {
                f.dst += 3;
            } else {
                f.dst &= !0xf;
                out[*n] = BAD;
                *n += 1;
            }
        }
        7 => {
            if c == 0x42 {
                f.dst = 0x80;
            } else if c == 0x28 {
                f.dst += 1;
            } else {
                f.dst &= !0xf;
                out[*n] = BAD;
                *n += 1;
            }
        }
        8 => {
            if c == 0x51 {
                f.dst = 0x90;
            } else if c == 0x50 {
                f.dst = 0xA0;
            } else {
                f.dst &= !0xf;
                out[*n] = BAD;
                *n += 1;
            }
        }
        _ => {
            if c == 0x42 {
                f.dst = 0;
            } else {
                f.dst &= !0xf;
                out[*n] = BAD;
                *n += 1;
            }
        }
    }
}

/// `mbfl_filt_conv_2022kr_wchar`
fn dec_kr(f: &mut Filt, c: u32, out: &mut [u32; 8], n: &mut usize) {
    match f.dst & 0xf {
        0 => {
            if c == 0x1B {
                f.dst += 2;
            } else if c == 0x0F {
                f.dst = 0;
            } else if c == 0x0E {
                f.dst = 0x10;
            } else if f.dst & 0x10 != 0 && c > 0x20 && c < 0x7F {
                f.dcache = c;
                f.dst = 0x11;
            } else if f.dst & 0x10 == 0 && c < 0x80 {
                out[*n] = c;
                *n += 1;
            } else {
                out[*n] = BAD;
                *n += 1;
            }
        }
        1 => {
            f.dst = 0x10;
            let c1 = f.dcache;
            let flag = if (0x20..0x47).contains(&c1) {
                1
            } else if (0x47..=0x7E).contains(&c1) && c1 != 0x49 {
                2
            } else {
                0
            };
            let mut w = 0;
            if flag > 0 && c > 0x20 && c < 0x7F {
                if flag == 1 {
                    if c1 != 0x22 || c <= 0x65 {
                        let i = (c1 as usize - 1) * 190 + (0x80 + c as usize - 0x41);
                        w = tbl_at(&mb_tables::UHC1, i);
                    }
                } else {
                    let i = (c1 as usize - 0x47) * 94 + c as usize - 0x21;
                    w = if i < 5170 {
                        tbl_at(&mb_tables::UHC3, i)
                    } else {
                        BAD
                    };
                }
            }
            out[*n] = if w == 0 { BAD } else { w };
            *n += 1;
        }
        2 => {
            if c == 0x24 {
                f.dst += 1;
            } else {
                f.dst &= !0xF;
                out[*n] = BAD;
                *n += 1;
            }
        }
        3 => {
            if c == 0x29 {
                f.dst += 1;
            } else {
                f.dst &= !0xF;
                out[*n] = BAD;
                *n += 1;
            }
        }
        _ => {
            f.dst = 0;
            if c != 0x43 {
                out[*n] = BAD;
                *n += 1;
            }
        }
    }
}

/// `mbfl_filt_conv_utf7_wchar` / `_utf7imap_wchar`
fn dec_utf7(f: &mut Filt, c: u32, out: &mut [u32; 8], n: &mut usize, imap: bool) {
    let b64 = |c: u32| -> i64 {
        match c {
            0x41..=0x5A => c as i64 - 65,
            0x61..=0x7A => c as i64 - 71,
            0x30..=0x39 => c as i64 + 4,
            0x2B => 62,
            0x2F if !imap => 63,
            0x2C if imap => 63,
            _ => -1,
        }
    };
    let mut nv = -1i64;
    if f.dst != 0 {
        nv = b64(c);
        if nv < 0 {
            if imap {
                if c == 0x2D {
                    if f.dst == 1 {
                        f.dcache = 0;
                        f.dst = 0;
                        out[*n] = b'&' as u32;
                        *n += 1;
                    } else if f.dcache != 0 {
                        f.dcache = 0;
                        f.dst = 0;
                        out[*n] = BAD;
                        *n += 1;
                    } else {
                        f.dcache = 0;
                        f.dst = 0;
                    }
                } else {
                    f.dcache = 0;
                    f.dst = 0;
                    out[*n] = BAD;
                    *n += 1;
                }
            } else {
                if f.dcache != 0 {
                    out[*n] = BAD;
                    *n += 1;
                }
                if c == 0x2D {
                    if f.dst == 1 {
                        out[*n] = b'+' as u32;
                        *n += 1;
                    }
                } else if c < 0x80 {
                    out[*n] = c;
                    *n += 1;
                } else {
                    out[*n] = BAD;
                    *n += 1;
                }
                f.dcache = 0;
                f.dst = 0;
            }
            return;
        }
    }
    let s;
    match f.dst {
        0 => {
            let shift = if imap { 0x26 } else { 0x2B };
            let direct = if imap {
                (0x20..=0x7E).contains(&c)
            } else {
                c < 0x80
            };
            if c == shift {
                f.dst = 1;
            } else if direct {
                out[*n] = c;
                *n += 1;
            } else {
                out[*n] = BAD;
                *n += 1;
            }
            return;
        }
        1 | 2 => {
            f.dcache |= (nv as u32) << 10;
            f.dst = 3;
            return;
        }
        3 => {
            f.dcache |= (nv as u32) << 4;
            f.dst = 4;
            return;
        }
        5 => {
            f.dcache |= (nv as u32) << 8;
            f.dst = 6;
            return;
        }
        6 => {
            f.dcache |= (nv as u32) << 2;
            f.dst = 7;
            return;
        }
        8 => {
            f.dcache |= (nv as u32) << 6;
            f.dst = 9;
            return;
        }
        4 => {
            s = ((nv as u32 >> 2) & 0xf) | (f.dcache & 0xffff);
            nv = (((nv as u32) & 0x3) << 14) as i64;
            f.dst = 5;
        }
        7 => {
            s = ((nv as u32 >> 4) & 0x3) | (f.dcache & 0xffff);
            nv = (((nv as u32) & 0xf) << 12) as i64;
            f.dst = 8;
        }
        _ => {
            s = (nv as u32) | (f.dcache & 0xffff);
            nv = 0;
            f.dst = 2;
        }
    }
    let nv2 = nv as u32;
    if (0xd800..0xdc00).contains(&s) {
        // the first half of a surrogate pair
        if !imap && f.dcache & 0xfff0000 != 0 {
            out[*n] = BAD;
            *n += 1;
        }
        f.dcache = (((s & 0x3ff) << 16) + 0x400000) | nv2;
    } else if (0xdc00..0xe000).contains(&s) {
        if f.dcache & 0xfff0000 != 0 {
            let s = (s & 0x3ff) | ((f.dcache & 0xfff0000) >> 6);
            f.dcache = nv2;
            out[*n] = s;
            *n += 1;
        } else {
            out[*n] = BAD;
            *n += 1;
            if !imap {
                f.dcache = nv2;
            }
        }
    } else if imap {
        f.dcache = nv2;
        if !(0x20..=0x7E).contains(&s) || s == b'&' as u32 {
            out[*n] = s;
        } else {
            out[*n] = BAD;
        }
        *n += 1;
    } else {
        if f.dcache & 0xfff0000 != 0 {
            out[*n] = BAD;
            *n += 1;
        }
        f.dcache = nv2;
        out[*n] = s;
        *n += 1;
    }
}

/// `mbfl_strcut` for encodings with no `cut` handler, no mblen table and no
/// fixed character width
fn strcut_legacy(e: Enc, st: &[u8], from: usize, length: usize) -> Vec<u8> {
    let mut f = Scut::new(e.kind);
    let q = st.len();

    // search the start position; the drained output is discarded
    for &b in &st[..from] {
        f.dec_feed(b, false);
    }

    let mut p = from;
    let length = length.min(q - p);

    // the state of both filters plus the output position
    let mut bk = (f.f.clone(), p, 0usize);
    let mut ubk = bk.clone();

    if length >= 20 {
        // the constant was picked by php-src on heuristics alone
        let r = p + length - 20;
        let mut next_check = 65536usize;
        while p < r {
            f.dec_feed(st[p], true);
            if f.out.len() >= next_check {
                if crate::mem::demand_string_bytes(f.out.len()) {
                    return Vec::new();
                }
                next_check = f.out.len().saturating_add(65536);
            }
            p += 1;
        }
        if f.out.len() > length {
            f.f = ubk.0.clone();
            p = ubk.1;
            f.out.truncate(ubk.2);
            bk = ubk.clone();
        } else {
            bk = (f.f.clone(), p, f.out.len());
            f.flush();
            if f.out.len() > length {
                f.f = ubk.0.clone();
                p = ubk.1;
                f.out.truncate(ubk.2);
                bk = ubk.clone();
            } else {
                f.f = bk.0.clone();
                p = bk.1;
                f.out.truncate(bk.2);
            }
        }
    }

    // detect the end position
    while p < q {
        f.dec_feed(st[p], true);
        if f.out.len() > length {
            f.f = bk.0.clone();
            f.out.truncate(bk.2);
            break;
        }
        p += 1;
        ubk = (f.f.clone(), p, f.out.len());
        f.flush();
        if f.out.len() > length {
            f.f = bk.0.clone();
            f.out.truncate(bk.2);
            break;
        }
        f.f = ubk.0.clone();
        p = ubk.1;
        f.out.truncate(ubk.2);
        bk = ubk.clone();
    }

    f.f.mode = Mode::None;
    f.flush();
    f.out
}

fn mb_strcut(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let st = bytes_arg(vm, a, 0);
    let Some(e) = enc_arg(vm, a, 3, 4) else {
        return Zval::Str(ZStr::empty());
    };
    let total = st.len() as i64;
    let mut from = to_long(&arg(a, 1));
    let mut len = match a.get(2).map(|v| v.deref()) {
        None | Some(Zval::Null) => total,
        Some(v) => to_long(&v),
    };
    if from < 0 {
        from = (from + total).max(0);
    }
    if len < 0 {
        len = ((total - from) + len).max(0);
    }
    if from > total || len == 0 {
        return Zval::Str(ZStr::empty());
    }
    let (from, len) = (from as usize, len as usize);
    // libmbfl: encodings with a `cut` handler or a fixed character width are
    // sliced on raw bytes; the rest go through their mblen table
    let bytes = match e.kind {
        Kind::Utf8 => cut_utf8(&st, from, len),
        Kind::Utf16Be => cut_utf16(&st, from, len, false),
        Kind::Utf16Le => cut_utf16(&st, from, len, true),
        Kind::Utf16 => {
            if len < 2 || st.len() < 2 {
                Vec::new()
            } else if st[0] == 0xFF && st[1] == 0xFE {
                cut_utf16(&st, from.max(2), len, true)
            } else {
                let from = if st[0] == 0xFE && st[1] == 0xFF {
                    from.max(2)
                } else {
                    from
                };
                cut_utf16(&st, from, len, false)
            }
        }
        Kind::Gb18030 => cut_gb18030(&st, from, len),
        Kind::Single(_)
        | Kind::Ucs2
        | Kind::Ucs2Be
        | Kind::Ucs2Le
        | Kind::Utf32
        | Kind::Utf32Be
        | Kind::Utf32Le
        | Kind::Ucs4
        | Kind::Ucs4Be
        | Kind::Ucs4Le
        | Kind::SevenBit
        | Kind::EightBit
        | Kind::Ascii => {
            let cl = match e.kind {
                Kind::Ucs2 | Kind::Ucs2Be | Kind::Ucs2Le => 2,
                Kind::Utf32
                | Kind::Utf32Be
                | Kind::Utf32Le
                | Kind::Ucs4
                | Kind::Ucs4Be
                | Kind::Ucs4Le => 4,
                _ => 1,
            };
            let from = from & !(cl - 1);
            let len = len.min(st.len() - from);
            st[from..from + (len & !(cl - 1))].to_vec()
        }
        // libmbfl only takes this path for the stateful encodings
        Kind::Jis
        | Kind::Iso2022Jp
        | Kind::Iso2022Jp2004
        | Kind::Iso2022JpMs
        | Kind::Iso2022JpKddi
        | Kind::Cp50220
        | Kind::Cp50221
        | Kind::Cp50222
        | Kind::Iso2022Kr
        | Kind::Utf7
        | Kind::Utf7Imap => strcut_legacy(e, &st, from, len),
        _ => match mb_tables::mblen(e.kind) {
            Some(tab) => {
                let (mut p, q) = (0usize, from);
                let mut m = 0usize;
                while p < q {
                    m = tab[st[p] as usize] as usize;
                    p += m;
                }
                if p > q {
                    p -= m;
                }
                let start = p;
                if len >= st.len() - start {
                    st[start..].to_vec()
                } else {
                    let q = (p + len).min(st.len());
                    while p < q {
                        m = tab[st[p] as usize] as usize;
                        p += m;
                    }
                    if p > q {
                        p -= m;
                    }
                    st[start..p].to_vec()
                }
            }
            // the remaining encodings have neither a `cut` handler nor an
            // mblen table
            None => {
                let len = len.min(st.len() - from);
                let u = units(e, &st);
                let first = u
                    .iter()
                    .position(|x| x.start + x.len > from)
                    .unwrap_or(u.len());
                let mut enc = Encoder::new(e, mode(vm));
                let mut out = Vec::new();
                for x in &u[first..] {
                    if x.cp == BAD {
                        continue;
                    }
                    let save = enc.clone();
                    enc.push(x.cp);
                    let flushed = enc.clone().finish();
                    if flushed.len() > len {
                        enc = save;
                        break;
                    }
                    out = flushed;
                }
                if out.is_empty() {
                    out = enc.finish();
                }
                out
            }
        },
    };
    if crate::mem::overflow_pending() || crate::mem::demand_string_bytes(bytes.len()) {
        return Zval::Null;
    }
    Zval::Str(ZStr::new(bytes))
}

fn mb_str_split(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let st = bytes_arg(vm, a, 0);
    let n = if has_arg(a, 1) {
        to_long(&arg(a, 1))
    } else {
        1
    };
    if n < 1 {
        vm.value_error("mb_str_split(): Argument #2 ($length) must be greater than 0");
        return Zval::arr(ZArray::new());
    }
    if n > (u32::MAX / 4) as i64 {
        vm.value_error("mb_str_split(): Argument #2 ($length) is too large");
        return Zval::arr(ZArray::new());
    }
    let Some(e) = enc_arg(vm, a, 2, 3) else {
        return Zval::arr(ZArray::new());
    };
    if st.is_empty() {
        return Zval::arr(ZArray::new());
    }
    // fixed-width and mblen encodings are split on raw bytes, like the C code
    let char_len = match e.kind {
        Kind::Single(_) | Kind::Ascii => Some(1),
        Kind::Ucs2 | Kind::Ucs2Be | Kind::Ucs2Le => Some(2),
        Kind::Ucs4 | Kind::Ucs4Be | Kind::Ucs4Le | Kind::Utf32 | Kind::Utf32Be | Kind::Utf32Le => {
            Some(4)
        }
        _ => None,
    };
    let mut out = Vec::new();
    if let Some(cl) = char_len {
        let split = n as usize;
        let chunk = cl * split;
        // `((len / chunk_len) + split_len - 1) / split_len`
        let chunks = if chunk == 0 {
            0
        } else {
            st.len().saturating_div(chunk).saturating_add(split - 1) / split
        };
        if demand_packed_array(chunks) {
            return Zval::arr(ZArray::new());
        }
        let mut i = 0;
        while i < st.len() {
            let end = (i + chunk).min(st.len());
            out.push(Zval::Str(ZStr::new(st[i..end].to_vec())));
            i = end;
        }
        return Zval::arr(ZArray::from_list(out));
    }
    if let Some(tab) = mb_tables::mblen(e.kind) {
        // The initial table assumes one byte per character.
        let chunks = st.len().saturating_add(n as usize - 1) / (n as usize);
        if demand_packed_array(chunks) {
            return Zval::arr(ZArray::new());
        }
        let mut p = 0;
        while p < st.len() {
            let chunk = p;
            let mut count = 0;
            while count < n && p < st.len() {
                p += tab[st[p] as usize] as usize;
                count += 1;
            }
            p = p.min(st.len());
            out.push(Zval::Str(ZStr::new(st[chunk..p].to_vec())));
        }
        return Zval::arr(ZArray::from_list(out));
    }
    let chunks = st.len().saturating_add(n as usize - 1) / (n as usize);
    if demand_packed_array(chunks) {
        return Zval::arr(ZArray::new());
    }
    let u = units(e, &st);
    let m = mode(vm);
    let mut i = 0;
    while i < u.len() {
        let j = (i + n as usize).min(u.len());
        out.push(Zval::Str(out_zstr(e, encode(e, &u[i..j], m))));
        i = j;
    }
    Zval::arr(ZArray::from_list(out))
}

/// character-wise search inside `hay[from..limit]`, returning the index of
/// the match's first unit
#[allow(
    clippy::too_many_arguments,
    reason = "The regular expression search shares this entry point across mbregex builtins"
)]
fn find(
    e: Enc,
    hay: &[Unit],
    hay_bytes: &[u8],
    needle: &[Unit],
    needle_bytes: &[u8],
    reverse: bool,
    ci: bool,
    from: usize,
    limit: usize,
) -> Option<usize> {
    let eq = |a: &Unit, b: &Unit| -> bool {
        if a.is_bad() || b.is_bad() {
            if a.is_bad() != b.is_bad() {
                return false;
            }
            // non-UTF-8 input is searched as UTF-8 with one 0xFF per bad
            // sequence, so any two bad sequences compare equal (mb_find_strpos);
            // mb_stripos always takes that path
            if e.kind != Kind::Utf8 || ci {
                return true;
            }
            let ab = &hay_bytes[a.start..a.start + a.len];
            let bb = &needle_bytes[b.start..b.start + b.len];
            if ci {
                ab.eq_ignore_ascii_case(bb)
            } else {
                ab == bb
            }
        } else if ci {
            // case folding (mb_stripos folds both strings before searching)
            let tr = e.name == "ISO-8859-9";
            let fold = |w: u32| {
                if tr && w == 0x49 {
                    0x131
                } else if tr && w == 0x130 {
                    0x69
                } else {
                    mb_tables::simple(mb_tables::FOLD_SIMPLE, w)
                }
            };
            fold(a.cp) == fold(b.cp)
        } else {
            a.cp == b.cp
        }
    };
    let max = limit.min(hay.len());
    if needle.len() > max {
        return None;
    }
    if needle.is_empty() {
        return Some(if reverse { max } else { from.min(max) });
    }
    let last_start = max - needle.len();
    let matches = |i: usize| (0..needle.len()).all(|k| eq(&hay[i + k], &needle[k]));
    if reverse {
        let mut i = last_start as isize;
        while i >= from as isize {
            if matches(i as usize) {
                return Some(i as usize);
            }
            i -= 1;
        }
        None
    } else {
        (from..=last_start).find(|&i| matches(i))
    }
}

fn strpos_common(vm: &mut Vm, a: &mut CallArgs, reverse: bool, ci: bool) -> Option<usize> {
    let hay = bytes_arg(vm, a, 0);
    let needle = bytes_arg(vm, a, 1);
    let e = enc_arg(vm, a, 3, 4)?;
    let hu = units(e, &hay);
    let nu = units(e, &needle);
    let n = hu.len() as i64;
    let mut offset = if has_arg(a, 2) {
        to_long(&arg(a, 2))
    } else {
        0
    };
    let neg = offset < 0;
    if neg {
        offset += n;
    }
    if offset < 0 || offset > n {
        let f = vm.current_function_name();
        vm.value_error(format!(
            "{f}(): Argument #3 ($offset) must be contained in argument #1 ($haystack)"
        ));
        return None;
    }
    let (from, limit) = if reverse {
        if neg {
            (0, offset as usize + nu.len())
        } else {
            (offset as usize, hu.len())
        }
    } else {
        (offset as usize, hu.len())
    };
    find(e, &hu, &hay, &nu, &needle, reverse, ci, from, limit)
}

fn mb_strpos(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    match strpos_common(vm, a, false, false) {
        Some(i) => Zval::Long(i as i64),
        None => Zval::Bool(false),
    }
}

fn mb_stripos(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    match strpos_common(vm, a, false, true) {
        Some(i) => Zval::Long(i as i64),
        None => Zval::Bool(false),
    }
}

fn mb_strrpos(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    match strpos_common(vm, a, true, false) {
        Some(i) => Zval::Long(i as i64),
        None => Zval::Bool(false),
    }
}

fn mb_strripos(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    match strpos_common(vm, a, true, true) {
        Some(i) => Zval::Long(i as i64),
        None => Zval::Bool(false),
    }
}

fn strstr_common(vm: &mut Vm, a: &mut CallArgs, reverse: bool, ci: bool) -> Zval {
    let hay = bytes_arg(vm, a, 0);
    let needle = bytes_arg(vm, a, 1);
    let Some(e) = enc_arg(vm, a, 3, 4) else {
        return Zval::Bool(false);
    };
    let hu = units(e, &hay);
    let nu = units(e, &needle);
    let before = has_arg(a, 2) && crate::vm::ops::truthy(&arg(a, 2));
    let Some(i) = find(e, &hu, &hay, &nu, &needle, reverse, ci, 0, hu.len()) else {
        return Zval::Bool(false);
    };
    let m = mode(vm);
    if before {
        Zval::Str(out_zstr(e, encode(e, &hu[..i], m)))
    } else {
        Zval::Str(out_zstr(e, encode(e, &hu[i..], m)))
    }
}

fn mb_strstr(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    strstr_common(vm, a, false, false)
}
fn mb_strrchr(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    strstr_common(vm, a, true, false)
}
fn mb_stristr(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    strstr_common(vm, a, false, true)
}
fn mb_strrichr(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    strstr_common(vm, a, true, true)
}

fn mb_substr_count(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let hay = bytes_arg(vm, a, 0);
    let needle = bytes_arg(vm, a, 1);
    if needle.is_empty() {
        vm.value_error("mb_substr_count(): Argument #2 ($needle) must not be empty");
        return Zval::Long(0);
    }
    let Some(e) = enc_arg(vm, a, 2, 3) else {
        return Zval::Long(0);
    };
    let hu = units(e, &hay);
    let nu = units(e, &needle);
    // search runs on the UTF-8 form, where each bad sequence becomes 0xFF
    let n8 = utf8_form(&nu);
    // a needle of only state-control bytes decodes to no characters either
    if n8.is_empty() {
        vm.value_error("mb_substr_count(): Argument #2 ($needle) must not be empty");
        return Zval::Long(0);
    }
    let h8 = utf8_form(&hu);
    // `mb_fast_convert` to UTF-8 before the search. The haystack is converted
    // first, so its buffer is the one that trips the limit when both are large.
    if mb_convert_buf_oom(hay.len(), h8.len()) || mb_convert_buf_oom(needle.len(), n8.len()) {
        return Zval::Long(0);
    }
    let mut count = 0;
    let mut i = 0;
    while i + n8.len() <= h8.len() {
        if h8[i..i + n8.len()] == n8[..] {
            count += 1;
            i += n8.len();
        } else {
            i += 1;
        }
    }
    Zval::Long(count)
}

/// Units as the UTF-8 byte stream mbstring searches in (`MBFL_OUTPUTFILTER_
/// ILLEGAL_MODE_BADUTF8`): bad input becomes a lone 0xFF.
fn utf8_form(u: &[Unit]) -> Vec<u8> {
    let mut out = Vec::new();
    for x in u {
        if x.is_bad() {
            out.push(0xFF);
        } else {
            // BADUTF8 mode writes surrogates out like any other codepoint,
            // keeping them distinct from each other
            append_utf8(&mut out, x.cp);
        }
    }
    out
}

/// UTF-8 bytes for a codepoint, surrogates included.
fn append_utf8(out: &mut Vec<u8>, cp: u32) {
    if cp < 0x80 {
        out.push(cp as u8);
    } else if cp < 0x800 {
        out.push(((cp >> 6) & 0x1F) as u8 | 0xC0);
        out.push((cp & 0x3F) as u8 | 0x80);
    } else if cp < 0x10000 {
        out.push(((cp >> 12) & 0xF) as u8 | 0xE0);
        out.push(((cp >> 6) & 0x3F) as u8 | 0x80);
        out.push((cp & 0x3F) as u8 | 0x80);
    } else if cp < 0x110000 {
        out.push(((cp >> 18) & 0x7) as u8 | 0xF0);
        out.push(((cp >> 12) & 0x3F) as u8 | 0x80);
        out.push(((cp >> 6) & 0x3F) as u8 | 0x80);
        out.push((cp & 0x3F) as u8 | 0x80);
    }
}

/// An explicit encoding also updates the codec deprecation cache. Only
/// bypass the handler when that update would leave the cache unchanged.
fn can_use_utf8(vm: &Vm, encoding: Option<&ZStr>) -> bool {
    if let Some(name) = encoding {
        (name.eq_ignore_ascii_case(b"UTF-8") || name.eq_ignore_ascii_case(b"UTF8"))
            && vm.ext.mb_last_encoding.as_deref() == Some(b"UTF-8")
    } else {
        current(vm).kind == Kind::Utf8
    }
}

pub(crate) fn fast_case(vm: &Vm, st: &ZStr, encoding: Option<&ZStr>, upper: bool) -> Option<Zval> {
    if !can_use_utf8(vm, encoding) {
        return None;
    }
    ascii_utf8_case(st, upper)
}

pub(crate) fn fast_utf8_query(
    vm: &Vm,
    st: &ZStr,
    encoding: Option<&ZStr>,
    check: bool,
) -> Option<Zval> {
    if !can_use_utf8(vm, encoding) {
        return None;
    }
    Some(if check {
        Zval::Bool(st.check_utf8())
    } else {
        Zval::Long(utf8_strlen(st) as i64)
    })
}

/// UTF-8 case conversion on ASCII is length preserving. Keep the same
/// memory-limit check and valid-UTF-8 result flag as the Unicode converter.
fn ascii_utf8_case(st: &[u8], upper: bool) -> Option<Zval> {
    if !st.is_ascii() {
        return None;
    }
    if mb_convert_buf_oom(st.len().saturating_add(1), st.len()) {
        return Some(Zval::Str(ZStr::empty()));
    }
    let mut bytes = crate::zval::StringHandle::from_slice(st);
    if upper {
        bytes.make_ascii_uppercase_mut();
    } else {
        bytes.make_ascii_lowercase_mut();
    }
    Some(Zval::Str(ZStr::from_template(bytes, true, false)))
}

fn case_with(vm: &mut Vm, a: &mut CallArgs, m: i64) -> Zval {
    let st = a
        .string_value(0)
        .unwrap_or_else(|| ZStr::new(bytes_arg(vm, a, 0)));
    let Some(e) = enc_arg(vm, a, 1, 2) else {
        return Zval::Str(ZStr::empty());
    };
    convert_case(vm, &st, m, e)
}

fn mb_strtoupper(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    case_with(vm, a, 0)
}

fn mb_strtolower(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    case_with(vm, a, 1)
}

fn mb_ucfirst(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    ulcfirst(vm, a, true)
}

fn mb_lcfirst(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    ulcfirst(vm, a, false)
}

fn mb_str_pad(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let input = bytes_arg(vm, a, 0);
    let pad_to = to_long(&arg(a, 1));
    let pad = match a.get(2).map(|v| v.deref()) {
        None | Some(Zval::Null) => b" ".to_vec(),
        Some(Zval::Str(s)) => s.to_vec(),
        Some(v) => vm.zval_to_bytes_silent(&v),
    };
    // STR_PAD_LEFT = 0, STR_PAD_RIGHT = 1, STR_PAD_BOTH = 2
    let pad_type = match a.get(3).map(|v| v.deref()) {
        None | Some(Zval::Null) => 1,
        Some(v) => to_long(&v),
    };
    let Some(e) = enc_arg(vm, a, 4, 5) else {
        return Zval::Str(ZStr::empty());
    };
    let input_len = strlen_of(e, &input) as i64;
    if pad_to < 0 || pad_to <= input_len {
        return Zval::Str(ZStr::new(input));
    }
    if pad.is_empty() {
        vm.arg_value_error(3, "must not be empty");
        return Zval::Str(ZStr::empty());
    }
    if !(0..=2).contains(&pad_type) {
        vm.arg_value_error(4, "must be STR_PAD_LEFT, STR_PAD_RIGHT, or STR_PAD_BOTH");
        return Zval::Str(ZStr::empty());
    }
    let pad_len = strlen_of(e, &pad);
    if pad_len == 0 {
        // the padding string is invalid in this encoding
        vm.arg_value_error(3, "must not be empty");
        return Zval::Str(ZStr::empty());
    }
    let n = (pad_to - input_len) as usize;
    let (left, right) = match pad_type {
        0 => (n, 0),
        2 => (n / 2, n - n / 2),
        _ => (0, n),
    };
    let m = mode(vm);
    // `string_safe_falloc` of the finished byte length. Check it before
    // building the padding so a 100MB pad trips `memory_limit` on that one
    // request (`oom_mb_str_pad`).
    let left_rem = get_substr(e, &pad, 0, left % pad_len, m);
    let right_rem = get_substr(e, &pad, 0, right % pad_len, m);
    let result_len = (left / pad_len)
        .saturating_mul(pad.len())
        .saturating_add(left_rem.len())
        .saturating_add(input.len())
        .saturating_add((right / pad_len).saturating_mul(pad.len()))
        .saturating_add(right_rem.len());
    if crate::mem::demand_string_bytes(result_len) {
        return Zval::Str(ZStr::empty());
    }
    let mut out = Vec::with_capacity(result_len);
    out.extend(std::iter::repeat_n(pad.as_slice(), left / pad_len).flatten());
    out.extend(left_rem);
    out.extend(&input);
    out.extend(std::iter::repeat_n(pad.as_slice(), right / pad_len).flatten());
    out.extend(right_rem);
    Zval::Str(ZStr::new(out))
}

const MB_LTRIM: u8 = 1;
const MB_RTRIM: u8 = 2;

fn mb_trim(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    trim(vm, a, MB_LTRIM | MB_RTRIM)
}

fn mb_ltrim(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    trim(vm, a, MB_LTRIM)
}

fn mb_rtrim(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    trim(vm, a, MB_RTRIM)
}

/// `php_do_mb_trim`: drop leading/trailing characters (default whitespace).
fn trim(vm: &mut Vm, a: &mut CallArgs, mut sides: u8) -> Zval {
    let st = bytes_arg(vm, a, 0);
    let Some(e) = enc_arg(vm, a, 2, 3) else {
        return Zval::Str(ZStr::empty());
    };
    let what = match a.get(1).map(|v| v.deref()) {
        None | Some(Zval::Null) => vec![
            0x20, 0x0C, 0x0A, 0x0D, 0x09, 0x0B, 0x00, 0xA0, 0x1680, 0x2000, 0x2001, 0x2002, 0x2003,
            0x2004, 0x2005, 0x2006, 0x2007, 0x2008, 0x2009, 0x200A, 0x2028, 0x2029, 0x202F, 0x205F,
            0x3000, 0x85, 0x180E,
        ],
        Some(v) => {
            let s = match v {
                Zval::Str(s) => s.as_bytes().to_vec(),
                _ => Vec::new(),
            };
            if s.is_empty() {
                return Zval::Str(ZStr::new(st));
            }
            units(e, &s).iter().map(|x| x.cp).collect()
        }
    };
    let u = units(e, &st);
    let (mut left, mut right) = (0usize, 0usize);
    for x in &u {
        if what.contains(&x.cp) {
            if sides & MB_LTRIM != 0 {
                left += 1;
            }
            if sides & MB_RTRIM != 0 {
                right += 1;
            }
        } else {
            sides &= !MB_LTRIM;
            if sides & MB_RTRIM != 0 {
                right = 0;
            }
        }
    }
    if left == 0 && right == 0 {
        return Zval::Str(ZStr::new(st));
    }
    // a fully trimmed string has left + right > len; PHP's huge size_t
    // length yields an empty substring
    let end = u.len().saturating_sub(right).max(left);
    Zval::Str(out_zstr(e, encode(e, &u[left..end], mode(vm))))
}

/// `php_mb_ulcfirst`: case-map only the first character, keep the rest.
fn ulcfirst(vm: &mut Vm, a: &mut CallArgs, title: bool) -> Zval {
    let st = bytes_arg(vm, a, 0);
    let Some(e) = enc_arg(vm, a, 1, 2) else {
        return Zval::Str(ZStr::empty());
    };
    let u = units(e, &st);
    let Some(first) = u.first() else {
        return Zval::Str(ZStr::new(st));
    };
    let mut cps = Vec::new();
    let tr = e.name == "ISO-8859-9";
    if title {
        if tr && first.cp == 0x69 {
            cps.push(0x130);
        } else {
            mb_tables::push_full(&mut cps, mb_tables::TITLE_FULL, first.cp);
        }
    } else if tr && first.cp == 0x49 {
        cps.push(0x131);
    } else {
        mb_tables::push_full(&mut cps, mb_tables::LOWER_FULL, first.cp);
    }
    let head = encode_cps(e, &cps, mode(vm));
    if head == st[first.start..first.start + first.len] {
        return Zval::Str(ZStr::new(st));
    }
    let mut out = head;
    out.extend_from_slice(&st[first.start + first.len..]);
    Zval::Str(ZStr::new(out))
}

/// `mb_convert_kana_flags`: the `i`th flag is bit `1 << i`.
const KANA_FLAGS: [u8; 17] = *b"ARNSKHMCarnskhmcV";

/// `PHP_FUNCTION(mb_convert_kana)`
fn mb_convert_kana(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let st = bytes_arg(vm, a, 0);
    let mut opt = HAN2ZEN_KATAKANA | HAN2ZEN_GLUE;
    if let Some(Zval::Str(s)) = a.get(1).map(|v| v.deref()) {
        opt = 0;
        for &c in s.as_bytes() {
            match c {
                b'A' => opt |= HAN2ZEN_ALL | HAN2ZEN_ALPHA | HAN2ZEN_NUMERIC,
                b'a' => opt |= ZEN2HAN_ALL | ZEN2HAN_ALPHA | ZEN2HAN_NUMERIC,
                _ => match KANA_FLAGS.iter().position(|&f| f == c) {
                    Some(i) => opt |= 1 << i,
                    None => {
                        vm.arg_value_error(2, &format!("contains invalid flag: '{}'", c as char));
                        return Zval::Str(ZStr::empty());
                    }
                },
            }
        }
        // the same kind of character cannot be converted both ways
        let bad = ((opt & 0xFF00) >> 8) & opt;
        if bad != 0 {
            let i = bad.trailing_zeros() as usize;
            let mut f1 = KANA_FLAGS[i];
            let mut f2 = KANA_FLAGS[i + 8];
            if (f1 == b'R' || f1 == b'N') && opt & HAN2ZEN_ALL != 0 {
                f1 = b'A';
            }
            if (f2 == b'r' || f2 == b'n') && opt & ZEN2HAN_ALL != 0 {
                f2 = b'a';
            }
            vm.arg_value_error(
                2,
                &format!(
                    "must not combine '{}' and '{}' flags",
                    f1 as char, f2 as char
                ),
            );
            return Zval::Str(ZStr::empty());
        }
        if opt & HAN2ZEN_HIRAGANA != 0 && opt & HAN2ZEN_KATAKANA != 0 {
            vm.arg_value_error(2, "must not combine 'H' and 'K' flags");
            return Zval::Str(ZStr::empty());
        }
        if opt & ZEN2HAN_HIRAGANA != 0 {
            if opt & HIRA2KATA != 0 {
                vm.arg_value_error(2, "must not combine 'h' and 'C' flags");
                return Zval::Str(ZStr::empty());
            } else if opt & KATA2HIRA != 0 {
                vm.arg_value_error(2, "must not combine 'h' and 'c' flags");
                return Zval::Str(ZStr::empty());
            }
        } else if opt & ZEN2HAN_KATAKANA != 0 {
            if opt & HIRA2KATA != 0 {
                vm.arg_value_error(2, "must not combine 'k' and 'C' flags");
                return Zval::Str(ZStr::empty());
            } else if opt & KATA2HIRA != 0 {
                vm.arg_value_error(2, "must not combine 'k' and 'c' flags");
                return Zval::Str(ZStr::empty());
            }
        }
    }
    let Some(e) = enc_arg(vm, a, 2, 3) else {
        return Zval::Str(ZStr::empty());
    };
    // `jp_kana_convert` decodes to wchars, converts, then re-encodes
    let cps: Vec<u32> = units(e, &st)
        .iter()
        .map(|u| if u.is_bad() { BAD } else { u.cp })
        .collect();
    let mut out = Vec::with_capacity(cps.len());
    let mut i = 0;
    while i < cps.len() {
        let next = cps.get(i + 1).copied().unwrap_or(0);
        let (w, consumed, second) = convert_kana_codepoint(cps[i], next, opt);
        out.push(w);
        if second != 0 {
            out.push(second);
        }
        i += if consumed { 2 } else { 1 };
    }
    let (bytes, err) = encode_cps_counted(e, &out, mode(vm));
    vm.ext.mb_illegal_chars += err as i64;
    Zval::Str(out_zstr(e, bytes))
}

fn mb_convert_case(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let st = bytes_arg(vm, a, 0);
    let m = to_long(&arg(a, 1));
    if !(0..=7).contains(&m) {
        vm.value_error(
            "mb_convert_case(): Argument #2 ($mode) must be one of the MB_CASE_* constants",
        );
        return Zval::Str(ZStr::empty());
    }
    let Some(e) = enc_arg(vm, a, 2, 3) else {
        return Zval::Str(ZStr::empty());
    };
    convert_case(vm, &st, m, e)
}

fn convert_case(vm: &mut Vm, st: &[u8], m: i64, e: Enc) -> Zval {
    // Title case depends on preceding characters even for ASCII.
    if e.kind == Kind::Utf8
        && matches!(m, 0 | 1 | 3 | 4 | 5 | 7)
        && let Some(value) = ascii_utf8_case(st, matches!(m, 0 | 4))
    {
        return value;
    }
    let u = units(e, st);
    let mut cps: Vec<u32> = Vec::new();
    // TITLE only lowercases once the first cased letter has been seen
    let mut title_mode = false;
    // Turkish keeps its dotless/dotted i within ISO-8859-9
    let tr = e.name == "ISO-8859-9";
    for (i, un) in u.iter().enumerate() {
        let w = un.cp;
        if un.is_bad() {
            cps.push(w);
            continue;
        }
        match m {
            0 => {
                if tr && w == 0x69 {
                    cps.push(0x130)
                } else {
                    mb_tables::push_full(&mut cps, mb_tables::UPPER_FULL, w)
                }
            }
            1 => push_lowered(&mut cps, &u, i, w, tr),
            3 => push_folded(&mut cps, w, tr),
            2 => {
                if title_mode {
                    push_lowered(&mut cps, &u, i, w, tr);
                } else if tr && w == 0x69 {
                    cps.push(0x130);
                } else {
                    mb_tables::push_full(&mut cps, mb_tables::TITLE_FULL, w);
                }
                if !mb_tables::is_case_ignorable(w) {
                    title_mode = mb_tables::is_cased(w);
                }
            }
            4 => cps.push(if tr && w == 0x69 {
                0x130
            } else {
                mb_tables::simple(mb_tables::UPPER_SIMPLE, w)
            }),
            5 => cps.push(lower_simple(w, tr)),
            6 => {
                let x = if title_mode {
                    lower_simple(w, tr)
                } else if tr && w == 0x69 {
                    0x130
                } else {
                    mb_tables::simple(mb_tables::TITLE_SIMPLE, w)
                };
                cps.push(x);
                if !mb_tables::is_case_ignorable(w) {
                    title_mode = mb_tables::is_cased(w);
                }
            }
            _ => cps.push(if tr && (w == 0x49 || w == 0x130) {
                if w == 0x49 { 0x131 } else { 0x69 }
            } else {
                mb_tables::simple(mb_tables::FOLD_SIMPLE, w)
            }),
        }
    }
    // `php_unicode_convert_case` starts the buffer at `in_len + 1`.
    let bytes = encode_cps(e, &cps, mode(vm));
    if mb_convert_buf_oom(st.len().saturating_add(1), bytes.len()) {
        return Zval::Str(ZStr::empty());
    }
    Zval::Str(out_zstr(e, bytes))
}

/// LOWER: a capital sigma at the end of a word becomes final sigma.
fn push_lowered(cps: &mut Vec<u32>, u: &[Unit], i: usize, w: u32, tr: bool) {
    if w == 0x3A3 && final_sigma(u, i) {
        cps.push(0x3C2);
    } else if tr && w == 0x49 {
        cps.push(0x131);
    } else if tr && w == 0x130 {
        cps.push(0x69);
    } else {
        mb_tables::push_full(cps, mb_tables::LOWER_FULL, w);
    }
}

fn lower_simple(w: u32, tr: bool) -> u32 {
    if tr {
        match w {
            0x49 => return 0x131,
            0x130 => return 0x69,
            _ => {}
        }
    }
    mb_tables::simple(mb_tables::LOWER_SIMPLE, w)
}

fn push_folded(cps: &mut Vec<u32>, w: u32, tr: bool) {
    if tr {
        match w {
            0x49 => return cps.push(0x131),
            0x130 => return cps.push(0x69),
            _ => {}
        }
    }
    mb_tables::push_full(cps, mb_tables::FOLD_FULL, w);
}

fn final_sigma(u: &[Unit], i: usize) -> bool {
    let cased = |x: &Unit| !mb_tables::is_case_ignorable(x.cp) && mb_tables::is_cased(x.cp);
    let skip = |x: &&Unit| !mb_tables::is_case_ignorable(x.cp);
    // the backward scan only sees the current 64-codepoint decoding chunk
    // (and the stale tail of the previous one)
    let start = i.saturating_sub(64);
    u[start..i].iter().rev().find(skip).is_some_and(cased)
        && !u[i + 1..].iter().find(skip).is_some_and(cased)
}

fn mb_convert_encoding(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let to = match arg(a, 1) {
        Zval::Str(s) => match get_encoding(vm, s.as_bytes(), 2) {
            Some(e) => e,
            None => return Zval::Bool(false),
        },
        _ => return Zval::Bool(false),
    };
    let list = if has_arg(a, 2) && !matches!(arg(a, 2), Zval::Null) {
        match parse_encoding_list(vm, &arg(a, 2), 3, "from_encoding") {
            Some(l) => l,
            None => return Zval::Bool(false),
        }
    } else {
        vec![current(vm)]
    };
    // remove_non_encodings_from_elist: byte encodings never win detection
    let mut list = list;
    if list.len() > 1 {
        list.retain(|e| !is_non_encoding(e));
    }
    if list.is_empty() {
        vm.value_error(
            "mb_convert_encoding(): Argument #3 ($from_encoding) must specify at least one encoding",
        );
        return Zval::Bool(false);
    }
    let input = bytes_arg(vm, a, 0);
    match arg(a, 0) {
        Zval::Arr(arr) => {
            // the warning is emitted for a self-referencing array, but the
            // converted array is still returned
            let mut seen = Vec::new();
            convert_recursive(vm, &arr, to, &list, &mut seen).map_or(Zval::Null, Zval::arr)
        }
        _ => match convert_one(vm, to, &list, &input) {
            Some(s) => Zval::Str(out_zstr(to, s)),
            None => Zval::Bool(false),
        },
    }
}

/// `php_mb_convert_encoding`: detect the source encoding per string, then
/// convert. `None` is php's NULL, i.e. "detection failed".
fn convert_one(vm: &mut Vm, to: Enc, list: &[Enc], s: &[u8]) -> Option<Vec<u8>> {
    let from = if list.len() == 1 {
        list[0]
    } else {
        match guess(s, list, ini_on(vm, b"mbstring.strict_detection"), true) {
            Some(e) => e,
            None => {
                vm.warn("mb_convert_encoding(): Unable to detect character encoding");
                return None;
            }
        }
    };
    Some(convert(vm, from, to, s))
}

fn convert_recursive(
    vm: &mut Vm,
    arr: &ArrayHandle,
    to: Enc,
    list: &[Enc],
    seen: &mut Vec<usize>,
) -> Option<ZArray> {
    if vm.stack_overflow() {
        return None;
    }
    let id = ArrayHandle::as_ptr(arr) as usize;
    if seen.contains(&id) {
        vm.warn("mb_convert_encoding(): Cannot convert recursively referenced values");
        return None;
    }
    seen.push(id);
    let mut out = ZArray::new();
    for (k, v) in arr.iter() {
        let key = match &*k {
            Key::Str(s) => match convert_one(vm, to, list, s.as_bytes()) {
                Some(b) => Key::Str(ZStr::new(b)),
                None => continue,
            },
            other => other.clone(),
        };
        let v = match &*v {
            Zval::Ref(r) => r.get(),
            other => other.clone(),
        };
        let val = match &v {
            Zval::Str(s) => match convert_one(vm, to, list, s.as_bytes()) {
                Some(b) => Zval::Str(ZStr::new(b)),
                None => continue,
            },
            Zval::Arr(inner) => match convert_recursive(vm, inner, to, list, seen) {
                Some(a) => Zval::arr(a),
                None if vm.exception.is_some() => {
                    seen.pop();
                    return None;
                }
                None => Zval::new_arr(),
            },
            Zval::Long(_) | Zval::Double(_) | Zval::Null | Zval::Bool(_) => v.clone(),
            _ => {
                vm.warn("mb_convert_encoding(): Object is not supported");
                continue;
            }
        };
        out.set(key, val);
    }
    seen.pop();
    Some(out)
}

/// `mb_recursive_convert_variable`: convert every string in a variable in
/// place. Returns true on a recursive reference.
///
/// `v` is the zval to modify: a string replaces it outright (which, for a
/// reference held by an array element or property slot, drops that reference
/// instead of writing through it), an array is separated first, and an object
/// is modified where it lives.
fn convert_variable(
    vm: &mut Vm,
    v: &mut Zval,
    from: Enc,
    to: Enc,
    seen: &mut Vec<usize>,
    aliases: usize,
) -> bool {
    if vm.stack_limit != 0 && crate::vm::stack_position() <= vm.stack_limit {
        crate::vm::stack_size_error(vm);
        return true;
    }
    // ZVAL_DEREF: an array or object behind a reference is still reached
    // through it, but a string is written to the slot itself.
    if let Zval::Ref(r) = v {
        let cur = r.get();
        return match &cur {
            Zval::Str(s) => {
                *v = Zval::Str(out_zstr(to, convert(vm, from, to, s.as_bytes())));
                false
            }
            Zval::Arr(_) | Zval::Obj(_) => {
                let mut inner = cur;
                // `r.get()` is one extra handle, not another PHP owner.
                let rec = convert_variable(vm, &mut inner, from, to, seen, 1);
                if !rec {
                    r.set(inner);
                }
                rec
            }
            _ => false,
        };
    }
    match v {
        Zval::Str(s) => {
            *v = Zval::Str(out_zstr(to, convert(vm, from, to, s.as_bytes())));
            false
        }
        // SEPARATE_ARRAY copies only when another PHP variable owns the
        // table. `aliases` counts temporary handles (a `ZRef::get` clone).
        // A unique table is edited in place: copying it first is the
        // 4 MiB mapping `oom_mb_convert_variables_many` must not report.
        Zval::Arr(a) => {
            let id = ArrayHandle::as_ptr(a) as usize;
            if seen.contains(&id) {
                return true;
            }
            seen.push(id);
            let php_refs = ArrayHandle::strong_count(a).saturating_sub(aliases);
            let shared = php_refs > 1 || ArrayHandle::weak_count(a) > 0;
            let rec = if shared {
                let mut own = (**a).clone();
                let rec = own.edit_private_values(|x| convert_variable(vm, x, from, to, seen, 0));
                if !rec {
                    *v = Zval::arr(own);
                }
                rec
            } else {
                edit_array_values(a, |x| convert_variable(vm, x, from, to, seen, 0))
            };
            seen.pop();
            rec
        }
        Zval::Obj(o) => {
            let id = o.as_ptr() as usize;
            if seen.contains(&id) {
                return true;
            }
            seen.push(id);
            let slots: Vec<u32> = o.ce().slots.iter().map(|i| i.slot).collect();
            let mut rec = false;
            for slot in slots {
                let mut cur = o.props.borrow()[slot as usize].clone();
                if convert_variable(vm, &mut cur, from, to, seen, 1) {
                    rec = true;
                    break;
                }
                o.props.borrow_mut()[slot as usize] = cur;
            }
            if !rec {
                let mut d = o.dyn_props.borrow_mut();
                if let Some(props) = d.as_mut() {
                    let mut own = (**props).clone();
                    rec = own.edit_private_values(|x| convert_variable(vm, x, from, to, seen, 0));
                    if !rec {
                        **props = own;
                    }
                }
            }
            seen.pop();
            rec
        }
        _ => false,
    }
}

/// Edit array elements without cloning the table. The body borrow ends
/// before `edit` runs, so a recursive `ZRef::get` does not alias it.
fn edit_array_values(array: &ZArray, mut edit: impl FnMut(&mut Zval) -> bool) -> bool {
    struct Restore<'a> {
        array: &'a ZArray,
        position: usize,
        value: Zval,
    }
    impl Drop for Restore<'_> {
        fn drop(&mut self) {
            let value = std::mem::take(&mut self.value);
            drop(self.array.native_replace_at(self.position, value));
        }
    }
    for position in 0..array.used() {
        if array.query_entry_at(position, |_, _| ()).is_none() {
            continue;
        }
        let value = array.native_replace_at(position, Zval::Undef).into_value();
        let mut restore = Restore {
            array,
            position,
            value,
        };
        let stop = edit(&mut restore.value);
        drop(restore);
        if stop {
            return true;
        }
    }
    false
}

/// `mb_convert_variables`
fn mb_convert_variables(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let to = match arg(a, 0) {
        Zval::Str(s) => match get_encoding(vm, s.as_bytes(), 1) {
            Some(e) => e,
            None => return Zval::Bool(false),
        },
        _ => return Zval::Bool(false),
    };
    let Some(mut list) = parse_encoding_list(vm, &arg(a, 1), 2, "from_encoding") else {
        return Zval::Bool(false);
    };
    if list.is_empty() {
        vm.value_error(
            "mb_convert_variables(): Argument #2 ($from_encoding) must specify at least one encoding",
        );
        return Zval::Bool(false);
    }
    let from = if list.len() == 1 {
        list[0]
    } else {
        list.retain(|e| !is_non_encoding(e));
        // all strings in all variables are scored together
        let mut strings: Vec<Vec<u8>> = Vec::new();
        for v in &a.slice(2..) {
            if collect_strings(vm, &v, &mut strings, &mut Vec::new()) {
                return Zval::Bool(false);
            }
        }
        let refs: Vec<&[u8]> = strings.iter().map(|s| s.as_slice()).collect();
        match guess_many(&refs, &list, ini_on(vm, b"mbstring.strict_detection"), true) {
            Some(e) => e,
            None => {
                vm.warn("mb_convert_variables(): Unable to detect encoding");
                return Zval::Bool(false);
            }
        }
    };
    for i in 2..a.len() {
        let v = a.at(i);
        // the caller dereferences the arguments before converting them, so a
        // reference passed directly is converted through, not dropped
        let mut seen = Vec::new();
        let rec = match &*v {
            Zval::Ref(r) => {
                let mut cur = r.get();
                // The clone from `get` is not a second PHP owner.
                let rec = convert_variable(vm, &mut cur, from, to, &mut seen, 1);
                if !rec {
                    r.set(cur);
                }
                rec
            }
            other => {
                let mut converted = other.clone();
                let rec = convert_variable(vm, &mut converted, from, to, &mut seen, 1);
                drop(v);
                drop(a.replace(i, converted));
                rec
            }
        };
        if rec {
            // a stack-limit Error is already thrown and is not a recursion warning
            if vm.exception.is_none() {
                vm.warn("mb_convert_variables(): Cannot handle recursive references");
            }
            return Zval::Bool(false);
        }
    }
    Zval::Str(ZStr::from(from.name))
}

/// `mb_recursive_find_strings`, minus the recursion bookkeeping.
fn collect_strings(vm: &mut Vm, v: &Zval, out: &mut Vec<Vec<u8>>, seen: &mut Vec<usize>) -> bool {
    // `mb_check_stack_limit`: a C stack overflow throws here, and the caller
    // reports it as a failure instead of recursing further
    if vm.stack_limit != 0 && crate::vm::stack_position() <= vm.stack_limit {
        crate::vm::stack_size_error(vm);
        return true;
    }
    match v {
        Zval::Ref(r) => {
            let v = r.get();
            collect_strings(vm, &v, out, seen)
        }
        Zval::Str(s) => {
            out.push(s.to_vec());
            false
        }
        Zval::Arr(arr) => {
            let id = ArrayHandle::as_ptr(arr) as usize;
            if seen.contains(&id) {
                return false;
            }
            seen.push(id);
            let mut over = false;
            for (_, v) in arr.iter() {
                if collect_strings(vm, &v, out, seen) {
                    over = true;
                    break;
                }
            }
            seen.pop();
            over
        }
        Zval::Obj(o) => {
            let id = o.as_ptr() as usize;
            if seen.contains(&id) {
                return false;
            }
            seen.push(id);
            let mut over = false;
            for info in o.ce().slots.iter() {
                let v = o.props.borrow()[info.slot as usize].clone();
                if collect_strings(vm, &v, out, seen) {
                    over = true;
                    break;
                }
            }
            if !over && let Some(d) = o.dyn_props.borrow().as_ref() {
                for (_, v) in d.iter() {
                    if collect_strings(vm, &v, out, seen) {
                        over = true;
                        break;
                    }
                }
            }
            seen.pop();
            over
        }
        _ => false,
    }
}

fn mb_scrub(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let st = bytes_arg(vm, a, 0);
    let Some(e) = enc_arg(vm, a, 1, 2) else {
        return Zval::Str(ZStr::empty());
    };
    Zval::Str(out_zstr(e, convert(vm, e, e, &st)))
}

/// mbfl encodings without a fast `to_wchar` (`php_mb_is_unsupported_no_encoding`).
fn ord_chr_supported(e: Enc) -> bool {
    !matches!(
        e.kind,
        Kind::Jis
            | Kind::Iso2022Jp
            | Kind::Iso2022Jp2004
            | Kind::Iso2022JpMs
            | Kind::Iso2022JpKddi
            | Kind::Cp50220
            | Kind::Cp50221
            | Kind::Cp50222
            | Kind::Utf7
            | Kind::Utf7Imap
    )
}

fn mb_ord(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let st = bytes_arg(vm, a, 0);
    if st.is_empty() {
        vm.value_error("mb_ord(): Argument #1 ($string) must not be empty");
        return Zval::Bool(false);
    }
    let Some(e) = enc_arg(vm, a, 1, 2) else {
        return Zval::Bool(false);
    };
    if !ord_chr_supported(e) {
        vm.value_error(format!(
            "mb_ord() does not support the \"{}\" encoding",
            e.name
        ));
        return Zval::Bool(false);
    }
    match units(e, &st).first() {
        Some(u) if !u.is_bad() => Zval::Long(u.cp as i64),
        _ => Zval::Bool(false),
    }
}

fn mb_chr(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let cp = to_long(&arg(a, 0));
    if !(0..=0x10FFFF).contains(&cp) {
        return Zval::Bool(false);
    }
    let Some(e) = enc_arg(vm, a, 1, 2) else {
        return Zval::Bool(false);
    };
    if !ord_chr_supported(e) {
        vm.value_error(format!(
            "mb_chr() does not support the \"{}\" encoding",
            e.name
        ));
        return Zval::Bool(false);
    }
    // no surrogate can be produced for UTF-8; encoding from UCS-4BE fails
    // outright when the target cannot represent the codepoint
    if e.kind == Kind::Utf8 && (0xD800..0xE000).contains(&cp) {
        return Zval::Bool(false);
    }
    let (out, err) = encode_cps_counted(e, &[cp as u32], Mode::None);
    if err > 0 || out.is_empty() {
        Zval::Bool(false)
    } else {
        Zval::Str(ZStr::new(out))
    }
}

fn char_width(cp: u32) -> i64 {
    if cp >= 0x1100
        && mb_tables::EAW
            .binary_search_by(|&(lo, hi)| {
                if cp < lo {
                    std::cmp::Ordering::Greater
                } else if cp > hi {
                    std::cmp::Ordering::Less
                } else {
                    std::cmp::Ordering::Equal
                }
            })
            .is_ok()
    {
        2
    } else {
        1
    }
}

fn width_of(u: &[Unit]) -> i64 {
    u.iter().map(|x| char_width(x.cp)).sum()
}

fn mb_strwidth(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let st = bytes_arg(vm, a, 0);
    let Some(e) = enc_arg(vm, a, 1, 2) else {
        return Zval::Long(0);
    };
    Zval::Long(width_of(&units(e, &st)))
}

fn mb_strimwidth(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let st = bytes_arg(vm, a, 0);
    let start = to_long(&arg(a, 1));
    let mut width = to_long(&arg(a, 2));
    let marker = bytes_arg(vm, a, 3);
    let Some(e) = enc_arg(vm, a, 4, 5) else {
        return Zval::Str(ZStr::empty());
    };
    let u = units(e, &st);
    let len = u.len() as i64;
    let mut from = start;
    if from != 0 {
        if from < 0 {
            from += len;
        }
        if from < 0 || from > len {
            vm.value_error("mb_strimwidth(): Argument #2 ($start) is out of range");
            return Zval::Str(ZStr::empty());
        }
    }
    if width < 0 {
        vm.deprecated(
            "mb_strimwidth(): passing a negative integer to argument #3 ($width) is deprecated",
        );
        width += width_of(&u);
        if from > 0 {
            width -= width_of(&u[..from as usize]);
        }
        if width < 0 {
            vm.value_error("mb_strimwidth(): Argument #3 ($width) is out of range");
            return Zval::Str(ZStr::empty());
        }
    }
    let mut used = 0;
    let mut end = from;
    while end < len {
        let cw = char_width(u[end as usize].cp);
        if width - used < cw {
            let markw = width_of(&units(e, &marker));
            // the marker alone does not fit
            if width <= markw {
                return Zval::Str(ZStr::new(marker));
            }
            let limit = width - markw;
            let mut stop = from;
            let mut fit = 0;
            while stop < len && fit + char_width(u[stop as usize].cp) <= limit {
                fit += char_width(u[stop as usize].cp);
                stop += 1;
            }
            // `mb_convert_buf_init(&buf, width)` then one ensure of the marker.
            if mb_convert_buf_ensure_oom(limit.max(0) as usize, marker.len()) {
                return Zval::Str(ZStr::empty());
            }
            let mut out = encode(e, &u[from as usize..stop as usize], mode(vm));
            out.extend_from_slice(&marker);
            return Zval::Str(ZStr::new(out));
        }
        used += cw;
        end += 1;
    }
    // a clean string that fits is returned untouched
    if from == 0 && !u.iter().any(|x| x.is_bad()) {
        return Zval::Str(ZStr::new(st));
    }
    Zval::Str(out_zstr(e, encode(e, &u[from as usize..], mode(vm))))
}

/// `php_mb_check_encoding` for one string.
pub(crate) fn valid(enc: Enc, b: &[u8]) -> bool {
    match enc.kind {
        // these encodings have a dedicated check function in libmbfl
        Kind::Utf8 => std::str::from_utf8(b).is_ok(),
        Kind::Utf7 => check_utf7(b, false),
        Kind::Utf7Imap => check_utf7(b, true),
        Kind::Jis => check_jis(b),
        Kind::Iso2022Jp => check_iso2022jp(b),
        _ => units(enc, b).iter().all(|u| !u.is_bad()),
    }
}

/// `mb_check_str_encoding`: for UTF-8, a string carrying `IS_STR_VALID_UTF8`
/// is valid without decoding (that is how encoded surrogates mbstring wrote
/// out pass the check).
pub(crate) fn valid_str(enc: Enc, s: &ZStr) -> bool {
    if enc.kind == Kind::Utf8 {
        s.check_utf8()
    } else {
        valid(enc, s.as_bytes())
    }
}

/// `php_mb_mbchar_bytes`: byte length of the character starting at `b`.
#[cfg(feature = "ext-mbstring")]
pub(crate) fn char_bytes(enc: Enc, b: u8) -> usize {
    match enc.kind {
        Kind::Ucs2 | Kind::Ucs2Be | Kind::Ucs2Le => 2,
        Kind::Ucs4 | Kind::Ucs4Be | Kind::Ucs4Le | Kind::Utf32 | Kind::Utf32Be | Kind::Utf32Le => 4,
        k => mb_tables::mblen(k).map_or(1, |t| t[b as usize] as usize),
    }
}

fn mb_check_encoding(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(enc) = enc_arg(vm, a, 1, 2) else {
        return Zval::Bool(false);
    };
    fn walk(vm: &mut Vm, arr: &ArrayHandle, enc: Enc, seen: &mut Vec<usize>) -> bool {
        if vm.stack_overflow() {
            return false;
        }
        let id = ArrayHandle::as_ptr(arr) as usize;
        if seen.contains(&id) {
            vm.warn("mb_check_encoding(): Cannot not handle circular references");
            return false;
        }
        seen.push(id);
        let mut ok = true;
        for (k, v) in arr.iter() {
            if let Key::Str(s) = &*k
                && !valid_str(enc, s)
            {
                ok = false;
                break;
            }
            let val = match &*v {
                Zval::Ref(r) => r.get(),
                other => other.clone(),
            };
            match &val {
                Zval::Str(s) => {
                    if !valid_str(enc, s) {
                        ok = false;
                        break;
                    }
                }
                Zval::Arr(inner) => {
                    if !walk(vm, inner, enc, seen) {
                        ok = false;
                        break;
                    }
                }
                Zval::Long(_) | Zval::Double(_) | Zval::Null | Zval::Bool(_) => {}
                _ => {
                    ok = false;
                    break;
                }
            }
        }
        seen.pop();
        ok
    }
    match a.deref_value(0) {
        None | Some(Zval::Null) => {
            vm.deprecated(
                "mb_check_encoding(): Calling mb_check_encoding() without argument is deprecated",
            );
            Zval::Bool(vm.ext.mb_illegal_chars == 0)
        }
        Some(Zval::Str(s)) => Zval::Bool(valid_str(enc, &s)),
        Some(Zval::Arr(arr)) => Zval::Bool(walk(vm, &arr, enc, &mut Vec::new())),
        _ => Zval::Bool(true),
    }
}

fn mb_detect_encoding(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let st = bytes_arg(vm, a, 0);
    let list = if has_arg(a, 1) && !matches!(arg(a, 1), Zval::Null) {
        match parse_encoding_list(vm, &arg(a, 1), 2, "encodings") {
            Some(l) => l,
            None => return Zval::Bool(false),
        }
    } else {
        detect_order(vm)
    };
    if list.is_empty() {
        vm.value_error(
            "mb_detect_encoding(): Argument #2 ($encodings) must specify at least one encoding",
        );
        return Zval::Bool(false);
    }
    let strict = has_arg(a, 2) && crate::vm::ops::truthy(&arg(a, 2));
    // remove_non_encodings_from_elist: byte encodings never win detection
    let mut list = list;
    list.retain(|e| !is_non_encoding(e));
    // mb_detect_encoding(): passing mb_list_encodings() itself means the order
    // of the candidates is not significant
    let order_significant = !list_is_all_encodings(&arg(a, 1));
    match guess(&st, &list, strict, order_significant) {
        Some(e) => Zval::Str(ZStr::from(e.name)),
        None => Zval::Bool(false),
    }
}

/// `make_conversion_map`: `$map` is read as flat groups of
/// (lo, hi, offset, mask).
fn convmap(vm: &mut Vm, a: &CallArgs) -> Option<Vec<u32>> {
    let Zval::Arr(arr) = arg(a, 1) else {
        return Some(Vec::new());
    };
    if arr.len() % 4 != 0 {
        vm.arg_value_error(2, "must have a multiple of 4 elements");
        return None;
    }
    let mut m = Vec::with_capacity(arr.len());
    for v in arr.values() {
        let Some(n) = try_long(&v.deref()) else {
            vm.arg_value_error(2, "must only be composed of values of type int");
            return None;
        };
        m.push(n as u32);
    }
    Some(m)
}

/// `zval_try_get_long`
fn try_long(v: &Zval) -> Option<i64> {
    match v {
        Zval::Long(i) => Some(*i),
        Zval::Null | Zval::Bool(false) => Some(0),
        Zval::Bool(true) => Some(1),
        Zval::Double(d) => Some(*d as i64),
        Zval::Str(s) => crate::vm::ops::is_numeric_str(s.as_bytes(), true).map(|n| match n.num {
            crate::vm::ops::Num::Long(i) => i,
            crate::vm::ops::Num::Double(d) => d as i64,
        }),
        _ => None,
    }
}

/// `html_numeric_entity_convert`
fn entity_convert(w: u32, map: &[u32]) -> Option<u32> {
    map.as_chunks::<4>()
        .0
        .iter()
        .find_map(|m| (w >= m[0] && w <= m[1]).then(|| w.wrapping_add(m[2]) & m[3]))
}

/// `html_numeric_entity_deconvert`
fn entity_deconvert(n: u32, map: &[u32]) -> Option<u32> {
    map.as_chunks::<4>().0.iter().find_map(|m| {
        let cp = n.wrapping_sub(m[2]);
        (cp >= m[0] && cp <= m[1]).then_some(cp)
    })
}

const DEC_ENTITY_MINLEN: usize = 3;
const HEX_ENTITY_MINLEN: usize = 4;
const DEC_ENTITY_MAXLEN: usize = 12;
const HEX_ENTITY_MAXLEN: usize = 11;

fn hex_val(w: u32) -> Option<u32> {
    match w {
        0x30..=0x39 => Some(w - 0x30),
        0x41..=0x46 => Some(w - 0x41 + 10),
        0x61..=0x66 => Some(w - 0x61 + 10),
        _ => None,
    }
}

fn mb_encode_numericentity(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let st = bytes_arg(vm, a, 0);
    let Some(e) = enc_arg(vm, a, 2, 3) else {
        return Zval::Null;
    };
    let Some(map) = convmap(vm, a) else {
        return Zval::Null;
    };
    let hex = has_arg(a, 3) && crate::vm::ops::truthy(&arg(a, 3));
    let mut out: Vec<u32> = Vec::new();
    for u in units(e, &st) {
        let Some(w) = entity_convert(u.cp, &map) else {
            out.push(u.cp);
            continue;
        };
        out.push(b'&' as u32);
        out.push(b'#' as u32);
        if hex {
            out.push(b'x' as u32);
        }
        let digits = if hex {
            format!("{w:X}")
        } else {
            format!("{w}")
        };
        out.extend(digits.bytes().map(|b| b as u32));
        out.push(b';' as u32);
    }
    // `html_numeric_entity_encode` writes through `mb_convert_buf` sized at
    // the input length.
    let bytes = encode_cps(e, &out, mode(vm));
    if mb_convert_buf_oom(st.len(), bytes.len()) {
        return Zval::Str(ZStr::empty());
    }
    Zval::Str(out_zstr(e, bytes))
}

fn mb_decode_numericentity(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let st = bytes_arg(vm, a, 0);
    let Some(e) = enc_arg(vm, a, 2, 3) else {
        return Zval::Null;
    };
    let Some(map) = convmap(vm, a) else {
        return Zval::Null;
    };
    let w: Vec<u32> = units(e, &st).iter().map(|u| u.cp).collect();
    let n = w.len();
    let mut out: Vec<u32> = Vec::new();
    let mut p = 0;
    while p < n {
        if w[p] != b'&' as u32 {
            out.push(w[p]);
            p += 1;
            continue;
        }
        let mut p2 = p + 1;
        if p2 < n && w[p2] == b'#' as u32 {
            p2 += 1;
            let hex = p2 < n && w[p2] == b'x' as u32;
            if hex {
                p2 += 1;
                while p2 < n && hex_val(w[p2]).is_some() {
                    p2 += 1;
                }
            } else {
                while p2 < n && (0x30..=0x39).contains(&w[p2]) {
                    p2 += 1;
                }
            }
            let len = p2 - p;
            let (min, max) = if hex {
                (HEX_ENTITY_MINLEN, HEX_ENTITY_MAXLEN)
            } else {
                (DEC_ENTITY_MINLEN, DEC_ENTITY_MAXLEN)
            };
            let mut valid = (min..=max).contains(&len);
            let mut value: u32 = 0;
            if valid {
                for &d in &w[p + if hex { 3 } else { 2 }..p2] {
                    if !hex && value > 0x1999_9999 {
                        valid = false;
                        break;
                    }
                    value = value * if hex { 16 } else { 10 }
                        + if hex {
                            hex_val(d).unwrap()
                        } else {
                            d - b'0' as u32
                        };
                }
            }
            match entity_deconvert(value, &map).filter(|_| valid) {
                Some(cp) => {
                    out.push(cp);
                    if p2 < n && w[p2] == b';' as u32 {
                        p2 += 1;
                    }
                }
                None => out.extend_from_slice(&w[p..p2]),
            }
        } else {
            out.push(b'&' as u32);
        }
        p = p2;
    }
    Zval::Str(out_zstr(e, encode_cps(e, &out, mode(vm))))
}

/// `mime_char_needs_qencode`: only `!*+-/` and alphanumerics stay as they are.
fn needs_qencode(c: u8) -> bool {
    !matches!(c, b'!' | b'*' | b'+' | b'-' | b'/' | b'A'..=b'Z' | b'a'..=b'z')
}

/// `transfer_encoded_size`.
fn transfer_size(src: &[u8], base64: bool) -> usize {
    if base64 {
        src.len().div_ceil(3) * 4
    } else {
        src.iter()
            .map(|&c| if needs_qencode(c) { 3 } else { 1 })
            .sum()
    }
}

/// `transfer_encode_mime_bytes`.
fn transfer_encode(src: &[u8], out: &mut Vec<u8>, base64: bool) {
    if base64 {
        use base64::Engine;
        out.extend_from_slice(
            base64::engine::general_purpose::STANDARD
                .encode(src)
                .as_bytes(),
        );
    } else {
        for &c in src {
            if needs_qencode(c) {
                out.extend_from_slice(format!("={c:02X}").as_bytes());
            } else {
                out.push(c);
            }
        }
    }
}

/// `mb_mime_header_encode`.
fn mime_header_encode(
    input: &[u8],
    incode: Enc,
    outcode: Enc,
    base64: bool,
    linefeed: &[u8],
    indent: i64,
) -> Vec<u8> {
    if input.is_empty() {
        return Vec::new();
    }
    let indent = if (0..74).contains(&indent) {
        indent as usize
    } else {
        0
    };
    let lf: Vec<u8> = linefeed
        .iter()
        .take(8)
        .take_while(|&&c| c != 0)
        .copied()
        .collect();
    let wchars: Vec<u32> = units(incode, input).iter().map(|u| u.cp).collect();

    // an ASCII string with no spaces (bar leading ones) passes through untouched
    let mut leading = true;
    for &w in &wchars {
        if leading {
            if w == b' ' as u32 {
                continue;
            }
            leading = false;
        }
        if !(0x21..=0x7E).contains(&w) || w == b'=' as u32 || w == b'?' as u32 || w == b'_' as u32 {
            return mime_encode_wchars(&wchars, outcode, base64, &lf, indent);
        }
    }
    input.to_vec()
}

/// the ASCII prefix of `mb_mime_header_encode`, then its transfer encoding.
/// `wchar_buf` is only 90 codepoints wide, which decides where a word that is
/// too long for one buffer switches to transfer encoding.
fn mime_encode_wchars(
    wchars: &[u32],
    outcode: Enc,
    base64: bool,
    lf: &[u8],
    indent0: usize,
) -> Vec<u8> {
    const BUF: usize = 90;
    const MIN: usize = 5;
    let all = wchars.len();
    let mut wbuf = vec![0u32; BUF];
    let mut in_pos = 0usize;
    let mut offset = 0usize;
    let mut out: Vec<u8> = Vec::new();
    let mut indent = indent0;
    let mut line_start = 0usize;

    while in_pos < all {
        let fill = (BUF - offset).min(all - in_pos);
        wbuf[offset..offset + fill].copy_from_slice(&wchars[in_pos..in_pos + fill]);
        in_pos += fill;
        let e = offset + fill;
        let mut p = 0usize;
        let mut word_start = 0usize;

        while p < e && wbuf[p] == b' ' as u32 && p - word_start <= 74 {
            p += 1;
        }
        let mut mime = false;
        while p < e {
            let w = wbuf[p];
            p += 1;
            if !(0x20..=0x7E).contains(&w)
                || w == b'?' as u32
                || w == b'=' as u32
                || w == b'_' as u32
                || (w == b' ' as u32 && p - word_start > 74)
            {
                mime = true;
                break;
            } else if w == b' ' as u32 {
                if out.len() - line_start + (p - word_start) + indent > 75 {
                    out.extend_from_slice(lf);
                    out.push(b' ');
                    indent = 0;
                    line_start = out.len();
                } else if !out.is_empty() {
                    out.push(b' ');
                }
                while word_start < p - 1 {
                    out.push((wbuf[word_start] & 0xFF) as u8);
                    word_start += 1;
                }
                word_start += 1;
                while p < e && wbuf[p] == b' ' as u32 {
                    p += 1;
                }
            }
        }
        if mime || (in_pos < all && word_start < MIN) {
            // feed_and_mime_encode, then transfer-encode the rest of the input
            if out.len() - line_start + indent + outcode.mime.len() > 55 {
                out.extend_from_slice(lf);
                out.push(b' ');
                indent = 0;
                line_start = out.len();
            } else if !out.is_empty() {
                out.push(b' ');
            }
            return Mime::new(wchars, in_pos, out, outcode, base64, lf, indent, line_start)
                .run(wbuf, e, word_start);
        }
        if in_pos < all {
            offset = e - word_start;
            if offset > 0 {
                wbuf.copy_within(word_start..e, 0);
            }
        } else {
            if word_start < e && !out.is_empty() {
                if out.len() - line_start + (p - word_start) + indent > 74 {
                    out.extend_from_slice(lf);
                    out.push(b' ');
                } else {
                    out.push(b' ');
                }
            }
            while word_start < e {
                out.push((wbuf[word_start] & 0xFF) as u8);
                word_start += 1;
            }
            return out;
        }
    }
    out
}

const MIME_BUF: usize = 90;
const MIME_MIN: usize = 5;

/// the `mime_encoding_needed` loop: `=?charset?B|Q?…?=` lines of at most 76
/// characters. Each line is a binary search for the most characters which fit.
struct Mime<'a> {
    wchars: &'a [u32],
    in_pos: usize,
    outcode: Enc,
    base64: bool,
    lf: &'a [u8],
    out: Vec<u8>,
    indent: usize,
    line_start: usize,
}

impl<'a> Mime<'a> {
    #[allow(clippy::too_many_arguments)]
    fn new(
        wchars: &'a [u32],
        in_pos: usize,
        out: Vec<u8>,
        outcode: Enc,
        base64: bool,
        lf: &'a [u8],
        indent: usize,
        line_start: usize,
    ) -> Mime<'a> {
        Mime {
            wchars,
            in_pos,
            outcode,
            base64,
            lf,
            out,
            indent,
            line_start,
        }
    }

    /// `wbuf[..e]` holds the codepoints left to encode, starting at `p`
    fn run(mut self, mut wbuf: Vec<u32>, mut e: usize, mut p: usize) -> Vec<u8> {
        let all = self.wchars.len();
        let mut offset = e - p;
        let mut refill = MIME_BUF - offset >= MIME_MIN;
        if refill {
            wbuf.copy_within(p..e, 0);
        }
        loop {
            if refill {
                let fill = (MIME_BUF - offset).min(all - self.in_pos);
                wbuf[offset..offset + fill]
                    .copy_from_slice(&self.wchars[self.in_pos..self.in_pos + fill]);
                self.in_pos += fill;
                p = 0;
                e = offset + fill;
                refill = false;
            }
            self.out.extend_from_slice(b"=?");
            self.out.extend_from_slice(self.outcode.mime.as_bytes());
            self.out
                .extend_from_slice(if self.base64 { b"?B?" } else { b"?Q?" });
            let mut n = 12usize;
            // the C computes this in size_t, so an indent past the margin fits anything
            let avail = 73i64 - self.indent as i64 - (self.out.len() - self.line_start) as i64;
            let fits = |sz: usize| avail < 0 || sz as i64 <= avail;
            let mut enc = Encoder::new(self.outcode, Mode::Char(b'?' as u32));
            loop {
                n = n.min(e - p);
                let mut trial = enc.clone();
                for &w in &wbuf[p..p + n] {
                    trial.push(w);
                }
                let flushed = trial.clone().finish();
                // `tmppos == 0`: nothing accepted on this line yet. The ISO-2022
                // encoders defer their bytes to `finish`, so `out` can be empty
                // even after accepting characters.
                let empty = enc.out.is_empty() && enc.buf.is_empty();
                if fits(transfer_size(&flushed, self.base64)) || (n == 1 && empty) {
                    p += n;
                    if p == e {
                        transfer_encode(&flushed, &mut self.out, self.base64);
                        self.out.extend_from_slice(b"?=");
                        return self.out;
                    }
                    enc = trial;
                } else if n == 1 {
                    let last = enc.finish();
                    transfer_encode(&last, &mut self.out, self.base64);
                    self.out.extend_from_slice(b"?=");
                    self.indent = 0;
                    if self.in_pos >= all && p >= e {
                        return self.out;
                    }
                    self.out.extend_from_slice(self.lf);
                    self.out.push(b' ');
                    self.line_start = self.out.len();
                    offset = e - p;
                    if self.in_pos < all && MIME_BUF - offset >= MIME_MIN {
                        wbuf.copy_within(p..e, 0);
                        refill = true;
                    }
                    break;
                } else {
                    n = (n >> 1).max(1);
                }
            }
        }
    }
}

/// `mime_header_decode_encoded_word`; returns the offset just past the word.
fn decode_encoded_word(src: &[u8], p: usize, enc: &mut CodecOut) -> Option<usize> {
    let e = src.len();
    if e - p < 6 {
        return None;
    }
    let cs = p + 2;
    let cs_end = cs + src[cs..].iter().position(|&c| c == b'?')?;
    let kind = src[cs_end + 1];
    if cs_end + 2 >= e || src[cs_end + 2] != b'?' {
        return None;
    }
    let incode = lookup(&src[cs..cs_end])?;
    let start = cs_end + 3;
    let end = match src[start..].windows(2).position(|w| w == b"?=") {
        Some(i) => start + i,
        None if src[e - 1] == b'?' => e - 1,
        None => e,
    }
    .max(start);

    let data = start..end;
    let bytes: Vec<u8> = if kind == b'Q' || kind == b'q' {
        let mut out = Vec::new();
        let mut p = data.start;
        while p < data.end {
            let c = src[p];
            p += 1;
            if c == b'_' {
                out.push(b' ');
            } else if c == b'=' && data.end - p >= 2 {
                let (c2, c3) = (src[p], src[p + 1]);
                p += 2;
                match (hex_val(c2 as u32), hex_val(c3 as u32)) {
                    (Some(a), Some(b)) => out.push((a << 4 | b) as u8),
                    _ if c2 == b'\r' => {
                        if c3 != b'\n' {
                            p -= 1;
                        }
                    }
                    _ if c2 == b'\n' => p -= 1,
                    _ => out.push(b'='),
                }
            } else {
                out.push(c);
            }
        }
        out
    } else if kind == b'B' || kind == b'b' {
        let mut out = Vec::new();
        let mut bits = 0u32;
        let mut cache = 0u32;
        for &c in &src[data] {
            if matches!(c, b'\r' | b'\n' | b' ' | b'\t' | b'=') {
                continue;
            }
            let Some(d) = base64_val(c) else {
                out.push(b'?');
                continue;
            };
            bits += 6;
            cache = (cache << 6) | d;
            if bits == 24 {
                out.push((cache >> 16) as u8);
                out.push((cache >> 8) as u8);
                out.push(cache as u8);
                bits = 0;
                cache = 0;
            }
        }
        if bits == 18 {
            out.push((cache >> 10) as u8);
            out.push((cache >> 2) as u8);
        } else if bits == 12 {
            out.push((cache >> 4) as u8);
        }
        out
    } else {
        return None;
    };

    let cps: Vec<u32> = units(incode, &bytes).into_iter().map(|u| u.cp).collect();
    for chunk in cps.chunks(128) {
        enc.push_chunk(chunk);
    }
    // the word is terminated by `?=` when it was found, otherwise by e
    Some(if end + 2 <= e { end + 2 } else { e })
}

fn base64_val(c: u8) -> Option<u32> {
    match c {
        b'A'..=b'Z' => Some((c - b'A') as u32),
        b'a'..=b'z' => Some((c - b'a' + 26) as u32),
        b'0'..=b'9' => Some((c - b'0' + 52) as u32),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

/// `mb_mime_header_decode`.
fn mb_decode_mimeheader(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let st = bytes_arg(vm, a, 0);
    let e = st.len();
    // `mb_convert_buf_init(&buf, ZSTR_LEN(input))` runs before the scan.
    if mb_convert_buf_oom(e, e) {
        return Zval::Str(ZStr::empty());
    }
    // mb_convert_buf: the output codec's from_wchar, flushed with `end` even
    // when nothing was written, which is what emits uuencode's "begin" line
    let mut out = CodecOut::new(current(vm), Mode::Char(b'?' as u32));
    let mut p = 0usize;
    let mut space_pending = false;
    while p < e {
        let c = st[p];
        if c == b'='
            && e - p >= 6
            && st[p + 1] == b'?'
            && let Some(i) = st[p + 2..].iter().position(|&x| x == b'?')
            && e - (p + 2 + i) >= 3
            && let Some(np) = decode_encoded_word(&st, p, &mut out)
        {
            p = np;
            space_pending = false;
            if p < e && matches!(st[p], b'\n' | b'\r' | b'\t' | b' ') {
                while p < e && matches!(st[p], b'\n' | b'\r' | b'\t' | b' ') {
                    p += 1;
                }
                space_pending = true;
            }
            continue;
        }
        if space_pending {
            out.push_chunk(&[b' ' as u32]);
            space_pending = false;
        }
        if c != b'\n' && c != b'\r' {
            let mut end = p + 1;
            while end < e && st[end] != b'=' && st[end] != b'\n' && st[end] != b'\r' {
                end += 1;
            }
            // a run of ASCII; bytes >= 0x80 are not
            let run: Vec<u32> = st[p..end]
                .iter()
                .map(|&b| if b < 0x80 { b as u32 } else { BAD })
                .collect();
            for chunk in run.chunks(128) {
                out.push_chunk(chunk);
            }
            p = end;
        }
        if p < e && (st[p] == b'\n' || st[p] == b'\r') {
            while p < e && matches!(st[p], b'\n' | b'\r' | b'\t' | b' ') {
                p += 1;
            }
            // a whitespace run at the very end is dropped
            if p < e {
                out.push_chunk(&[b' ' as u32]);
            }
        }
    }
    let out = out.finish();
    Zval::Str(out_zstr(current(vm), out))
}

fn mb_encode_mimeheader(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let st = bytes_arg(vm, a, 0);
    let mut base64 = true;
    let charset = match a.get(1).as_deref() {
        Some(Zval::Str(s)) => {
            let name = s.to_vec();
            let Some(e) = lookup(&name) else {
                vm.value_error(format!(
                    "mb_encode_mimeheader(): Argument #2 ($encoding) must be a valid encoding, \"{}\" given",
                    String::from_utf8_lossy(&name)
                ));
                return Zval::Null;
            };
            if e.mime.is_empty() || e.kind == Kind::QPrint {
                vm.value_error(format!(
                    "mb_encode_mimeheader(): Argument #2 ($charset) \"{}\" cannot be used for MIME header encoding",
                    String::from_utf8_lossy(&name)
                ));
                return Zval::Null;
            }
            e
        }
        _ => {
            let (e, b) = language_mail(language(vm));
            base64 = b;
            e
        }
    };
    if let Some(Zval::Str(s)) = a.get(2).as_deref()
        && !s.is_empty()
    {
        base64 = !matches!(s.as_bytes()[0], b'Q' | b'q');
    }
    let lf = match a.get(3).as_deref() {
        Some(Zval::Str(s)) => s.to_vec(),
        _ => b"\r\n".to_vec(),
    };
    let indent = match a.get(4) {
        Some(v) if has_arg(a, 4) => to_long(&v),
        _ => 0,
    };
    let out = mime_header_encode(&st, current(vm), charset, base64, &lf, indent);
    if crate::mem::demand_string_bytes(out.len()) {
        return Zval::Null;
    }
    Zval::Str(ZStr::new(out))
}

/// the `mail_charset` and `mail_header_encoding` of `mbfl_language_ptr_table`
fn language_mail(lang: &str) -> (Enc, bool) {
    match lang {
        "Japanese" => (lookup(b"ISO-2022-JP").unwrap(), true),
        "Korean" => (lookup(b"ISO-2022-KR").unwrap_or(current_utf8()), true),
        "Simplified Chinese" | "Traditional Chinese" => (lookup(b"Big5").unwrap(), true),
        "English" => (lookup(b"ISO-8859-1").unwrap(), false),
        "German" => (lookup(b"ISO-8859-15").unwrap(), false),
        "Russian" => (lookup(b"KOI8-R").unwrap(), false),
        "Ukrainian" => (lookup(b"KOI8-U").unwrap(), false),
        "Armenian" => (lookup(b"ArmSCII-8").unwrap(), false),
        "Turkish" => (lookup(b"ISO-8859-9").unwrap(), false),
        _ => (lookup(b"UTF-8").unwrap(), true),
    }
}

fn current_utf8() -> Enc {
    lookup(b"UTF-8").unwrap()
}

// ---- output encoding -------------------------------------------------------------------

/// `php_mb_get_encoding_or_pass`: outer None = unknown, inner None = `pass`.
/// The sentinel is the whole name (`encoding_name_len == strlen("pass")`);
/// a shorter prefix such as `"pa"` is not `pass` (GH-23958). Name lookup is
/// case-insensitive, so `"PASS"` is the same encoding.
pub(crate) fn encoding_or_pass(name: &[u8]) -> Option<Option<ZStr>> {
    if name.eq_ignore_ascii_case(b"pass") {
        return Some(None);
    }
    lookup(name).map(|e| Some(ZStr::from(e.name)))
}

/// `_php_mb_ini_mbstring_http_output_set`: `pass` or an encoding name, read
/// at the value's full length; an unknown name fails without a message.
pub(crate) fn ini_encoding(name: &[u8]) -> Option<Option<ZStr>> {
    encoding_or_pass(name)
}

/// `php_get_output_encoding`: output_encoding, then default_charset, then UTF-8.
fn output_encoding_name<'a>(vm: &'a Vm<'_>) -> &'a [u8] {
    for k in [b"output_encoding".as_slice(), b"default_charset"] {
        if let Some(v) = vm.ini.get(k).filter(|v| !v.is_empty()) {
            return v.as_bytes();
        }
    }
    b"UTF-8"
}

/// `MBSTRG(current_http_output_encoding)`: None = `pass`.
pub(crate) fn http_output_encoding(vm: &Vm) -> Option<ZStr> {
    if vm.ext.mb_http_output_set {
        return vm.ext.mb_http_output.clone();
    }
    encoding_or_pass(output_encoding_name(vm)).unwrap_or(None)
}

fn mb_http_output(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    match a.first().as_deref() {
        Some(Zval::Null) | None => match http_output_encoding(vm) {
            Some(e) => Zval::Str(e),
            None => Zval::from("pass"),
        },
        Some(Zval::Str(s)) => match encoding_or_pass(s.as_bytes()) {
            Some(enc) => {
                vm.ext.mb_http_output_set = true;
                vm.ext.mb_http_output = enc;
                Zval::Bool(true)
            }
            None => {
                vm.value_error(format!(
                    "mb_http_output(): Argument #1 ($encoding) must be a valid encoding, \"{}\" given",
                    String::from_utf8_lossy(s.as_bytes())
                ));
                Zval::Bool(false)
            }
        },
        _ => Zval::Bool(false),
    }
}

fn mb_output_handler(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let str = match arg(a, 0) {
        Zval::Str(s) => s,
        _ => return Zval::Str(ZStr::empty()),
    };
    let status = to_long(&arg(a, 1));
    let Some(out_name) = http_output_encoding(vm) else {
        return Zval::Str(str);
    };

    if status & OB_START != 0 && (vm.send_default_content_type || conv_mimetype(vm).is_some()) {
        vm.ext.mb_outconv_enabled = true;
    }
    if !vm.ext.mb_outconv_enabled {
        return Zval::Str(str);
    }

    let out_enc = lookup(out_name.as_bytes()).unwrap_or_else(utf8);
    let from = current(vm);
    let output = if matches!(out_enc.kind, Kind::HtmlEntities) {
        let cps = if is_codec(from.kind) {
            codec_decode(from.kind, str.as_bytes())
        } else {
            conversion_codepoints(from, str.as_bytes(), mode(vm))
        };
        html_encode::<ByteBuffer>(&cps)
    } else {
        convert(vm, from, out_enc, str.as_bytes()).into()
    };
    if status & OB_FINAL != 0 {
        vm.ext.mb_outconv_enabled = false;
    }
    Zval::Str(ZStr::from_buffer(output))
}

/// `mbstring.http_output_conv_mimetypes` matched against the Content-Type.
fn conv_mimetype(vm: &mut Vm) -> Option<Vec<u8>> {
    let pattern = match vm
        .ini
        .get(b"mbstring.http_output_conv_mimetypes".as_slice())
    {
        Some(v) => {
            let t = v.as_bytes();
            let start = t.iter().position(|c| !c.is_ascii_whitespace())?;
            let end = t.iter().rposition(|c| !c.is_ascii_whitespace())? + 1;
            t[start..end].to_vec()
        }
        None => b"^(text/|application/xhtml\\+xml)".to_vec(),
    };
    let mimetype = vm.mimetype.clone()?;
    if super::pcre::match_caseless(vm, &pattern, mimetype.as_bytes())? {
        let m = mimetype.as_bytes();
        Some(match m.iter().position(|&c| c == b';') {
            Some(i) => m[..i].to_vec(),
            None => m.to_vec(),
        })
    } else {
        None
    }
}

pub static FUNCS: &[crate::builtins::signatures::Function] = &[
    php_function!("mbstring", mb_internal_encoding(
        php_param!(encoding: (null|string) = php_default!(null))
    ) -> (bool|string)),
    php_function!("mbstring", mb_get_info(
        php_param!("type": string = ("'all'", crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"all")))))
    ) -> (null|false|int|string|array)),
    php_function!("mbstring", mb_substitute_character(
        php_param!(substitute_character: (null|int|string) = php_default!(null))
    ) -> (bool|int|string)),
    php_function!("mbstring", mb_language(php_param!(language: (null|string) = php_default!(null))) -> (bool|string)),
    php_function!("mbstring", mb_http_output(php_param!(encoding: (null|string) = php_default!(null))) -> (bool|string)),
    php_function!("mbstring", mb_http_input(
        php_param!("type": (null|string) = php_default!(null))
    ) -> (false|string|array)),
    php_function!("mbstring", mb_parse_str(php_param!(string: string), php_param!(&result: none)) -> bool),
    #[cfg(not(target_os = "wasi"))]
    php_function!("mbstring", mb_send_mail(
        php_param!(to: string),
        php_param!(subject: string),
        php_param!(message: string),
        php_param!(additional_headers: (string|array) = ("[]", crate::constexpr::CExpr::Lit(crate::builtins::signatures::empty_array_default()))),
        php_param!(additional_params: (null|string) = php_default!(null))
    ) -> bool),
    php_function!("mbstring", mb_list_encodings() -> array),
    php_function!("mbstring", mb_encoding_aliases(php_param!(encoding: string)) -> array),
    php_function!("mbstring", mb_preferred_mime_name(php_param!(encoding: string)) -> (false|string)),
    php_function!("mbstring", mb_encode_mimeheader(
        php_param!(string: string),
        php_param!(charset: (null|string) = php_default!(null)),
        php_param!(transfer_encoding: (null|string) = php_default!(null)),
        php_param!(newline: string = ("\"\\r\\n\"", crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"\x0d\x0a"))))),
        php_param!(indent: int = php_default!(0))
    ) -> string),
    php_function!("mbstring", mb_decode_mimeheader(php_param!(string: string)) -> string),
    php_function!("mbstring", mb_detect_order(
        php_param!(encoding: (null|string|array) = php_default!(null))
    ) -> (bool|array)),
    php_function!("mbstring", mb_detect_encoding(
        php_param!(string: string),
        php_param!(encodings: (null|string|array) = php_default!(null)),
        php_param!(strict: bool = php_default!(false))
    ) -> (false|string)),
    php_function!("mbstring", mb_check_encoding(
        php_param!(value: (null|string|array) = php_default!(null)),
        php_param!(encoding: (null|string) = php_default!(null))
    ) -> bool),
    php_function!("mbstring", mb_encode_numericentity(
        php_param!(string: string),
        php_param!(map: array),
        php_param!(encoding: (null|string) = php_default!(null)),
        php_param!(hex: bool = php_default!(false))
    ) -> string),
    php_function!("mbstring", mb_decode_numericentity(
        php_param!(string: string),
        php_param!(map: array),
        php_param!(encoding: (null|string) = php_default!(null))
    ) -> string),
    php_function!("mbstring", mb_convert_encoding(
        php_param!(string: (string|array)),
        php_param!(to_encoding: string),
        php_param!(from_encoding: (null|string|array) = php_default!(null))
    ) -> (false|string|array)),
    php_function!("mbstring", mb_convert_variables(
        php_param!(to_encoding: string),
        php_param!(from_encoding: (string|array)),
        php_param!(&var: mixed),
        php_param!(&...vars: mixed)
    ) -> (false|string)),
    php_function!("mbstring", mb_strlen(
        php_param!(string: string),
        php_param!(encoding: (null|string) = php_default!(null))
    ) -> int),
    php_function!("mbstring", mb_substr(
        php_param!(string: string),
        php_param!(start: int),
        php_param!(length: (null|int) = php_default!(null)),
        php_param!(encoding: (null|string) = php_default!(null))
    ) -> string),
    php_function!("mbstring", mb_strcut(
        php_param!(string: string),
        php_param!(start: int),
        php_param!(length: (null|int) = php_default!(null)),
        php_param!(encoding: (null|string) = php_default!(null))
    ) -> string),
    php_function!("mbstring", mb_str_split(
        php_param!(string: string),
        php_param!(length: int = php_default!(1)),
        php_param!(encoding: (null|string) = php_default!(null))
    ) -> array),
    php_function!("mbstring", mb_strpos(
        php_param!(haystack: string),
        php_param!(needle: string),
        php_param!(offset: int = php_default!(0)),
        php_param!(encoding: (null|string) = php_default!(null))
    ) -> (false|int)),
    php_function!("mbstring", mb_stripos(
        php_param!(haystack: string),
        php_param!(needle: string),
        php_param!(offset: int = php_default!(0)),
        php_param!(encoding: (null|string) = php_default!(null))
    ) -> (false|int)),
    php_function!("mbstring", mb_strrpos(
        php_param!(haystack: string),
        php_param!(needle: string),
        php_param!(offset: int = php_default!(0)),
        php_param!(encoding: (null|string) = php_default!(null))
    ) -> (false|int)),
    php_function!("mbstring", mb_strripos(
        php_param!(haystack: string),
        php_param!(needle: string),
        php_param!(offset: int = php_default!(0)),
        php_param!(encoding: (null|string) = php_default!(null))
    ) -> (false|int)),
    php_function!("mbstring", mb_strstr(
        php_param!(haystack: string),
        php_param!(needle: string),
        php_param!(before_needle: bool = php_default!(false)),
        php_param!(encoding: (null|string) = php_default!(null))
    ) -> (false|string)),
    php_function!("mbstring", mb_stristr(
        php_param!(haystack: string),
        php_param!(needle: string),
        php_param!(before_needle: bool = php_default!(false)),
        php_param!(encoding: (null|string) = php_default!(null))
    ) -> (false|string)),
    php_function!("mbstring", mb_strrchr(
        php_param!(haystack: string),
        php_param!(needle: string),
        php_param!(before_needle: bool = php_default!(false)),
        php_param!(encoding: (null|string) = php_default!(null))
    ) -> (false|string)),
    php_function!("mbstring", mb_strrichr(
        php_param!(haystack: string),
        php_param!(needle: string),
        php_param!(before_needle: bool = php_default!(false)),
        php_param!(encoding: (null|string) = php_default!(null))
    ) -> (false|string)),
    php_function!("mbstring", mb_substr_count(
        php_param!(haystack: string),
        php_param!(needle: string),
        php_param!(encoding: (null|string) = php_default!(null))
    ) -> int),
    php_function!("mbstring", mb_convert_case(
        php_param!(string: string),
        php_param!(mode: int),
        php_param!(encoding: (null|string) = php_default!(null))
    ) -> string),
    php_function!("mbstring", mb_convert_kana(
        php_param!(string: string),
        php_param!(mode: string = ("'KV'", crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"KV"))))),
        php_param!(encoding: (null|string) = php_default!(null))
    ) -> string),
    php_function!("mbstring", mb_strtoupper(
        php_param!(string: string),
        php_param!(encoding: (null|string) = php_default!(null))
    ) -> string),
    php_function!("mbstring", mb_strtolower(
        php_param!(string: string),
        php_param!(encoding: (null|string) = php_default!(null))
    ) -> string),
    php_function!("mbstring", mb_ucfirst(
        php_param!(string: string),
        php_param!(encoding: (null|string) = php_default!(null))
    ) -> string),
    php_function!("mbstring", mb_lcfirst(
        php_param!(string: string),
        php_param!(encoding: (null|string) = php_default!(null))
    ) -> string),
    php_function!("mbstring", mb_str_pad(
        php_param!(string: string),
        php_param!(length: int),
        php_param!(pad_string: string = ("' '", crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b" "))))),
        php_param!(pad_type: int = php_constant_default!(STR_PAD_RIGHT)),
        php_param!(encoding: (null|string) = php_default!(null))
    ) -> string),
    php_function!("mbstring", mb_trim(
        php_param!(string: string),
        php_param!(characters: (null|string) = php_default!(null)),
        php_param!(encoding: (null|string) = php_default!(null))
    ) -> string),
    php_function!("mbstring", mb_ltrim(
        php_param!(string: string),
        php_param!(characters: (null|string) = php_default!(null)),
        php_param!(encoding: (null|string) = php_default!(null))
    ) -> string),
    php_function!("mbstring", mb_rtrim(
        php_param!(string: string),
        php_param!(characters: (null|string) = php_default!(null)),
        php_param!(encoding: (null|string) = php_default!(null))
    ) -> string),
    php_function!("mbstring", mb_scrub(
        php_param!(string: string),
        php_param!(encoding: (null|string) = php_default!(null))
    ) -> string),
    php_function!("mbstring", mb_ord(
        php_param!(string: string),
        php_param!(encoding: (null|string) = php_default!(null))
    ) -> (false|int)),
    php_function!("mbstring", mb_chr(
        php_param!(codepoint: int),
        php_param!(encoding: (null|string) = php_default!(null))
    ) -> (false|string)),
    php_function!("mbstring", mb_strwidth(
        php_param!(string: string),
        php_param!(encoding: (null|string) = php_default!(null))
    ) -> int),
    php_function!("mbstring", mb_strimwidth(
        php_param!(string: string),
        php_param!(start: int),
        php_param!(width: int),
        php_param!(trim_marker: string = ("''", crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b""))))),
        php_param!(encoding: (null|string) = php_default!(null))
    ) -> string),
    php_function!("mbstring", mb_output_handler(php_param!(string: string), php_param!(status: int)) -> string),
];
