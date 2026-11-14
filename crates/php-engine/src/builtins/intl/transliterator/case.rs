//! Root-locale case transliterators over ICU4X.

use icu_casemap::CaseMapper;
use icu_properties::{
    CodePointSetData,
    props::{CaseIgnorable, Cased},
};

use super::code_point_at;

#[derive(Clone, Copy)]
pub(super) enum Case {
    Upper,
    Lower,
}

impl Case {
    pub(super) fn apply(self, text: &mut Vec<u16>, start: usize, end: usize) -> usize {
        let mapper = CaseMapper::new();
        let root = icu_locale_core::langid!("und");
        let ignorable = CodePointSetData::new::<CaseIgnorable>();
        let cased = CodePointSetData::new::<Cased>();
        let mut output = Vec::with_capacity(end - start);
        let mut cursor = start;
        let mut limit = end;
        while cursor < end {
            let point = if cursor != start && matches!(text[cursor], 0xdc00..=0xdfff) {
                let preceding = output.last().copied();
                if let Some(high @ 0xd800..=0xdbff) = preceding {
                    0x10000 + (u32::from(high - 0xd800) << 10) + u32::from(text[cursor] - 0xdc00)
                } else {
                    u32::from(text[cursor])
                }
            } else {
                code_point_at(text, cursor)
            };
            let begin = cursor;
            cursor += utf16_width(point);
            let Some(ch) = char::from_u32(point) else {
                output.push(text[begin]);
                continue;
            };
            // CaseMapTransliterator sees preceding replacements. Its context
            // ends at the requested UTF-16 limit, including when the next
            // code point straddles that limit.
            if matches!(self, Self::Lower) && ch == 'Σ' {
                let before = previous_non_ignorable(&output, |cp| ignorable.contains32(cp));
                let after = next_non_ignorable(text, cursor, end, |cp| ignorable.contains32(cp));
                let is_final = before.is_some_and(|cp| cased.contains32(cp))
                    && !after.is_some_and(|cp| cased.contains32(cp));
                output.push(if is_final { 'ς' as u16 } else { 'σ' as u16 });
                continue;
            }
            let mut buffer = [0; 4];
            let scalar: &str = ch.encode_utf8(&mut buffer);
            let mapped = match self {
                Self::Upper => mapper.uppercase_to_string(scalar, &root),
                Self::Lower => mapper.lowercase_to_string(scalar, &root),
            };
            if mapped == scalar {
                output.extend_from_slice(&text[begin..cursor.min(text.len())]);
            } else {
                limit = limit + mapped.encode_utf16().count() - (cursor - begin);
                output.extend(mapped.encode_utf16());
            }
        }

        // Only replacements change the logical limit. Reading an unchanged
        // supplementary code point can advance the cursor past it.
        text.splice(start..cursor.min(text.len()), output);
        limit
    }
}

fn utf16_width(point: u32) -> usize {
    if point > 0xffff { 2 } else { 1 }
}

fn previous_non_ignorable(text: &[u16], ignorable: impl Fn(u32) -> bool) -> Option<u32> {
    let mut cursor = text.len();
    while cursor > 0 {
        let point = code_point_at(text, cursor - 1);
        if !ignorable(point) {
            return Some(point);
        }
        cursor = cursor.saturating_sub(utf16_width(point));
    }
    None
}

fn next_non_ignorable(
    text: &[u16],
    mut cursor: usize,
    end: usize,
    ignorable: impl Fn(u32) -> bool,
) -> Option<u32> {
    while cursor < end {
        let point = code_point_at(text, cursor);
        if !ignorable(point) {
            return Some(point);
        }
        cursor += utf16_width(point);
    }
    None
}
