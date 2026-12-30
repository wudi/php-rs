//! Definite-length BER for LDAP controls. Request encodings use the shortest
//! length and integer forms. Responses can use non-minimal lengths.

pub(super) fn element(out: &mut Vec<u8>, tag: u8, bytes: &[u8]) {
    out.push(tag);
    let len = bytes.len();
    if len < 128 {
        out.push(len as u8);
    } else {
        let raw = len.to_be_bytes();
        let significant = &raw[(len.leading_zeros() / 8) as usize..];
        out.push(0x80 | significant.len() as u8);
        out.extend_from_slice(significant);
    }
    out.extend_from_slice(bytes);
}

pub(super) fn sequence(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len() + 2);
    element(&mut out, 0x30, bytes);
    out
}

fn integer(out: &mut Vec<u8>, value: i32) {
    let raw = value.to_be_bytes();
    // Keep a leading sign octet if dropping it would change the sign.
    let redundant = (value.leading_ones().max(value.leading_zeros()) - 1) / 8;
    element(out, 0x02, &raw[redundant as usize..]);
}

pub(super) enum Target {
    Offset(i32, i32),
    Value(Vec<u8>),
}

pub(super) fn vlv_request(
    before: i32,
    after: i32,
    target: Target,
    context: Option<&[u8]>,
) -> Vec<u8> {
    let mut body = Vec::new();
    integer(&mut body, before);
    integer(&mut body, after);
    match target {
        Target::Offset(offset, count) => {
            let mut index = Vec::new();
            integer(&mut index, offset);
            integer(&mut index, count);
            element(&mut body, 0xa0, &index);
        }
        Target::Value(bytes) => element(&mut body, 0x81, &bytes),
    }
    if let Some(bytes) = context {
        element(&mut body, 0x04, bytes);
    }
    sequence(&body)
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn byte(&mut self) -> Option<u8> {
        Some(*self.0.split_off_first()?)
    }

    // The format strings in ldap.c consume sequence headers without checking
    // the tag or moving to the end of the sequence. In particular, getting
    // a request control back as a response still follows the same walk.
    fn header(&mut self) -> Option<usize> {
        if self.byte()? & 0x1f == 0x1f {
            let mut size = 1;
            loop {
                size += 1;
                if size > size_of::<usize>() {
                    return None;
                }
                if self.byte()? & 0x80 == 0 {
                    break;
                }
            }
        }
        let first = self.byte()?;
        let len = if first < 128 {
            first as usize
        } else {
            let count = (first & 0x7f) as usize;
            if !(1..=size_of::<usize>()).contains(&count) {
                return None;
            }
            self.0
                .split_off(..count)?
                .iter()
                .fold(0usize, |n, &b| n << 8 | b as usize)
        };
        (len <= self.0.len()).then_some(len)
    }

    fn bytes(&mut self) -> Option<&'a [u8]> {
        let len = self.header()?;
        self.0.split_off(..len)
    }

    fn integer(&mut self) -> Option<i32> {
        let bytes = self.bytes()?;
        if bytes.len() > size_of::<i32>() {
            return None;
        }
        let sign = if bytes.first().is_some_and(|b| b & 0x80 != 0) {
            -1
        } else {
            0
        };
        Some(bytes.iter().fold(sign, |n, &b| n << 8 | i32::from(b)))
    }
}

pub(super) struct VlvResponse<'a> {
    pub target: i32,
    pub count: i32,
    pub errcode: i32,
    pub context: Option<&'a [u8]>,
}

pub(super) fn vlv_response(bytes: &[u8]) -> Option<VlvResponse<'_>> {
    let mut r = Reader(bytes);
    r.header()?;
    Some(VlvResponse {
        target: r.integer()?,
        count: r.integer()?,
        errcode: r.integer()?,
        // The optional identifier is read only if a full octet string follows.
        context: if r.0.first() == Some(&0x04) {
            r.bytes()
        } else {
            None
        },
    })
}

pub(super) struct Attributes<'a>(Reader<'a>);

pub(super) fn read_entry(bytes: &[u8]) -> Option<(&[u8], Attributes<'_>)> {
    let mut r = Reader(bytes);
    r.header()?;
    let dn = r.bytes()?;
    r.header()?;
    Some((dn, Attributes(r)))
}

impl<'a> Attributes<'a> {
    // A malformed or empty SET stops PHP's [W] scan. Preserve the complete
    // attributes already returned, and never publish a partial set of values.
    pub(super) fn next_attribute(&mut self) -> Option<(&'a [u8], Vec<&'a [u8]>)> {
        self.0.header()?;
        let name = self.0.bytes()?;
        let mut set = Reader(self.0.bytes()?);
        let mut values = Vec::new();
        while !set.0.is_empty() {
            values.push(set.bytes()?);
        }
        (!values.is_empty()).then_some((name, values))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lengths_and_truncation() {
        for n in [0, 1, 127, 128, 255, 256, 65535, 65536] {
            let bytes = vec![b'x'; n];
            let encoded = sequence(&bytes);
            assert_eq!(Reader(&encoded).bytes(), Some(bytes.as_slice()));
            assert!(Reader(&encoded[..encoded.len() - 1]).bytes().is_none());
        }
        assert_eq!(Reader(b"\x04\x82\0\x01a").bytes(), Some(&b"a"[..]));
        for malformed in [
            &b"\x30\x80"[..],
            b"\x1f\x80",
            b"\x04\x89",
            b"\x04\x88\xff\xff\xff\xff\xff\xff\xff\xff",
        ] {
            assert!(Reader(malformed).bytes().is_none());
        }
    }

    #[test]
    fn signed_integers_and_binary_context() {
        for n in [i32::MIN, -129, -128, -1, 0, 127, 128, 255, i32::MAX] {
            let mut bytes = Vec::new();
            integer(&mut bytes, n);
            assert_eq!(Reader(&bytes).integer(), Some(n));
        }
        let bytes = b"\x30\x0d\x02\x01\x01\x02\x01\x0a\x0a\x01\0\x04\x02\0X";
        let response = vlv_response(bytes).unwrap();
        assert_eq!(response.context, Some(&b"\0X"[..]));
        for n in 0..bytes.len() {
            assert!(vlv_response(&bytes[..n]).is_none());
        }
    }

    #[test]
    fn incomplete_attribute_after_binary_values() {
        let bytes = b"\x64\x18\x04\x00\x30\x14\x30\x0c\x04\x02cn\x31\x06\x04\x02a\x00\x04\x00\x30\x04\x04\x00\x31\x00";
        let (dn, mut attrs) = read_entry(bytes).unwrap();
        assert!(dn.is_empty());
        let (name, values) = attrs.next_attribute().unwrap();
        assert_eq!(name, b"cn");
        assert_eq!(values, [b"a\0".as_slice(), b""]);
        assert!(attrs.next_attribute().is_none());
    }
}
