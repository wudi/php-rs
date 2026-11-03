//! Number formatting: `zend_gcvt` (echo / var_dump / var_export doubles),
//! `smart_str_append_long`, and the digit generation behind printf.

/// Digits and decimal-point position of `f` (`zend_dtoa`).
/// `ndigit` = None → mode 0 (shortest round-trip), Some(n) → mode 2 (n
/// significant digits, correctly rounded, trailing zeros removed).
/// Returns (negative, digits, decpt); `f` must be finite.
pub fn dtoa(f: f64, ndigit: Option<usize>) -> (bool, String, i32) {
    let neg = f.is_sign_negative();
    let a = f.abs();
    if a == 0.0 {
        return (neg, "0".into(), 1);
    }
    let s = match ndigit {
        None => format!("{a:e}"),
        // dtoa stops once every significant decimal digit of the binary64 is
        // represented; larger requested precisions only add removable zeros.
        // Capping also avoids allocating from a hostile `precision` INI value.
        Some(n) => format!("{:.*e}", n.clamp(1, 1074) - 1, a),
    };
    let (mant, exp) = s.split_once('e').unwrap();
    let exp: i32 = exp.parse().unwrap();
    let mut digits: String = mant.chars().filter(|c| c.is_ascii_digit()).collect();
    while digits.len() > 1 && digits.ends_with('0') {
        digits.pop();
    }
    (neg, digits, exp + 1)
}

/// `zend_gcvt(value, precision, '.', exp_char)`; precision -1 = mode 0.
pub fn gcvt(f: f64, precision: i32, exp_char: char) -> String {
    gcvt_dp(f, precision, exp_char, b'.')
}

/// `zend_gcvt(value, precision, dec_point, exp_char)`; `dec_point` is the
/// `LC_NUMERIC` radix only for `printf("%g")`/`"%G"`.
pub fn gcvt_dp(f: f64, precision: i32, exp_char: char, dec_point: u8) -> String {
    if f.is_nan() {
        return "NAN".into();
    }
    if f.is_infinite() {
        return if f > 0.0 { "INF".into() } else { "-INF".into() };
    }
    // ndigit stays raw: `decpt > ndigit` decides E-notation, so precision 0
    // yields `1.0E+8` while dtoa still produces one digit
    let (ndigit, mode0) = if precision < 0 {
        (17, true)
    } else {
        (precision, false)
    };
    let (neg, digits, decpt) = dtoa(
        f,
        if mode0 {
            None
        } else {
            Some(ndigit.max(1) as usize)
        },
    );
    let mut out = String::new();
    if neg {
        out.push('-');
    }
    if (decpt >= 0 && decpt > ndigit) || decpt < -3 {
        // exponential format
        let mut e = decpt - 1;
        let esign = if e < 0 {
            e = -e;
            '-'
        } else {
            '+'
        };
        let b = digits.as_bytes();
        out.push(b[0] as char);
        out.push(dec_point as char);
        if b.len() == 1 {
            out.push('0');
        } else {
            out.push_str(&digits[1..]);
        }
        out.push(exp_char);
        out.push(esign);
        out.push_str(&e.to_string());
    } else if decpt < 0 {
        out.push('0');
        out.push(dec_point as char);
        for _ in 0..(-decpt) {
            out.push('0');
        }
        out.push_str(&digits);
    } else {
        let b = digits.as_bytes();
        let mut i = 0usize;
        while (i as i32) < decpt {
            if i < b.len() {
                out.push(b[i] as char);
            } else {
                out.push('0');
            }
            i += 1;
        }
        if (decpt as usize) < b.len() {
            if decpt == 0 {
                out.push('0');
            }
            out.push(dec_point as char);
            out.push_str(&digits[decpt as usize..]);
        }
    }
    out
}

/// `zend_double_to_str` with precision (echo/string conversion).
pub fn format_double_prec(f: f64, precision: i32) -> String {
    gcvt(f, if precision == 0 { 1 } else { precision }, 'E')
}

/// `%.*H` with serialize_precision (-1 = shortest): var_dump, json, ...
pub fn format_double_repr(f: f64, precision: i32) -> String {
    if f.is_nan() {
        return "NAN".into();
    }
    if f.is_infinite() {
        return if f > 0.0 { "INF".into() } else { "-INF".into() };
    }
    gcvt(f, precision, 'E')
}

/// `smart_str_append_double(..., zero_frac=true)` (var_export).
pub fn format_double_zero_frac(f: f64, precision: i32) -> String {
    // smart_str_append_double passes `precision ? precision : 1`
    let mut s = gcvt(f, if precision == 0 { 1 } else { precision }, 'E');
    if f.is_finite() && !s.contains('.') {
        s.push_str(".0");
    }
    s
}

/// `php_fcvt`-style fixed notation with `prec` decimals, correctly rounded
/// (`number_format`, `round` output helpers, printf %F).
pub fn fixed(f: f64, prec: usize) -> String {
    format!("{f:.prec$}")
}
