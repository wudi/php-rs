//! Numeric IP parsing for `getaddrinfo(..., AI_NUMERICHOST)`.
//!
//! A four-part decimal address reads leading zeros as decimal. Other IPv4
//! forms follow BSD `inet_aton` (abbreviated, octal, hex). IPv6 accepts
//! RFC 4291 text plus an optional `%zone` suffix, which is ignored.

use std::net::{IpAddr, Ipv6Addr};

/// Parse a numeric IP. Bytes after the first NUL are ignored, matching C strings.
pub(super) fn parse(input: &[u8]) -> Option<IpAddr> {
    let input = input.split(|&c| c == 0).next()?;
    if input.contains(&b':') {
        parse_v6(input).map(IpAddr::V6)
    } else {
        parse_v4_aton(input).map(|v| IpAddr::V4(v.into()))
    }
}

fn parse_v4_aton(input: &[u8]) -> Option<u32> {
    let mut parts = [&input[..0]; 4];
    let mut n = 0;
    for part in input.split(|&c| c == b'.') {
        *parts.get_mut(n)? = part;
        n += 1;
    }
    let parts = &parts[..n];
    let decimal = n == 4 && parts.iter().all(|p| p.iter().all(u8::is_ascii_digit));
    let (&last, head) = parts.split_last()?;
    let parse = |part| {
        if decimal {
            parse_digits(part, 10)
        } else {
            parse_aton_part(part)
        }
    };
    let mut value = 0u32;
    for (i, part) in head.iter().enumerate() {
        let octet = u8::try_from(parse(part)?).ok()?;
        value |= u32::from(octet) << (24 - 8 * i);
    }
    let last = parse(last)?;
    if last >> (32 - 8 * head.len()) != 0 {
        return None;
    }
    Some(value | last as u32)
}

fn parse_aton_part(part: &[u8]) -> Option<u64> {
    if part.is_empty() {
        return None;
    }
    if part.len() >= 2 && part[0] == b'0' && (part[1] == b'x' || part[1] == b'X') {
        return parse_digits(&part[2..], 16);
    }
    if part[0] == b'0' && part.len() > 1 {
        return parse_digits(part, 8);
    }
    parse_digits(part, 10)
}

fn parse_digits(digits: &[u8], radix: u32) -> Option<u64> {
    if digits.is_empty() {
        return None;
    }
    let mut value = 0u64;
    for &c in digits {
        value = value * u64::from(radix) + u64::from(char::from(c).to_digit(radix)?);
        if value > 0xffff_ffff {
            return None;
        }
    }
    Some(value)
}

fn parse_v6(input: &[u8]) -> Option<Ipv6Addr> {
    let host = input.split(|&c| c == b'%').next()?;
    std::str::from_utf8(host).ok()?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_strict_and_bsd_ipv4() {
        assert_eq!(parse(b"1.2.3.4"), "1.2.3.4".parse().ok());
        assert_eq!(parse(b"1.2.3"), "1.2.0.3".parse().ok());
        assert_eq!(parse(b"1.2"), "1.0.0.2".parse().ok());
        assert_eq!(parse(b"1"), "0.0.0.1".parse().ok());
        assert_eq!(parse(b"127.1"), "127.0.0.1".parse().ok());
        assert_eq!(parse(b"0x7f000001"), "127.0.0.1".parse().ok());
        assert_eq!(parse(b"010.09.03.04"), "10.9.3.4".parse().ok());
        assert_eq!(parse(b"010.1"), "8.0.0.1".parse().ok());
        assert_eq!(parse(b"4294967295"), "255.255.255.255".parse().ok());
        assert!(parse(b"1.16777216").is_none());
        assert_eq!(parse(b"0x1.0x2.0x3.0x4"), "1.2.3.4".parse().ok());
        assert!(parse(b"1.2.3.4.").is_none());
        assert!(parse(b"1..2.3").is_none());
        assert!(parse(b"256.0.0.1").is_none());
        assert!(parse(b" 1.1.1.1").is_none());
        assert!(parse(b"localhost").is_none());
        assert_eq!(parse(b"1.1.1.1\0junk"), "1.1.1.1".parse().ok());
    }

    #[test]
    fn parses_ipv6_and_mapped_forms() {
        assert_eq!(parse(b"::1"), Some(IpAddr::V6(Ipv6Addr::LOCALHOST)));
        assert!(parse(b"::ffff:1.1.1.1").unwrap().is_ipv6());
        assert_eq!(parse(b"::1%lo0"), parse(b"::1"));
        assert!(parse(b"[::1]").is_none());
        assert!(parse(b"::1::").is_none());
        assert!(parse(b"1:2:3:4:5:6:7:8:9").is_none());
    }
}
