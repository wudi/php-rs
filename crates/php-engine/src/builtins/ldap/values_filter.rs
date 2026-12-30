//! RFC 3876 matched values control. Unlike a search filter, the value is a
//! sequence of simple assertions, with no boolean operators or DN flag.

use super::ber::{element, sequence};

fn is_ldh(byte: &u8) -> bool {
    byte.is_ascii_alphanumeric() || *byte == b'-'
}

fn oid(s: &[u8]) -> bool {
    if s.first().is_some_and(u8::is_ascii_alphabetic) {
        s.iter().all(is_ldh)
    } else {
        s.split(|&b| b == b'.')
            .all(|part| !part.is_empty() && part.iter().all(u8::is_ascii_digit))
    }
}

fn description(s: &[u8]) -> bool {
    let mut parts = s.split(|&b| b == b';');
    oid(parts.next().unwrap()) && parts.all(|part| !part.is_empty() && part.iter().all(is_ldh))
}

// Stop before the next unescaped wildcard. OpenLDAP accepts both the single
// character LDAPv2 escapes and the two hex digits used in LDAPv3.
fn value(input: &mut &[u8]) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    while let Some(&b) = input.first() {
        if b == b'*' {
            break;
        }
        *input = &input[1..];
        bytes.push(match b {
            b'(' | b')' => return None,
            b'\\' => match *input.split_off_first()? {
                c @ (b'(' | b')' | b'*' | b'\\') => c,
                hi => {
                    let lo = *input.split_off_first()?;
                    ((hi as char).to_digit(16)? * 16 + (lo as char).to_digit(16)?) as u8
                }
            },
            c => c,
        });
    }
    Some(bytes)
}

fn simple(out: &mut Vec<u8>, item: &[u8]) -> Option<()> {
    let equal = item.iter().position(|&b| b == b'=')?;
    let mut input = &item[equal + 1..];
    let (tag, attr) = match &item[..equal] {
        [attr @ .., b'>'] => (0xa5, attr),
        [attr @ .., b'<'] => (0xa6, attr),
        [attr @ .., b'~'] => (0xa8, attr),
        [attr @ .., b':'] => (0xa9, attr),
        attr => (0xa3, attr),
    };
    let mut body = Vec::new();
    if tag == 0xa9 {
        let (name, rule) = match attr.iter().position(|&b| b == b':') {
            Some(i) => (&attr[..i], &attr[i + 1..]),
            None => (attr, &[][..]),
        };
        if (name.is_empty() && rule.is_empty())
            || (!name.is_empty() && !description(name))
            || (!rule.is_empty() && !oid(rule))
        {
            return None;
        }
        if !rule.is_empty() {
            element(&mut body, 0x81, rule);
        }
        if !name.is_empty() {
            element(&mut body, 0x82, name);
        }
        element(&mut body, 0x83, &value(&mut input)?);
    } else {
        if !description(attr) {
            return None;
        }
        if tag == 0xa3 && input == b"*" {
            element(out, 0x87, attr);
            return Some(());
        }
        element(&mut body, 0x04, attr);
        let initial = value(&mut input)?;
        if tag == 0xa3 && !input.is_empty() {
            let mut parts = Vec::new();
            if !initial.is_empty() {
                element(&mut parts, 0x80, &initial);
            }
            while let Some(rest) = input.strip_prefix(b"*") {
                input = rest;
                if input.is_empty() {
                    break;
                }
                let piece = value(&mut input)?;
                if piece.is_empty() {
                    return None;
                }
                element(
                    &mut parts,
                    if input.is_empty() { 0x82 } else { 0x81 },
                    &piece,
                );
            }
            element(&mut body, 0x30, &parts);
            element(out, 0xa4, &body);
            return Some(());
        }
        element(&mut body, 0x04, &initial);
    }
    if !input.is_empty() {
        return None;
    }
    element(out, tag, &body);
    Some(())
}

fn spaces(mut s: &[u8]) -> &[u8] {
    while matches!(s.first(), Some(b' ' | b'\t' | b'\n')) {
        s = &s[1..];
    }
    s
}

pub(super) fn encode(mut input: &[u8]) -> Option<Vec<u8>> {
    let mut items = Vec::new();
    // Parenthesized groups flatten into one list. Track nesting iteratively
    // so user-controlled parentheses never grow the native stack.
    let mut groups = 0usize;
    while let Some(&first) = input.first() {
        match first {
            b'(' => {
                input = spaces(&input[1..]);
                if input.starts_with(b"(") {
                    groups += 1;
                    continue;
                }
                let mut end = 0;
                loop {
                    match input.get(end)? {
                        b')' => break,
                        b'\\' => end += 2,
                        _ => end += 1,
                    }
                }
                simple(&mut items, &input[..end])?;
                input = &input[end + 1..];
            }
            b')' => {
                groups = groups.checked_sub(1)?;
                input = &input[1..];
            }
            b' ' => input = &input[1..],
            _ if groups == 0 => {
                simple(&mut items, input)?;
                break;
            }
            _ => return None,
        }
        if groups != 0 {
            input = spaces(input);
        }
    }
    (groups == 0).then(|| sequence(&items))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presence_lists_and_substrings() {
        assert_eq!(encode(b"cn=*").unwrap(), b"\x30\x04\x87\x02cn");
        assert_eq!(
            encode(b"((cn=*)(sn=*))").unwrap(),
            encode(b"(cn=*) (sn=*)").unwrap()
        );
        assert_eq!(
            encode(br"(cn=A\00*)").unwrap(),
            b"\x30\x0c\xa4\x0a\x04\x02cn\x30\x04\x80\x02A\0"
        );
        assert_eq!(encode(br"(sn=here\*)"), encode(br"(sn=here\2a)"));
        assert_eq!(
            encode(br"(sn=\(\)\\)").unwrap(),
            b"\x30\x0b\xa3\x09\x04\x02sn\x04\x03()\\"
        );
        assert_eq!(
            encode(b"(cn:dn:=xx)").unwrap(),
            b"\x30\x0e\xa9\x0c\x81\x02dn\x82\x02cn\x83\x02xx"
        );
    }

    #[test]
    fn malformed_assertions() {
        for bad in [
            "(cn=**)",
            "(=x)",
            "(!)",
            "(cn=a",
            "(cn:=*)",
            "(1..2=x)",
            "(a;=x)",
            "(cn>=a*)",
            "cn=\\2",
            "((cn=*)",
            "(cn=*))",
            "(cn=\\gg)",
        ] {
            assert!(encode(bad.as_bytes()).is_none(), "{bad}");
        }
    }
}
