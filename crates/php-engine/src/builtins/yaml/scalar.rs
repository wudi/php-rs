//! Scalar resolution follows PECL YAML's YAML 1.1 rules.
#![forbid(unsafe_code)]

use super::*;

pub(super) fn is_null(bytes: &[u8]) -> bool {
    matches!(bytes, b"" | b"~" | b"null" | b"Null" | b"NULL")
}

pub(super) fn boolean(bytes: &[u8]) -> Option<bool> {
    match bytes {
        b"y" | b"Y" | b"yes" | b"Yes" | b"YES" | b"on" | b"On" | b"ON" | b"true" | b"True"
        | b"TRUE" => Some(true),
        b"n" | b"N" | b"no" | b"No" | b"NO" | b"off" | b"Off" | b"OFF" | b"false" | b"False"
        | b"FALSE" => Some(false),
        _ => None,
    }
}

pub(super) fn timestamp(bytes: &[u8]) -> bool {
    let mut rest = trim_start(bytes);
    if digits(&mut rest) != 4 || !consume(&mut rest, b'-') {
        return false;
    }
    let month = digits(&mut rest);
    if !(1..=2).contains(&month) || !consume(&mut rest, b'-') {
        return false;
    }
    let day = digits(&mut rest);
    if rest.is_empty() {
        return month == 2 && day == 2;
    }
    if !(1..=2).contains(&day) {
        return false;
    }
    match rest {
        [b'T' | b't', tail @ ..] => rest = tail,
        [b' ' | b'\t', ..] => rest = trim_start(rest),
        _ => return false,
    }
    if !(1..=2).contains(&digits(&mut rest))
        || !consume(&mut rest, b':')
        || digits(&mut rest) != 2
        || !consume(&mut rest, b':')
    {
        return false;
    }
    let seconds = digits(&mut rest);
    if rest.is_empty() {
        return seconds == 2;
    }
    if consume(&mut rest, b'.') {
        digits(&mut rest);
    }
    rest = trim_start(rest);
    if rest.is_empty() {
        return true;
    }
    if consume(&mut rest, b'Z') {
        return trim_start(rest).is_empty();
    }
    if !consume(&mut rest, b'+') && !consume(&mut rest, b'-') {
        return false;
    }
    if !matches!(digits(&mut rest), 1 | 2 | 4) {
        return false;
    }
    rest.is_empty()
        || consume(&mut rest, b':') && digits(&mut rest) == 2 && trim_start(rest).is_empty()
}

fn digits(bytes: &mut &[u8]) -> usize {
    let length = bytes.iter().take_while(|b| b.is_ascii_digit()).count();
    *bytes = &bytes[length..];
    length
}

fn consume(bytes: &mut &[u8], byte: u8) -> bool {
    if let Some(tail) = bytes.strip_prefix(&[byte]) {
        *bytes = tail;
        true
    } else {
        false
    }
}

pub(super) fn detect(bytes: &[u8]) -> Option<&'static [u8]> {
    let prefix = c_string_prefix(bytes);
    if is_null(bytes) || matches!(prefix, b"null" | b"Null" | b"NULL") {
        Some(YAML_NULL_TAG)
    } else if let Some(value) = number(bytes) {
        Some(if matches!(value, Zval::Double(_)) {
            YAML_FLOAT_TAG
        } else {
            YAML_INT_TAG
        })
    } else if boolean(prefix).is_some() && (prefix.len() != 1 || bytes.len() == 1) {
        Some(YAML_BOOL_TAG)
    } else if timestamp(bytes) {
        Some(YAML_TIMESTAMP_TAG)
    } else {
        None
    }
}

fn trim_start(bytes: &[u8]) -> &[u8] {
    &bytes[bytes
        .iter()
        .position(|b| !matches!(b, b' ' | b'\t'))
        .unwrap_or(bytes.len())..]
}

pub(super) fn number(bytes: &[u8]) -> Option<Zval> {
    let bytes = trim_start(bytes);
    let value = &bytes[..bytes
        .iter()
        .rposition(|b| !matches!(b, b' ' | b'\t'))
        .map_or(0, |i| i + 1)];
    if matches!(c_string_prefix(bytes), b".NAN" | b".NaN" | b".nan") {
        return Some(Zval::Double(f64::NAN));
    }
    let (unsigned, negative) = match value {
        [b'-', tail @ ..] => (tail, true),
        [b'+', tail @ ..] => (tail, false),
        _ => (value, false),
    };
    let specials = &bytes[value.len() - unsigned.len()..];
    if matches!(c_string_prefix(specials), b".INF" | b".Inf" | b".inf") {
        return Some(Zval::Double(if negative {
            f64::NEG_INFINITY
        } else {
            f64::INFINITY
        }));
    }
    let first = *unsigned.first()?;
    let radix = match unsigned {
        [b'0', b'b', digits @ ..] if !digits.is_empty() => Some((2, digits)),
        [b'0', b'x', digits @ ..] if !digits.is_empty() => Some((16, digits)),
        [b'0', b'_' | b'0'..=b'7', ..] => Some((8, &unsigned[1..])),
        [b'0'] => return Some(Zval::Long(0)),
        [b'0', b'.' | b':', ..] => None,
        [b'0', ..] => return None,
        _ => None,
    };
    if let Some((base, digits)) = radix {
        let limit = if negative && base != 2 {
            i64::MAX as u64 + 1
        } else {
            i64::MAX as u64
        };
        let integer = parse_integer(digits, base, limit, b"_")?;
        return Some(Zval::Long(signed(integer, negative)));
    }

    let end = unsigned
        .iter()
        .position(|&b| b == b'.' || b == b':')
        .unwrap_or(unsigned.len());
    let whole = &unsigned[..end];
    if !whole.is_empty()
        && (!first.is_ascii_digit()
            || !whole
                .iter()
                .all(|b| b.is_ascii_digit() || matches!(b, b'_' | b',')))
    {
        return None;
    }
    match unsigned.get(end) {
        Some(b':') => sexagesimal(whole, &unsigned[end + 1..], negative),
        Some(b'.') => {
            if unsigned == b"." && bytes == b"." {
                return None;
            }
            let fraction = &unsigned[end + 1..];
            let exponent = fraction.iter().position(|&b| matches!(b, b'e' | b'E'));
            let (fraction, exponent) = exponent.map_or((fraction, None), |i| {
                (&fraction[..i], Some(&fraction[i + 1..]))
            });
            if !fraction.iter().all(|b| b.is_ascii_digit() || *b == b'_') {
                return None;
            }
            let mut normalized = String::new();
            if negative {
                normalized.push('-');
            }
            normalized.extend(
                whole
                    .iter()
                    .filter(|b| b.is_ascii_digit())
                    .map(|&b| b as char),
            );
            normalized.push('.');
            normalized.extend(
                fraction
                    .iter()
                    .filter(|b| b.is_ascii_digit())
                    .map(|&b| b as char),
            );
            if normalized.ends_with('.') {
                normalized.push('0');
            }
            if let Some([sign @ (b'+' | b'-'), digits @ ..]) = exponent {
                if digits.is_empty() || digits == b"0" || !digits.iter().all(u8::is_ascii_digit) {
                    return None;
                }
                normalized.push('e');
                normalized.push(*sign as char);
                normalized.extend(digits.iter().map(|&b| b as char));
            } else if exponent.is_some() {
                return None;
            }
            normalized.parse().ok().map(Zval::Double)
        }
        None => {
            let limit = i64::MAX as u64 + u64::from(negative);
            parse_integer(whole, 10, limit, b"_,").map(|n| Zval::Long(signed(n, negative)))
        }
        _ => unreachable!(),
    }
}

fn signed(value: u64, negative: bool) -> i64 {
    if negative {
        (value as i64).wrapping_neg()
    } else {
        value as i64
    }
}

fn parse_integer(bytes: &[u8], base: u32, limit: u64, ignored: &[u8]) -> Option<u64> {
    let mut value = 0u64;
    for &byte in bytes.iter().filter(|b| !ignored.contains(b)) {
        let digit = char::from(byte).to_digit(base)?;
        value = value
            .saturating_mul(u64::from(base))
            .saturating_add(u64::from(digit))
            .min(limit);
    }
    Some(value)
}

fn sexagesimal(whole: &[u8], tail: &[u8], negative: bool) -> Option<Zval> {
    let fraction = tail.iter().position(|&b| b == b'.');
    let (parts, fractional) = fraction.map_or((tail, None), |i| (&tail[..i], Some(&tail[i + 1..])));
    let mut integer = parse_integer(whole, 10, i64::MAX as u64, b"_,")?;
    let mut float = if fractional.is_some() {
        let whole: String = whole
            .iter()
            .filter(|b| b.is_ascii_digit())
            .map(|&b| b as char)
            .collect();
        whole.parse::<f64>().unwrap_or(0.0)
    } else {
        0.0
    };
    for part in parts.split(|&b| b == b':') {
        if !matches!(part, [b'0'..=b'9'] | [b'0'..=b'5', b'0'..=b'9']) {
            return None;
        }
        let value = parse_integer(part, 10, 59, b"")?;
        integer = integer.wrapping_mul(60).wrapping_add(value);
        float = float * 60.0 + value as f64;
    }
    if let Some(fraction) = fractional {
        if !fraction.iter().all(|b| b.is_ascii_digit() || *b == b'_') {
            return None;
        }
        let mut decimal = String::from("0.");
        decimal.extend(
            fraction
                .iter()
                .filter(|b| b.is_ascii_digit())
                .map(|&b| b as char),
        );
        float += decimal.parse::<f64>().ok()?;
        Some(Zval::Double(if negative { -float } else { float }))
    } else {
        Some(Zval::Long(signed(integer, negative)))
    }
}
