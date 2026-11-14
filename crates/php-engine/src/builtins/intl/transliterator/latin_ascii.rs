//! Registered Latin-ASCII transform and its identity inverse.

use icu_properties::{
    CodePointMapData,
    props::{GeneralCategory, Script},
};

use super::{Form, code_point_at, latin_ascii_tables::LATIN_ASCII, normalize_range};

#[derive(Clone, Copy)]
pub(super) enum LatinAscii {
    Forward,
    Reverse,
}

impl LatinAscii {
    pub(super) fn parse(id: &str) -> Option<(String, Self)> {
        let id = id.strip_suffix('/').unwrap_or(id);
        let (source, target) = id.split_once('-')?;
        let (source, target) = (source.trim_ascii(), target.trim_ascii());
        let operation =
            if source.eq_ignore_ascii_case("Latin") && target.eq_ignore_ascii_case("ASCII") {
                Self::Forward
            } else if source.eq_ignore_ascii_case("ASCII") && target.eq_ignore_ascii_case("Latin") {
                Self::Reverse
            } else {
                return None;
            };
        Some((format!("{source}-{target}"), operation))
    }

    pub(super) fn inverse(self) -> Self {
        match self {
            Self::Forward => Self::Reverse,
            Self::Reverse => Self::Forward,
        }
    }

    pub(super) fn apply(self, text: &mut Vec<u16>, start: usize, end: usize) -> usize {
        if matches!(self, Self::Reverse) {
            return end;
        }
        let scripts = CodePointMapData::<Script>::new();
        let categories = CodePointMapData::<GeneralCategory>::new();
        let in_filter = |point| {
            point == 0x3007
                || matches!(
                    scripts.get32(point),
                    Script::Latin | Script::Common | Script::Inherited
                )
        };
        let mut cursor = start;
        let mut limit = end;
        while cursor < limit {
            let point = code_point_at(text, cursor);
            if !in_filter(point) {
                cursor += width(point);
                continue;
            }
            let mut run_end = cursor + width(point);
            while run_end < limit {
                let point = code_point_at(text, run_end);
                if !in_filter(point) {
                    break;
                }
                run_end += width(point);
            }
            let run_end = run_end.min(text.len());
            let mut normalized_end = normalize_range(Form::Nfd, text, cursor, run_end);
            let mut without_marks = Vec::with_capacity(normalized_end.saturating_sub(cursor));
            let mut offset = cursor;
            let mut removed = 0;
            while offset < normalized_end {
                let point = code_point_at(text, offset);
                let preceded_by_base = offset > start && {
                    let prior = code_point_at(text, offset - 1);
                    scripts.get32(prior) == Script::Latin || (0x30..=0x39).contains(&prior)
                };
                if preceded_by_base && categories.get32(point) == GeneralCategory::NonspacingMark {
                    let first_mark = offset;
                    while offset < normalized_end {
                        let mark = code_point_at(text, offset);
                        if categories.get32(mark) != GeneralCategory::NonspacingMark {
                            break;
                        }
                        offset += width(mark);
                    }
                    removed += offset - first_mark;
                } else {
                    let next = (offset + width(point)).min(normalized_end);
                    without_marks.extend_from_slice(&text[offset..next]);
                    offset = next;
                }
            }
            if removed != 0 {
                text.splice(cursor..offset.min(text.len()), without_marks);
                normalized_end -= removed;
            }
            if cursor < normalized_end {
                normalized_end = normalize_range(Form::Nfc, text, cursor, normalized_end);
            }

            let mut output = Vec::with_capacity(normalized_end.saturating_sub(cursor));
            let mut offset = cursor;
            while offset < normalized_end {
                let point = code_point_at(text, offset);
                let next = (offset + width(point)).min(normalized_end);
                if let Ok(index) = LATIN_ASCII.binary_search_by_key(&point, |&(key, _)| key) {
                    output.extend(LATIN_ASCII[index].1.bytes().map(u16::from));
                } else {
                    output.extend_from_slice(&text[offset..next]);
                }
                offset = next;
            }
            if cursor < normalized_end {
                let mapped_end = cursor + output.len();
                text.splice(cursor..normalized_end, output);
                normalized_end = mapped_end;
            }
            limit = (limit + normalized_end).saturating_sub(run_end);
            cursor = normalized_end;
        }
        limit
    }
}

fn width(point: u32) -> usize {
    if point > 0xffff { 2 } else { 1 }
}
