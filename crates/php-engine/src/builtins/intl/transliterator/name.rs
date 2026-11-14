//! Unicode character name escape transliterators.

use super::code_point_at;
use crate::builtins::intl::uchar::{character_name, codepoint_from_name};

const EXTENDED_NAME: i32 = 2;
// ICU 79.1's maximum name length and character repertoire (including the
// lowercase letters used by synthetic names such as <control-0000>).
const MAX_NAME_LENGTH: usize = 88;
const LEGAL: &[u8] = b"-0123456789<>ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghiklmnoprstuvwy";

pub(super) fn parse_id(id: &str) -> Option<(String, bool)> {
    let id = id.strip_suffix('/').unwrap_or(id);
    let (source, target) = id.split_once('-').unwrap_or(("", id));
    let (source, target) = (source.trim_ascii(), target.trim_ascii());
    let encode = target.eq_ignore_ascii_case("name")
        && (source.is_empty() || source.eq_ignore_ascii_case("any"));
    if !encode && !(source.eq_ignore_ascii_case("name") && target.eq_ignore_ascii_case("any")) {
        return None;
    }
    let id = if source.is_empty() {
        target.to_owned()
    } else {
        format!("{source}-{target}")
    };
    Some((id, encode))
}

pub(super) fn encode(text: &mut Vec<u16>, start: usize, end: usize) -> usize {
    let mut output = Vec::new();
    let mut cursor = start;
    while cursor < end {
        // Any previously replaced code point now ends in an ASCII brace.
        let point = if cursor != start && matches!(text[cursor], 0xdc00..=0xdfff) {
            u32::from(text[cursor])
        } else {
            code_point_at(text, cursor)
        };
        cursor += width(point);
        output.extend([u16::from(b'\\'), u16::from(b'N'), u16::from(b'{')]);
        output.extend(character_name(point, EXTENDED_NAME).encode_utf16());
        output.push(u16::from(b'}'));
    }
    let limit = start + output.len() - (cursor - end);
    text.splice(start..cursor.min(text.len()), output);
    limit
}

pub(super) fn decode(text: &mut Vec<u16>, start: usize, end: usize) -> usize {
    let mut output = Vec::with_capacity(end - start);
    let mut cursor = start;
    let mut copied = start;
    let mut name = Vec::with_capacity(MAX_NAME_LENGTH + 1);
    while cursor < end {
        let point = if cursor == copied
            && let Some(&preceding) = output.last()
            && matches!(text[cursor], 0xdc00..=0xdfff)
        {
            code_point_at(&[preceding, text[cursor]], 1)
        } else {
            code_point_at(text, cursor)
        };
        let Some(body) = open_delimiter(text, cursor, end).filter(|&body| body < end) else {
            cursor += width(point);
            continue;
        };
        let open = cursor;
        cursor = body;
        name.clear();
        while cursor < end {
            let point = code_point_at(text, cursor);
            if point == u32::from(b'}') {
                if name.last() == Some(&b' ') {
                    name.pop();
                }
                if let Some(cp) = codepoint_from_name(&name, EXTENDED_NAME) {
                    output.extend_from_slice(&text[copied..open]);
                    if let Some(ch) = char::from_u32(cp) {
                        output.extend_from_slice(ch.encode_utf16(&mut [0; 2]));
                    } else {
                        output.push(cp as u16);
                    }
                    cursor += 1;
                    copied = cursor;
                }
                break;
            }
            if is_pattern_space(point) {
                if !name.is_empty() && name.last() != Some(&b' ') {
                    name.push(b' ');
                }
                cursor += 1;
                if name.len() > MAX_NAME_LENGTH + 1 {
                    break;
                }
            } else if point <= 0x7f && LEGAL.contains(&(point as u8)) {
                name.push(point as u8);
                cursor += 1;
                if name.len() > MAX_NAME_LENGTH {
                    break;
                }
            } else {
                // ICU backs up one unit before its normal cursor increment.
                // An invalid supplementary character therefore resumes at
                // its second unit, whereas an ASCII backslash is reconsidered.
                cursor += width(point) - 1;
                break;
            }
        }
    }
    output.extend_from_slice(&text[copied..end]);
    let limit = start + output.len();
    text.splice(start..end, output);
    limit
}

fn open_delimiter(text: &[u16], start: usize, end: usize) -> Option<usize> {
    let tail = text[start..end].strip_prefix(&[u16::from(b'\\'), u16::from(b'N')])?;
    let tail = skip_pattern_space(tail);
    let tail = skip_pattern_space(tail.strip_prefix(&[u16::from(b'{')])?);
    Some(end - tail.len())
}

fn skip_pattern_space(text: &[u16]) -> &[u16] {
    let count = text
        .iter()
        .take_while(|&&unit| is_pattern_space(u32::from(unit)))
        .count();
    &text[count..]
}

fn is_pattern_space(point: u32) -> bool {
    matches!(point, 0x09..=0x0d | 0x20 | 0x85 | 0x200e..=0x200f | 0x2028..=0x2029)
}

fn width(point: u32) -> usize {
    if point > 0xffff { 2 } else { 1 }
}
