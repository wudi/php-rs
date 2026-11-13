//! JSON recognition for fileinfo. The original BSD-licensed detector and
//! output bridge are credited in third_party/fileinfo/libmagic/is_json.c.

use std::ffi::c_int;

/// # Safety
/// A non-null buffer must point to `len` readable bytes.
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn php_rs_fileinfo_json_type(data: *const u8, len: usize) -> c_int {
    if data.is_null() || len == 0 {
        return 0;
    }
    let mut input = unsafe { std::slice::from_raw_parts(data, len) };
    skip_space(&mut input);
    let first = input.first().copied();
    if !matches!(first, Some(b'{' | b'[')) || value(&mut input, 0).is_none() {
        return 0;
    }
    if input.is_empty() {
        return 1;
    }
    if input.first().copied() == first && value(&mut input, 1).is_some() {
        return 2;
    }
    0
}

fn skip_space(input: &mut &[u8]) {
    let len = input
        .iter()
        .take_while(|b| matches!(b, b' ' | b'\n' | b'\r' | b'\t'))
        .count();
    *input = &input[len..];
}

fn take(input: &mut &[u8]) -> Option<u8> {
    let (&byte, rest) = input.split_first()?;
    *input = rest;
    Some(byte)
}

fn string(input: &mut &[u8]) -> Option<()> {
    loop {
        match take(input)? {
            b'"' => return Some(()),
            0 => return None,
            b'\\' => match take(input)? {
                b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't' => {}
                b'u' => {
                    let (hex, rest) = input.split_at_checked(4)?;
                    if !hex.iter().all(u8::is_ascii_hexdigit) {
                        return None;
                    }
                    *input = rest;
                }
                _ => return None,
            },
            _ => {}
        }
    }
}

fn consume(input: &mut &[u8], byte: u8) -> bool {
    if let Some(rest) = input.strip_prefix(&[byte]) {
        *input = rest;
        true
    } else {
        false
    }
}

fn digits(input: &mut &[u8]) -> bool {
    let count = input.iter().take_while(|b| b.is_ascii_digit()).count();
    *input = &input[count..];
    count != 0
}

fn value(input: &mut &[u8], depth: usize) -> Option<()> {
    if depth > 500 {
        return None;
    }
    skip_space(input);
    match *input.first()? {
        b'{' | b'[' => {
            let object = take(input)? == b'{';
            let close = if object { b'}' } else { b']' };
            loop {
                skip_space(input);
                if consume(input, close) {
                    break;
                }
                if object {
                    if !consume(input, b'"') {
                        return None;
                    }
                    string(input)?;
                    skip_space(input);
                    if !consume(input, b':') {
                        return None;
                    }
                }
                value(input, depth + 2)?;
                if !consume(input, b',') {
                    if !consume(input, close) {
                        return None;
                    }
                    break;
                }
            }
        }
        b'"' => {
            take(input)?;
            string(input)?;
        }
        b't' | b'f' | b'n' => {
            let literal: &[u8] = match input[0] {
                b't' => b"true",
                b'f' => b"false",
                _ => b"null",
            };
            let len = literal.len().min(input.len());
            *input = input.strip_prefix(&literal[..len])?;
        }
        _ => {
            consume(input, b'-');
            let mut got = digits(input);
            if consume(input, b'.') {
                got |= digits(input);
            }
            if !got {
                return None;
            }
            if consume(input, b'e') || consume(input, b'E') {
                if !consume(input, b'+') {
                    consume(input, b'-');
                }
                if !digits(input) {
                    return None;
                }
            }
        }
    }
    skip_space(input);
    Some(())
}
