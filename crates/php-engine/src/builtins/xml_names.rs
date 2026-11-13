//! XML Name productions used by PHP's legacy libxml APIs.

use super::xml_name_ranges::{NAME_CONTINUE, NAME_START};

fn contains(ranges: &[(u32, u32)], ch: char) -> bool {
    let code = ch as u32;
    let index = ranges.partition_point(|&(_, end)| end < code);
    ranges.get(index).is_some_and(|&(start, _)| start <= code)
}

fn starts(ch: char, colon: bool) -> bool {
    ch.is_ascii_alphabetic() || ch == '_' || (colon && ch == ':') || contains(NAME_START, ch)
}

fn continues(ch: char, colon: bool) -> bool {
    starts(ch, colon)
        || ch.is_ascii_digit()
        || matches!(ch, '-' | '.')
        || contains(NAME_CONTINUE, ch)
}

fn valid_part(value: &str, colon: bool) -> bool {
    let mut chars = value.chars();
    chars.next().is_some_and(|ch| starts(ch, colon)) && chars.all(|ch| continues(ch, colon))
}

/// libxml 2.9 treats truncated and malformed sequences as end of input.
/// It also accepts overlong encodings and continuation bytes in lead position.
fn legacy_char(bytes: &mut &[u8]) -> Result<Option<char>, InvalidScalar> {
    let Some((&lead, rest)) = bytes.split_first() else {
        return Ok(None);
    };
    if lead.is_ascii() {
        *bytes = rest;
        return Ok((lead != 0).then_some(char::from(lead)));
    }
    let (width, mask) = match lead {
        0x80..=0xdf => (2, 0x1f),
        0xe0..=0xef => (3, 0x0f),
        0xf0..=0xf7 => (4, 0x07),
        _ => return Ok(None),
    };
    let Some(tail) = bytes.get(1..width) else {
        return Ok(None);
    };
    if tail.iter().any(|byte| byte & 0xc0 != 0x80) {
        return Ok(None);
    }
    let mut code = u32::from(lead & mask);
    for byte in tail {
        code = (code << 6) | u32::from(byte & 0x3f);
    }
    if !matches!(code, 9 | 10 | 13 | 0x20..=0xd7ff | 0xe000..=0xfffd | 0x10000..=0x10ffff) {
        return Err(InvalidScalar {
            code,
            terminates_name: false,
        });
    }
    *bytes = &bytes[width..];
    Ok(char::from_u32(code))
}

fn legacy_part(bytes: &mut &[u8], colon: bool) -> Result<(bool, Option<char>), InvalidScalar> {
    let Some(first) = legacy_char(bytes)? else {
        return Ok((false, None));
    };
    if !starts(first, colon) {
        return Ok((false, Some(first)));
    }
    while let Some(ch) = legacy_char(bytes).map_err(|mut error| {
        error.terminates_name = true;
        error
    })? {
        if !continues(ch, colon) {
            return Ok((true, Some(ch)));
        }
    }
    Ok((true, None))
}

fn validate(value: &[u8], colon: bool, qualified: bool) -> Result<bool, InvalidScalar> {
    let mut bytes = crate::zval::prefix_nul(value);
    if let Ok(text) = std::str::from_utf8(bytes)
        && !text.contains(['\u{fffe}', '\u{ffff}'])
    {
        return Ok(if qualified {
            match text.split_once(':') {
                Some((prefix, local)) => valid_part(prefix, false) && valid_part(local, false),
                None => valid_part(text, false),
            }
        } else {
            valid_part(text, colon)
        });
    }
    let (valid, next) = legacy_part(&mut bytes, colon)?;
    if valid && qualified && next == Some(':') {
        let (valid, next) = legacy_part(&mut bytes, false)?;
        return Ok(valid && next.is_none());
    }
    Ok(valid && next.is_none())
}

struct InvalidScalar {
    code: u32,
    terminates_name: bool,
}

fn report_invalid_scalar(error: InvalidScalar) -> bool {
    super::dom::libxml::report_invalid_name_scalar(error.code);
    error.terminates_name && error.code == 0
}

pub(super) fn name(value: &[u8]) -> bool {
    validate(value, true, false).unwrap_or_else(report_invalid_scalar)
}

pub(super) fn ncname(value: &[u8]) -> bool {
    validate(value, false, false).unwrap_or_else(report_invalid_scalar)
}

pub(super) fn qname(value: &[u8]) -> bool {
    validate(value, false, true).unwrap_or_else(report_invalid_scalar)
}
