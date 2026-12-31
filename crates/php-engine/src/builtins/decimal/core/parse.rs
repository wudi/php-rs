//! Decimal parsing and formatting.

use super::DecError;
use super::repr::*;

pub fn parse_decimal(s: &[u8]) -> Result<Dec, DecError> {
    if s.is_empty() {
        return Err(DecError::Parse);
    }
    let first = match s[0] {
        b'+' | b'-' => s.get(1).copied().unwrap_or(0),
        c => c,
    };
    if first.is_ascii_alphabetic() {
        if s.eq_ignore_ascii_case(b"nan")
            || s.eq_ignore_ascii_case(b"+nan")
            || s.eq_ignore_ascii_case(b"-nan")
        {
            return Ok(Dec::Nan);
        }
        if s.eq_ignore_ascii_case(b"inf")
            || s.eq_ignore_ascii_case(b"+inf")
            || s.eq_ignore_ascii_case(b"infinity")
            || s.eq_ignore_ascii_case(b"+infinity")
        {
            return Ok(Dec::inf(false));
        }
        if s.eq_ignore_ascii_case(b"-inf") || s.eq_ignore_ascii_case(b"-infinity") {
            return Ok(Dec::inf(true));
        }
    }
    let mut i = 0;
    let mut neg = false;
    if s[0] == b'+' {
        i = 1;
    } else if s[0] == b'-' {
        neg = true;
        i = 1;
    }
    if i >= s.len() {
        return Err(DecError::Parse);
    }

    let mut seen_dot = false;
    let mut frac = 0i64;
    let mut seen_digit = false;
    let mut small = 0i128;
    let mut count = 0usize;
    let start = i;
    while i < s.len() {
        match s[i] {
            b'0'..=b'9' => {
                seen_digit = true;
                count += 1;
                if count <= I128_MAX_DIGITS {
                    small = small * 10 + i128::from(s[i] - b'0');
                } else if count as i64 > WORK_PREC_CAP {
                    return Err(DecError::Prec);
                }
                if seen_dot {
                    frac += 1;
                }
                i += 1;
            }
            b'.' if !seen_dot => {
                seen_dot = true;
                i += 1;
            }
            b'e' | b'E' => break,
            _ => return Err(DecError::Parse),
        }
    }
    if !seen_digit {
        return Err(DecError::Parse);
    }
    let end = i;
    let mut exp_part = 0i64;
    if i < s.len() {
        i += 1;
        if i >= s.len() {
            return Err(DecError::Parse);
        }
        let mut exp_neg = false;
        if s[i] == b'+' {
            i += 1;
        } else if s[i] == b'-' {
            exp_neg = true;
            i += 1;
        }
        if i >= s.len() {
            return Err(DecError::Parse);
        }
        let mut any = false;
        while i < s.len() {
            match s[i] {
                b'0'..=b'9' => {
                    any = true;
                    exp_part = exp_part
                        .checked_mul(10)
                        .and_then(|v| v.checked_add(i64::from(s[i] - b'0')))
                        .ok_or(DecError::Parse)?;
                    if exp_part > MAX_ABS_EXP {
                        return Err(DecError::Parse);
                    }
                    i += 1;
                }
                _ => return Err(DecError::Parse),
            }
        }
        if !any {
            return Err(DecError::Parse);
        }
        if exp_neg {
            exp_part = -exp_part;
        }
    }
    let coeff = if count <= I128_MAX_DIGITS {
        Coeff::from_i128(small)
    } else {
        let digits: Vec<u8> = s[start..end]
            .iter()
            .copied()
            .filter(|c| *c != b'.')
            .collect();
        parse_digit_bytes(&digits)?
    };
    let coeff = coeff.with_sign(neg);
    let exp = exp_part.checked_sub(frac).ok_or(DecError::Parse)?;
    if exp.abs() > MAX_ABS_EXP {
        return Err(DecError::Parse);
    }
    if coeff.is_zero() {
        Ok(Dec::zero(neg, exp))
    } else {
        Ok(Dec::Finite {
            coeff,
            exp,
            neg_zero: false,
        })
    }
}

pub fn format_fixed(d: &Dec) -> Result<Vec<u8>, DecError> {
    match d {
        Dec::Nan => Ok(b"NAN".to_vec()),
        Dec::Inf { neg: false } => Ok(b"INF".to_vec()),
        Dec::Inf { neg: true } => Ok(b"-INF".to_vec()),
        Dec::Finite {
            coeff,
            exp,
            neg_zero,
        } => {
            let neg = coeff.is_negative() || (*neg_zero && coeff.is_zero());
            let digits = coeff_to_digits(coeff);
            let n = digits.len() as i64;
            let mut out = Vec::new();
            if neg {
                out.push(b'-');
            }
            if coeff.is_zero() && *exp >= 0 {
                out.push(b'0');
            } else if *exp >= 0 {
                let zeros = usize::try_from(*exp).map_err(|_| DecError::Format)?;
                if digits.len().saturating_add(zeros).saturating_add(1) > MAX_FORMAT_BYTES {
                    return Err(DecError::Format);
                }
                out.reserve(digits.len() + zeros + 1);
                out.extend_from_slice(&digits);
                out.resize(out.len() + zeros, b'0');
            } else {
                let point = n + *exp;
                if point > 0 {
                    let p = point as usize;
                    out.extend_from_slice(&digits[..p]);
                    out.push(b'.');
                    out.extend_from_slice(&digits[p..]);
                } else {
                    let lead = usize::try_from(-point).map_err(|_| DecError::Format)?;
                    if lead.saturating_add(digits.len()).saturating_add(3) > MAX_FORMAT_BYTES {
                        return Err(DecError::Format);
                    }
                    out.extend_from_slice(b"0.");
                    out.resize(out.len() + lead, b'0');
                    out.extend_from_slice(&digits);
                }
            }
            Ok(out)
        }
    }
}

pub fn format_sci(d: &Dec) -> Result<Vec<u8>, DecError> {
    match d {
        Dec::Nan => Ok(b"NAN".to_vec()),
        Dec::Inf { neg: false } => Ok(b"INF".to_vec()),
        Dec::Inf { neg: true } => Ok(b"-INF".to_vec()),
        Dec::Finite {
            coeff,
            exp,
            neg_zero,
        } => {
            let neg = coeff.is_negative() || (*neg_zero && coeff.is_zero());
            let digits = coeff_to_digits(coeff);
            let sci_exp = exp
                .checked_add(digits.len() as i64 - 1)
                .ok_or(DecError::Format)?;
            let mut out = Vec::with_capacity(digits.len() + 8);
            if neg {
                out.push(b'-');
            }
            out.push(digits[0]);
            if digits.len() > 1 {
                out.push(b'.');
                out.extend_from_slice(&digits[1..]);
            }
            out.push(b'E');
            if sci_exp >= 0 {
                out.push(b'+');
            }
            out.extend_from_slice(sci_exp.to_string().as_bytes());
            Ok(out)
        }
    }
}

pub fn format_places(
    d: &Dec,
    places: i64,
    commas: bool,
    round: Round,
) -> Result<Vec<u8>, DecError> {
    if d.is_special() {
        return format_fixed(d);
    }
    let Some(abs_places) = places.checked_abs() else {
        return Err(DecError::Format);
    };
    if abs_places > MAX_ABS_EXP {
        return Err(DecError::Format);
    }
    let rounded = super::arith::rescale(d, places.checked_neg().ok_or(DecError::Format)?, round)?;
    let mut s = format_fixed(&rounded)?;
    if places > 0 {
        let neg = s.first() == Some(&b'-');
        let body = if neg { &s[1..] } else { &s[..] };
        let mut intpart = Vec::new();
        let mut frac = Vec::new();
        if let Some(dot) = body.iter().position(|b| *b == b'.') {
            intpart.extend_from_slice(&body[..dot]);
            frac.extend_from_slice(&body[dot + 1..]);
        } else {
            intpart.extend_from_slice(body);
        }
        let want = usize::try_from(places).map_err(|_| DecError::Format)?;
        if frac.len() < want {
            frac.resize(want, b'0');
        } else if frac.len() > want {
            frac.truncate(want);
        }
        s.clear();
        if neg {
            s.push(b'-');
        }
        s.extend_from_slice(&intpart);
        s.push(b'.');
        s.extend_from_slice(&frac);
    }
    if commas {
        s = group_thousands(&s);
    }
    Ok(s)
}

fn group_thousands(s: &[u8]) -> Vec<u8> {
    let neg = s.first() == Some(&b'-');
    let body = if neg { &s[1..] } else { s };
    let (intpart, rest) = match body.iter().position(|b| *b == b'.') {
        Some(i) => (&body[..i], &body[i..]),
        None => (body, &[][..]),
    };
    let mut grouped = Vec::with_capacity(intpart.len() + intpart.len() / 3);
    for (i, b) in intpart.iter().enumerate() {
        if i > 0 && (intpart.len() - i).is_multiple_of(3) {
            grouped.push(b',');
        }
        grouped.push(*b);
    }
    let mut out = Vec::new();
    if neg {
        out.push(b'-');
    }
    out.extend(grouped);
    out.extend_from_slice(rest);
    out
}

/// Best-effort string used when a cast cannot allocate the full fixed form.
pub fn format_cast(d: &Dec) -> Vec<u8> {
    format_fixed(d)
        .or_else(|_| format_sci(d))
        .unwrap_or_else(|_| b"NAN".to_vec())
}
