//! Encoding and decoding helpers matching PHP `ext-imap`:
//! `imap_base64`, `imap_binary`, `imap_qprint`, `imap_8bit`,
//! `imap_utf7_encode`, `imap_utf7_decode`, `imap_utf8_to_mutf7`, `imap_mutf7_to_utf8`,
//! `imap_mime_header_decode`, `imap_utf8`.

use base64::Engine;
use base64::engine::general_purpose::STANDARD;

const B64_IMAP_ALPHABET: &[u8; 64] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+,";

fn b64_imap_val(c: u8) -> Option<u8> {
    match c {
        b'A'..=b'Z' => Some(c - b'A'),
        b'a'..=b'z' => Some(c - b'a' + 26),
        b'0'..=b'9' => Some(c - b'0' + 52),
        b'+' => Some(62),
        b',' => Some(63),
        _ => None,
    }
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'A'..=b'F' => Some(b - b'A' + 10),
        b'a'..=b'f' => Some(b - b'a' + 10),
        _ => None,
    }
}

/// `imap_base64`: decode BASE64 (RFC 2045) ignoring whitespace like c-client `rfc822_base64`.
pub(super) fn imap_base64_decode(input: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity((input.len() * 3) / 4);
    let mut e = 0u8;
    let mut acc = 0u32;
    for &c in input {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => {
                // Padding terminates decoding.
                break;
            }
            b' ' | b'\t' | b'\r' | b'\n' => continue,
            _ => return None,
        };
        match e {
            0 => {
                acc = (v as u32) << 2;
                e = 1;
            }
            1 => {
                out.push((acc | ((v as u32) >> 4)) as u8);
                acc = ((v as u32) & 0x0f) << 4;
                e = 2;
            }
            2 => {
                out.push((acc | ((v as u32) >> 2)) as u8);
                acc = ((v as u32) & 0x03) << 6;
                e = 3;
            }
            3 => {
                out.push((acc | (v as u32)) as u8);
                acc = 0;
                e = 0;
            }
            _ => unreachable!(),
        }
    }
    Some(out)
}

/// `imap_binary`: encode binary into BASE64 wrapped at 60 characters with CRLF (matching c-client `rfc822_binary`).
pub(super) fn imap_binary_encode(input: &[u8]) -> Vec<u8> {
    if input.is_empty() {
        return Vec::new();
    }
    let encoded = STANDARD.encode(input);
    let bytes = encoded.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() + (bytes.len() / 60 + 1) * 2);
    for chunk in bytes.chunks(60) {
        out.extend_from_slice(chunk);
        out.extend_from_slice(b"\r\n");
    }
    out
}

/// `imap_qprint`: decode Quoted-Printable (matching c-client `rfc822_qprint`).
pub(super) fn imap_qprint_decode(input: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(input.len());
    let mut i = 0;
    while i < input.len() {
        let c = input[i];
        if c == b'=' {
            if i + 1 >= input.len() {
                // Trailing '=' ignored or soft break at EOF
                break;
            }
            // Soft line break: '=' followed by optional spaces/tabs then CR/LF or LF
            let mut j = i + 1;
            while j < input.len() && (input[j] == b' ' || input[j] == b'\t') {
                j += 1;
            }
            if j < input.len() && input[j] == b'\r' {
                j += 1;
                if j < input.len() && input[j] == b'\n' {
                    j += 1;
                }
                i = j;
                continue;
            }
            if j < input.len() && input[j] == b'\n' {
                i = j + 1;
                continue;
            }
            if i + 2 < input.len()
                && let (Some(hi), Some(lo)) = (hex_val(input[i + 1]), hex_val(input[i + 2]))
            {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
            // c-client returns NULL on invalid escape
            return None;
        }
        out.push(c);
        i += 1;
    }
    Some(out)
}

/// `imap_8bit`: encode 8-bit string into Quoted-Printable (matching c-client `rfc822_8bit`).
pub(super) fn imap_8bit_encode(input: &[u8]) -> Vec<u8> {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    const MAX_LINE: usize = 75;
    let mut out = Vec::with_capacity(input.len() + input.len() / 4);
    let mut col = 0usize;
    let mut i = 0usize;
    while i < input.len() {
        let c = input[i];
        if c == b'\r' && i + 1 < input.len() && input[i + 1] == b'\n' {
            out.extend_from_slice(b"\r\n");
            col = 0;
            i += 2;
            continue;
        }
        let next_is_crlf = i + 2 < input.len() && input[i + 1] == b'\r' && input[i + 2] == b'\n';
        let next_is_eof = i + 1 == input.len();
        let must_escape = c == b'='
            || !(0x20..=0x7e).contains(&c)
            || ((c == b' ' || c == b'\t') && (next_is_crlf || next_is_eof));
        if must_escape {
            if col + 3 > MAX_LINE {
                out.extend_from_slice(b"=\r\n");
                col = 0;
            }
            out.push(b'=');
            out.push(HEX[(c >> 4) as usize]);
            out.push(HEX[(c & 0x0f) as usize]);
            col += 3;
        } else {
            if col + 1 > MAX_LINE {
                out.extend_from_slice(b"=\r\n");
                col = 0;
            }
            out.push(c);
            col += 1;
        }
        i += 1;
    }
    out
}

/// Encode a sequence of UTF-16 code units into Modified Base64 (for Modified UTF-7).
fn encode_mutf7_units(units: &[u16], out: &mut Vec<u8>) {
    out.push(b'&');
    let mut bit_buf = 0u32;
    let mut bit_count = 0u32;
    for &u in units {
        bit_buf = (bit_buf << 16) | (u as u32);
        bit_count += 16;
        while bit_count >= 6 {
            bit_count -= 6;
            let idx = ((bit_buf >> bit_count) & 0x3f) as usize;
            out.push(B64_IMAP_ALPHABET[idx]);
        }
    }
    if bit_count > 0 {
        let idx = ((bit_buf << (6 - bit_count)) & 0x3f) as usize;
        out.push(B64_IMAP_ALPHABET[idx]);
    }
    out.push(b'-');
}

/// Decode a Modified UTF-7 byte slice into UTF-16 code units.
fn decode_mutf7_to_utf16(input: &[u8]) -> Option<Vec<u16>> {
    let mut units = Vec::with_capacity(input.len());
    let mut i = 0;
    while i < input.len() {
        let c = input[i];
        if !(0x20..=0x7e).contains(&c) {
            return None;
        }
        if c != b'&' {
            units.push(c as u16);
            i += 1;
            continue;
        }
        i += 1;
        if i >= input.len() {
            return None;
        }
        if input[i] == b'-' {
            units.push(b'&' as u16);
            i += 1;
            continue;
        }
        let mut bit_buf = 0u32;
        let mut bit_count = 0u32;
        let mut found_end = false;
        let mut decoded_any = false;
        while i < input.len() {
            let b = input[i];
            if b == b'-' {
                found_end = true;
                i += 1;
                break;
            }
            let v = b64_imap_val(b)?;
            bit_buf = (bit_buf << 6) | (v as u32);
            bit_count += 6;
            if bit_count >= 16 {
                bit_count -= 16;
                let u = ((bit_buf >> bit_count) & 0xffff) as u16;
                units.push(u);
                decoded_any = true;
            }
            i += 1;
        }
        if !found_end || !decoded_any {
            return None;
        }
        // Trailing padding bits must be zero and < 6 bits.
        if bit_count >= 6 {
            return None;
        }
        if bit_count > 0 && (bit_buf & ((1 << bit_count) - 1)) != 0 {
            return None;
        }
    }
    Some(units)
}

/// `imap_utf7_encode`: encode ISO-8859-1 bytes to PHP's 8-bit Modified UTF-7
/// (matching `php_imap.c` `imap_utf7_encode`, which packs raw 8-bit bytes into modified base64).
pub(super) fn imap_utf7_encode(input: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(input.len() * 2);
    let mut pending: Vec<u8> = Vec::new();
    for &b in input {
        if (0x20..=0x7e).contains(&b) {
            if !pending.is_empty() {
                encode_mutf7_bytes(&pending, &mut out);
                pending.clear();
            }
            if b == b'&' {
                out.extend_from_slice(b"&-");
            } else {
                out.push(b);
            }
        } else {
            pending.push(b);
        }
    }
    if !pending.is_empty() {
        encode_mutf7_bytes(&pending, &mut out);
    }
    out
}

fn encode_mutf7_bytes(bytes: &[u8], out: &mut Vec<u8>) {
    out.push(b'&');
    let mut bit_buf = 0u32;
    let mut bit_count = 0u32;
    for &b in bytes {
        bit_buf = (bit_buf << 8) | (b as u32);
        bit_count += 8;
        while bit_count >= 6 {
            bit_count -= 6;
            let idx = ((bit_buf >> bit_count) & 0x3f) as usize;
            out.push(B64_IMAP_ALPHABET[idx]);
        }
    }
    if bit_count > 0 {
        let idx = ((bit_buf << (6 - bit_count)) & 0x3f) as usize;
        out.push(B64_IMAP_ALPHABET[idx]);
    }
    out.push(b'-');
}

/// `imap_utf7_decode`: decode PHP's 8-bit Modified UTF-7 to ISO-8859-1 bytes.
pub(super) fn imap_utf7_decode(input: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(input.len());
    let mut i = 0;
    while i < input.len() {
        let c = input[i];
        if !(0x20..=0x7e).contains(&c) {
            return None;
        }
        if c != b'&' {
            out.push(c);
            i += 1;
            continue;
        }
        i += 1;
        if i >= input.len() {
            return None;
        }
        if input[i] == b'-' {
            out.push(b'&');
            i += 1;
            continue;
        }
        let mut bit_buf = 0u32;
        let mut bit_count = 0u32;
        let mut found_end = false;
        let mut decoded_any = false;
        while i < input.len() {
            let b = input[i];
            if b == b'-' {
                found_end = true;
                i += 1;
                break;
            }
            let v = b64_imap_val(b)?;
            bit_buf = (bit_buf << 6) | (v as u32);
            bit_count += 6;
            if bit_count >= 8 {
                bit_count -= 8;
                let byte = ((bit_buf >> bit_count) & 0xff) as u8;
                out.push(byte);
                decoded_any = true;
            }
            i += 1;
        }
        if !found_end || !decoded_any {
            return None;
        }
        if bit_count >= 6 {
            return None;
        }
        if bit_count > 0 && (bit_buf & ((1 << bit_count) - 1)) != 0 {
            return None;
        }
    }
    Some(out)
}

/// `imap_utf8_to_mutf7`: encode UTF-8 string to Modified UTF-7 (RFC 3501 §5.1.3).
pub(super) fn imap_utf8_to_mutf7(input: &[u8]) -> Option<Vec<u8>> {
    let s = std::str::from_utf8(input).ok()?;
    let mut out = Vec::with_capacity(input.len() * 2);
    let mut pending: Vec<u16> = Vec::new();
    for ch in s.chars() {
        let code = ch as u32;
        if (0x20..=0x7e).contains(&code) {
            if !pending.is_empty() {
                encode_mutf7_units(&pending, &mut out);
                pending.clear();
            }
            if ch == '&' {
                out.extend_from_slice(b"&-");
            } else {
                out.push(code as u8);
            }
        } else {
            let mut buf = [0u16; 2];
            pending.extend_from_slice(ch.encode_utf16(&mut buf));
        }
    }
    if !pending.is_empty() {
        encode_mutf7_units(&pending, &mut out);
    }
    Some(out)
}

/// `imap_mutf7_to_utf8`: decode Modified UTF-7 to UTF-8.
pub(super) fn imap_mutf7_to_utf8(input: &[u8]) -> Option<Vec<u8>> {
    let units = decode_mutf7_to_utf16(input)?;
    let s = String::from_utf16(&units).ok()?;
    Some(s.into_bytes())
}

/// One decoded MIME header element returned by `imap_mime_header_decode`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct MimeHeaderElement {
    pub charset: Vec<u8>,
    pub text: Vec<u8>,
}

fn decode_q_word(input: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(input.len());
    let mut i = 0;
    while i < input.len() {
        match input[i] {
            b'_' => {
                out.push(b' ');
                i += 1;
            }
            b'=' if i + 2 < input.len() => {
                let hi = hex_val(input[i + 1])?;
                let lo = hex_val(input[i + 2])?;
                out.push((hi << 4) | lo);
                i += 3;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    Some(out)
}

/// Try parsing an RFC 2047 encoded-word starting at `s[0..]` (`=?charset?enc?payload?=`).
/// Returns `(charset, decoded_bytes, total_consumed_len)` on match.
fn parse_encoded_word(s: &[u8]) -> Option<(Vec<u8>, Vec<u8>, usize)> {
    if !s.starts_with(b"=?") {
        return None;
    }
    let rest = &s[2..];
    let q1 = rest.iter().position(|&b| b == b'?')?;
    let charset = &rest[..q1];
    if charset.is_empty() || charset.iter().any(|&b| b <= b' ' || b == b'?') {
        return None;
    }
    // RFC 2231 language tag inside charset: `charset*lang` -> strip `*lang`
    let charset_clean = match charset.iter().position(|&b| b == b'*') {
        Some(pos) => &charset[..pos],
        None => charset,
    };
    let after_q1 = &rest[q1 + 1..];
    if after_q1.len() < 4 || after_q1[1] != b'?' {
        return None;
    }
    let enc = after_q1[0];
    let after_q2 = &after_q1[2..];
    let end = after_q2.windows(2).position(|w| w == b"?=")?;
    let payload = &after_q2[..end];
    if payload
        .iter()
        .any(|&b| b == b' ' || b == b'\t' || b == b'\r' || b == b'\n')
    {
        return None;
    }
    let decoded = match enc {
        b'B' | b'b' => imap_base64_decode(payload)?,
        b'Q' | b'q' => decode_q_word(payload)?,
        _ => return None,
    };
    let consumed = 2 + q1 + 1 + 2 + end + 2;
    Some((charset_clean.to_vec(), decoded, consumed))
}

/// `imap_mime_header_decode`: decode RFC 2047 MIME header elements.
pub(super) fn imap_mime_header_decode(input: &[u8]) -> Vec<MimeHeaderElement> {
    let mut elements: Vec<MimeHeaderElement> = Vec::new();
    let mut plain = Vec::new();
    let mut i = 0;
    let mut last_was_encoded = false;

    while i < input.len() {
        // Check if we're at whitespace followed immediately by an encoded word
        // while the previous token was an encoded word (RFC 2047 §6.2: ignore linear whitespace).
        if last_was_encoded
            && (input[i] == b' ' || input[i] == b'\t' || input[i] == b'\r' || input[i] == b'\n')
        {
            let mut j = i;
            while j < input.len()
                && (input[j] == b' ' || input[j] == b'\t' || input[j] == b'\r' || input[j] == b'\n')
            {
                j += 1;
            }
            if j < input.len() && parse_encoded_word(&input[j..]).is_some() {
                i = j;
                continue;
            }
        }

        if let Some((charset, decoded, consumed)) = parse_encoded_word(&input[i..]) {
            if !plain.is_empty() {
                elements.push(MimeHeaderElement {
                    charset: b"default".to_vec(),
                    text: std::mem::take(&mut plain),
                });
            }
            elements.push(MimeHeaderElement {
                charset,
                text: decoded,
            });
            i += consumed;
            last_was_encoded = true;
            continue;
        }

        plain.push(input[i]);
        i += 1;
        last_was_encoded = false;
    }

    if !plain.is_empty() {
        elements.push(MimeHeaderElement {
            charset: b"default".to_vec(),
            text: plain,
        });
    }

    elements
}

/// Convert bytes in `charset` to UTF-8.
pub(super) fn convert_to_utf8(bytes: &[u8], charset: &[u8]) -> Vec<u8> {
    if charset.eq_ignore_ascii_case(b"utf-8")
        || charset.eq_ignore_ascii_case(b"utf8")
        || charset.eq_ignore_ascii_case(b"us-ascii")
        || charset.eq_ignore_ascii_case(b"ascii")
        || charset.eq_ignore_ascii_case(b"default")
    {
        return bytes.to_vec();
    }
    if charset.eq_ignore_ascii_case(b"iso-8859-1") || charset.eq_ignore_ascii_case(b"latin1") {
        let mut out = Vec::with_capacity(bytes.len() * 2);
        for &b in bytes {
            let mut buf = [0u8; 4];
            out.extend_from_slice((b as char).encode_utf8(&mut buf).as_bytes());
        }
        return out;
    }
    if let Some(enc) = encoding_rs::Encoding::for_label(charset) {
        let (cow, _, _) = enc.decode(bytes);
        return cow.into_owned().into_bytes();
    }
    bytes.to_vec()
}

/// `imap_utf8`: decode RFC 2047 MIME-encoded text to UTF-8.
pub(super) fn imap_utf8_decode(input: &[u8]) -> Vec<u8> {
    let elements = imap_mime_header_decode(input);
    let mut out = Vec::with_capacity(input.len());
    for elem in elements {
        out.extend_from_slice(&convert_to_utf8(&elem.text, &elem.charset));
    }
    out
}
