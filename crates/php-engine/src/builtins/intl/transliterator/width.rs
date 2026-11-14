//! Fullwidth/Halfwidth conversions from the ICU registry's reversible rules.

use std::sync::LazyLock;

use super::{code_point_at, width_tables::WIDTH_MAPPINGS};

#[derive(Clone, Copy)]
pub(super) enum Width {
    FullToHalf,
    HalfToFull,
}

impl Width {
    pub(super) fn parse(id: &str) -> Option<(String, Self)> {
        let id = id.strip_suffix('/').unwrap_or(id);
        let (source, target) = id.split_once('-')?;
        let (source, target) = (source.trim_ascii(), target.trim_ascii());
        let width = if source.eq_ignore_ascii_case("Fullwidth")
            && target.eq_ignore_ascii_case("Halfwidth")
        {
            Self::FullToHalf
        } else if source.eq_ignore_ascii_case("Halfwidth")
            && target.eq_ignore_ascii_case("Fullwidth")
        {
            Self::HalfToFull
        } else {
            return None;
        };
        Some((format!("{source}-{target}"), width))
    }

    pub(super) fn inverse(self) -> Self {
        match self {
            Self::FullToHalf => Self::HalfToFull,
            Self::HalfToFull => Self::FullToHalf,
        }
    }

    pub(super) fn apply(self, text: &mut Vec<u16>, start: usize, end: usize) -> usize {
        let mut output = Vec::with_capacity(end - start);
        let mut cursor = start;
        while cursor < end {
            let point = code_point_at(text, cursor);
            let mapped = u16::try_from(point).ok().and_then(|unit| match self {
                Self::FullToHalf => find_full(unit).map(|(first, second)| (first, second, 1)),
                Self::HalfToFull => {
                    let next = text
                        .get(cursor + 1)
                        .copied()
                        .filter(|&unit| unit != 0 && cursor + 1 < end);
                    next.and_then(|second| find_half(unit, second).map(|full| (full, 0, 2)))
                        .or_else(|| find_half(unit, 0).map(|full| (full, 0, 1)))
                }
            });
            if let Some((first, second, consumed)) = mapped {
                output.push(first);
                if second != 0 {
                    output.push(second);
                }
                cursor += consumed;
            } else {
                let next = (cursor + if point > 0xffff { 2 } else { 1 }).min(end);
                output.extend_from_slice(&text[cursor..next]);
                cursor = next;
            }
        }
        let limit = start + output.len();
        text.splice(start..end, output);
        limit
    }
}

fn find_full(unit: u16) -> Option<(u16, u16)> {
    let index = WIDTH_MAPPINGS
        .binary_search_by_key(&unit, |&(full, _, _)| full)
        .ok()?;
    let (_, first, second) = WIDTH_MAPPINGS[index];
    Some((first, second))
}

fn find_half(first: u16, second: u16) -> Option<u16> {
    static REVERSE: LazyLock<Vec<((u16, u16), u16)>> = LazyLock::new(|| {
        let mut mappings: Vec<_> = WIDTH_MAPPINGS
            .iter()
            .map(|&(full, first, second)| ((first, second), full))
            .collect();
        mappings.sort_unstable();
        mappings
    });
    let index = REVERSE
        .binary_search_by_key(&(first, second), |&(half, _)| half)
        .ok()?;
    Some(REVERSE[index].1)
}
