//! DNS name encoding, expansion and transport selection for the record APIs.
//! Keep packets intact for raw RDATA and compression pointers into the question.

use super::{Answer, HFIXEDSZ, MAXFQDNLEN};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;

const IN: u16 = 1;
const MAX_PACKET: usize = 65536;

pub(super) fn query(_vm: &mut crate::vm::Vm, name: &[u8], ty: i32) -> Result<Answer, i32> {
    #[cfg(target_os = "linux")]
    {
        linux::search(name, ty as u16)
    }
    #[cfg(target_os = "macos")]
    {
        match macos::search(name, ty as u16) {
            // An invalid question can fail before the resolver updates
            // h_errno. Keep this state local to the PHP request.
            Err(0) => Err(_vm.ext.dns_last_error.unwrap_or_else(super::resolver_error)),
            Err(error) => {
                _vm.ext.dns_last_error = Some(error);
                Err(error)
            }
            answer => answer,
        }
    }
}

/// Convert a presentation name, including escaped dots and decimal octets,
/// into length-prefixed labels and a root byte.
fn wire_name(mut name: &[u8]) -> Option<Vec<u8>> {
    let mut wire = vec![0];
    if name == b"." || name.is_empty() {
        return Some(wire);
    }
    let mut label = 0;
    while let Some((&first, rest)) = name.split_first() {
        let mut byte = first;
        name = rest;
        if byte == b'.' {
            if wire[label] == 0 {
                return None;
            }
            label = wire.len();
            wire.push(0);
            continue;
        }
        if byte == b'\\' {
            byte = *name.first()?;
            name = &name[1..];
            if byte.is_ascii_digit() {
                let digits = name.get(..2)?;
                if !digits.iter().all(u8::is_ascii_digit) {
                    return None;
                }
                let value = u16::from(byte - b'0') * 100
                    + u16::from(digits[0] - b'0') * 10
                    + u16::from(digits[1] - b'0');
                byte = value.try_into().ok()?;
                name = &name[2..];
            }
        }
        if wire[label] == 63 || wire.len() >= MAXFQDNLEN - 1 {
            return None;
        }
        wire[label] += 1;
        wire.push(byte);
    }
    if wire[label] != 0 {
        wire.push(0);
    }
    Some(wire)
}

fn question(name: &[u8], ty: u16) -> Option<Vec<u8>> {
    let wire = wire_name(name)?;
    let mut packet = vec![0; HFIXEDSZ];
    packet[2] = 1; // recursion desired
    packet[5] = 1; // one question
    packet.extend_from_slice(&wire);
    packet.extend_from_slice(&ty.to_be_bytes());
    packet.extend_from_slice(&IN.to_be_bytes());
    Some(packet)
}

/// The consumed length stops at the first pointer. Referenced labels still
/// count towards the 255-byte name limit. Limit pointer walks to the packet
/// length so a cycle cannot tie up a request.
pub(super) fn expand(packet: &[u8], start: usize) -> Option<(Vec<u8>, usize)> {
    let mut p = start;
    let mut consumed = None;
    let mut left = packet.len();
    let mut wire_len = 1;
    let mut text = Vec::new();
    loop {
        let n = *packet.get(p)? as usize;
        p += 1;
        match n {
            0 => return Some((text, consumed.unwrap_or_else(|| p - start))),
            1..=63 => {
                left = left.checked_sub(n + 1)?;
                wire_len += n + 1;
                if wire_len > MAXFQDNLEN {
                    return None;
                }
                if !text.is_empty() {
                    text.push(b'.');
                }
                for &b in packet.get(p..p + n)? {
                    match b {
                        b'"' | b'.' | b';' | b'\\' | b'(' | b')' | b'@' | b'$' => {
                            text.extend_from_slice(&[b'\\', b]);
                        }
                        b'!'..=b'~' => text.push(b),
                        _ => text.extend_from_slice(&[
                            b'\\',
                            b'0' + b / 100,
                            b'0' + b / 10 % 10,
                            b'0' + b % 10,
                        ]),
                    }
                }
                p += n;
            }
            0xc0.. => {
                left = left.checked_sub(2)?;
                consumed.get_or_insert_with(|| p + 1 - start);
                p = ((n & 0x3f) << 8) | usize::from(*packet.get(p)?);
            }
            _ => return None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_and_pointers() {
        let mut msg = question(b"Example.test.", 15).unwrap();
        let offset = msg.len();
        msg.extend_from_slice(b"\x02mx\xc0\x0c\xc0");
        msg.push(offset as u8);
        assert_eq!(expand(&msg, offset), Some((b"mx.Example.test".to_vec(), 5)));
        assert_eq!(
            expand(&msg, offset + 5),
            Some((b"mx.Example.test".to_vec(), 2))
        );
        assert_eq!(expand(&[0], 0), Some((vec![], 1)));
        let escaped = br"a\.b\\c.\000\032\255";
        let encoded = wire_name(escaped).unwrap();
        assert_eq!(expand(&encoded, 0), Some((escaped.to_vec(), encoded.len())));
    }

    #[test]
    fn malformed_names_do_not_escape_the_packet() {
        for name in [
            b"\xc0\x00".as_slice(),
            b"\xc0\x02\xc0\x00",
            b"\xc0",
            b"\xff\xff",
            b"\x04bad",
            b"\x40",
            b"\x80",
        ] {
            assert_eq!(expand(name, 0), None);
        }
        for name in [b".x".as_slice(), b"x..", br"x\999", br"x\20", &[b'a'; 64]] {
            assert!(wire_name(name).is_none());
        }
        let mut long = [
            vec![b'a'; 63],
            vec![b'b'; 63],
            vec![b'c'; 63],
            vec![b'd'; 61],
        ]
        .join(&b'.');
        assert_eq!(wire_name(&long).unwrap().len(), MAXFQDNLEN);
        long.push(b'e');
        assert_eq!(wire_name(&long), None);
    }
}
