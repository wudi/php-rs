//! Decoding of literal token text into values (numbers and string escapes),
//! following `zend_scan_escape_string` and the number rules in the scanner.

/// Parse an integer/float literal token. Returns `Ok(Int)` if it fits in `i64`,
/// otherwise a float (as PHP does on overflow).
pub enum Num {
    Int(i64),
    Float(f64),
}

pub fn parse_number(text: &[u8]) -> Num {
    let clean: Vec<u8> = text.iter().copied().filter(|&b| b != b'_').collect();
    let s = std::str::from_utf8(&clean).unwrap_or("0");
    let lower = s.to_ascii_lowercase();
    let radix_digits = |prefix: &str, radix: u32| -> Option<Num> {
        let d = lower.strip_prefix(prefix)?;
        Some(match i64::from_str_radix(d, radix) {
            Ok(v) => Num::Int(v),
            Err(_) => Num::Float(d.chars().fold(0f64, |a, c| {
                a * radix as f64 + c.to_digit(radix).unwrap_or(0) as f64
            })),
        })
    };
    if let Some(n) = radix_digits("0x", 16)
        .or_else(|| radix_digits("0b", 2))
        .or_else(|| radix_digits("0o", 8))
    {
        return n;
    }
    let is_float = lower.contains(['.', 'e']);
    if !is_float {
        if lower.len() > 1 && lower.starts_with('0') {
            // legacy octal; digits 8/9 were already truncated by the lexer's error path
            let d: String = lower
                .chars()
                .take_while(|c| ('0'..='7').contains(c))
                .collect();
            return match i64::from_str_radix(&d, 8) {
                Ok(v) => Num::Int(v),
                Err(_) => Num::Float(
                    d.chars()
                        .fold(0f64, |a, c| a * 8.0 + c.to_digit(8).unwrap() as f64),
                ),
            };
        }
        if let Ok(v) = lower.parse::<i64>() {
            return Num::Int(v);
        }
    }
    Num::Float(lower.parse::<f64>().unwrap_or(0.0))
}

/// `'...'`: only `\\` and `\'` are escapes. `text` excludes the quotes.
pub fn unescape_single(text: &[u8]) -> Vec<u8> {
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

fn push_utf8(out: &mut Vec<u8>, cp: u32) {
    if let Some(c) = char::from_u32(cp) {
        let mut buf = [0u8; 4];
        out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
    }
}

/// Decode escapes of a double-quoted / heredoc / backtick chunk. `quote` is the
/// delimiter that `\<quote>` escapes (`"` or `` ` ``), or 0 for heredoc where
/// `\"` stays as written.
pub fn unescape_double(text: &[u8], quote: u8) -> Vec<u8> {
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
        assert_eq!(int("0x1F"), 31);
        assert_eq!(int("0b101"), 5);
        assert_eq!(int("0o17"), 15);
        assert_eq!(int("017"), 15);
        assert!(matches!(
            parse_number(b"9223372036854775808"),
            Num::Float(_)
        ));
        assert!(matches!(parse_number(b"1e3"), Num::Float(f) if f == 1000.0));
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
    }
}
