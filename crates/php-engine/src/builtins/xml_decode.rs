//! XML text decoding shared by image probing and optional XML providers.

use encoding_rs::{Encoding, UTF_8};

pub(in crate::builtins) fn decode_xml_source<'a>(
    source: &'a [u8],
    override_encoding: Option<&[u8]>,
    external: bool,
) -> Option<std::borrow::Cow<'a, str>> {
    use std::borrow::Cow;

    if let Some((codec, length)) = Encoding::for_bom(source) {
        if source.starts_with(b"\xff\xfe\0\0") {
            return None; // UTF-32LE shares the UTF-16LE BOM prefix.
        }
        let compatible = |label: &[u8]| {
            label.eq_ignore_ascii_case(codec.name().as_bytes())
                || (codec == UTF_8 && is_utf8(label))
                || (codec != UTF_8 && label.eq_ignore_ascii_case(b"UTF-16"))
        };
        if let Some(label) = override_encoding
            && !label.eq_ignore_ascii_case(codec.name().as_bytes())
        {
            return None;
        }
        let decoded =
            codec.decode_without_bom_handling_and_without_replacement(&source[length..])?;
        if override_encoding.is_none()
            && let Some((Some(label), _)) = xml_encoding_declaration(&decoded, external)?
            && !compatible(label)
        {
            return None;
        }
        return Some(decoded);
    }
    // The declaration uses ASCII syntax, even when the document body
    // cannot be interpreted as UTF-8. Parse just that prefix to get its label.
    let label = if let Some(label) = override_encoding {
        label
    } else if source.starts_with(b"<?xml") && source.get(5).is_some_and(u8::is_ascii_whitespace) {
        let end = source.windows(2).position(|bytes| bytes == b"?>")? + 2;
        let declaration = std::str::from_utf8(&source[..end]).ok()?;
        xml_encoding_declaration(declaration, external)?
            .and_then(|(label, _)| label)
            .unwrap_or(b"UTF-8")
    } else {
        b"UTF-8"
    };

    if is_utf8(label) {
        return std::str::from_utf8(source).ok().map(Cow::Borrowed);
    }
    if label.eq_ignore_ascii_case(b"US-ASCII") {
        return std::str::from_utf8(source)
            .ok()
            .filter(|text| text.is_ascii())
            .map(Cow::Borrowed);
    }
    if label.eq_ignore_ascii_case(b"ISO-8859-1") {
        // The WHATWG label maps to Windows-1252, while XML takes the
        // ISO-8859-1 byte values literally.
        return Some(Cow::Owned(source.iter().copied().map(char::from).collect()));
    }
    // libxml accepts the windows-125x family for WSDL/XML prolog labels
    // (bug29109 declares windows-1257 over an ASCII body).
    let codec = if label.eq_ignore_ascii_case(b"Windows-1251") {
        encoding_rs::WINDOWS_1251
    } else if label.eq_ignore_ascii_case(b"Windows-1252") {
        encoding_rs::WINDOWS_1252
    } else if label.eq_ignore_ascii_case(b"Windows-1257") {
        encoding_rs::WINDOWS_1257
    } else {
        return None;
    };
    let decoded = codec.decode_without_bom_handling_and_without_replacement(source)?;
    // encoding_rs maps undefined Windows bytes to C1 controls. libxml's
    // converter can instead reject those bytes and emit diagnostics.
    (!decoded.chars().any(|ch| matches!(ch, '\u{80}'..='\u{9f}'))).then_some(decoded)
}

fn is_utf8(label: &[u8]) -> bool {
    label.eq_ignore_ascii_case(b"UTF-8") || label.eq_ignore_ascii_case(b"UTF8")
}

type EncodingDeclaration<'a> = (Option<&'a [u8]>, usize);

fn xml_encoding_declaration(text: &str, external: bool) -> Option<Option<EncodingDeclaration<'_>>> {
    use xmlparser::{Token, Tokenizer};

    if !text.starts_with("<?xml") || !text.as_bytes().get(5).is_some_and(u8::is_ascii_whitespace) {
        return Some(None);
    }
    if external {
        let mut stream = xmlparser::Stream::from(text);
        stream.advance(5);
        stream.skip_spaces();
        if stream.starts_with(b"version") {
            stream.skip_string(b"version").ok()?;
            stream.consume_eq().ok()?;
            let quote = stream.consume_quote().ok()?;
            stream.skip_string(b"1.0").ok()?;
            stream.consume_byte(quote).ok()?;
            if !stream.starts_with_space() {
                return None;
            }
            stream.skip_spaces();
        }
        stream.skip_string(b"encoding").ok()?;
        stream.consume_eq().ok()?;
        let quote = stream.consume_quote().ok()?;
        let start = stream.pos();
        let end = start
            + text.as_bytes()[start..]
                .iter()
                .position(|&byte| byte == quote)?;
        let label = &text.as_bytes()[start..end];
        if !label.first().is_some_and(u8::is_ascii_alphabetic)
            || !label
                .iter()
                .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(byte))
        {
            return None;
        }
        stream.advance(end - start + 1);
        stream.skip_spaces();
        stream.skip_string(b"?>").ok()?;
        return Some(Some((Some(label), stream.pos())));
    }
    let Token::Declaration { encoding, span, .. } = Tokenizer::from(text).next()?.ok()? else {
        return None;
    };
    Some(Some((
        encoding.map(|label| label.as_str().as_bytes()),
        span.end(),
    )))
}
