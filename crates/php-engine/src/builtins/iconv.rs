//! ext/iconv.
//!
//! Most codecs live in `mbstring`. This module implements iconv's fallback
//! mappings, the `//IGNORE` / `//TRANSLIT` suffixes, the
//! UCS-4LE intermediate the character functions count in, the RFC 2047 MIME
//! header functions and `ob_iconv_handler`.

mod codepages;
#[cfg(target_os = "macos")]
mod iso2022jp_macos;

use super::mb_tables::{Info, Kind};
use super::mbstring::{self, Enc};
use super::{arg, has_arg};
use crate::args::Arguments as CallArgs;
use crate::array::{Key, ZArray};
use crate::vm::Vm;
use crate::vm::ops::to_long;
use crate::zval::{ZStr, Zval};

/// `ICONV_CSNMAXLEN`
const CSNMAXLEN: usize = 64;

fn ascii() -> Enc {
    mbstring::lookup(b"ASCII").unwrap()
}

/// `php_iconv_err_t`
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum IErr {
    Success,
    WrongCharset,
    TooBig,
    IllegalSeq,
    IllegalChar,
    Unknown,
    Malformed,
    OutByBounds,
}

/// `_php_iconv_show_error`: `php_error_docref` prefixes the running function.
fn show_error(vm: &mut Vm, err: IErr, out_charset: &[u8], in_charset: &[u8]) {
    let f = vm.current_function_name();
    let p = |m: String| format!("{f}(): {m}");
    match err {
        IErr::Success => {}
        IErr::WrongCharset => vm.warn(p(format!(
            "Wrong encoding, conversion from \"{}\" to \"{}\" is not allowed",
            String::from_utf8_lossy(in_charset),
            String::from_utf8_lossy(out_charset)
        ))),
        IErr::IllegalChar => vm.notice(p(
            "Detected an incomplete multibyte character in input string".into(),
        )),
        IErr::IllegalSeq => vm.notice(p("Detected an illegal character in input string".into())),
        IErr::TooBig => vm.warn(p("Buffer length exceeded".into())),
        IErr::Malformed => vm.warn(p("Malformed string".into())),
        IErr::OutByBounds => vm.value_error(format!(
            "{f}(): Argument #3 ($offset) must be contained in argument #1 ($haystack)"
        )),
        IErr::Unknown => vm.notice(p("Unknown error (0)".into())),
    }
}

// ------------------------------------------------------------ encoding names

/// The `//IGNORE` / `//TRANSLIT` suffixes, which libiconv strips from the end
/// of a to-encoding in any order.
struct OutName {
    name: Vec<u8>,
    ignore: bool,
    translit: bool,
}

fn out_name(raw: &[u8]) -> OutName {
    let mut name = raw.to_vec();
    let mut ignore = false;
    let mut translit = false;
    loop {
        let l = name.len();
        if l >= 8 && name[l - 8..].eq_ignore_ascii_case(b"//IGNORE") {
            name.truncate(l - 8);
            ignore = true;
        } else if l >= 10 && name[l - 10..].eq_ignore_ascii_case(b"//TRANSLIT") {
            name.truncate(l - 10);
            translit = true;
        } else {
            break;
        }
    }
    OutName {
        name,
        ignore,
        translit,
    }
}

/// The encoding part of a name, before any `//` suffix.
pub(crate) fn base_name(raw: &[u8]) -> &[u8] {
    match raw.windows(2).position(|w| w == b"//") {
        Some(i) => &raw[..i],
        None => raw,
    }
}

/// Names mbstring knows but `iconv_open` rejects. libiconv's converter set is
/// smaller than mbstring's — no pseudo-codecs (HTML-ENTITIES, BASE64,
/// Quoted-Printable), no mobile-phone encodings, no Apple Shift_JIS — and a
/// handful of spellings differ (`EUC_JP` vs `EUC-JP`, `UCS2` vs `UCS-2`, the
/// `gb-18030` variant, `CP-1251` with its dash). Everything else mbstring
/// names is also a libiconv alias.
fn iconv_rejects(name: &[u8]) -> bool {
    const EXACT: &[&[u8]] = &[
        b"7bit",
        b"8bit",
        b"binary",
        b"base64",
        b"uuencode",
        b"html",
        b"html-entities",
        b"quoted-printable",
        b"qprint",
        b"euc",
        b"euc_jp",
        b"euc_cn",
        b"euc_kr",
        b"euc_tw",
        b"euc-jp-2004",
        b"euc_jp-2004",
        b"jis",
        b"jis-ms",
        b"utf7-imap",
        b"mutf-7",
        b"ucs2",
        b"ucs4",
        b"utf32",
        b"gb-18030",
        b"gb-18030-2000",
        b"gb18030-2022",
        b"cp50220raw",
        b"cp50220-raw",
        b"cp-1251",
        b"cp-1254",
        b"cp-850",
        b"cp-866",
        b"cp-936",
        b"macjapanese",
        b"x-mac-japanese",
        b"armscii8",
        b"koi8r",
        b"koi8u",
        b"iso2022jpms",
        b"iso-2022-jp-ms",
        b"sjis-2004",
        b"ibm-367",
        b"ibm-850",
        b"ibm-866",
        b"byte2be",
        b"byte2le",
        b"byte4be",
        b"byte4le",
        b"x-euc-cn",
        b"x-euc-jp",
        b"x-euc-kr",
        b"x-euc-tw",
        b"shift_jis-imode",
        b"shift_jis-kddi",
        b"shift_jis-softbank",
    ];
    let n: Vec<u8> = name.iter().map(u8::to_ascii_lowercase).collect();
    EXACT.contains(&n.as_slice())
        || n.starts_with(b"sjis-docomo")
        || n.starts_with(b"sjis-kddi")
        || n.starts_with(b"sjis-softbank")
        || n.starts_with(b"sjis-mac")
        || n.starts_with(b"sjis-mobile#")
        || n.starts_with(b"sjis2004")
        || n.starts_with(b"utf-8-docomo")
        || n.starts_with(b"utf-8-kddi")
        || n.starts_with(b"utf-8-softbank")
        || n.starts_with(b"utf-8-mobile#")
        || n.starts_with(b"utf8-docomo")
        || n.starts_with(b"utf8-kddi")
        || n.starts_with(b"utf8-softbank")
        || n.starts_with(b"x-sjis")
        || n.starts_with(b"iso-2022-jp-kddi")
        || n.starts_with(b"iso-2022-jp-mobile#")
}

/// `iconv_open`'s lookup: mbstring's tables, minus the names libiconv lacks,
/// plus the libiconv-only aliases.
pub(crate) fn lookup_iconv(name: &[u8]) -> Option<Enc> {
    // GNU's unsuffixed UCS-2 uses native byte order, without a BOM.
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    if name.eq_ignore_ascii_case(b"UCS2") || name.eq_ignore_ascii_case(b"UCS-2") {
        return mbstring::lookup(if cfg!(target_endian = "little") {
            b"UCS-2LE"
        } else {
            b"UCS-2BE"
        });
    }
    if iconv_rejects(name) {
        return None;
    }
    if let Some(e) = mbstring::lookup(name) {
        return Some(e);
    }
    if let Some(e) = codepages::lookup(name) {
        return Some(e);
    }
    // These additional EUC-KR and UTF-7 aliases belong to libiconv.
    #[cfg(not(all(target_os = "linux", target_env = "gnu")))]
    for (alias, real) in [
        ("KS_C_5601-1987", "EUC-KR"),
        ("KSC_5601", "EUC-KR"),
        ("ISO-IR-149", "EUC-KR"),
        ("UNICODE-1-1-UTF-7", "UTF-7"),
        ("csUnicode11UTF7", "UTF-7"),
    ] {
        if name.eq_ignore_ascii_case(alias.as_bytes()) {
            return mbstring::lookup(real.as_bytes());
        }
    }
    None
}

// ---------------------------------------------------------------- conversion

/// One decoded character: its codepoint, its byte span in the input and
/// whether it decoded at all.
#[derive(Clone, Copy)]
struct Ch {
    cp: u32,
    len: usize,
    /// `EINVAL`: the trailing bytes are an incomplete sequence
    incomplete: bool,
    /// `EILSEQ`: the bytes are illegal in this encoding
    illegal: bool,
}

const BAD: u32 = 0xFFFF_FFFF;

/// Decode `input` in `enc`, splitting an invalid unit into EINVAL (a short
/// trailing sequence) and EILSEQ (anything else).
fn decode(enc: Enc, input: &[u8]) -> Vec<Ch> {
    decode_units(enc, input, false)
}

fn decode_units(enc: Enc, input: &[u8], ignore: bool) -> Vec<Ch> {
    let units = mbstring::units(enc, input);
    let page = codepages::for_encoding(enc);
    let mut out: Vec<Ch> = Vec::with_capacity(units.len());
    let n = units.len();
    for (i, u) in units.iter().enumerate() {
        let bad = u.cp == BAD;
        let incomplete = bad && i + 1 == n && short_tail(enc, &input[u.start..]);
        if let Some(page) = page {
            if bad && ignore {
                continue;
            }
            if let Some(last) = out.last_mut()
                && last.len == 1
                && let Some(point) = page.compose(last.cp, u.cp)
            {
                last.cp = point;
                last.len += u.len;
                continue;
            }
        }
        out.push(Ch {
            cp: u.cp,
            len: u.len,
            incomplete,
            illegal: bad && !incomplete,
        });
    }
    out
}

/// Does `tail` end in the middle of a multibyte character (EINVAL)?
fn short_tail(enc: Enc, tail: &[u8]) -> bool {
    let Some(&first) = tail.first() else {
        return false;
    };
    let need = match enc.kind {
        Kind::Utf8 => match first {
            // The libiconv platform treats an isolated C0/C1 as incomplete.
            // glibc, selected by the Linux constant table, rejects the lead.
            0xC0..=0xC1 if !cfg!(target_os = "linux") => 2,
            0xC2..=0xDF => 2,
            0xE0..=0xEF => 3,
            0xF0..=0xF4 => 4,
            _ => return false,
        },
        #[cfg(all(target_os = "linux", target_env = "gnu"))]
        Kind::Iso2022Jp => {
            // The decoder reports a truncated escape at ESC, and a truncated
            // JIS pair at its first graphic byte, after the shift sequence.
            return matches!(tail, [0x1b] | [0x1b, b'$' | b'('] | [0x21..=0x7e]);
        }
        Kind::Utf16 | Kind::Utf16Be | Kind::Utf16Le | Kind::Ucs2 | Kind::Ucs2Be | Kind::Ucs2Le => 2,
        Kind::Utf32 | Kind::Utf32Be | Kind::Utf32Le | Kind::Ucs4 | Kind::Ucs4Be | Kind::Ucs4Le => 4,
        _ => return false,
    };
    tail.len() < need
}

/// `php_iconv_string`: convert `input` from `from` to `to`.
pub(crate) fn convert_string(input: &[u8], to: &[u8], from: &[u8]) -> (Option<Vec<u8>>, IErr) {
    let out = out_name(to);
    let Some(fenc) = lookup_iconv(base_name(from)) else {
        return (None, IErr::WrongCharset);
    };
    let Some(tenc) = lookup_iconv(&out.name) else {
        return (None, IErr::WrongCharset);
    };
    let mut cps: Vec<u32> = Vec::with_capacity(input.len());
    // `//IGNORE` drops one illegal byte at a time and resumes after it; an
    // incomplete sequence at the end is still an error (iconv.c's EINVAL arm)
    let mut pos = 0;
    while pos < input.len() {
        let chs = decode_units(fenc, &input[pos..], out.ignore);
        let mut off = 0;
        let mut skipped = false;
        for c in &chs {
            if c.illegal || c.incomplete {
                if out.ignore && c.illegal {
                    pos += off + 1;
                    skipped = true;
                    break;
                }
                return (
                    None,
                    if c.incomplete {
                        IErr::IllegalChar
                    } else {
                        IErr::IllegalSeq
                    },
                );
            }
            cps.push(c.cp);
            off += c.len;
        }
        if !skipped {
            break;
        }
    }
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    if tenc.kind == Kind::Ascii
        || tenc.name == "ISO-8859-1"
        || codepages::for_encoding(tenc).is_some()
    {
        // These GNU single-byte converters discard Unicode tags even in strict mode.
        cps.retain(|cp| !(0xE0000..=0xE007F).contains(cp));
    }
    if let Some((bytes, errors)) = codepages::encode(tenc, &cps, out.translit, out.ignore) {
        return if errors == 0 {
            (Some(bytes), IErr::Success)
        } else {
            (None, IErr::IllegalSeq)
        };
    }
    // `//IGNORE` also drops characters the target cannot represent
    let cps: Vec<u32> = if out.ignore {
        cps.into_iter()
            .filter(|&cp| {
                let text = if out.translit {
                    match transliterate(tenc, cp) {
                        Some(t) => t,
                        None => return false,
                    }
                } else {
                    vec![cp]
                };
                encode_iconv(tenc, &text).1 == 0
            })
            .collect()
    } else {
        cps
    };
    let (bytes, ok) = encode_cps(tenc, &cps, out.translit);
    if !ok {
        return (None, IErr::IllegalSeq);
    }
    (Some(bytes), IErr::Success)
}

/// Encode `cps` into `enc` the way iconv's converter does; the second value
/// is the error count.
///
/// UTF-7 needs its own encoder (`utf7_word`) for the platform-specific
/// handling of U+0000, literal `+` and the end of a Base64 run.
fn encode_iconv(enc: Enc, cps: &[u32]) -> (Vec<u8>, usize) {
    if let Some(page) = codepages::for_encoding(enc) {
        return page.encode(cps, false, false);
    }
    if let Some(repertoire) = repertoire(enc)
        && let Some(start) = cps
            .iter()
            .position(|&cp| lookup_replacement(repertoire.fallback, cp).is_some())
    {
        let mut text = Vec::with_capacity(cps.len());
        text.extend_from_slice(&cps[..start]);
        for &cp in &cps[start..] {
            if let Some(replacement) = lookup_replacement(repertoire.fallback, cp) {
                text.extend_from_slice(replacement);
            } else {
                text.push(cp);
            }
        }
        return mbstring::encode_cps_counted(enc, &text, mbstring::Mode::None);
    }
    match utf7_word(enc, cps) {
        Some(Some(w)) => (w.0, 0),
        Some(None) => (Vec::new(), 1),
        None => mbstring::encode_cps_counted(enc, cps, mbstring::Mode::None),
    }
}

/// `Some` when `enc` is UTF-7: the word's bytes and its flush tail, or `None`
/// for a codepoint libiconv cannot encode (a surrogate or above U+10FFFF,
/// reachable only through `//TRANSLIT`).
fn utf7_word(enc: Enc, cps: &[u32]) -> Option<Option<(Vec<u8>, usize)>> {
    if enc.kind != Kind::Utf7 {
        return None;
    }
    if cps
        .iter()
        .any(|&c| (0xD800..0xE000).contains(&c) || c > 0x10FFFF)
    {
        return Some(None);
    }
    Some(Some(mbstring::utf7_libiconv(cps)))
}

/// Encode `cps` into `enc`, transliterating first when asked. `false` means
/// a character had no transliteration at all (libiconv's EILSEQ).
fn encode_cps(enc: Enc, cps: &[u32], translit: bool) -> (Vec<u8>, bool) {
    let mut text: Vec<u32> = Vec::with_capacity(cps.len());
    for &cp in cps {
        if translit {
            match transliterate(enc, cp) {
                Some(t) => text.extend(t),
                None => return (Vec::new(), false),
            }
        } else {
            text.push(cp);
        }
    }
    // one call, so a stateful target (ISO-2022) keeps its shift state
    let (b, e) = encode_iconv(enc, &text);
    (b, e == 0)
}

/// `//TRANSLIT` for a single character: the replacement codepoints, or None
/// when libiconv has no transliteration for it.
fn transliterate(enc: Enc, cp: u32) -> Option<Vec<u32>> {
    // the target can represent it as-is
    if mbstring::encode_cps_counted(enc, &[cp], mbstring::Mode::None).1 == 0 {
        return Some(vec![cp]);
    }
    if let Some(repertoire) = repertoire(enc) {
        // Some converters apply fallback mappings even without //TRANSLIT.
        return lookup_replacement(repertoire.transliteration, cp)
            .unwrap_or_else(|| lookup_replacement(repertoire.fallback, cp))
            .map(<[u32]>::to_vec);
    }
    // Use the portable ASCII repertoire when the target has no data table.
    let ascii = translit_ascii(cp)?;
    // a transliteration the target cannot represent is not usable
    if mbstring::encode_cps_counted(enc, &ascii, mbstring::Mode::None).1 > 0 {
        return None;
    }
    Some(ascii)
}

/// The ASCII transliteration libiconv produces, if any.
fn translit_ascii(cp: u32) -> Option<Vec<u32>> {
    if cp < 0x80 {
        return Some(vec![cp]);
    }
    let i = TRANSLIT.binary_search_by_key(&cp, |&(c, _)| c).ok()?;
    Some(TRANSLIT[i].1.iter().map(|&b| b as u32).collect())
}

include!("iconv_translit.rs");

struct Repertoire {
    fallback: &'static [(u32, &'static [u32])],
    transliteration: &'static [(u32, Option<&'static [u32]>)],
}

#[cfg(target_os = "macos")]
include!("iconv_fallbacks_macos.rs");
#[cfg(not(target_os = "macos"))]
const REPERTOIRES: &[(&str, Repertoire)] = &[];

fn repertoire(enc: Enc) -> Option<&'static Repertoire> {
    REPERTOIRES
        .iter()
        .find_map(|(name, mappings)| (*name == enc.name).then_some(mappings))
}

fn lookup_replacement<T: Copy>(table: &[(u32, T)], cp: u32) -> Option<T> {
    let (first, _) = table.first()?;
    if cp < *first {
        return None;
    }
    let index = table.binary_search_by_key(&cp, |&(key, _)| key).ok()?;
    Some(table[index].1)
}

// ------------------------------------------------------------ user functions

fn bytes_arg(vm: &mut Vm, a: &CallArgs, i: usize) -> Vec<u8> {
    match a.get(i).as_deref() {
        Some(Zval::Str(s)) => s.to_vec(),
        Some(v) => vm.zval_to_bytes_silent(v),
        None => Vec::new(),
    }
}

/// The `$encoding` argument of the character functions. `None` means the
/// length check already warned.
fn charset_arg(vm: &mut Vm, a: &CallArgs, i: usize) -> Option<Vec<u8>> {
    // ZPP "s!": omitted OR explicit null both mean "use the internal
    // encoding" (iconv.c: charset == NULL -> get_internal_encoding())
    if has_arg(a, i) && !arg(a, i).is_null() {
        let name = bytes_arg(vm, a, i);
        if name.len() >= CSNMAXLEN {
            vm.warn(format!(
                "{}(): Encoding parameter exceeds the maximum allowed length of {CSNMAXLEN} characters",
                vm.current_function_name()
            ));
            return None;
        }
        Some(name)
    } else {
        Some(get_internal_encoding(vm))
    }
}

/// `get_internal_encoding`: iconv.internal_encoding, then `internal_encoding`,
/// then `default_charset`, then UTF-8.
fn get_internal_encoding(vm: &Vm) -> Vec<u8> {
    first_ini(vm, b"iconv.internal_encoding", b"internal_encoding")
}

fn get_input_encoding(vm: &Vm) -> Vec<u8> {
    first_ini(vm, b"iconv.input_encoding", b"input_encoding")
}

fn get_output_encoding(vm: &Vm) -> Vec<u8> {
    first_ini(vm, b"iconv.output_encoding", b"output_encoding")
}

fn first_ini(vm: &Vm, own: &[u8], core: &[u8]) -> Vec<u8> {
    for k in [own, core, b"default_charset".as_slice()] {
        if let Some(v) = vm.ini.get(k).filter(|v| !v.is_empty()) {
            return v.to_vec();
        }
    }
    b"UTF-8".to_vec()
}

/// Decode `input`, turning the first bad unit into the matching error.
fn decode_ok(enc: Enc, input: &[u8]) -> Result<Vec<Ch>, IErr> {
    let chs = decode(enc, input);
    for c in &chs {
        if c.incomplete {
            return Err(IErr::IllegalChar);
        }
        if c.illegal {
            return Err(IErr::IllegalSeq);
        }
    }
    Ok(chs)
}

/// `_php_iconv_strlen`.
fn strlen_impl(input: &[u8], enc: &[u8]) -> Result<usize, IErr> {
    let e = lookup_iconv(enc).ok_or(IErr::WrongCharset)?;
    #[cfg(target_os = "macos")]
    if let Some(mut chars) = iso2022jp_macos::read(e, input, 2) {
        return chars.try_fold(0, |n, cp| cp.map(|_| n + 1));
    }
    Ok(char_count(e, &decode_ok(e, input)?))
}

fn char_count(enc: Enc, chars: &[Ch]) -> usize {
    // The character APIs stop when the first conversion produces no output.
    // A lone base byte can be waiting for a combining mark in glibc.
    if let [ch] = chars
        && ch.len == 1
        && codepages::for_encoding(enc).is_some_and(|page| page.can_defer(ch.cp))
    {
        return 0;
    }
    chars.len()
}

fn substring_range(total: i64, offset: i64, len: i64) -> std::ops::Range<usize> {
    let offset = if offset < 0 {
        (offset + total).max(0)
    } else {
        offset.min(total)
    };
    let mut len = if len < 0 {
        (len + (total - offset)).max(0)
    } else {
        len.min(total)
    };
    if offset + len > total {
        len = total - offset;
    }
    offset as usize..(offset + len) as usize
}

/// `_php_iconv_substr` re-encodes the slice to restore its shift sequences.
fn substr_impl(input: &[u8], offset: i64, len: i64, enc: &[u8]) -> Result<Vec<u8>, IErr> {
    let e = lookup_iconv(enc).ok_or(IErr::WrongCharset)?;
    #[cfg(target_os = "macos")]
    if let Some(chars) = iso2022jp_macos::read(e, input, 1) {
        let range = substring_range(strlen_impl(input, enc)? as i64, offset, len);
        let mut cps = Vec::new();
        if !range.is_empty() {
            for (i, cp) in chars.take(range.end).enumerate() {
                let cp = cp?;
                if i >= range.start {
                    cps.push(cp);
                }
            }
        }
        return encode_substring(e, &cps);
    }
    let chs = decode_ok(e, input)?;
    let range = substring_range(char_count(e, &chs) as i64, offset, len);
    if range.is_empty() {
        return Ok(Vec::new());
    }
    let end = range.end;
    let mut cps: Vec<u32> = chs[range].iter().map(|c| c.cp).collect();
    if end < chs.len()
        && let Some(page) = codepages::for_encoding(e)
    {
        let next = chs[..end].iter().map(|c| c.len).sum::<usize>();
        let previous = chs[end - 1];
        // Substring flushes after filling its output, including a base
        // byte the converter consumed while emitting the previous unit.
        if (next + 1 == input.len() || previous.len == 1 && page.can_defer(previous.cp))
            && let Some(point) = page.deferred_byte(input[next])
        {
            cps.push(point);
        }
    }
    encode_substring(e, &cps)
}

fn encode_substring(e: Enc, cps: &[u32]) -> Result<Vec<u8>, IErr> {
    let (out, ok) = encode_cps(e, cps, false);
    if !ok {
        return Err(IErr::IllegalSeq);
    }
    Ok(out)
}

/// Search converts one character at a time. A conversion with no output
/// stops the search silently. Otherwise an error is visible only if the
/// search reaches the last character returned by that conversion.
fn search_haystack(e: Enc, input: &[u8]) -> (Vec<u32>, Option<IErr>) {
    #[cfg(target_os = "macos")]
    if let Some(chars) = iso2022jp_macos::read(e, input, 1) {
        return (chars.map_while(Result::ok).collect(), None);
    }
    let chars = decode(e, input);
    let mut hay = Vec::with_capacity(chars.len());
    for ch in &chars[..char_count(e, &chars)] {
        if ch.incomplete || ch.illegal {
            let err = if ch.incomplete {
                IErr::IllegalChar
            } else {
                IErr::IllegalSeq
            };
            let error = (!hay.is_empty()).then_some(err);
            return (hay, error);
        }
        hay.push(ch.cp);
    }
    (hay, None)
}

/// `_php_iconv_strpos`
fn strpos_impl(
    haystack: &[u8],
    needle: &[u8],
    offset: usize,
    enc: &[u8],
    reverse: bool,
) -> Result<Option<usize>, IErr> {
    let e = lookup_iconv(enc).ok_or(IErr::WrongCharset)?;
    let nc = decode_ok(e, needle)?;
    let (hay, error) = search_haystack(e, haystack);
    let ndl: Vec<u32> = nc.iter().map(|c| c.cp).collect();
    if !reverse && !ndl.is_empty() {
        let end = hay.len() - usize::from(error.is_some());
        if let Some(index) = hay[..end]
            .windows(ndl.len())
            .skip(offset)
            .position(|w| w == ndl)
        {
            return Ok(Some(index + offset));
        }
    }
    if let Some(err) = error {
        return Err(err);
    }
    if offset > hay.len() {
        return Err(IErr::OutByBounds);
    }
    if reverse && !ndl.is_empty() {
        return Ok(hay[offset..]
            .windows(ndl.len())
            .rposition(|w| w == ndl)
            .map(|i| i + offset));
    }
    Ok(None)
}

fn iconv(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let from = bytes_arg(vm, a, 0);
    let to = bytes_arg(vm, a, 1);
    let input = bytes_arg(vm, a, 2);
    if from.len() >= CSNMAXLEN || to.len() >= CSNMAXLEN {
        vm.warn(format!(
            "{}(): Encoding parameter exceeds the maximum allowed length of {CSNMAXLEN} characters",
            vm.current_function_name()
        ));
        return Zval::Bool(false);
    }
    let (out, err) = convert_string(&input, &to, &from);
    show_error(vm, err, &to, &from);
    match out {
        Some(b) => ZStr::try_from_slice(&b).map_or(Zval::Null, Zval::Str),
        None => Zval::Bool(false),
    }
}

fn iconv_strlen(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let st = bytes_arg(vm, a, 0);
    let Some(enc) = charset_arg(vm, a, 1) else {
        return Zval::Bool(false);
    };
    match strlen_impl(&st, &enc) {
        Ok(n) => Zval::Long(n as i64),
        Err(e) => {
            show_error(vm, e, b"UCS-4LE", &enc);
            Zval::Bool(false)
        }
    }
}

fn iconv_substr(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let st = bytes_arg(vm, a, 0);
    let offset = to_long(&arg(a, 1));
    let len = match a.get(2).map(|v| v.deref()) {
        Some(Zval::Null) | None => st.len() as i64,
        Some(v) => to_long(&v),
    };
    let Some(enc) = charset_arg(vm, a, 3) else {
        return Zval::Bool(false);
    };
    match substr_impl(&st, offset, len, &enc) {
        Ok(b) => ZStr::try_from_slice(&b).map_or(Zval::Null, Zval::Str),
        Err(e) => {
            show_error(vm, e, b"UCS-4LE", &enc);
            Zval::Bool(false)
        }
    }
}

fn iconv_strpos(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let hay = bytes_arg(vm, a, 0);
    let needle = bytes_arg(vm, a, 1);
    let mut offset = to_long(&arg(a, 2));
    let Some(enc) = charset_arg(vm, a, 3) else {
        return Zval::Bool(false);
    };
    if offset < 0 {
        match strlen_impl(&hay, &enc) {
            Ok(n) => offset += n as i64,
            Err(e) => {
                show_error(vm, e, b"UCS-4LE", &enc);
                return Zval::Bool(false);
            }
        }
        if offset < 0 {
            vm.value_error(format!(
                "{}(): Argument #3 ($offset) must be contained in argument #1 ($haystack)",
                vm.current_function_name()
            ));
            return Zval::Bool(false);
        }
    }
    if needle.is_empty() {
        return Zval::Bool(false);
    }
    match strpos_impl(&hay, &needle, offset as usize, &enc, false) {
        Ok(Some(i)) => Zval::Long(i as i64),
        Ok(None) => Zval::Bool(false),
        Err(e) => {
            show_error(vm, e, b"UCS-4LE", &enc);
            Zval::Bool(false)
        }
    }
}

fn iconv_strrpos(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let hay = bytes_arg(vm, a, 0);
    let needle = bytes_arg(vm, a, 1);
    if needle.is_empty() {
        return Zval::Bool(false);
    }
    let Some(enc) = charset_arg(vm, a, 2) else {
        return Zval::Bool(false);
    };
    match strpos_impl(&hay, &needle, 0, &enc, true) {
        Ok(Some(i)) => Zval::Long(i as i64),
        Ok(None) => Zval::Bool(false),
        Err(e) => {
            show_error(vm, e, b"UCS-4LE", &enc);
            Zval::Bool(false)
        }
    }
}

fn iconv_get_encoding(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let t = match a.first().as_deref() {
        Some(Zval::Str(s)) => s.to_ascii_lowercase(),
        _ => ZStr::from("all"),
    };
    match t.as_bytes() {
        b"all" => {
            let mut arr = ZArray::new();
            arr.set(
                Key::from("input_encoding"),
                Zval::Str(ZStr::new(get_input_encoding(vm))),
            );
            arr.set(
                Key::from("output_encoding"),
                Zval::Str(ZStr::new(get_output_encoding(vm))),
            );
            arr.set(
                Key::from("internal_encoding"),
                Zval::Str(ZStr::new(get_internal_encoding(vm))),
            );
            Zval::arr(arr)
        }
        b"input_encoding" => Zval::Str(ZStr::new(get_input_encoding(vm))),
        b"output_encoding" => Zval::Str(ZStr::new(get_output_encoding(vm))),
        b"internal_encoding" => Zval::Str(ZStr::new(get_internal_encoding(vm))),
        _ => Zval::Bool(false),
    }
}

// ------------------------------------------------------------ MIME headers

/// `ICONV_MIME_DECODE_STRICT` / `ICONV_MIME_DECODE_CONTINUE_ON_ERROR`
const MIME_STRICT: i64 = 1;
const MIME_CONTINUE: i64 = 2;

/// `_php_iconv_mime_decode`'s `scan_stat` values.
const ST_ANY: u32 = 0;
const ST_DELIM: u32 = 1;
const ST_CHARSET: u32 = 2;
const ST_SCHEME: u32 = 3;
const ST_SCHEME_DELIM: u32 = 4;
const ST_TEXT: u32 = 5;
const ST_END: u32 = 6;
const ST_CR: u32 = 7;
const ST_LF: u32 = 8;
const ST_CHOICE: u32 = 9;
const ST_LOCALE: u32 = 10;
const ST_SPACES: u32 = 11;
const ST_NON_ENCODED: u32 = 12;

/// `_php_iconv_appendl` with the plan (ASCII -> output) converter. Atomic:
/// a non-ASCII byte is EILSEQ and appends nothing.
fn mime_append(out: &mut Vec<u8>, enc: Enc, bytes: &[u8]) -> Result<(), IErr> {
    let cps: Vec<u32> = bytes.iter().map(|&b| b as u32).collect();
    let (o, e) = encode_iconv(enc, &cps);
    if e > 0 || bytes.iter().any(|&b| b >= 0x80) {
        return Err(IErr::IllegalSeq);
    }
    out.extend_from_slice(&o);
    Ok(())
}

/// `_php_iconv_appendl` with a charset converter: decode `bytes` in `from`
/// and encode them into `to`.
fn mime_convert(to: Enc, from: Enc, bytes: &[u8]) -> Result<Vec<u8>, IErr> {
    let chs = decode(from, bytes);
    let mut cps = Vec::with_capacity(chs.len());
    for c in &chs {
        if c.incomplete {
            return Err(IErr::IllegalChar);
        }
        if c.illegal {
            return Err(IErr::IllegalSeq);
        }
        cps.push(c.cp);
    }
    let (o, ok) = encode_cps(to, &cps, false);
    if !ok {
        return Err(IErr::IllegalSeq);
    }
    Ok(o)
}

/// `php_quot_print_decode(str, len, 1)` from ext/standard/quot_print.c.
fn qp_decode_word(s: &[u8]) -> Option<Vec<u8>> {
    let hexval = |c: u8| -> u32 {
        match c {
            b'0'..=b'9' => (c - b'0') as u32,
            b'A'..=b'F' => (c - b'A' + 10) as u32,
            b'a'..=b'f' => (c - b'a' + 10) as u32,
            b' ' | b'\t' => 32,
            b'\r' | b'\n' => 16,
            _ => 64,
        }
    };
    let mut out = Vec::with_capacity(s.len());
    let mut i = 0;
    while i < s.len() {
        if s[i] == b'=' {
            i += 1;
            if i >= s.len() {
                break;
            }
            let h = hexval(s[i]);
            if h < 16 {
                i += 1;
                if i >= s.len() {
                    return None;
                }
                let l = hexval(s[i]);
                if l >= 16 {
                    return None;
                }
                out.push(((h << 4) | l) as u8);
                i += 1;
            } else if h < 64 {
                // soft line break: skip the whitespace run and one newline
                let mut h = h;
                while h == 32 {
                    i += 1;
                    if i >= s.len() {
                        return None;
                    }
                    h = hexval(s[i]);
                    if h == 64 {
                        return None;
                    }
                }
                if s[i] == b'\r' && i + 1 < s.len() && s[i + 1] == b'\n' {
                    i += 1;
                }
                i += 1;
            } else {
                return None;
            }
        } else {
            out.push(if s[i] == b'_' { b' ' } else { s[i] });
            i += 1;
        }
    }
    Some(out)
}

/// The result of `_php_iconv_mime_decode`.
struct Decoded {
    out: Vec<u8>,
    err: IErr,
    /// `*next_pos`: where the next header starts, or `s.len()`
    next: usize,
}

/// `_php_iconv_mime_decode`
fn mime_decode(s: &[u8], enc: &[u8], mode: i64) -> Decoded {
    let strict = mode & MIME_STRICT != 0;
    let cont = mode & MIME_CONTINUE != 0;
    let mut d = Decoded {
        out: Vec::with_capacity(s.len()),
        err: IErr::Success,
        next: s.len(),
    };
    let Some(out_enc) = lookup_iconv(enc) else {
        d.err = IErr::WrongCharset;
        return d;
    };
    let n = s.len();
    let mut scan: u32 = ST_ANY;
    let mut csname = 0usize;
    let mut encoded_word: Option<usize> = None;
    let mut text_start = 0usize;
    let mut text_end = 0usize;
    let mut spaces: Option<usize> = None;
    let mut base64 = true;
    let mut cd: Option<Enc> = None;
    let mut i = 0usize;

    // `_php_iconv_appendl(pretval, ..., cd_pl)` — the ASCII plan converter
    macro_rules! plain {
        ($bytes:expr) => {
            if mime_append(&mut d.out, out_enc, $bytes).is_err() {
                if cont {
                    d.err = IErr::Success;
                } else {
                    d.err = IErr::IllegalSeq;
                    return d;
                }
            }
        };
    }
    // the shared "pass the whole chunk through undecoded" recovery
    macro_rules! bail_word {
        () => {{
            let w = encoded_word.unwrap_or(i);
            plain!(&s[w..(i + 1).min(n)]);
            encoded_word = None;
            scan = if strict { ST_NON_ENCODED } else { ST_ANY };
        }};
    }

    while i < n {
        let c = s[i];
        let mut eos = false;
        match scan {
            ST_ANY => match c {
                b'\r' => scan = ST_CR,
                b'\n' => scan = ST_LF,
                b'=' => {
                    encoded_word = Some(i);
                    scan = ST_DELIM;
                }
                b' ' | b'\t' => {
                    spaces = Some(i);
                    scan = ST_SPACES;
                }
                _ => {
                    plain!(&[c]);
                    encoded_word = None;
                    if strict {
                        scan = ST_NON_ENCODED;
                    }
                }
            },
            ST_DELIM => {
                if c != b'?' {
                    if c == b'\r' || c == b'\n' {
                        // `--p1`: the CR/LF is re-read in the new state
                        let w = encoded_word.unwrap();
                        plain!(&s[w..i]);
                        encoded_word = None;
                        scan = if strict { ST_NON_ENCODED } else { ST_ANY };
                        continue;
                    }
                    bail_word!();
                } else {
                    csname = i + 1;
                    scan = ST_CHARSET;
                }
            }
            ST_CHARSET => {
                let next = match c {
                    b'?' => ST_SCHEME,
                    b'*' => ST_LOCALE,
                    b'\r' | b'\n' => {
                        plain!(b"=");
                        plain!(b"?");
                        plain!(&s[csname..i]);
                        scan = if strict { ST_NON_ENCODED } else { ST_ANY };
                        continue;
                    }
                    _ => ST_CHARSET,
                };
                if next != ST_CHARSET {
                    if i - csname > 79 {
                        if cont {
                            bail_word!();
                        } else {
                            d.err = IErr::Malformed;
                            return d;
                        }
                    } else {
                        match lookup_iconv(&s[csname..i]) {
                            Some(e) => cd = Some(e),
                            None if cont => {
                                // skip to the end of the encoded word
                                let w = encoded_word.unwrap();
                                let mut q = 2;
                                let mut j = i;
                                while q > 0 && j + 1 < n {
                                    j += 1;
                                    if s[j] == b'?' {
                                        q -= 1;
                                    }
                                }
                                if j + 1 < n && s[j + 1] == b'=' {
                                    j += 1;
                                }
                                plain!(&s[w..=j]);
                                // Keep the word boundary: whitespace between
                                // two encoded words is elided even if this
                                // charset was unknown (iconv.c:1447).
                                scan = ST_NON_ENCODED;
                                i = j;
                                i += 1;
                                continue;
                            }
                            None => {
                                d.err = IErr::WrongCharset;
                                return d;
                            }
                        }
                        scan = next;
                    }
                }
            }
            ST_SCHEME => match c {
                b'b' | b'B' => {
                    base64 = true;
                    scan = ST_SCHEME_DELIM;
                }
                b'q' | b'Q' => {
                    base64 = false;
                    scan = ST_SCHEME_DELIM;
                }
                _ => {
                    if cont {
                        bail_word!();
                    } else {
                        d.err = IErr::Malformed;
                        return d;
                    }
                }
            },
            ST_SCHEME_DELIM => {
                if c != b'?' {
                    if cont {
                        bail_word!();
                    } else {
                        d.err = IErr::Malformed;
                        return d;
                    }
                } else {
                    text_start = i + 1;
                    scan = ST_TEXT;
                }
            }
            ST_TEXT => {
                if c == b'?' {
                    text_end = i;
                    scan = ST_END;
                }
            }
            ST_END => {
                if c != b'=' {
                    if cont {
                        bail_word!();
                    } else {
                        d.err = IErr::Malformed;
                        return d;
                    }
                } else if i + 1 == n {
                    eos = true;
                    scan = ST_CHOICE;
                } else {
                    // the next byte is examined in state 9
                    scan = ST_CHOICE;
                    i += 1;
                    continue;
                }
            }
            ST_CHOICE => {
                // non-RFC whitespace after the chunk: STRICT refuses it
                if !eos && strict && !matches!(c, b'\r' | b'\n' | b' ' | b'\t') {
                    let w = encoded_word.unwrap();
                    plain!(&s[w..=i]);
                    scan = ST_NON_ENCODED;
                    i += 1;
                    continue;
                }
            }
            ST_CR => {
                if c == b'\n' {
                    scan = ST_LF;
                } else {
                    plain!(b"\r");
                    plain!(&[c]);
                    scan = ST_ANY;
                }
            }
            ST_LF => {
                if c != b' ' && c != b'\t' {
                    // `--p1; str_left = 1`: stop before this character
                    d.next = i;
                    return finish(d, scan, cont, out_enc);
                }
                if encoded_word.is_none() {
                    plain!(b" ");
                }
                spaces = None;
                scan = ST_SPACES;
            }
            ST_LOCALE => {
                if c == b'?' {
                    scan = ST_SCHEME;
                }
            }
            ST_SPACES => match c {
                b'\r' => scan = ST_CR,
                b'\n' => scan = ST_LF,
                b'=' => {
                    if let Some(sp) = spaces
                        && encoded_word.is_none()
                    {
                        plain!(&s[sp..i]);
                    }
                    spaces = None;
                    encoded_word = Some(i);
                    scan = ST_DELIM;
                }
                b' ' | b'\t' => {}
                _ => {
                    if let Some(sp) = spaces {
                        plain!(&s[sp..i]);
                    }
                    spaces = None;
                    plain!(&[c]);
                    encoded_word = None;
                    scan = if strict { ST_NON_ENCODED } else { ST_ANY };
                }
            },
            ST_NON_ENCODED => match c {
                b'\r' => scan = ST_CR,
                b'\n' => scan = ST_LF,
                b' ' | b'\t' => {
                    spaces = Some(i);
                    scan = ST_SPACES;
                }
                b'=' if !strict => {
                    encoded_word = Some(i);
                    scan = ST_DELIM;
                }
                _ => plain!(&[c]),
            },
            _ => unreachable!(),
        }

        if scan == ST_CHOICE {
            // decode the encoded word `text_start..text_end`
            let w = encoded_word.unwrap_or(i);
            let bytes = if base64 {
                crate::builtins::hash::base64_decode(&s[text_start..text_end], false)
            } else {
                qp_decode_word(&s[text_start..text_end])
            };
            let converted = match bytes {
                None => Err(IErr::Unknown),
                Some(b) => match cd {
                    Some(from) => mime_convert(out_enc, from, &b),
                    None => Err(IErr::Unknown),
                },
            };
            match converted {
                Ok(b) => d.out.extend_from_slice(&b),
                Err(e) => {
                    if !cont {
                        d.err = e;
                        return d;
                    }
                    // recover by passing the raw word through; if that is not
                    // ASCII the whole word plus the next character are lost
                    let end = if eos { i + 1 } else { i };
                    if mime_append(&mut d.out, out_enc, &s[w..end.min(n)]).is_err() {
                        encoded_word = None;
                        scan = if strict { ST_NON_ENCODED } else { ST_ANY };
                        i += 1;
                        continue;
                    }
                    encoded_word = None;
                }
            }
            if eos {
                scan = ST_ANY;
                i += 1;
                continue;
            }
            match c {
                b'\r' => scan = ST_CR,
                b'\n' => scan = ST_LF,
                b'=' => scan = ST_DELIM,
                b' ' | b'\t' => {
                    spaces = Some(i);
                    scan = ST_SPACES;
                }
                _ => {
                    plain!(&[c]);
                    scan = ST_NON_ENCODED;
                }
            }
        }
        i += 1;
    }
    d.next = n;
    finish(d, scan, cont, out_enc)
}

/// The tail of `_php_iconv_mime_decode`: reject a truncated encoded word.
fn finish(mut d: Decoded, scan: u32, cont: bool, out_enc: Enc) -> Decoded {
    match scan {
        ST_ANY | ST_LF | ST_SPACES | ST_NON_ENCODED => {}
        _ => {
            if cont {
                if scan == ST_DELIM {
                    let _ = mime_append(&mut d.out, out_enc, b"=");
                }
            } else {
                d.err = IErr::Malformed;
            }
        }
    }
    d
}

fn iconv_mime_decode(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let st = bytes_arg(vm, a, 0);
    let mode = match a.get(1).map(|v| v.deref()) {
        Some(Zval::Null) | None => 0,
        Some(v) => to_long(&v),
    };
    let Some(enc) = charset_arg(vm, a, 2) else {
        return Zval::Bool(false);
    };
    let d = mime_decode(&st, &enc, mode);
    if d.err != IErr::Success {
        show_error(vm, d.err, &enc, b"???");
        return Zval::Bool(false);
    }
    ZStr::try_from_slice(&d.out).map_or(Zval::Null, Zval::Str)
}

fn iconv_mime_decode_headers(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let st = bytes_arg(vm, a, 0);
    let mode = match a.get(1).map(|v| v.deref()) {
        Some(Zval::Null) | None => 0,
        Some(v) => to_long(&v),
    };
    let Some(enc) = charset_arg(vm, a, 2) else {
        return Zval::Bool(false);
    };
    // insertion order is preserved; a repeated name collects its values
    let mut fields: Vec<(Vec<u8>, Vec<ZStr>)> = Vec::new();
    let mut pos = 0usize;
    while pos < st.len() {
        let d = mime_decode(&st[pos..], &enc, mode);
        if d.err != IErr::Success {
            show_error(vm, d.err, &enc, b"???");
            return Zval::Bool(false);
        }
        let next = pos + d.next;
        // `name: value`, with leading spaces and tabs of the value dropped
        if let Some(colon) = d.out.iter().position(|&b| b == b':') {
            let mut v = colon + 1;
            while v < d.out.len() && (d.out[v] == b' ' || d.out[v] == b'\t') {
                v += 1;
            }
            let name = d.out[..colon].to_vec();
            let value = ZStr::new(d.out[v..].to_vec());
            match fields.iter_mut().find(|(k, _)| *k == name) {
                Some((_, vs)) => vs.push(value),
                None => fields.push((name, vec![value])),
            }
        }
        if next <= pos {
            break;
        }
        pos = next;
    }
    let mut arr = ZArray::new();
    for (name, mut vs) in fields {
        let key = Key::from_bytes(&name);
        if vs.len() == 1 {
            arr.set(key, Zval::Str(vs.pop().unwrap()));
        } else {
            let mut na = ZArray::new();
            for v in vs {
                na.push(Zval::Str(v));
            }
            arr.set(key, Zval::arr(na));
        }
    }
    Zval::arr(arr)
}

// ------------------------------------------------------------ MIME encode

/// `qp_table` from `_php_iconv_mime_encode`: 1 = literal, 3 = `=XX`.
const QP_TABLE: [u8; 256] = {
    let mut t = [3u8; 256];
    let mut i = 0x20;
    while i < 0x7F {
        t[i] = 1;
        i += 1;
    }
    t[b' ' as usize] = 3;
    t[b'=' as usize] = 3;
    t[b'?' as usize] = 3;
    t[b'_' as usize] = 3;
    t
};

/// The length of the ISO-2022 reset sequence `encode_cps_counted` appends.
fn flush_len(enc: Enc, bytes: &[u8]) -> usize {
    let kind = enc.kind;
    let iso = matches!(
        kind,
        Kind::Iso2022Jp
            | Kind::Iso2022Jp2004
            | Kind::Iso2022JpMs
            | Kind::Iso2022JpKddi
            | Kind::Jis
            | Kind::Iso2022Kr
    );
    if iso && bytes.ends_with(b"\x1b(B") {
        3
    } else {
        0
    }
}

/// Encode `cps` for one encoded word, returning the bytes and how many of
/// the trailing ones the end-of-input flush produced — ISO-2022's reset
/// sequence, UTF-7's closing `-` (and its padding digit). `None` means a
/// character could not be converted (EILSEQ).
///
/// iconv converts the whole run in one call and only then writes the flush,
/// so the flush bytes are the *tail* of `encode_iconv`'s output rather than a
/// separate buffer.
fn encode_word(enc: Enc, cps: &[u32]) -> Option<(Vec<u8>, usize)> {
    if let Some(w) = utf7_word(enc, cps) {
        return w;
    }
    let (b, e) = encode_iconv(enc, cps);
    if e > 0 {
        return None;
    }
    let flush = flush_len(enc, &b);
    Some((b, flush))
}

fn base64_encode(b: &[u8]) -> Vec<u8> {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD
        .encode(b)
        .into_bytes()
}

/// `_php_iconv_mime_encode`
#[allow(clippy::too_many_arguments)]
fn mime_encode(
    fname: &[u8],
    fval: &[u8],
    max_line_len: usize,
    lfchars: &[u8],
    base64_scheme: bool,
    out_charset: &[u8],
    in_charset: &[u8],
) -> Result<Vec<u8>, IErr> {
    let out_charset_len = out_charset.len();
    if fname.len() + 2 >= max_line_len || out_charset_len + 12 >= max_line_len {
        return Err(IErr::TooBig);
    }
    let Some(pl_enc) = lookup_iconv(in_charset) else {
        return Err(IErr::WrongCharset);
    };
    let Some(out_enc) = lookup_iconv(out_charset) else {
        return Err(IErr::WrongCharset);
    };
    // `safe_emalloc(1, max_line_len, 5)`: `line-length => PHP_INT_MAX` makes
    // the addition wrap, and the huge request trips memory_limit
    crate::mem::demand(max_line_len.wrapping_mul(1).wrapping_add(5));

    let mut out = Vec::new();
    let mut char_cnt = max_line_len;
    mime_append(&mut out, ascii(), fname).map_err(|_| IErr::IllegalSeq)?;
    char_cnt -= fname.len();
    out.extend_from_slice(b": ");
    char_cnt -= 2;

    // The value, decoded to codepoints, is encoded chunk by chunk. iconv
    // flushes its shift state at every chunk end, so an ISO-2022 stream is
    // reset per encoded word — `encode_cps_counted` does the same per call.
    let chs = decode(pl_enc, fval);
    for c in &chs {
        if c.incomplete {
            return Err(IErr::IllegalChar);
        }
        if c.illegal {
            return Err(IErr::IllegalSeq);
        }
    }
    let cps: Vec<u32> = chs.iter().map(|c| c.cp).collect();
    let mut start = 0usize;
    loop {
        let min_len = 7 + out_charset_len + if base64_scheme { 4 } else { 3 };
        if char_cnt < min_len + lfchars.len() + 1 {
            out.extend_from_slice(lfchars);
            out.push(b' ');
            char_cnt = max_line_len - 1;
        }
        out.extend_from_slice(b"=?");
        char_cnt -= 2;
        out.extend_from_slice(out_charset);
        char_cnt -= out_charset_len;
        out.push(b'?');
        char_cnt -= 1;
        out.push(if base64_scheme { b'B' } else { b'Q' });
        char_cnt -= 1;
        out.push(b'?');
        char_cnt -= 1;

        if base64_scheme {
            // the payload may be at most `(char_cnt - 2) / 4 * 3` bytes and
            // iconv converts as much as fits, so binary-search the chunk size
            // `out_reserved` keeps 4 bytes for the closing shift sequence
            let out_size = (char_cnt - 2) / 4 * 3;
            if out_size <= 4 {
                return Err(IErr::TooBig);
            }
            let remaining = cps.len() - start;
            // `out_reserved` keeps 4 bytes for the flush, which iconv writes
            // after the payload has filled the rest: only the converted part
            // is limited by `out_size - out_reserved`, and the shift-out
            // sequence then has to fit in the 4 bytes held back
            let fits = |n: usize| {
                let (bytes, trailer) = encode_word(out_enc, &cps[start..start + n])?;
                (bytes.len() - trailer <= out_size - 4 && trailer <= 4).then_some((n, bytes))
            };
            // gallop from 1, then bisect the gap: probing the midpoint of the
            // whole remaining input first costs O(n^2) over the value's words
            let mut best = None;
            let mut bad = remaining + 1;
            let mut size = remaining.min(1);
            loop {
                match fits(size) {
                    Some(r) => {
                        best = Some(r);
                        if size == remaining {
                            break;
                        }
                        size = (size * 2).min(remaining);
                    }
                    None => {
                        bad = size;
                        break;
                    }
                }
            }
            if let Some((ok, _)) = &best {
                let (mut lo, mut hi) = (ok + 1, bad - 1);
                while lo <= hi {
                    let mid = (lo + hi) / 2;
                    match fits(mid) {
                        Some(r) => {
                            best = Some(r);
                            lo = mid + 1;
                        }
                        None => hi = mid - 1,
                    }
                }
            }
            let Some((n, bytes)) = best else {
                return Err(IErr::TooBig);
            };
            start += n;
            let enc = base64_encode(&bytes);
            if char_cnt < enc.len() {
                return Err(IErr::Unknown);
            }
            out.extend_from_slice(&enc);
            char_cnt -= enc.len();
        } else {
            // iconv converts with its shift state carried across the run and
            // writes the flush sequence into the same word, so the whole
            // prefix is encoded at once here too — encoding a codepoint at a
            // time would restart an ISO-2022 or UTF-7 section on every one.
            let out_size = char_cnt - 2;
            let qp_len =
                |b: &[u8]| -> usize { b.iter().map(|&x| QP_TABLE[x as usize] as usize).sum() };
            let mut n = 0usize;
            let mut bytes = Vec::new();
            for k in 1..=cps.len() - start {
                let Some((b, trailer)) = encode_word(out_enc, &cps[start..start + k]) else {
                    return Err(IErr::IllegalSeq);
                };
                let converted = &b[..b.len() - trailer];
                if qp_len(converted) > out_size {
                    // the encoded prefix only grows, so stop at the first miss
                    break;
                }
                n = k;
                // the flush shares the output buffer here: when it does not
                // fit, iconv has already filled the word and drops it
                bytes = if qp_len(&b) <= out_size {
                    b
                } else {
                    converted.to_vec()
                };
            }
            if n == 0 && start < cps.len() {
                return Err(IErr::Unknown);
            }
            start += n;
            for &b in &bytes {
                if QP_TABLE[b as usize] == 1 {
                    out.push(b);
                    char_cnt -= 1;
                } else {
                    out.push(b'=');
                    out.push(b"0123456789ABCDEF"[(b >> 4) as usize]);
                    out.push(b"0123456789ABCDEF"[(b & 0x0F) as usize]);
                    char_cnt -= 3;
                }
            }
        }
        out.extend_from_slice(b"?=");
        char_cnt -= 2;
        if start == cps.len() {
            break;
        }
    }
    Ok(out)
}

fn iconv_mime_encode(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let fname = bytes_arg(vm, a, 0);
    let fval = bytes_arg(vm, a, 1);
    let mut in_charset = get_internal_encoding(vm);
    let mut out_charset = in_charset.clone();
    let mut line_len: i64 = 76;
    let mut lfchars = b"\r\n".to_vec();
    let mut base64_scheme = true;
    if let Some(Zval::Arr(pref)) = a.get(2).map(|v| v.deref()) {
        if let Some(Zval::Str(s)) = pref.query_str(b"scheme", Zval::deref)
            && let Some(&c) = s.as_bytes().first()
        {
            if c == b'B' || c == b'b' {
                base64_scheme = true;
            } else if c == b'Q' || c == b'q' {
                base64_scheme = false;
            }
        }
        for (key, slot) in [
            (b"input-charset".as_slice(), 0),
            (b"output-charset".as_slice(), 1),
        ] {
            if let Some(Zval::Str(s)) = pref.query_str(key, Zval::deref) {
                if s.len() >= CSNMAXLEN {
                    vm.warn(format!(
                        "{}(): Encoding parameter exceeds the maximum allowed length of {CSNMAXLEN} characters",
                        vm.current_function_name()
                    ));
                    return Zval::Bool(false);
                }
                if !s.is_empty() {
                    if slot == 0 {
                        in_charset = s.to_vec();
                    } else {
                        out_charset = s.to_vec();
                    }
                }
            }
        }
        if let Some(v) = pref.query_str(b"line-length", Zval::deref) {
            line_len = to_long(&v);
        }
        if let Some(v) = pref.query_str(b"line-break-chars", Zval::deref) {
            lfchars = match &v {
                Zval::Str(s) => s.to_vec(),
                other => vm.zval_to_bytes_silent(other),
            };
        }
    }
    let max_line_len = if line_len < 0 { 0 } else { line_len as usize };
    match mime_encode(
        &fname,
        &fval,
        max_line_len,
        &lfchars,
        base64_scheme,
        &out_charset,
        &in_charset,
    ) {
        Ok(b) => ZStr::try_from_slice(&b).map_or(Zval::Null, Zval::Str),
        Err(e) => {
            show_error(vm, e, &out_charset, &in_charset);
            Zval::Bool(false)
        }
    }
}

fn iconv_set_encoding(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let t = bytes_arg(vm, a, 0);
    let charset = bytes_arg(vm, a, 1);
    if charset.len() >= CSNMAXLEN {
        vm.warn(format!(
            "{}(): Encoding parameter exceeds the maximum allowed length of {CSNMAXLEN} characters",
            vm.current_function_name()
        ));
        return Zval::Bool(false);
    }
    let name: &[u8] = if t.eq_ignore_ascii_case(b"input_encoding") {
        b"iconv.input_encoding"
    } else if t.eq_ignore_ascii_case(b"output_encoding") {
        b"iconv.output_encoding"
    } else if t.eq_ignore_ascii_case(b"internal_encoding") {
        b"iconv.internal_encoding"
    } else {
        return Zval::Bool(false);
    };
    vm.deprecated(format!(
        "{}(): Use of {} is deprecated",
        vm.current_function_name(),
        String::from_utf8_lossy(name)
    ));
    vm.ini.insert(ZStr::from_slice(name), ZStr::new(charset));
    Zval::Bool(true)
}

/// `php_iconv_stream_filter` (ext/iconv/iconv.c:2350): the `convert.iconv.*`
/// stream filter. libiconv's incremental state is the up-to-127-byte `stub`
/// that holds a character split across two buckets; every other difference
/// (the output buffer growth) is invisible here, so each run converts the
/// stub plus the new bytes as one string.
pub struct StreamFilter {
    from: Vec<u8>,
    to: Vec<u8>,
    stub: Vec<u8>,
}

impl StreamFilter {
    /// `php_iconv_stream_filter_factory_create` (iconv.c:2637): find the
    /// from/to names, then require both charsets to exist.
    pub fn create(name: &str) -> Option<StreamFilter> {
        let name = name.strip_prefix("convert.iconv.")?;
        let sep = name.find(['/', '.'])?;
        let (from, to) = (&name.as_bytes()[..sep], &name.as_bytes()[sep + 1..]);
        if from.len() >= CSNMAXLEN || to.len() >= CSNMAXLEN {
            return None;
        }
        lookup_iconv(base_name(from))?;
        lookup_iconv(base_name(&out_name(to).name))?;
        Some(StreamFilter {
            from: from.to_vec(),
            to: to.to_vec(),
            stub: Vec::new(),
        })
    }

    /// The conversion plus iconv.c's warnings; `false` borks the stream.
    fn run(&mut self, vm: &mut Vm, tail: Option<&[u8]>, out: &mut Vec<u8>) -> bool {
        let mut input = std::mem::take(&mut self.stub);
        if let Some(t) = tail {
            input.extend_from_slice(t);
        }
        // the codecs take whole units only; keep the incomplete tail as the
        // C stub (EINVAL), unless the stream ended on it
        let from = lookup_iconv(base_name(&self.from));
        let keep = match (from, tail) {
            (Some(enc), Some(_)) => incomplete_tail(enc, &input),
            _ => 0,
        };
        let (head, stub) = input.split_at(input.len() - keep);
        self.stub = stub.to_vec();
        match convert_string(head, &self.to, &self.from) {
            (Some(bytes), IErr::Success) => {
                out.extend_from_slice(&bytes);
                true
            }
            (_, err) => {
                let f = vm.current_function_name();
                let msg = match err {
                    IErr::IllegalSeq | IErr::IllegalChar => "invalid multibyte sequence",
                    _ => "unknown error",
                };
                vm.warn(format!(
                    "{f}(): iconv stream filter (\"{}\"=>\"{}\"): {msg}",
                    String::from_utf8_lossy(&self.from),
                    String::from_utf8_lossy(&self.to)
                ));
                false
            }
        }
    }

    pub fn convert(&mut self, input: &[u8], out: &mut Vec<u8>, vm: &mut Vm) -> bool {
        self.run(vm, Some(input), out)
    }

    /// A flushing round (iconv.c:2617): the stub is converted alone, and if it
    /// is still incomplete the conversion fails.
    pub fn flush(&mut self, out: &mut Vec<u8>, vm: &mut Vm) -> bool {
        self.run(vm, None, out)
    }
}

/// How many trailing bytes of `input` form an incomplete multibyte character.
/// The units are decoded from the start, so a character boundary is known; a
/// bad unit that reaches the end of the buffer is the EINVAL stub libiconv
/// would leave for the next bucket.
fn incomplete_tail(enc: Enc, input: &[u8]) -> usize {
    if let Some(page) = codepages::for_encoding(enc)
        && let Some(&last) = input.last()
        && page.deferred_byte(last).is_some()
    {
        return 1;
    }
    let units = mbstring::units(enc, input);
    let Some(last) = units.last() else {
        return 0;
    };
    if last.cp != BAD || last.start + last.len < input.len() {
        return 0;
    }
    if short_tail(enc, &input[last.start..]) {
        input.len() - last.start
    } else {
        0
    }
}

/// `php_iconv_output_handler`: internal -> output encoding.
pub fn ob_handler(vm: &mut Vm, data: &[u8]) -> Vec<u8> {
    let out = get_output_encoding(vm);
    let inp = get_internal_encoding(vm);
    // a charset name of 64 bytes or more is rejected, and the data passes
    if out.len() >= CSNMAXLEN || inp.len() >= CSNMAXLEN {
        return data.to_vec();
    }
    match convert_string(data, &out, &inp) {
        (Some(b), _) => b,
        _ => Vec::new(),
    }
}

pub static FUNCS: &[crate::builtins::signatures::Function] = &[
    php_function!("iconv", iconv(
        php_param!(from_encoding: string),
        php_param!(to_encoding: string),
        php_param!(string: string)
    ) -> (false|string)),
    php_function!("iconv", iconv_strlen(
        php_param!(string: string),
        php_param!(encoding: (null|string) = php_default!(null))
    ) -> (false|int)),
    php_function!("iconv", iconv_substr(
        php_param!(string: string),
        php_param!(offset: int),
        php_param!(length: (null|int) = php_default!(null)),
        php_param!(encoding: (null|string) = php_default!(null))
    ) -> (false|string)),
    php_function!("iconv", iconv_strpos(
        php_param!(haystack: string),
        php_param!(needle: string),
        php_param!(offset: int = php_default!(0)),
        php_param!(encoding: (null|string) = php_default!(null))
    ) -> (false|int)),
    php_function!("iconv", iconv_strrpos(
        php_param!(haystack: string),
        php_param!(needle: string),
        php_param!(encoding: (null|string) = php_default!(null))
    ) -> (false|int)),
    php_function!("iconv", iconv_get_encoding(
        php_param!("type": string = ("'all'", crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"all")))))
    ) -> (false|string|array)),
    php_function!("iconv", iconv_set_encoding(php_param!("type": string), php_param!(encoding: string)) -> bool),
    php_function!("iconv", iconv_mime_encode(
        php_param!(field_name: string),
        php_param!(field_value: string),
        php_param!(options: array = ("[]", crate::constexpr::CExpr::Lit(crate::builtins::signatures::empty_array_default())))
    ) -> (false|string)),
    php_function!("iconv", iconv_mime_decode(
        php_param!(string: string),
        php_param!(mode: int = php_default!(0)),
        php_param!(encoding: (null|string) = php_default!(null))
    ) -> (false|string)),
    php_function!("iconv", iconv_mime_decode_headers(
        php_param!(headers: string),
        php_param!(mode: int = php_default!(0)),
        php_param!(encoding: (null|string) = php_default!(null))
    ) -> (false|array)),
];
