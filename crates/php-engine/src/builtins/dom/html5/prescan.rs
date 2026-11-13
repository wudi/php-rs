//! Byte-level HTML encoding prescan. PHP inspects at most 1024 bytes.

use encoding_rs::Encoding;

fn space(byte: u8) -> bool {
    matches!(byte, b'\t' | b'\n' | 0x0c | b'\r' | b' ')
}

fn trim_start(mut bytes: &[u8], skip: impl Fn(u8) -> bool) -> &[u8] {
    while bytes.first().is_some_and(|&byte| skip(byte)) {
        bytes = &bytes[1..];
    }
    bytes
}

fn find_ascii(bytes: &[u8], needle: &[u8]) -> Option<usize> {
    bytes
        .windows(needle.len())
        .position(|part| part.eq_ignore_ascii_case(needle))
}

fn content_label(mut value: &[u8]) -> Option<&[u8]> {
    while let Some(index) = find_ascii(value, b"charset") {
        value = trim_start(&value[index + 7..], space);
        let Some(rest) = value.strip_prefix(b"=") else {
            continue;
        };
        value = trim_start(rest, space);
        return match *value.first()? {
            quote @ (b'\'' | b'"') => {
                let end = value[1..].iter().position(|&byte| byte == quote)?;
                Some(&value[1..end + 1])
            }
            _ => {
                let label = value.split(|&byte| space(byte) || byte == b';').next()?;
                (!label.contains(&b'\'') && !label.contains(&b'"')).then_some(label)
            }
        };
    }
    None
}

fn attribute<'a>(input: &mut &'a [u8]) -> Option<(&'a [u8], Option<&'a [u8]>)> {
    let bytes = trim_start(input, |b| space(b) || b == b'/');
    if bytes.is_empty() || bytes[0] == b'>' {
        *input = bytes.get(1..).unwrap_or_default();
        return None;
    }
    let end = bytes
        .iter()
        .position(|&b| space(b) || matches!(b, b'=' | b'/' | b'>'))
        .unwrap_or(bytes.len());
    let name = &bytes[..end];
    let bytes = trim_start(&bytes[end..], space);
    let Some(bytes) = bytes.strip_prefix(b"=") else {
        *input = bytes;
        return Some((name, None));
    };
    let bytes = trim_start(bytes, space);
    let value = match bytes.first().copied() {
        Some(quote @ (b'\'' | b'"')) => {
            if let Some(end) = bytes[1..].iter().position(|&b| b == quote) {
                *input = &bytes[end + 2..];
                Some(&bytes[1..end + 1])
            } else {
                *input = &[];
                None
            }
        }
        Some(b'>') | None => {
            *input = bytes;
            None
        }
        Some(_) => {
            let end = bytes.iter().position(|&b| space(b) || b == b'>');
            *input = end.map_or(&[], |end| &bytes[end..]);
            end.map(|end| &bytes[..end])
        }
    };
    Some((name, value))
}

pub(super) fn encoding(bytes: &[u8]) -> Option<&'static Encoding> {
    let mut input = &bytes[..bytes.len().min(1024)];
    while let Some(start) = input.iter().position(|&b| b == b'<') {
        input = &input[start + 1..];
        if let Some(comment) = input.strip_prefix(b"!--") {
            let end = comment.windows(3).position(|window| window == b"-->")?;
            input = &comment[end + 3..];
            continue;
        }
        let tag = input.strip_prefix(b"/").unwrap_or(input);
        if !tag.first().is_some_and(u8::is_ascii_alphabetic) {
            if matches!(input.first(), Some(b'!' | b'?' | b'/')) {
                let end = input.iter().position(|&b| b == b'>')?;
                input = &input[end + 1..];
            }
            continue;
        }
        let meta = input
            .get(..4)
            .is_some_and(|s| s.eq_ignore_ascii_case(b"meta"))
            && input.get(4).is_some_and(|&b| space(b) || b == b'/');
        let end = tag
            .iter()
            .position(|&b| space(b) || b == b'>' || (meta && b == b'/'))?;
        input = &tag[end..];
        let mut seen: Vec<&[u8]> = Vec::new();
        let mut label = None;
        let mut declarations = 0;
        let mut needs_pragma = false;
        let mut has_pragma = false;
        let mut has_content = false;
        while let Some((name, value)) = attribute(&mut input) {
            if !meta || name.len() < 7 || seen.iter().any(|item| item.eq_ignore_ascii_case(name)) {
                continue;
            }
            seen.push(name);
            let Some(value) = value else { continue };
            if name.len() == 10 {
                has_pragma |= name.eq_ignore_ascii_case(b"http-equiv")
                    && value.eq_ignore_ascii_case(b"content-type");
            } else if name[..7].eq_ignore_ascii_case(b"content") && !has_content {
                if let Some(content) = content_label(value) {
                    label.get_or_insert(content);
                    declarations += 1;
                    needs_pragma = true;
                    has_content = true;
                }
            } else if name[..7].eq_ignore_ascii_case(b"charset") {
                label.get_or_insert(value);
                declarations += 1;
                needs_pragma = false;
            }
        }
        if let Some(label) = label
            && (!needs_pragma || has_pragma || declarations > 1)
        {
            return Encoding::for_label(label);
        }
    }
    None
}
