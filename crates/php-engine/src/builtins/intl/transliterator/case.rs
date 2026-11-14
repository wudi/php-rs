//! Case transliterators over ICU4X.

use icu_casemap::{
    CaseMapper,
    options::{LeadingAdjustment, TitlecaseOptions},
};
use icu_properties::{
    CodePointMapData, CodePointSetData,
    props::{
        CanonicalCombiningClass as Ccc, CaseIgnorable, Cased, Lowercase, Script, SoftDotted,
        WordBreak,
    },
};

use super::{Form, code_point_at, normalize_range};

#[derive(Clone, Copy)]
pub(super) enum Case {
    Upper,
    Lower,
    Title,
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
        let mut title_next = true;
        let mut title_options = TitlecaseOptions::default();
        title_options.leading_adjustment = Some(LeadingAdjustment::None);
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
            let mapping = if matches!(self, Self::Title) {
                // ICU's case-type value also sets a bit for case-ignorable
                // characters. A nonzero value keeps the run in lower mode.
                let mapping = if title_next { Self::Title } else { Self::Lower };
                title_next = !cased.contains32(point) && !ignorable.contains32(point);
                mapping
            } else {
                self
            };
            let Some(ch) = char::from_u32(point) else {
                output.push(text[begin]);
                continue;
            };
            // CaseMapTransliterator sees preceding replacements. Its context
            // ends at the requested UTF-16 limit, including when the next
            // code point straddles that limit.
            if matches!(mapping, Self::Lower) && ch == 'Σ' {
                let prefix = start.checked_sub(1).map(|index| text[index]);
                let before = previous_non_ignorable_with_prefix(&output, prefix, |cp| {
                    ignorable.contains32(cp)
                });
                let after = next_non_ignorable(text, cursor, end, |cp| ignorable.contains32(cp));
                let is_final = before.is_some_and(|cp| cased.contains32(cp))
                    && !after.is_some_and(|cp| cased.contains32(cp));
                output.push(if is_final { 'ς' as u16 } else { 'σ' as u16 });
                continue;
            }
            let mut buffer = [0; 4];
            let scalar: &str = ch.encode_utf8(&mut buffer);
            let mapped = match mapping {
                Self::Upper => mapper.uppercase_to_string(scalar, &root),
                Self::Lower => mapper.lowercase_to_string(scalar, &root),
                Self::Title => mapper.titlecase_segment_with_only_case_data_to_string(
                    scalar,
                    &root,
                    title_options,
                ),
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
    previous_non_ignorable_with_prefix(text, None, ignorable)
}

fn previous_non_ignorable_with_prefix(
    text: &[u16],
    prefix: Option<u16>,
    ignorable: impl Fn(u32) -> bool,
) -> Option<u32> {
    let mut cursor = text.len();
    while cursor > 0 {
        // ICU can decode a pair across the context start boundary.
        let point = match (cursor, prefix) {
            (1, Some(lead)) => code_point_at(&[lead, text[0]], 1),
            _ => code_point_at(text, cursor - 1),
        };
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

#[derive(Clone, Copy)]
pub(super) enum LocaleCase {
    Turkic(Case),
    Lithuanian(Case),
    Greek(Case),
    DutchTitle,
}

impl LocaleCase {
    pub(super) fn parse(id: &str) -> Option<Self> {
        match id {
            "TR-UPPER" | "AZ-UPPER" => Some(Self::Turkic(Case::Upper)),
            "TR-LOWER" | "AZ-LOWER" => Some(Self::Turkic(Case::Lower)),
            "TR-TITLE" | "AZ-TITLE" => Some(Self::Turkic(Case::Title)),
            "LT-UPPER" => Some(Self::Lithuanian(Case::Upper)),
            "LT-LOWER" => Some(Self::Lithuanian(Case::Lower)),
            "LT-TITLE" => Some(Self::Lithuanian(Case::Title)),
            "EL-UPPER" => Some(Self::Greek(Case::Upper)),
            "EL-LOWER" => Some(Self::Greek(Case::Lower)),
            "EL-TITLE" => Some(Self::Greek(Case::Title)),
            "NL-TITLE" => Some(Self::DutchTitle),
            _ => None,
        }
    }

    pub(super) fn apply(self, text: &mut Vec<u16>, start: usize, mut end: usize) -> Option<usize> {
        if matches!(self, Self::DutchTitle) {
            end = Case::Title.apply(text, start, end);
            dutch_ij(text, start, end);
            return Some(end);
        }
        // The registered ICU IDs are compound transforms. Lithuanian
        // applies its tailoring to NFD, then recomposes after root casing.
        let normalize = !matches!(self, Self::Turkic(_));
        let compose_before_casing = matches!(self, Self::Greek(Case::Upper));
        if normalize {
            end = normalize_range(Form::Nfd, text, start, end);
        }
        let case = match self {
            Self::Turkic(case) | Self::Lithuanian(case) | Self::Greek(case) => case,
            Self::DutchTitle => unreachable!(),
        };
        if start < end {
            end = if matches!(case, Case::Title) {
                // ICU's rule matcher uses both code-unit and code-point
                // positions when a rule pass begins inside a surrogate pair.
                if matches!(text.get(start), Some(0xdc00..=0xdfff))
                    && start > 0
                    && matches!(text[start - 1], 0xd800..=0xdbff)
                {
                    return None;
                }
                self.tailor_title(text, start, end)
            } else {
                self.tailor(text, start, end)
            };
        }
        if compose_before_casing && start < end {
            end = normalize_range(Form::Nfc, text, start, end);
        }
        if start < end && !matches!(case, Case::Title) {
            end = case.apply(text, start, end);
        }
        if normalize && !compose_before_casing && start < end {
            end = normalize_range(Form::Nfc, text, start, end);
        }
        Some(end)
    }

    fn tailor_title(self, text: &mut Vec<u16>, start: usize, end: usize) -> usize {
        let mapper = CaseMapper::new();
        let root = icu_locale_core::langid!("und");
        let cased = CodePointSetData::new::<Cased>();
        let ignorable = CodePointSetData::new::<CaseIgnorable>();
        let lowercase = CodePointSetData::new::<Lowercase>();
        let combining_class = CodePointMapData::<Ccc>::new();
        let soft_dotted = CodePointSetData::new::<SoftDotted>();
        let intervening_mark =
            |cp| !matches!(combining_class.get32(cp), Ccc::NotReordered | Ccc::Above);
        let is_ignorable = |cp| ignorable.contains32(cp);
        let mut title_options = TitlecaseOptions::default();
        title_options.leading_adjustment = Some(LeadingAdjustment::None);
        let mut output = Vec::with_capacity(end - start);
        let mut cursor = start;
        let mut limit = end;
        while cursor < end {
            let begin = cursor;
            let point = code_point_at(text, cursor);
            cursor += utf16_width(point);
            let Some(ch) = char::from_u32(point) else {
                output.push(text[begin]);
                continue;
            };
            let lower = previous_non_ignorable(&output, is_ignorable)
                .is_some_and(|cp| cased.contains32(cp));
            let mut buffer = [0; 4];
            let scalar: &str = ch.encode_utf8(&mut buffer);
            let mapped = if lower {
                match (self, ch) {
                    (Self::Turkic(_), 'İ') => "i".into(),
                    (Self::Turkic(_), 'I') => "ı".into(),
                    (Self::Lithuanian(_), 'I' | 'J') => {
                        let mark = skip_marks(text, cursor, end, intervening_mark);
                        if mark < end
                            && combining_class.get32(code_point_at(text, mark)) == Ccc::Above
                        {
                            if ch == 'I' && cursor < mark && text[cursor] == 0x328 {
                                cursor += 1;
                                "i\u{328}\u{307}".into()
                            } else if ch == 'I' {
                                "i\u{307}".into()
                            } else {
                                "j\u{307}".into()
                            }
                        } else {
                            mapper.lowercase_to_string(scalar, &root)
                        }
                    }
                    (Self::Greek(_), 'Σ') => {
                        let after = next_non_ignorable(text, cursor, end, is_ignorable);
                        if after.is_some_and(|cp| cased.contains32(cp)) {
                            "σ".into()
                        } else {
                            "ς".into()
                        }
                    }
                    _ => mapper.lowercase_to_string(scalar, &root),
                }
            } else {
                match (self, ch) {
                    (Self::Turkic(_), 'i') => "İ".into(),
                    (Self::Lithuanian(_), '\u{307}')
                        if previous_non_ignorable(&output, intervening_mark)
                            .is_some_and(|cp| soft_dotted.contains32(cp)) =>
                    {
                        "".into()
                    }
                    (Self::Greek(_), _) if lowercase.contains32(point) => mapper
                        .titlecase_segment_with_only_case_data_to_string(
                            scalar,
                            &root,
                            title_options,
                        ),
                    _ if lowercase.contains32(point) => mapper.uppercase_to_string(scalar, &root),
                    _ => scalar.into(),
                }
            };
            if mapped == scalar {
                output.extend_from_slice(&text[begin..cursor.min(text.len())]);
            } else {
                limit = limit + mapped.encode_utf16().count() - (cursor - begin);
                output.extend(mapped.encode_utf16());
            }
        }
        text.splice(start..cursor.min(text.len()), output);
        limit
    }

    fn tailor(self, text: &mut Vec<u16>, start: usize, end: usize) -> usize {
        let combining_class = CodePointMapData::<Ccc>::new();
        let soft_dotted = CodePointSetData::new::<SoftDotted>();
        let scripts = CodePointMapData::<Script>::new();
        let ignorable = CodePointSetData::new::<CaseIgnorable>();
        let cased = CodePointSetData::new::<Cased>();
        let intervening_mark =
            |point| !matches!(combining_class.get32(point), Ccc::NotReordered | Ccc::Above);
        let mut output = Vec::with_capacity(end - start);
        let mut cursor = start;
        while cursor < end {
            let begin = cursor;
            let point = code_point_at(text, cursor);
            cursor += utf16_width(point);
            match (self, point) {
                (Self::Turkic(Case::Upper), 0x69) => output.push(0x130),
                (Self::Turkic(Case::Lower), 0x130) => output.push(0x69),
                (Self::Turkic(Case::Lower), 0x49) => {
                    let mark = skip_marks(text, cursor, end, intervening_mark);
                    if mark < end && text[mark] == 0x307 {
                        output.push(0x69);
                        output.extend_from_slice(&text[cursor..mark]);
                        cursor = mark + 1;
                    } else {
                        output.push(0x131);
                    }
                }
                (Self::Lithuanian(Case::Lower), 0x49 | 0x4a) => {
                    let mark = skip_marks(text, cursor, end, intervening_mark);
                    if mark < end && combining_class.get32(code_point_at(text, mark)) == Ccc::Above
                    {
                        output.push(point as u16 + 0x20);
                        // The I-with-ogonek rule keeps the ogonek before the
                        // inserted dot so that NFC can recompose the letter.
                        if point == 0x49 && cursor < mark && text[cursor] == 0x328 {
                            output.push(text[cursor]);
                            cursor += 1;
                        }
                        output.push(0x307);
                    } else {
                        output.push(point as u16);
                    }
                }
                (Self::Lithuanian(Case::Upper), 0x307)
                    if previous_non_ignorable(&output, intervening_mark)
                        .is_some_and(|point| soft_dotted.contains32(point)) => {}
                (
                    Self::Greek(Case::Upper),
                    0x300 | 0x301 | 0x304 | 0x306 | 0x308 | 0x313 | 0x314 | 0x342 | 0x345,
                ) if previous_non_ignorable(&output, |cp| {
                    let ccc = combining_class.get32(cp);
                    let blocker = if point == 0x345 {
                        Ccc::IotaSubscript
                    } else {
                        Ccc::Above
                    };
                    ccc != Ccc::NotReordered && ccc != blocker
                })
                .is_some_and(|cp| scripts.get32(cp) == Script::Greek) => {}
                (Self::Greek(Case::Lower), 0x3a3) => {
                    let after =
                        next_non_ignorable(text, cursor, end, |cp| ignorable.contains32(cp));
                    let before = previous_non_ignorable(&output, |cp| ignorable.contains32(cp));
                    if after.is_some_and(|cp| cased.contains32(cp)) {
                        output.push(0x3c3);
                    } else if before.is_some_and(|cp| cased.contains32(cp)) {
                        output.push(0x3c2);
                    } else {
                        output.push(0x3a3);
                    }
                }
                _ => output.extend_from_slice(&text[begin..cursor.min(text.len())]),
            }
        }
        let copied_end = cursor.min(text.len());
        let limit = start + output.len() - (copied_end - end);
        text.splice(start..copied_end, output);
        limit
    }
}

fn dutch_ij(text: &mut [u16], start: usize, end: usize) {
    let word_break = CodePointMapData::<WordBreak>::new();
    let mut cursor = start;
    while cursor < end {
        let point = code_point_at(text, cursor);
        if point == u32::from(b'I') && cursor + 1 < end && text[cursor + 1] == u16::from(b'j') {
            let mut prior = cursor;
            if prior > start {
                let point = code_point_at(text, prior - 1);
                if matches!(
                    word_break.get32(point),
                    WordBreak::MidLetter | WordBreak::MidNumLet
                ) {
                    prior = prior.saturating_sub(utf16_width(point));
                }
            }
            while prior > start {
                let point = code_point_at(text, prior - 1);
                if word_break.get32(point) != WordBreak::Extend {
                    break;
                }
                prior = prior.saturating_sub(utf16_width(point));
            }
            // The rule's inverted set matches the start of the range.
            if prior <= start
                || word_break.get32(code_point_at(text, prior - 1)) != WordBreak::ALetter
            {
                text[cursor + 1] = u16::from(b'J');
                cursor += 2;
                continue;
            }
        }
        cursor += utf16_width(point);
    }
}

fn skip_marks(text: &[u16], mut cursor: usize, end: usize, matches: impl Fn(u32) -> bool) -> usize {
    while cursor < end {
        let point = code_point_at(text, cursor);
        if !matches(point) {
            break;
        }
        cursor += utf16_width(point);
    }
    cursor
}
