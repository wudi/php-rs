//! Decoding of literal token text into values (numbers and string escapes),
//! following `zend_scan_escape_string` and the number rules in the scanner.

use std::borrow::Cow;

/// Parse an integer/float literal token. Returns `Ok(Int)` if it fits in `i64`,
/// otherwise a float (as PHP does on overflow).
pub enum Num {
    Int(i64),
    Float(f64),
}

fn radix_overflow_float(digits: &str, radix: u32) -> f64 {
    digits.bytes().fold(0.0, |value, c| {
        let digit = (c as char).to_digit(radix).unwrap_or(0) as f64;
        if matches!(radix, 2 | 8) {
            // zend_bin_strtod/zend_oct_strtod spell this as
            // `(value * radix + c) - '0'`. The intermediate rounding before
            // the subtraction is observable for literals near 2^64.
            (value * radix as f64 + c as f64) - b'0' as f64
        } else {
            value * radix as f64 + digit
        }
    })
}

pub fn parse_number(text: &[u8]) -> Num {
    let clean = if text.contains(&b'_') {
        Cow::Owned(text.iter().copied().filter(|&b| b != b'_').collect())
    } else {
        Cow::Borrowed(text)
    };
    let s = std::str::from_utf8(&clean).unwrap_or("0");
    let radix = match s.as_bytes().get(..2) {
        Some(b"0x" | b"0X") => Some(16),
        Some(b"0b" | b"0B") => Some(2),
        Some(b"0o" | b"0O") => Some(8),
        _ => None,
    };
    if let Some(radix) = radix {
        let d = &s[2..];
        return match i64::from_str_radix(d, radix) {
            Ok(v) => Num::Int(v),
            Err(_) => Num::Float(radix_overflow_float(d, radix)),
        };
    }
    let is_float = s.bytes().any(|b| matches!(b, b'.' | b'e' | b'E'));
    if !is_float {
        if s.len() > 1 && s.starts_with('0') {
            // legacy octal; digits 8/9 were already truncated by the lexer's error path
            let len = s.bytes().take_while(|b| matches!(b, b'0'..=b'7')).count();
            let d = &s[..len];
            return match i64::from_str_radix(d, 8) {
                Ok(v) => Num::Int(v),
                Err(_) => Num::Float(radix_overflow_float(d, 8)),
            };
        }
        if let Ok(v) = s.parse::<i64>() {
            return Num::Int(v);
        }
    }
    Num::Float(s.parse::<f64>().unwrap_or(0.0))
}

/// `'...'`: only `\\` and `\'` are escapes. `text` excludes the quotes.
pub fn unescape_single(text: &[u8]) -> Vec<u8> {
    if !text.contains(&b'\\') {
        return text.to_vec();
    }
    let mut out = Vec::with_capacity(text.len());
    let mut i = 0;
    while i < text.len() {
        if text[i] == b'\\' && matches!(text.get(i + 1), Some(b'\\' | b'\'')) {
            out.push(text[i + 1]);
            i += 2;
        } else {
            out.push(text[i]);
            i += 1;
        }
    }
    out
}

/// Encodes by hand like `zend_scan_escape_string`: surrogates come out as
/// CESU-8 rather than being rejected.
fn push_utf8(out: &mut Vec<u8>, cp: u32) {
    match cp {
        0x80..=0x7FF => out.extend_from_slice(&[(cp >> 6) as u8 | 0xC0, (cp & 0x3F) as u8 | 0x80]),
        0x800..=0xFFFF => out.extend_from_slice(&[
            (cp >> 12) as u8 | 0xE0,
            ((cp >> 6) & 0x3F) as u8 | 0x80,
            (cp & 0x3F) as u8 | 0x80,
        ]),
        0x1_0000..=0x10_FFFF => out.extend_from_slice(&[
            (cp >> 18) as u8 | 0xF0,
            ((cp >> 12) & 0x3F) as u8 | 0x80,
            ((cp >> 6) & 0x3F) as u8 | 0x80,
            (cp & 0x3F) as u8 | 0x80,
        ]),
        _ => out.push(cp as u8),
    }
}

/// Decode escapes of a double-quoted / heredoc / backtick chunk. `quote` is the
/// delimiter that `\<quote>` escapes (`"` or `` ` ``), or 0 for heredoc where
/// `\"` stays as written.
pub fn unescape_double(text: &[u8], quote: u8) -> Vec<u8> {
    if !text.contains(&b'\\') {
        return text.to_vec();
    }
    let mut out = Vec::with_capacity(text.len());
    let mut i = 0;
    while i < text.len() {
        let c = text[i];
        if c != b'\\' || i + 1 >= text.len() {
            out.push(c);
            i += 1;
            continue;
        }
        let n = text[i + 1];
        i += 2;
        match n {
            b'n' => out.push(b'\n'),
            b't' => out.push(b'\t'),
            b'r' => out.push(b'\r'),
            b'v' => out.push(0x0b),
            b'e' => out.push(0x1b),
            b'f' => out.push(0x0c),
            b'\\' => out.push(b'\\'),
            b'$' => out.push(b'$'),
            q if q == quote && quote != 0 => out.push(q),
            b'0'..=b'7' => {
                let mut v = (n - b'0') as u32;
                let mut k = 0;
                while k < 2 && matches!(text.get(i), Some(b'0'..=b'7')) {
                    v = v * 8 + (text[i] - b'0') as u32;
                    i += 1;
                    k += 1;
                }
                out.push(v as u8);
            }
            b'x' if matches!(text.get(i), Some(b) if b.is_ascii_hexdigit()) => {
                let mut v = 0u32;
                let mut k = 0;
                while k < 2 && matches!(text.get(i), Some(b) if b.is_ascii_hexdigit()) {
                    v = v * 16 + (text[i] as char).to_digit(16).unwrap();
                    i += 1;
                    k += 1;
                }
                out.push(v as u8);
            }
            b'u' if text.get(i) == Some(&b'{') => {
                if let Some(close) = text[i..].iter().position(|&b| b == b'}') {
                    let hex = std::str::from_utf8(&text[i + 1..i + close]).unwrap_or("");
                    if let Ok(cp) = u32::from_str_radix(hex, 16) {
                        push_utf8(&mut out, cp);
                        i += close + 1;
                        continue;
                    }
                }
                out.extend_from_slice(b"\\u");
            }
            other => {
                out.push(b'\\');
                out.push(other);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn int(t: &str) -> i64 {
        match parse_number(t.as_bytes()) {
            Num::Int(v) => v,
            Num::Float(f) => panic!("{t} parsed as float {f}"),
        }
    }

    #[test]
    fn numbers() {
        assert_eq!(int("1_000"), 1000);
        assert_eq!(int("0X1_F"), 31);
        assert_eq!(int("0B101"), 5);
        assert_eq!(int("0O17"), 15);
        assert_eq!(int("017"), 15);
        assert!(matches!(
            parse_number(b"9223372036854775808"),
            Num::Float(_)
        ));
        assert!(matches!(
            parse_number(b"0b1111111111111111111111111111111111111111111111111111111111111111"),
            Num::Float(f) if f.to_bits() == 0x43ef_ffff_ffff_ffff
        ));
        assert!(matches!(parse_number(b"1E3"), Num::Float(f) if f == 1000.0));
        assert!(matches!(parse_number(b".5"), Num::Float(f) if f == 0.5));
    }

    #[test]
    fn escapes() {
        assert_eq!(unescape_single(br"a\'b\\c\n"), b"a'b\\c\\n");
        assert_eq!(
            unescape_double(br#"a\n\x41\101\u{1F600}\"\$"#, b'"'),
            "a\nAA😀\"$".as_bytes()
        );
        assert_eq!(unescape_double(br#"\""#, 0), br#"\""#);
        assert_eq!(unescape_double(br"\q\x", b'"'), br"\q\x");
        // surrogates are emitted as CESU-8, not dropped
        assert_eq!(unescape_double(br"\u{d800}", b'"'), b"\xed\xa0\x80");
    }
}
