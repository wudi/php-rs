//! ext/intl/idn: UTS #46 conversion and PHP's `$idna_info` array.

use crate::array::{Key, ZArray};
use crate::func::BuiltinFn;
use crate::vm::Vm;
use crate::vm::ops::to_long;
use crate::zval::{ZStr, Zval};
use icu_normalizer::{ComposingNormalizer, uts46::Uts46Mapper};
use icu_properties::{
    CodePointMapData,
    props::{BidiClass, GeneralCategory, JoiningType, Script},
};

use super::super::{arg, has_arg};

/// `INTL_IDNA_VARIANT_UTS46` (php_intl.stub.php).
const INTL_IDNA_VARIANT_UTS46: i64 = 1;

const USE_STD3_RULES: u32 = 2;
const CHECK_BIDI: u32 = 4;
const CHECK_CONTEXTJ: u32 = 8;
const NONTRANSITIONAL_TO_ASCII: u32 = 16;
const NONTRANSITIONAL_TO_UNICODE: u32 = 32;
const CHECK_CONTEXTO: u32 = 64;
const EMPTY_LABEL: u32 = 1;
const LABEL_TOO_LONG: u32 = 2;
const DOMAIN_NAME_TOO_LONG: u32 = 4;
const LEADING_HYPHEN: u32 = 8;
const TRAILING_HYPHEN: u32 = 16;
const HYPHEN_3_4: u32 = 32;
const LEADING_COMBINING_MARK: u32 = 64;
const DISALLOWED: u32 = 128;
const PUNYCODE: u32 = 256;
const LABEL_HAS_DOT: u32 = 512;
const INVALID_ACE_LABEL: u32 = 1024;
const BIDI: u32 = 2048;
const CONTEXTJ: u32 = 4096;
const CONTEXTO_PUNCTUATION: u32 = 8192;
const CONTEXTO_DIGITS: u32 = 16384;
const SEVERE_ERRORS: u32 =
    LEADING_COMBINING_MARK | DISALLOWED | PUNYCODE | LABEL_HAS_DOT | INVALID_ACE_LABEL;
const INPUT_TOO_LONG: i32 = 31;

/// ASCII labels need no Unicode mapping or contextual checks. ACE labels
/// still need Punycode decoding and validation.
fn ascii_domain(domain: &[u8], options: u32, to_ascii: bool) -> Option<(Vec<u8>, u32)> {
    if !domain.is_ascii()
        || domain.split(|&byte| byte == b'.').any(|label| {
            label
                .get(..4)
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"xn--"))
        })
    {
        return None;
    }
    let cap = if to_ascii { 255 } else { 252 * 4 };
    if domain.len() >= cap {
        // The PHP entry point discards results that fill its fixed buffer.
        return Some((Vec::new(), DOMAIN_NAME_TOO_LONG));
    }
    let mut errors = 0;
    let mut output = Vec::with_capacity(domain.len());
    let mut labels = domain.split(|&byte| byte == b'.').peekable();
    while let Some(label) = labels.next() {
        if label.is_empty() && labels.peek().is_some() {
            errors |= EMPTY_LABEL;
        }
        if label.first() == Some(&b'-') {
            errors |= LEADING_HYPHEN;
        }
        if label.last() == Some(&b'-') {
            errors |= TRAILING_HYPHEN;
        }
        if label.get(2..4) == Some(b"--") {
            errors |= HYPHEN_3_4;
        }
        let mut disallowed = false;
        for &byte in label {
            if options & USE_STD3_RULES != 0 && !byte.is_ascii_alphanumeric() && byte != b'-' {
                output.extend_from_slice("�".as_bytes());
                disallowed = true;
            } else {
                output.push(byte.to_ascii_lowercase());
            }
        }
        if disallowed {
            errors |= DISALLOWED;
        } else if to_ascii && label.len() > 63 {
            errors |= LABEL_TOO_LONG;
        }
        if labels.peek().is_some() {
            output.push(b'.');
        }
    }
    if to_ascii && domain.len() > if domain.ends_with(b".") { 254 } else { 253 } {
        errors |= DOMAIN_NAME_TOO_LONG;
    }
    Some((output, errors))
}

fn unicode_domain(domain: &[u8], options: u32, to_ascii: bool) -> Result<(String, bool, u32), i32> {
    let source = String::from_utf8_lossy(domain);
    let mapper = Uts46Mapper::new();
    let mut mapped: String = mapper.map_normalize(source.chars()).collect();
    let transitional = mapped.contains(['ß', 'ς', '\u{200c}', '\u{200d}']);
    let nontransitional = if to_ascii {
        NONTRANSITIONAL_TO_ASCII
    } else {
        NONTRANSITIONAL_TO_UNICODE
    };
    if transitional && options & nontransitional == 0 {
        let mapped_deviations = mapped
            .replace('ß', "ss")
            .replace('ς', "σ")
            .replace(['\u{200c}', '\u{200d}'], "");
        mapped = ComposingNormalizer::new_nfc()
            .normalize(&mapped_deviations)
            .into_owned();
    }
    let mut output = String::new();
    let mut errors = 0;
    let mut bidi = DomainBidi::default();
    let mut labels = mapped.split('.').peekable();
    while let Some(label) = labels.next() {
        if label.is_empty() {
            if output.is_empty() || labels.peek().is_some() {
                errors |= EMPTY_LABEL;
            }
        } else {
            let (label, label_errors) = unicode_label(label, options, to_ascii, &mut bidi)?;
            output.push_str(&label);
            errors |= label_errors;
        }
        if labels.peek().is_some() {
            output.push('.');
        }
    }
    // ICU checks the remaining label even if mapping erased it after the
    // short ASCII scan already emitted all preceding labels.
    if domain.len() <= 256
        && let Some(dot) = domain.iter().rposition(|&byte| byte == b'.')
        && mapped.len() == dot + 1
        && mapped.ends_with('.')
        && domain.len() > dot + 1
        && domain[..=dot].is_ascii()
        && domain[..dot].split(|&byte| byte == b'.').all(|label| {
            label.get(2..4) != Some(b"--")
                && (options & USE_STD3_RULES == 0
                    || label.iter().all(|&byte| ldh(char::from(byte))))
        })
    {
        errors |= EMPTY_LABEL;
    }
    if to_ascii && output.is_ascii() && output.len() > if output.ends_with('.') { 254 } else { 253 }
    {
        errors |= DOMAIN_NAME_TOO_LONG;
    }
    if bidi.rtl && bidi.invalid && errors & SEVERE_ERRORS == 0 {
        errors |= BIDI;
    }
    Ok((output, transitional, errors))
}

fn unicode_label(
    original: &str,
    options: u32,
    to_ascii: bool,
    bidi: &mut DomainBidi,
) -> Result<(String, u32), i32> {
    let std3 = options & USE_STD3_RULES != 0;
    if let Some(encoded) = original.strip_prefix("xn--") {
        let error = if encoded.is_empty() || encoded.len() > 1 && encoded.ends_with('-') {
            INVALID_ACE_LABEL
        } else {
            let value = if encoded.len() <= 2000 {
                idna::punycode::decode_to_string(encoded)
            } else {
                None
            };
            match value {
                Some(value)
                    if !value.starts_with("xn--")
                        && Uts46Mapper::new()
                            .normalize_validate(value.chars())
                            .eq(value.chars()) =>
                {
                    return finish_label(&value, Some(original), options, to_ascii, bidi);
                }
                Some(_) => INVALID_ACE_LABEL,
                None => PUNYCODE,
            }
        };
        return Ok(bad_ace_label(original, std3, to_ascii, error));
    }
    finish_label(original, None, options, to_ascii, bidi)
}

fn finish_label(
    label: &str,
    ace: Option<&str>,
    options: u32,
    to_ascii: bool,
    bidi: &mut DomainBidi,
) -> Result<(String, u32), i32> {
    if label.is_empty() {
        return Ok((String::new(), EMPTY_LABEL));
    }
    let mut errors = 0;
    if label.starts_with('-') {
        errors |= LEADING_HYPHEN;
    }
    if label.ends_with('-') {
        errors |= TRAILING_HYPHEN;
    }
    // ICU defines these positions on its UTF-16 label buffer.
    if label.encode_utf16().skip(2).take(2).eq([45, 45]) {
        errors |= HYPHEN_3_4;
    }
    let std3 = options & USE_STD3_RULES != 0;
    let category = CodePointMapData::<GeneralCategory>::new();
    let mut chars: Vec<char> = label.chars().collect();
    for ch in &mut chars {
        if *ch == '.' {
            errors |= LABEL_HAS_DOT;
            *ch = '\u{fffd}';
        } else if *ch == '\u{fffd}' || std3 && ch.is_ascii() && !ldh(*ch) {
            errors |= DISALLOWED;
            *ch = '\u{fffd}';
        }
    }
    if matches!(
        category.get(chars[0]),
        GeneralCategory::NonspacingMark
            | GeneralCategory::SpacingMark
            | GeneralCategory::EnclosingMark
    ) {
        errors |= LEADING_COMBINING_MARK;
        chars[0] = '\u{fffd}';
    }
    if errors & SEVERE_ERRORS != 0 {
        if let Some(original) = ace {
            return Ok(bad_ace_label(
                original,
                std3,
                to_ascii,
                errors | INVALID_ACE_LABEL,
            ));
        }
        return Ok((chars.into_iter().collect(), errors));
    }
    if options & CHECK_BIDI != 0 {
        bidi.check(&chars);
    }
    if options & CHECK_CONTEXTJ != 0 && !valid_joiners(&chars) {
        errors |= CONTEXTJ;
    }
    if options & CHECK_CONTEXTO != 0 {
        errors |= context_other_errors(&chars);
    }
    let output = if !to_ascii {
        label.to_owned()
    } else if let Some(original) = ace {
        original.to_owned()
    } else if label.is_ascii() {
        label.to_owned()
    } else {
        // ICU rejects labels too large for its Punycode encoder.
        if label.encode_utf16().take(1001).count() > 1000 {
            return Err(INPUT_TOO_LONG);
        }
        let encoded = idna::punycode::encode(&chars).ok_or(INPUT_TOO_LONG)?;
        format!("xn--{encoded}")
    };
    if to_ascii && output.len() > 63 {
        errors |= LABEL_TOO_LONG;
    }
    Ok((output, errors))
}

fn ldh(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || ch == '-'
}

fn bad_ace_label(original: &str, std3: bool, to_ascii: bool, mut errors: u32) -> (String, u32) {
    let mut output = String::from("xn--");
    let encoded = &original[4..];
    for ch in encoded.chars() {
        if ch == '.' {
            errors |= LABEL_HAS_DOT;
            output.push('\u{fffd}');
        } else if std3 && ch.is_ascii() && !ldh(ch) {
            output.push('\u{fffd}');
        } else {
            output.push(ch);
        }
    }
    if encoded.chars().all(ldh) {
        output.push('\u{fffd}');
    } else if to_ascii && output.is_ascii() && output.len() > 63 {
        errors |= LABEL_TOO_LONG;
    }
    (output, errors)
}

#[derive(Default)]
struct DomainBidi {
    rtl: bool,
    invalid: bool,
}

impl DomainBidi {
    fn check(&mut self, label: &[char]) {
        use BidiClass as B;
        let map = CodePointMapData::<BidiClass>::new();
        let classes = || label.iter().map(|&ch| map.get(ch));
        self.rtl |= classes().any(|class| matches!(class, B::R | B::AL | B::AN));
        let first = map.get(label[0]);
        let last = classes()
            .rev()
            .find(|&class| class != B::NSM)
            .unwrap_or(first);
        let neutral = |class| matches!(class, B::ES | B::CS | B::ET | B::ON | B::BN | B::NSM);
        let ok = match first {
            B::L => {
                matches!(last, B::L | B::EN)
                    && classes().all(|class| matches!(class, B::L | B::EN) || neutral(class))
            }
            B::R | B::AL => {
                matches!(last, B::R | B::AL | B::EN | B::AN)
                    && classes().all(|class| {
                        matches!(class, B::R | B::AL | B::EN | B::AN) || neutral(class)
                    })
                    && !(classes().any(|class| class == B::EN)
                        && classes().any(|class| class == B::AN))
            }
            _ => false,
        };
        self.invalid |= !ok;
    }
}

fn valid_joiners(label: &[char]) -> bool {
    let mapper = Uts46Mapper::new();
    let joining = CodePointMapData::<JoiningType>::new();
    let first_joining = |iter: &mut dyn Iterator<Item = &char>| {
        iter.map(|&ch| joining.get(ch))
            .find(|&kind| kind != JoiningType::Transparent)
    };
    for (index, &ch) in label.iter().enumerate() {
        if !matches!(ch, '\u{200c}' | '\u{200d}') {
            continue;
        }
        let before = &label[..index];
        if before.last().is_some_and(|&ch| mapper.is_virama(ch)) {
            continue;
        }
        if ch == '\u{200d}'
            || !matches!(
                first_joining(&mut before.iter().rev()),
                Some(JoiningType::LeftJoining | JoiningType::DualJoining)
            )
            || !matches!(
                first_joining(&mut label[index + 1..].iter()),
                Some(JoiningType::RightJoining | JoiningType::DualJoining)
            )
        {
            return false;
        }
    }
    true
}

fn context_other_errors(label: &[char]) -> u32 {
    let script = CodePointMapData::<Script>::new();
    let mut errors = 0;
    let japanese = label.iter().any(|&ch| {
        matches!(
            script.get(ch),
            Script::Han | Script::Hiragana | Script::Katakana
        )
    });
    let mut digits = 0;
    for (index, &ch) in label.iter().enumerate() {
        let previous = index
            .checked_sub(1)
            .and_then(|index| label.get(index))
            .copied();
        let next = label.get(index + 1).copied();
        let valid = match ch {
            '·' => previous == Some('l') && next == Some('l'),
            '\u{375}' => next.is_some_and(|ch| script.get(ch) == Script::Greek),
            '\u{5f3}' | '\u{5f4}' => previous.is_some_and(|ch| script.get(ch) == Script::Hebrew),
            '・' => japanese,
            _ => true,
        };
        if !valid {
            errors |= CONTEXTO_PUNCTUATION;
        }
        match ch {
            '\u{660}'..='\u{669}' => digits |= 1,
            '\u{6f0}'..='\u{6f9}' => digits |= 2,
            _ => {}
        }
    }
    if digits == 3 {
        errors |= CONTEXTO_DIGITS;
    }
    errors
}

fn to_46(vm: &mut Vm, a: &mut [Zval], to_ascii: bool) -> Zval {
    super::error_reset(vm);
    let domain = vm.zval_to_bytes_silent(&arg(a, 0));
    let option = if has_arg(a, 1) {
        to_long(&arg(a, 1))
    } else {
        0
    };
    let variant = if has_arg(a, 2) {
        to_long(&arg(a, 2))
    } else {
        INTL_IDNA_VARIANT_UTS46
    };
    // `zend_try_array_init($idna_info)`: the caller's array is emptied first,
    // even when the conversion later fails
    let info_ref = match a.get(3) {
        Some(Zval::Ref(r)) => {
            r.set(Zval::arr(ZArray::new()));
            Some(r.clone())
        }
        _ => None,
    };
    if domain.is_empty() {
        vm.arg_value_error(1, "must not be empty");
        return Zval::Null;
    }
    if domain.len() > i32::MAX as usize - 1 {
        vm.arg_value_error(1, &format!("must be less than {} bytes", i32::MAX));
        return Zval::Null;
    }
    if variant != INTL_IDNA_VARIANT_UTS46 {
        vm.arg_value_error(2, "must be INTL_IDNA_VARIANT_UTS46");
        return Zval::Null;
    }
    let cap = if to_ascii { 255 } else { 252 * 4 };
    if let Some((result, errors)) = ascii_domain(&domain, option as u32, to_ascii) {
        if result.is_empty() || result.len() >= cap {
            return Zval::Bool(false);
        }
        return conversion_result(result, false, errors, info_ref);
    }
    match unicode_domain(&domain, option as u32, to_ascii) {
        Ok((result, transitional, errors)) if result.len() < cap => {
            conversion_result(result.into_bytes(), transitional, errors, info_ref)
        }
        Ok(_) => Zval::Bool(false),
        Err(code) => {
            super::set_error_code(vm, code);
            super::set_custom_msg(vm, "failed to convert name");
            Zval::Bool(false)
        }
    }
}

fn conversion_result(
    buf: Vec<u8>,
    transitional: bool,
    errors: u32,
    info_ref: Option<crate::zval::ZRef>,
) -> Zval {
    let result = Zval::Str(ZStr::new(buf));
    if let Some(r) = &info_ref {
        let mut arr = ZArray::new();
        arr.set(Key::from("result"), result.clone());
        arr.set(
            Key::from("isTransitionalDifferent"),
            Zval::Bool(transitional),
        );
        arr.set(Key::from("errors"), Zval::Long(errors as i64));
        r.set(Zval::arr(arr));
    }
    if errors == 0 {
        result
    } else {
        Zval::Bool(false)
    }
}

fn idn_to_ascii(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    to_46(vm, a, true)
}
fn idn_to_utf8(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    to_46(vm, a, false)
}

pub static FUNCS: &[(&str, BuiltinFn)] =
    &[("idn_to_ascii", idn_to_ascii), ("idn_to_utf8", idn_to_utf8)];
