//! ext/intl/locale: the `Locale` class and its procedural aliases
//! (locale_methods.cpp). ICU's `uloc_*`/`ueres_openAvailableLocales` do the
//! actual work; the PHP layer is the grandfathered-tag table, the singleton
//! scanning for `locale_parse`, and the RFC 4647 basic-filtering loop.

use super::icu::{self, U_ZERO_ERROR};
use super::locale_languages::{LANGUAGE_ALIASES, LANGUAGES, REGION_ALIASES};
use super::locale_likely_aliases::{LIKELY_LANGUAGE_ALIASES, LIKELY_REGION_ALIASES};
use super::utf::utf8_or_none as utf16_to_utf8;
use super::{IntlError, U_ILLEGAL_ARGUMENT_ERROR, U_STRING_NOT_TERMINATED_WARNING};
use super::{check_locale_len, error_reset, error_set};
use crate::array::{Key, ZArray};
use crate::func::BuiltinFn;
use crate::vm::Vm;
use crate::vm::ops::to_long;
use crate::zval::{ZStr, Zval};

use super::super::arg;

// ---- tags (locale.h) ------------------------------------------------------------------------

const LOC_LANG_TAG: &str = "language";
const LOC_SCRIPT_TAG: &str = "script";
const LOC_REGION_TAG: &str = "region";
const LOC_VARIANT_TAG: &str = "variant";
const LOC_EXTLANG_TAG: &str = "extlang";
const LOC_GRANDFATHERED_LANG_TAG: &str = "grandfathered";
const LOC_PRIVATE_TAG: &str = "private";
const LOC_CANONICALIZE_TAG: &str = "canonicalize";
const DISP_NAME: &str = "name";

/// `LOC_GRANDFATHERED` (locale_methods.cpp:66), with the preferred value at the
/// same index in `LOC_PREFERRED_GRANDFATHERED`.
const GRANDFATHERED: &[(&str, Option<&str>)] = &[
    ("art-lojban", Some("jbo")),
    ("cel-gaulish", None),
    ("en-GB-oed", Some("en-GB-oxendict")),
    ("i-ami", Some("ami")),
    ("i-bnn", Some("bnn")),
    ("i-default", None),
    ("i-enochian", None),
    ("i-hak", Some("hak")),
    ("i-klingon", Some("tlh")),
    ("i-lux", Some("lb")),
    ("i-mingo", None),
    ("i-navajo", Some("nv")),
    ("i-pwn", Some("pwn")),
    ("i-tao", Some("tao")),
    ("i-tay", Some("tay")),
    ("i-tsu", Some("tsu")),
    ("no-bok", Some("nb")),
    ("no-nyn", Some("nn")),
    ("sgn-BE-FR", Some("sfb")),
    ("sgn-BE-NL", Some("vgt")),
    ("sgn-BR", Some("bzs")),
    ("sgn-CH-DE", Some("sgg")),
    ("sgn-CO", Some("csn")),
    ("sgn-DE", Some("gsg")),
    ("sgn-DK", Some("dsl")),
    ("sgn-ES", Some("ssp")),
    ("sgn-FR", Some("fsl")),
    ("sgn-GB", Some("bfi")),
    ("sgn-GR", Some("gss")),
    ("sgn-IE", Some("isg")),
    ("sgn-IT", Some("ise")),
    ("sgn-JP", Some("jsl")),
    ("sgn-MX", Some("mfs")),
    ("sgn-NI", Some("ncs")),
    ("sgn-NL", Some("dse")),
    ("sgn-NO", Some("nsl")),
    ("sgn-PT", Some("psr")),
    ("sgn-SE", Some("swl")),
    ("sgn-US", Some("ase")),
    ("sgn-ZA", Some("sfs")),
    ("zh-cmn", Some("cmn")),
    ("zh-cmn-Hans", Some("cmn-Hans")),
    ("zh-cmn-Hant", Some("cmn-Hant")),
    ("zh-gan", Some("gan")),
    ("zh-guoyu", Some("cmn")),
    ("zh-hakka", Some("hak")),
    ("zh-min", None),
    ("zh-min-nan", Some("nan")),
    ("zh-wuu", Some("wuu")),
    ("zh-xiang", Some("hsn")),
];

fn grandfather_tag(key: &str) -> Option<&&'static str> {
    GRANDFATHERED
        .iter()
        .find(|(g, _)| g.eq_ignore_ascii_case(key))
        .map(|(g, _)| g)
}

fn subtag_end(bytes: &[u8]) -> usize {
    bytes
        .iter()
        .position(|&byte| is_separator(byte) || matches!(byte, b'.' | b'@'))
        .unwrap_or(bytes.len())
}

fn split_language(locale: &[u8]) -> Option<(&[u8], &[u8])> {
    let locale = icu::cstr_bytes(locale);
    if locale.eq_ignore_ascii_case(b"root") {
        return Some((&[], &[]));
    }
    if locale
        .get(..3)
        .is_some_and(|tag| tag.eq_ignore_ascii_case(b"und"))
        && locale
            .get(3)
            .is_none_or(|&byte| matches!(byte, b'-' | b'_' | b'@'))
    {
        return Some((&[], &locale[3..]));
    }
    let prefix = usize::from(is_id_prefix(locale)) * 2;
    let len = prefix + subtag_end(&locale[prefix..]);
    (len <= 11).then(|| locale.split_at(len))
}

fn language_subtag(locale: &[u8]) -> Option<Vec<u8>> {
    let (language, _) = split_language(locale)?;
    let len = language.len();
    let has_prefix = is_id_prefix(language);
    let mut language = language.to_ascii_lowercase();
    if has_prefix {
        language[1] = b'-';
    }
    if len == 3 {
        if let Ok(index) =
            LANGUAGE_ALIASES.binary_search_by_key(&language.as_slice(), |&(id, _)| id)
        {
            return Some(LANGUAGE_ALIASES[index].1.to_vec());
        }
    }
    Some(language)
}

fn optional_subtag(remainder: &[u8]) -> &[u8] {
    if remainder.first().is_some_and(|&byte| is_separator(byte)) {
        let rest = &remainder[1..];
        &rest[..subtag_end(rest)]
    } else {
        &[]
    }
}

fn split_script(remainder: &[u8]) -> (&[u8], &[u8]) {
    let candidate = optional_subtag(remainder);
    if candidate
        .iter()
        .take_while(|byte| byte.is_ascii_alphabetic())
        .count()
        == 4
    {
        (&candidate[..4], &remainder[5..])
    } else {
        (&[], remainder)
    }
}

fn split_region(remainder: &[u8]) -> (&[u8], &[u8]) {
    let region = optional_subtag(remainder);
    if (2..=3).contains(&region.len()) {
        (region, &remainder[region.len() + 1..])
    } else {
        (&[], remainder)
    }
}

fn script_or_region(locale: &[u8], script_requested: bool) -> Option<Vec<u8>> {
    let (_, remainder) = split_language(locale)?;
    let (script, remainder) = split_script(remainder);
    if script_requested {
        let mut script = script.to_ascii_lowercase();
        if let Some(first) = script.first_mut() {
            first.make_ascii_uppercase();
        }
        return Some(script);
    }
    let (region, _) = split_region(remainder);
    let region = region.to_ascii_uppercase();
    if let Ok(index) = REGION_ALIASES.binary_search_by_key(&region.as_slice(), |&(id, _)| id) {
        return Some(REGION_ALIASES[index].1.to_vec());
    }
    Some(region)
}

fn bcp47_extension(remainder: &[u8]) -> bool {
    matches!(
        remainder,
        [b'-', b't' | b'T' | b'u' | b'U' | b'x' | b'X', b'-', ..]
    )
}

fn variant_subtag(locale: &[u8]) -> Option<Vec<u8>> {
    let (_, remainder) = split_language(locale)?;
    let (_, remainder) = split_script(remainder);
    let (region, remainder) = split_region(remainder);
    Some(split_variant(remainder, !region.is_empty()).0)
}

fn split_variant(mut remainder: &[u8], has_region: bool) -> (Vec<u8>, &[u8]) {
    let original = remainder;
    let mut variant = Vec::new();
    let mut consumed = 0;
    if remainder.first().is_some_and(|&byte| is_separator(byte)) && !bcp47_extension(remainder) {
        let skip = if !has_region && remainder.get(1).is_some_and(|&byte| is_separator(byte)) {
            2
        } else {
            1
        };
        remainder = &remainder[skip..];
        while !remainder.is_empty() {
            let end = subtag_end(remainder);
            // A final separator is retained by the legacy locale parser.
            let finished = end >= remainder.len() - 1;
            let end = if finished { remainder.len() } else { end };
            if consumed != 0 {
                variant.push(b'_');
            }
            variant.extend(remainder[..end].iter().map(u8::to_ascii_uppercase));
            consumed += end;
            remainder = &remainder[end..];
            if finished
                || matches!(remainder.first(), Some(b'.' | b'@'))
                || bcp47_extension(remainder)
            {
                break;
            }
            remainder = &remainder[1..];
            consumed += 1;
        }
        if consumed == 0 {
            return (variant, original);
        }
    }
    if bcp47_extension(remainder) {
        let has_variant = consumed != 0;
        let mut fields = remainder[3..].split(|&byte| byte == b'-');
        while let (Some(key), Some(value)) = (fields.next(), fields.next()) {
            if key.eq_ignore_ascii_case(b"va") && value.eq_ignore_ascii_case(b"posix") {
                if has_variant {
                    variant.push(b'_');
                }
                variant.extend_from_slice(b"POSIX");
            }
        }
    }
    (variant, remainder)
}

pub(super) fn has_iso3_language(locale: &[u8]) -> bool {
    language_subtag(locale)
        .is_some_and(|language| LANGUAGES.binary_search(&language.as_slice()).is_ok())
}

fn is_separator(c: u8) -> bool {
    c == b'_' || c == b'-'
}
fn is_keyword_separator(c: u8) -> bool {
    c == b'@'
}
fn is_id_prefix(s: &[u8]) -> bool {
    matches!(s.first(), Some(b'x') | Some(b'X') | Some(b'i') | Some(b'I'))
        && s.get(1).is_some_and(|&c| is_separator(c))
}

/// `getStrrtokenPos`: walk back to the previous token boundary, stepping over
/// a singleton (`en_US_x_prv` → the position before `x`).
fn strrtoken_pos(s: &[u8], saved: usize) -> i64 {
    let mut result: i64 = -1;
    let mut i = saved as i64 - 1;
    while i >= 0 {
        let c = s[i as usize];
        if is_separator(c) || is_keyword_separator(c) {
            if i >= 2 && is_separator(s[(i - 2) as usize]) {
                result = i - 2;
            } else {
                result = i;
            }
            break;
        }
        i -= 1;
    }
    if result < 1 { -1 } else { result }
}

/// `getSingletonPos`: the position of a singleton's leading character, or -1.
fn singleton_pos(s: &[u8]) -> i64 {
    let len = s.len();
    if len == 0 {
        return -1;
    }
    for i in 0..len {
        if is_separator(s[i]) {
            if i == 1 {
                return 0;
            }
            if i + 2 < len && is_separator(s[i + 2]) {
                return i as i64 + 1;
            }
        }
    }
    -1
}

/// `strToMatch`: lowercase and turn `-` into `_`. `None` for an empty string.
fn str_to_match(s: &[u8]) -> Option<Vec<u8>> {
    if s.is_empty() {
        return None;
    }
    Some(
        s.iter()
            .map(|&c| {
                if c == b'-' {
                    b'_'
                } else {
                    c.to_ascii_lowercase()
                }
            })
            .collect(),
    )
}

// ---- get_icu_value_internal -------------------------------------------------------------

/// Result of `get_icu_value_internal`: the value, or the `result` code it
/// would have written (1 = found, 0 = error, -1 = no value).
enum IcuValue {
    /// A value, with whether `*result` was set to 1. The two early returns
    /// (grandfathered language, `isIDPrefix`) leave `result` at 0, which
    /// `add_array_entry` treats as "nothing to add".
    Found(Vec<u8>, bool),
    NoValue,
    Error,
}

/// `get_icu_value_internal` (locale_methods.cpp:344).
fn get_icu_value(loc_name: &[u8], tag_name: &str, from_parse: bool) -> IcuValue {
    if loc_name.len() > super::INTL_MAX_LOCALE_LEN {
        return IcuValue::Error;
    }
    let mut mod_loc: Vec<u8> = loc_name.to_vec();
    if tag_name != LOC_CANONICALIZE_TAG {
        let name = String::from_utf8_lossy(loc_name).into_owned();
        if grandfather_tag(&name).is_some() {
            if tag_name == LOC_LANG_TAG {
                return IcuValue::Found(loc_name.to_vec(), false);
            }
            return IcuValue::Error;
        }
        if from_parse {
            if tag_name == LOC_LANG_TAG && loc_name.len() > 1 && is_id_prefix(loc_name) {
                return IcuValue::Found(loc_name.to_vec(), false);
            }
            let sp = singleton_pos(loc_name);
            if sp == 0 {
                return IcuValue::NoValue;
            } else if sp > 0 {
                mod_loc = loc_name[..(sp - 1) as usize].to_vec();
            }
        }
    }
    if matches!(
        tag_name,
        LOC_LANG_TAG | LOC_SCRIPT_TAG | LOC_REGION_TAG | LOC_VARIANT_TAG
    ) {
        let subtag = match tag_name {
            LOC_LANG_TAG => language_subtag(&mod_loc),
            LOC_VARIANT_TAG => variant_subtag(&mod_loc),
            _ => script_or_region(&mod_loc, tag_name == LOC_SCRIPT_TAG),
        };
        return match subtag {
            None => IcuValue::Error,
            Some(language) if language.is_empty() => IcuValue::NoValue,
            Some(language) => IcuValue::Found(language, true),
        };
    }
    match normalize_locale_id(&mod_loc, true) {
        None => IcuValue::Error,
        Some(id) if id.is_empty() => IcuValue::NoValue,
        Some(id) => IcuValue::Found(id, true),
    }
}

// ---- argument helpers -------------------------------------------------------------------

/// `Z_PARAM_PATH`'s NUL check; the message the engine prints for a path
/// argument that contains one.
fn path_arg(vm: &mut Vm, a: &[Zval], i: usize) -> Option<Vec<u8>> {
    let v = arg(a, i);
    let b = vm.zval_to_bytes_silent(&v);
    if b.contains(&0) {
        vm.arg_value_error(i + 1, "must not contain any null bytes");
        return None;
    }
    Some(b)
}

/// An optional `?string` argument; `None` when absent or null.
fn opt_str(vm: &mut Vm, a: &[Zval], i: usize) -> Option<Option<Vec<u8>>> {
    if !super::super::has_arg(a, i) || arg(a, i).is_null() {
        return Some(None);
    }
    path_arg(vm, a, i).map(Some)
}

// ---- the Locale::* implementations -------------------------------------------------------

/// `zif_locale_get_default` / `Locale::getDefault`.
fn get_default(vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    Zval::from(super::default_locale(&vm.ext.intl))
}

/// `zif_locale_set_default` / `Locale::setDefault`.
fn set_default(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let Some(mut loc) = path_arg(vm, a, 0) else {
        return Zval::Null;
    };
    if loc.is_empty() {
        loc = super::process_default_locale().as_bytes().to_vec();
    }
    let mut args = [Zval::from("intl.default_locale"), Zval::Str(ZStr::new(loc))];
    crate::builtins::errfuncs::ini_set_impl(vm, &mut args, false);
    Zval::Bool(true)
}

/// `get_icu_value_src_php` (locale_methods.cpp:469).
fn get_value_src(vm: &mut Vm, a: &mut [Zval], tag: &str) -> Zval {
    error_reset(vm);
    let Some(mut loc) = path_arg(vm, a, 0) else {
        return Zval::Null;
    };
    if loc.is_empty() {
        loc = super::default_locale(&vm.ext.intl).into_bytes();
    }
    if !check_locale_len(vm, loc.len()) {
        return Zval::Null;
    }
    match get_icu_value(&loc, tag, false) {
        IcuValue::Found(v, _) => Zval::Str(ZStr::new(v)),
        IcuValue::NoValue => Zval::Str(ZStr::empty()),
        IcuValue::Error => {
            error_set(vm, 0, &format!("unable to get locale {tag}"));
            Zval::Null
        }
    }
}

fn get_primary_language(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    get_value_src(vm, a, LOC_LANG_TAG)
}
fn get_script(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    get_value_src(vm, a, LOC_SCRIPT_TAG)
}
fn get_region(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    get_value_src(vm, a, LOC_REGION_TAG)
}
fn canonicalize(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    get_value_src(vm, a, LOC_CANONICALIZE_TAG)
}

/// `get_icu_disp_value_src_php` (locale_methods.cpp:547).
fn get_disp_value(vm: &mut Vm, a: &mut [Zval], tag: &str) -> Zval {
    error_reset(vm);
    let Some(mut loc) = path_arg(vm, a, 0) else {
        return Zval::Bool(false);
    };
    let Some(disp) = opt_str(vm, a, 1) else {
        return Zval::Bool(false);
    };
    // ULOC_FULLNAME_CAPACITY
    if loc.len() > 157 {
        error_set(vm, U_ILLEGAL_ARGUMENT_ERROR, "name too long");
        return Zval::Bool(false);
    }
    if loc.is_empty() {
        loc = super::default_locale(&vm.ext.intl).into_bytes();
    }
    let mut mod_loc = loc.clone();
    if tag != DISP_NAME {
        let name = String::from_utf8_lossy(&loc).into_owned();
        if let Some((g, pref)) = GRANDFATHERED
            .iter()
            .find(|(g, _)| g.eq_ignore_ascii_case(&name))
        {
            if tag == LOC_LANG_TAG {
                mod_loc = pref.unwrap_or(g).as_bytes().to_vec();
            } else {
                return Zval::Bool(false);
            }
        }
    }
    let disp_loc = match disp {
        Some(d) => d,
        None => super::default_locale(&vm.ext.intl).into_bytes(),
    };
    let cml = icu::cstring(&mod_loc);
    let cdl = icu::cstring(&disp_loc);
    let mut status: icu::UErrorCode = U_ZERO_ERROR;
    let mut buf: Vec<u16> = Vec::new();
    loop {
        buf.resize(512.max(buf.len()), 0);
        let cap = buf.len() as i32;
        let n = unsafe {
            match tag {
                t if t == LOC_LANG_TAG => icu::uloc_getDisplayLanguage(
                    cml.as_ptr(),
                    cdl.as_ptr(),
                    buf.as_mut_ptr(),
                    cap,
                    &mut status,
                ),
                t if t == LOC_SCRIPT_TAG => icu::uloc_getDisplayScript(
                    cml.as_ptr(),
                    cdl.as_ptr(),
                    buf.as_mut_ptr(),
                    cap,
                    &mut status,
                ),
                t if t == LOC_REGION_TAG => icu::uloc_getDisplayCountry(
                    cml.as_ptr(),
                    cdl.as_ptr(),
                    buf.as_mut_ptr(),
                    cap,
                    &mut status,
                ),
                t if t == LOC_VARIANT_TAG => icu::uloc_getDisplayVariant(
                    cml.as_ptr(),
                    cdl.as_ptr(),
                    buf.as_mut_ptr(),
                    cap,
                    &mut status,
                ),
                _ => icu::uloc_getDisplayName(
                    cml.as_ptr(),
                    cdl.as_ptr(),
                    buf.as_mut_ptr(),
                    cap,
                    &mut status,
                ),
            }
        };
        // U_STRING_NOT_TERMINATED_WARNING is admissible here
        if icu::u_failure(status) && status != U_STRING_NOT_TERMINATED_WARNING {
            if status == super::U_BUFFER_OVERFLOW_ERROR {
                status = U_ZERO_ERROR;
                buf.resize(n as usize + 1, 0);
                continue;
            }
            error_set(vm, status, &format!("unable to get locale {tag}"));
            return Zval::Bool(false);
        }
        if n as usize > cap as usize {
            buf.resize(n as usize + 1, 0);
            continue;
        }
        buf.truncate(n as usize);
        return match utf16_to_utf8(&buf) {
            Some(s) => Zval::Str(ZStr::new(s)),
            None => {
                error_set(
                    vm,
                    status,
                    &format!("error converting display name for {tag} to UTF-8"),
                );
                Zval::Bool(false)
            }
        };
    }
}

fn get_display_name(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    get_disp_value(vm, a, DISP_NAME)
}
fn get_display_language(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    get_disp_value(vm, a, LOC_LANG_TAG)
}
fn get_display_script(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    get_disp_value(vm, a, LOC_SCRIPT_TAG)
}
fn get_display_region(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    get_disp_value(vm, a, LOC_REGION_TAG)
}
fn get_display_variant(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    get_disp_value(vm, a, LOC_VARIANT_TAG)
}

// ICU detects an extension by the shortest non-final subtag in the ID.
fn has_language_tag_extension(locale: &[u8]) -> bool {
    if locale.contains(&b'@') {
        return false;
    }
    let mut parts = locale.split(|&byte| is_separator(byte)).peekable();
    while let Some(part) = parts.next() {
        if part.len() == 1 && parts.peek().is_some() {
            return true;
        }
    }
    locale.len() == 1
}

pub(super) fn locale_from_icu_id(
    id: &std::ffi::CStr,
    strict: bool,
) -> Option<icu_locale_core::Locale> {
    let mut status = U_ZERO_ERROR;
    let mut tag = [0u8; 512];
    let len = unsafe {
        icu::uloc_toLanguageTag(
            id.as_ptr(),
            tag.as_mut_ptr().cast(),
            tag.len() as i32,
            i8::from(strict),
            &mut status,
        )
    };
    if icu::u_failure(status) {
        return None;
    }
    std::str::from_utf8(tag.get(..usize::try_from(len).ok()?)?)
        .ok()?
        .parse()
        .ok()
}

fn language_tag_to_id(tag: &[u8]) -> Option<Vec<u8>> {
    let id = icu::cstring(tag);
    let mut result = vec![0u8; 512];
    loop {
        let mut status = U_ZERO_ERROR;
        let len = unsafe {
            icu::uloc_forLanguageTag(
                id.as_ptr(),
                result.as_mut_ptr().cast(),
                result.len() as i32,
                std::ptr::null_mut(),
                &mut status,
            )
        };
        let len = usize::try_from(len).ok()?;
        if status == super::U_BUFFER_OVERFLOW_ERROR {
            result.resize(len.checked_add(1)?, 0);
            continue;
        }
        if icu::u_failure(status) {
            return None;
        }
        result.truncate(len);
        return Some(result);
    }
}

pub(super) fn normalize_locale_id(locale: &[u8], canonical: bool) -> Option<Vec<u8>> {
    let locale = icu::cstr_bytes(locale);
    let mut tag = locale.to_vec();
    if has_language_tag_extension(locale) {
        if !locale.get(1).is_some_and(|&byte| is_separator(byte)) {
            for byte in &mut tag {
                if *byte == b'_' {
                    *byte = b'-';
                }
            }
        }
        let converted = language_tag_to_id(&tag)?;
        if !converted.is_empty() {
            tag = converted;
        }
    }
    let (raw_language, remainder) = split_language(&tag)?;
    let (script, remainder) = split_script(remainder);
    let (region, remainder) = split_region(remainder);
    let (variant, trailing) = split_variant(remainder, !region.is_empty());
    let mut out = language_subtag(&tag)?;
    let mut fields = 0;
    if raw_language == b"i-default" {
        // The process locale cannot be resolved in terms of itself.
        if !canonical {
            return None;
        }
        out = super::process_default_locale().as_bytes().to_vec();
    } else {
        if !script.is_empty() {
            out.push(b'_');
            out.push(script[0].to_ascii_uppercase());
            out.extend(script[1..].iter().map(u8::to_ascii_lowercase));
            fields += 1;
        }
        if !region.is_empty() {
            out.push(b'_');
            let region = region.to_ascii_uppercase();
            let normalized = REGION_ALIASES
                .binary_search_by_key(&region.as_slice(), |&(id, _)| id)
                .map_or(region.as_slice(), |index| REGION_ALIASES[index].1);
            out.extend_from_slice(normalized);
            fields += 1;
        }
        if !variant.is_empty() {
            if region.is_empty() {
                out.push(b'_');
            }
            out.push(b'_');
            out.extend_from_slice(&variant);
            fields += 1;
        }
    }
    let (charset, keywords) = trailing
        .iter()
        .position(|&byte| byte == b'@')
        .map_or((trailing, None), |at| {
            (&trailing[..at], Some(&trailing[at + 1..]))
        });
    if !canonical && charset.starts_with(b".") {
        if charset.len() > 65 {
            return None;
        }
        out.extend_from_slice(charset);
    }
    if let Some(keywords) = keywords.filter(|keywords| !keywords.contains(&b'=')) {
        if !canonical {
            out.push(b'@');
            out.extend_from_slice(keywords);
        } else {
            if fields < 2 || (fields < 3 && !script.is_empty()) {
                out.extend(std::iter::repeat_n(
                    b'_',
                    (2usize.saturating_sub(fields)).max(1),
                ));
            }
            let variant_suffix = keywords.split(|&byte| matches!(byte, b'.' | b'@')).next()?;
            if !variant_suffix.is_empty() && !variant.is_empty() {
                out.push(b'_');
            }
            out.extend(variant_suffix.iter().map(|&byte| match byte {
                b'-' | b',' => b'_',
                _ => byte.to_ascii_uppercase(),
            }));
        }
    }
    if canonical {
        let mapped: &[u8] = match out.as_slice() {
            b"art__LOJBAN" => b"jbo",
            b"hy__AREVELA" => b"hy",
            b"hy__AREVMDA" => b"hyw",
            b"zh__GUOYU" => b"zh",
            b"zh__HAKKA" => b"hak",
            b"zh__XIANG" => b"hsn",
            b"zh_GAN" => b"gan",
            b"zh_MIN_NAN" => b"nan",
            b"zh_WUU" => b"wuu",
            b"zh_YUE" => b"yue",
            _ => &out,
        };
        out = mapped.to_vec();
    }
    if let Some(keywords) = keywords.filter(|keywords| {
        let equal = keywords.iter().position(|&byte| byte == b'=');
        equal.is_some_and(|equal| keywords[..equal].iter().all(|&byte| byte != b';'))
    }) {
        let pairs = parse_keyword_pairs(keywords)?;
        let mut sorted = std::collections::BTreeMap::new();
        for (key, value) in pairs {
            let key: Vec<_> = key
                .iter()
                .filter(|&&byte| byte != b' ')
                .map(u8::to_ascii_lowercase)
                .collect();
            sorted.entry(key).or_insert(value);
        }
        out.push(b'@');
        for (index, (key, value)) in sorted.into_iter().enumerate() {
            if index != 0 {
                out.push(b';');
            }
            out.extend(key);
            out.push(b'=');
            out.extend_from_slice(value);
        }
    }
    Some(out)
}

fn trim_keyword_spaces(bytes: &[u8]) -> &[u8] {
    let Some(start) = bytes.iter().position(|&byte| byte != b' ') else {
        return &[];
    };
    let end = bytes.iter().rposition(|&byte| byte != b' ').unwrap();
    &bytes[start..=end]
}

pub(super) fn keyword_pairs(locale: &[u8]) -> Option<Vec<(&[u8], &[u8])>> {
    split_language(locale)?;
    let start = locale.iter().position(|&byte| byte == b'@')? + 1;
    parse_keyword_pairs(&locale[start..])
}

fn parse_keyword_pairs(keywords: &[u8]) -> Option<Vec<(&[u8], &[u8])>> {
    let mut pairs = Vec::new();
    let mut fields = keywords.split(|&byte| byte == b';').peekable();
    let mut names = std::collections::BTreeSet::new();
    while let Some(field) = fields.next() {
        let field = trim_keyword_spaces(field);
        if field.is_empty() && fields.peek().is_none() {
            break;
        }
        let equal = field.iter().position(|&byte| byte == b'=')?;
        let key = &field[..equal];
        let value = trim_keyword_spaces(&field[equal + 1..]);
        if !(1..25).contains(&equal) || value.is_empty() || names.len() == 25 {
            return None;
        }
        let name: Vec<_> = key
            .iter()
            .filter(|&&byte| byte != b' ')
            .map(u8::to_ascii_lowercase)
            .collect();
        names.insert(name);
        pairs.push((trim_keyword_spaces(key), value));
    }
    Some(pairs)
}

fn keyword_array(pairs: Vec<(&[u8], &[u8])>) -> Option<ZArray> {
    let mut values = std::collections::BTreeMap::new();
    let mut malformed_key_seen = false;
    for (key, value) in pairs {
        let name: Vec<_> = key
            .iter()
            .filter(|&&byte| byte != b' ')
            .map(u8::to_ascii_lowercase)
            .collect();
        malformed_key_seen |= !key.iter().all(u8::is_ascii_alphanumeric);
        // ICU searches the original pairs for each distinct keyword.
        if let std::collections::btree_map::Entry::Vacant(entry) = values.entry(name) {
            if malformed_key_seen
                || !value.iter().all(|byte| {
                    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'+' | b'/')
                })
            {
                return None;
            }
            entry.insert(value);
        }
    }
    let mut out = ZArray::new();
    for (key, value) in values {
        out.set(Key::from_bytes(&key), Zval::Str(ZStr::from_slice(value)));
    }
    Some(out)
}

/// `locale_get_keywords` (locale_methods.cpp:722).
fn get_keywords(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    error_reset(vm);
    let Some(mut loc) = path_arg(vm, a, 0) else {
        return Zval::Null;
    };
    if !check_locale_len(vm, loc.len()) {
        return Zval::Null;
    }
    if loc.is_empty() {
        loc = super::default_locale(&vm.ext.intl).into_bytes();
    }
    if has_language_tag_extension(&loc) {
        let Some(converted) = language_tag_to_id(&loc) else {
            return Zval::Null;
        };
        if !converted.is_empty() {
            loc = converted;
        }
    }
    let Some(pairs) = keyword_pairs(&loc) else {
        return Zval::Null;
    };
    match keyword_array(pairs) {
        Some(out) => Zval::arr(out),
        None => {
            error_set(
                vm,
                U_ILLEGAL_ARGUMENT_ERROR,
                "Error encountered while getting the keyword value for the keyword",
            );
            Zval::Bool(false)
        }
    }
}

// ---- compose / parse --------------------------------------------------------------------

/// `append_key_value` (locale_methods.cpp:805): the value is a string, and
/// every key but `language`/`grandfathered` gets a leading separator.
fn append_key_value(out: &mut Vec<u8>, arr: &ZArray, key: &str) -> Result<bool, ()> {
    let Some(v) = arr.get_str(key.as_bytes()) else {
        return Ok(false);
    };
    let v = v.deref();
    let Zval::Str(s) = v else {
        return Err(());
    };
    if key != LOC_LANG_TAG && key != LOC_GRANDFATHERED_LANG_TAG {
        out.push(b'_');
    }
    out.extend_from_slice(s.as_bytes());
    Ok(true)
}

/// `append_multiple_key_values` (locale_methods.cpp:846): a string or an
/// array, plus the numbered `variant0`… form.
fn append_multiple(out: &mut Vec<u8>, arr: &ZArray, key: &str) -> Result<(), ()> {
    let prefix = |out: &mut Vec<u8>| {
        if key.starts_with(LOC_PRIVATE_TAG) {
            out.push(b'_');
            out.push(b'x');
        }
    };
    if let Some(v) = arr.get_str(key.as_bytes()) {
        match v.deref() {
            Zval::Str(s) => {
                prefix(out);
                out.push(b'_');
                out.extend_from_slice(s.as_bytes());
                return Ok(());
            }
            Zval::Arr(items) => {
                let mut first = true;
                for (_, d) in items.iter() {
                    let d = d.deref();
                    let Zval::Str(s) = d else { return Err(()) };
                    if first {
                        prefix(out);
                        first = false;
                    }
                    out.push(b'_');
                    out.extend_from_slice(s.as_bytes());
                }
                return Ok(());
            }
            _ => return Err(()),
        }
    }
    let max = match key {
        LOC_VARIANT_TAG => 15,
        LOC_EXTLANG_TAG => 3,
        LOC_PRIVATE_TAG => 15,
        _ => 0,
    };
    let mut first = true;
    for i in 0..max {
        let kn = format!("{key}{i}");
        let Some(v) = arr.get_str(kn.as_bytes()) else {
            continue;
        };
        let v = v.deref();
        let Zval::Str(s) = v else { return Err(()) };
        if first {
            prefix(out);
            first = false;
        }
        out.push(b'_');
        out.extend_from_slice(s.as_bytes());
    }
    Ok(())
}

/// `locale_compose` (locale_methods.cpp:938).
fn compose(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    error_reset(vm);
    let arr = match arg(a, 0) {
        Zval::Arr(x) => x,
        _ => return Zval::Null,
    };
    if arr.is_empty() {
        return Zval::Bool(false);
    }
    let fail = |vm: &mut Vm| {
        error_reset(vm);
        error_set(
            vm,
            U_ILLEGAL_ARGUMENT_ERROR,
            "parameter array element is not a string",
        );
        Zval::Bool(false)
    };
    let mut out = Vec::new();
    match append_key_value(&mut out, &arr, LOC_GRANDFATHERED_LANG_TAG) {
        Ok(true) => return Zval::Str(ZStr::new(out)),
        Ok(false) => {}
        Err(()) => return fail(vm),
    }
    match append_key_value(&mut out, &arr, LOC_LANG_TAG) {
        Ok(true) => {}
        Ok(false) => {
            vm.arg_value_error(1, &format!("must contain a \"{LOC_LANG_TAG}\" key"));
            return Zval::Null;
        }
        Err(()) => return fail(vm),
    }
    for key in [
        LOC_EXTLANG_TAG,
        LOC_SCRIPT_TAG,
        LOC_REGION_TAG,
        LOC_VARIANT_TAG,
        LOC_PRIVATE_TAG,
    ] {
        let r = if key == LOC_EXTLANG_TAG || key == LOC_VARIANT_TAG || key == LOC_PRIVATE_TAG {
            append_multiple(&mut out, &arr, key)
        } else {
            append_key_value(&mut out, &arr, key).map(|_| ())
        };
        if let Err(()) = r {
            return fail(vm);
        }
    }
    Zval::Str(ZStr::new(out))
}

/// `get_private_subtags` (locale_methods.cpp:1018).
fn private_subtags(loc: &[u8]) -> Option<Vec<u8>> {
    if loc.is_empty() {
        return None;
    }
    let mut mod_loc: &[u8] = loc;
    loop {
        let sp = singleton_pos(mod_loc);
        if sp < 0 {
            break;
        }
        let sp = sp as usize;
        if mod_loc[sp] == b'x' || mod_loc[sp] == b'X' {
            if sp + 2 != mod_loc.len() {
                return Some(mod_loc[sp + 2..].to_vec());
            }
            break;
        }
        if sp + 1 >= mod_loc.len() {
            break;
        }
        mod_loc = &mod_loc[sp + 1..];
    }
    None
}

/// `add_array_entry` (locale_methods.cpp:1057).
fn add_array_entry(out: &mut ZArray, loc: &[u8], key: &str) {
    let value = if key == LOC_PRIVATE_TAG {
        private_subtags(loc)
    } else {
        match get_icu_value(loc, key, true) {
            IcuValue::Found(v, result_set) if result_set => Some(v),
            _ => None,
        }
    };
    if key == LOC_PRIVATE_TAG || key == LOC_VARIANT_TAG {
        if let Some(v) = value {
            let mut cnt = 0;
            for tok in v.split(|&c| is_separator(c)).filter(|tok| !tok.is_empty()) {
                if cnt > 0 && tok.len() <= 1 {
                    break;
                }
                out.set(
                    Key::from_bytes(format!("{key}{cnt}").as_bytes()),
                    Zval::Str(ZStr::new(tok.to_vec())),
                );
                cnt += 1;
            }
        }
    } else if let Some(v) = value {
        out.set(Key::from_bytes(key.as_bytes()), Zval::Str(ZStr::new(v)));
    }
}

/// `locale_parse` (locale_methods.cpp:1119).
fn parse(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    error_reset(vm);
    let Some(mut loc) = path_arg(vm, a, 0) else {
        return Zval::Null;
    };
    if !check_locale_len(vm, loc.len()) {
        return Zval::Null;
    }
    if loc.is_empty() {
        loc = super::default_locale(&vm.ext.intl).into_bytes();
    }
    let mut out = ZArray::new();
    let name = String::from_utf8_lossy(&loc).into_owned();
    if let Some(g) = grandfather_tag(&name) {
        out.set(
            Key::from_bytes(LOC_GRANDFATHERED_LANG_TAG.as_bytes()),
            Zval::from(*g),
        );
    } else {
        for key in [
            LOC_LANG_TAG,
            LOC_SCRIPT_TAG,
            LOC_REGION_TAG,
            LOC_VARIANT_TAG,
            LOC_PRIVATE_TAG,
        ] {
            add_array_entry(&mut out, &loc, key);
        }
    }
    Zval::arr(out)
}

/// `locale_get_all_variants` (locale_methods.cpp:1155).
fn get_all_variants(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    error_reset(vm);
    let Some(mut loc) = path_arg(vm, a, 0) else {
        return Zval::Null;
    };
    if loc.is_empty() {
        loc = super::default_locale(&vm.ext.intl).into_bytes();
    }
    if !check_locale_len(vm, loc.len()) {
        return Zval::Null;
    }
    let mut out = ZArray::new();
    let name = String::from_utf8_lossy(&loc).into_owned();
    if grandfather_tag(&name).is_some() {
        return Zval::arr(out);
    }
    if let IcuValue::Found(v, _) = get_icu_value(&loc, LOC_VARIANT_TAG, false) {
        for (i, tok) in v
            .split(|&c| is_separator(c))
            .filter(|tok| !tok.is_empty())
            .enumerate()
        {
            if i > 0 && tok.len() <= 1 {
                break;
            }
            out.push(Zval::Str(ZStr::new(tok.to_vec())));
        }
    }
    Zval::arr(out)
}

/// `locale_filter_matches` (locale_methods.cpp:1239).
fn filter_matches(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    error_reset(vm);
    let Some(lang_tag) = path_arg(vm, a, 0) else {
        return Zval::Null;
    };
    let Some(mut loc_range) = path_arg(vm, a, 1) else {
        return Zval::Null;
    };
    let canonical = crate::vm::ops::truthy(&arg(a, 2));
    if loc_range.is_empty() {
        loc_range = super::default_locale(&vm.ext.intl).into_bytes();
    }
    if loc_range == b"*" {
        return Zval::Bool(true);
    }
    if !check_locale_len(vm, loc_range.len()) || !check_locale_len(vm, lang_tag.len()) {
        return Zval::Null;
    }
    if canonical {
        let IcuValue::Found(can_range, _) = get_icu_value(&loc_range, LOC_CANONICALIZE_TAG, false)
        else {
            error_set(vm, 0, "unable to canonicalize loc_range");
            return Zval::Bool(false);
        };
        let IcuValue::Found(can_tag, _) = get_icu_value(&lang_tag, LOC_CANONICALIZE_TAG, false)
        else {
            error_set(vm, 0, "unable to canonicalize lang_tag");
            return Zval::Bool(false);
        };
        let Some(cur_tag) = str_to_match(&can_tag) else {
            return Zval::Bool(false);
        };
        let Some(cur_range) = str_to_match(&can_range) else {
            return Zval::Bool(false);
        };
        return Zval::Bool(prefix_match(&cur_tag, &cur_range, true));
    }
    let Some(cur_tag) = str_to_match(&lang_tag) else {
        return Zval::Bool(false);
    };
    let Some(cur_range) = str_to_match(&loc_range) else {
        return Zval::Bool(false);
    };
    Zval::Bool(prefix_match(&cur_tag, &cur_range, false))
}

/// The `strstr` + separator check both filter_matches branches end with.
fn prefix_match(tag: &[u8], range: &[u8], allow_keyword: bool) -> bool {
    if !tag.starts_with(range) {
        return false;
    }
    let next = tag.get(range.len()).copied().unwrap_or(0);
    is_separator(next) || (allow_keyword && is_keyword_separator(next)) || next == 0
}

/// `locale_lookup` (locale_methods.cpp:1527) over `lookup_loc_range`.
fn lookup(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    error_reset(vm);
    let arr = match arg(a, 0) {
        Zval::Arr(x) => x,
        _ => return Zval::Null,
    };
    let Some(mut loc_range) = path_arg(vm, a, 1) else {
        return Zval::Null;
    };
    let canonical = crate::vm::ops::truthy(&arg(a, 2));
    let fallback = if super::super::has_arg(a, 3) && !arg(a, 3).is_null() {
        match path_arg(vm, a, 3) {
            Some(v) => Some(v),
            None => return Zval::Null,
        }
    } else {
        None
    };
    if loc_range.is_empty() {
        loc_range = match &fallback {
            Some(f) => f.clone(),
            None => super::default_locale(&vm.ext.intl).into_bytes(),
        };
    }
    if !check_locale_len(vm, loc_range.len()) {
        return Zval::Null;
    }
    if arr.is_empty() {
        return Zval::Str(ZStr::empty());
    }
    match lookup_loc_range(vm, &loc_range, &arr, canonical) {
        Ok(Some(v)) => Zval::Str(ZStr::new(v)),
        Ok(None) => match fallback {
            Some(f) => Zval::Str(ZStr::new(f)),
            None => Zval::Str(ZStr::empty()),
        },
        Err(()) => Zval::Null,
    }
}

/// `lookup_loc_range` (locale_methods.cpp:1411): lowercased array entries,
/// then longest-prefix matching from the whole range down.
fn lookup_loc_range(
    vm: &mut Vm,
    loc_range: &[u8],
    arr: &ZArray,
    canonical: bool,
) -> Result<Option<Vec<u8>>, ()> {
    // cur_arr entries are (lowercased, original)
    let mut cur: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
    for (_, v) in arr.iter() {
        let v = v.deref();
        let Zval::Str(s) = v else {
            vm.arg_type_error(2, "must only contain string values");
            return Err(());
        };
        if s.as_bytes().contains(&0) {
            vm.arg_value_error(2, "must not contain any null bytes");
            return Err(());
        }
        let Some(low) = str_to_match(s.as_bytes()) else {
            error_set(
                vm,
                U_ILLEGAL_ARGUMENT_ERROR,
                "unable to canonicalize lang_tag",
            );
            return Err(());
        };
        cur.push((low, s.as_bytes().to_vec()));
    }
    if canonical {
        for e in cur.iter_mut() {
            let IcuValue::Found(tag, _) = get_icu_value(&e.0.clone(), LOC_CANONICALIZE_TAG, false)
            else {
                error_set(
                    vm,
                    U_ILLEGAL_ARGUMENT_ERROR,
                    "unable to canonicalize lang_tag",
                );
                return Err(());
            };
            if tag.is_empty() {
                error_set(
                    vm,
                    U_ILLEGAL_ARGUMENT_ERROR,
                    "unable to canonicalize lang_tag",
                );
                return Err(());
            }
            let Some(low) = str_to_match(&tag) else {
                error_set(
                    vm,
                    U_ILLEGAL_ARGUMENT_ERROR,
                    "unable to canonicalize lang_tag",
                );
                return Err(());
            };
            e.0 = low;
        }
    }
    let range: Vec<u8> = if canonical {
        let IcuValue::Found(r, _) = get_icu_value(loc_range, LOC_CANONICALIZE_TAG, false) else {
            error_set(
                vm,
                U_ILLEGAL_ARGUMENT_ERROR,
                "unable to canonicalize loc_range",
            );
            return Err(());
        };
        if r.is_empty() {
            error_set(
                vm,
                U_ILLEGAL_ARGUMENT_ERROR,
                "unable to canonicalize loc_range",
            );
            return Err(());
        }
        r
    } else {
        loc_range.to_vec()
    };
    let Some(cur_range) = str_to_match(&range) else {
        error_set(
            vm,
            U_ILLEGAL_ARGUMENT_ERROR,
            "unable to canonicalize lang_tag",
        );
        return Err(());
    };
    let mut saved = cur_range.len() as i64;
    while saved > 0 {
        for (low, orig) in &cur {
            if low.len() as i64 == saved && cur_range[..saved as usize] == low[..] {
                return Ok(Some(if canonical { low.clone() } else { orig.clone() }));
            }
        }
        saved = strrtoken_pos(&cur_range, saved as usize);
    }
    Ok(None)
}

/// `locale_accept_from_http` (locale_methods.cpp:1591).
fn accept_from_http(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let header = vm.zval_to_bytes_silent(&arg(a, 0));
    if header.len() > 157 {
        // bug #72533: each comma-separated fragment must fit too
        let mut start = 0usize;
        loop {
            let end = header[start..]
                .iter()
                .position(|&c| c == b',')
                .map(|p| p + start);
            let len = match end {
                Some(e) => e - start,
                None => header.len() - start,
            };
            if len > 157 {
                error_set(vm, U_ILLEGAL_ARGUMENT_ERROR, "locale string too long");
                return Zval::Bool(false);
            }
            match end {
                Some(e) => start = e + 1,
                None => break,
            }
        }
    }
    let mut status: icu::UErrorCode = U_ZERO_ERROR;
    let available = unsafe { icu::ures_openAvailableLocales(std::ptr::null(), &mut status) };
    if !super::check_status(vm, status, "failed to retrieve locale list") {
        return Zval::Bool(false);
    }
    let ch = icu::cstring(&header);
    let mut out = vec![0u8; super::INTL_MAX_LOCALE_LEN + 1];
    let mut accept_result: i32 = 0;
    let len = unsafe {
        icu::uloc_acceptLanguageFromHTTP(
            out.as_mut_ptr() as *mut _,
            super::INTL_MAX_LOCALE_LEN as i32,
            &mut accept_result,
            ch.as_ptr(),
            available,
            &mut status,
        )
    };
    unsafe { icu::uenum_close(available) };
    if !super::check_status(vm, status, "failed to find acceptable locale") {
        return Zval::Bool(false);
    }
    // ULOC_ACCEPT_FAILED == 0
    if len < 0 || accept_result == 0 {
        return Zval::Bool(false);
    }
    out.truncate(len as usize);
    Zval::Str(ZStr::new(out))
}

// ICU 79.1 script directions, including historical right-to-left scripts.
const RTL_SCRIPTS: &[&[u8]] = &[
    b"Adlm", b"Arab", b"Armi", b"Avst", b"Chrs", b"Cprt", b"Elym", b"Gara", b"Hatr", b"Hebr",
    b"Hung", b"Khar", b"Lydi", b"Mand", b"Mani", b"Mend", b"Merc", b"Mero", b"Narb", b"Nbat",
    b"Nkoo", b"Orkh", b"Ougr", b"Palm", b"Phli", b"Phlp", b"Phnx", b"Prti", b"Rohg", b"Samr",
    b"Sarb", b"Sidt", b"Sogd", b"Sogo", b"Syrc", b"Thaa", b"Yezi",
];

fn lookup_alias<'a>(aliases: &[(&str, &'static str)], value: &'a str) -> &'a str {
    aliases
        .binary_search_by_key(&value, |&(key, _)| key)
        .map_or(value, |index| aliases[index].1)
}

pub(super) fn transform_likely_subtags(locale: &[u8], maximize: bool) -> Option<Vec<u8>> {
    let normalized = normalize_locale_id(locale, true)?;
    let (lang, remainder) = split_language(&normalized)?;
    let (script, remainder) = split_script(remainder);
    let (region, remainder) = split_region(remainder);
    let (variant, trailing) = split_variant(remainder, !region.is_empty());
    if variant
        .split(|&b| is_separator(b))
        .any(|part| part.len() > 8)
        || (maximize && (lang.len() > 8 || (lang.len() == 4 && !script.is_empty())))
    {
        return None;
    }

    let lang = std::str::from_utf8(lang).ok()?;
    let script = std::str::from_utf8(script).ok()?;
    let region = std::str::from_utf8(region).ok()?;
    let (lang, region) = if maximize {
        (
            lookup_alias(LIKELY_LANGUAGE_ALIASES, lang),
            lookup_alias(LIKELY_REGION_ALIASES, region),
        )
    } else {
        (lang, region)
    };
    let mut id = icu_locale_core::LanguageIdentifier::UNKNOWN;
    let mandarin_minimize = !maximize && lang == "cmn";
    if !lang.is_empty() {
        let Ok(language) = (if mandarin_minimize { "zh" } else { lang }).parse() else {
            return Some(normalized);
        };
        id.language = language;
    }
    id.script = script.parse().ok();
    id.region = region.parse().ok();
    let extra_region = !region.is_empty() && id.region.is_none();
    // ICU's Mandarin entries differ from the broader Chinese entries in
    // these regions. Maximization applies the cmn -> zh alias separately.
    let mandarin_region_script = if mandarin_minimize {
        match region {
            "GB" | "PA" | "VN" => Some(icu_locale_core::subtags::script!("Hans")),
            "PZ" | "UK" | "VD" => Some(icu_locale_core::subtags::script!("Hant")),
            _ => None,
        }
    } else {
        None
    };
    if id.script.is_none() || script == "Zzzz" {
        id.script = mandarin_region_script.or(id.script);
    }

    let expander = icu_locale::LocaleExpander::new_extended();
    if id.language.is_unknown() && id.script.is_some() && id.region.is_some() {
        let mut regional = icu_locale_core::LanguageIdentifier::UNKNOWN;
        regional.region = id.region;
        expander.maximize(&mut regional);
        if regional.script == id.script {
            id = regional;
        }
    }
    expander.maximize(&mut id);
    if id.language.is_unknown() {
        let default = icu_locale_core::langid!("en-Latn-US");
        id.language = default.language;
        id.script = id.script.or(default.script);
        id.region = id.region.or(default.region);
    } else if id.script.is_none() || id.region.is_none() {
        // ICU preserves the input when no likely-subtag entry matched.
        return Some(normalized);
    }
    if !maximize && !extra_region {
        if let Some(default) = mandarin_region_script {
            if id.script == Some(default) {
                id.script = None;
            }
        } else {
            expander.minimize(&mut id);
        }
    }
    // An unrecognized legacy region survives. Minimize its script against
    // the language default, since it cannot equal the inferred region.
    if extra_region && !maximize {
        let mut defaults = icu_locale_core::LanguageIdentifier::UNKNOWN;
        defaults.language = id.language;
        expander.maximize(&mut defaults);
        if id.script == defaults.script {
            id.script = None;
        }
    }
    if mandarin_minimize {
        id.language = icu_locale_core::subtags::language!("cmn");
    }
    let mut out = Vec::new();
    if !id.language.is_unknown() {
        out.extend_from_slice(id.language.as_str().as_bytes());
    }
    if let Some(script) = id.script {
        out.push(b'_');
        out.extend_from_slice(script.as_str().as_bytes());
    }
    if extra_region || id.region.is_some() {
        out.push(b'_');
        out.extend_from_slice(if extra_region {
            region.as_bytes()
        } else {
            id.region.as_ref()?.as_str().as_bytes()
        });
    }
    if !variant.is_empty() {
        if !extra_region && id.region.is_none() {
            out.push(b'_');
        }
        out.push(b'_');
        out.extend_from_slice(&variant);
    }
    out.extend_from_slice(trailing);
    Some(out)
}

fn likely_script(locale: &[u8]) -> Option<Vec<u8>> {
    script_or_region(&transform_likely_subtags(locale, true)?, true)
}

fn locale_is_rtl(locale: &[u8]) -> bool {
    let script = script_or_region(locale, true).filter(|script| !script.is_empty());
    if let Some(script) = script {
        return RTL_SCRIPTS.binary_search(&script.as_slice()).is_ok();
    }

    // Preserve ICU's fast path before asking for the likely script.
    const DIRECTION: &[u8] = b"root-en-es-pt-zh-ja-ko-de-fr-it-ar+he+fa+ru-nl-pl-th-tr-";
    let language = language_subtag(locale).filter(|language| !language.is_empty());
    if let Some(language) = language.as_deref() {
        if let Some(index) = DIRECTION
            .windows(language.len())
            .position(|tag| tag == language)
        {
            match DIRECTION.get(index + language.len()) {
                Some(b'+') => return true,
                Some(b'-') => return false,
                _ => {}
            }
        }
    }
    let Some(script) = likely_script(locale) else {
        return false;
    };
    RTL_SCRIPTS.binary_search(&script.as_slice()).is_ok()
}

fn is_right_to_left(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let mut loc = match path_arg(vm, a, 0) {
        Some(l) => l,
        None => return Zval::Null,
    };
    if loc.is_empty() {
        loc = super::default_locale(&vm.ext.intl).into_bytes();
    }
    Zval::Bool(locale_is_rtl(&loc))
}

/// The body of `locale_add_likely_subtags` / `locale_minimize_subtags`.
fn subtags(vm: &mut Vm, a: &mut [Zval], maximize: bool) -> Zval {
    let mut loc = match path_arg(vm, a, 0) {
        Some(l) => l,
        None => return Zval::Null,
    };
    if loc.is_empty() {
        loc = super::default_locale(&vm.ext.intl).into_bytes();
    }
    match transform_likely_subtags(&loc, maximize) {
        Some(id) if id.len() <= 157 => {
            super::set_error_code(
                vm,
                if id.len() == 157 {
                    U_STRING_NOT_TERMINATED_WARNING
                } else {
                    U_ZERO_ERROR
                },
            );
            Zval::Str(ZStr::new(id))
        }
        Some(_) => {
            super::check_status(vm, super::U_BUFFER_OVERFLOW_ERROR, "invalid locale");
            Zval::Bool(false)
        }
        None => {
            let code = if normalize_locale_id(&loc, true).is_none()
                && loc
                    .iter()
                    .position(|&byte| byte == b'@')
                    .is_some_and(|at| loc[at + 1..].contains(&b'='))
            {
                3 // U_INVALID_FORMAT_ERROR
            } else {
                U_ILLEGAL_ARGUMENT_ERROR
            };
            super::check_status(vm, code, "invalid locale");
            Zval::Bool(false)
        }
    }
}

fn add_likely_subtags(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    subtags(vm, a, true)
}
fn minimize_subtags(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    subtags(vm, a, false)
}

pub static FUNCS: &[(&str, BuiltinFn)] = &[
    ("locale_get_default", get_default),
    ("locale_set_default", set_default),
    ("locale_get_primary_language", get_primary_language),
    ("locale_get_script", get_script),
    ("locale_get_region", get_region),
    ("locale_get_keywords", get_keywords),
    ("locale_get_display_script", get_display_script),
    ("locale_get_display_region", get_display_region),
    ("locale_get_display_name", get_display_name),
    ("locale_get_display_language", get_display_language),
    ("locale_get_display_variant", get_display_variant),
    ("locale_compose", compose),
    ("locale_parse", parse),
    ("locale_get_all_variants", get_all_variants),
    ("locale_filter_matches", filter_matches),
    ("locale_canonicalize", canonicalize),
    ("locale_lookup", lookup),
    ("locale_accept_from_http", accept_from_http),
    ("locale_is_right_to_left", is_right_to_left),
    ("locale_add_likely_subtags", add_likely_subtags),
    ("locale_minimize_subtags", minimize_subtags),
];

/// The `Locale` static methods, which share the procedural bodies.
pub static LOCALE_METHODS: &[(&str, BuiltinFn)] = &[
    ("getdefault", get_default),
    ("setdefault", set_default),
    ("getprimarylanguage", get_primary_language),
    ("getscript", get_script),
    ("getregion", get_region),
    ("getkeywords", get_keywords),
    ("getdisplayscript", get_display_script),
    ("getdisplayregion", get_display_region),
    ("getdisplayname", get_display_name),
    ("getdisplaylanguage", get_display_language),
    ("getdisplayvariant", get_display_variant),
    ("composelocale", compose),
    ("parselocale", parse),
    ("getallvariants", get_all_variants),
    ("filtermatches", filter_matches),
    ("canonicalize", canonicalize),
    ("lookup", lookup),
    ("acceptfromhttp", accept_from_http),
    ("isrighttoleft", is_right_to_left),
    ("addlikelysubtags", add_likely_subtags),
    ("minimizesubtags", minimize_subtags),
];

/// Keep the unused-import linter quiet about `to_long`/`IntlError` when only
/// some slices are built.
#[allow(dead_code)]
fn _unused(_e: IntlError, _v: &mut [Zval]) {
    let _ = to_long;
}
