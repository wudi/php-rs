//! Registered Hiragana–Katakana transforms.

use icu_properties::{
    CodePointMapData,
    props::{GeneralCategory, Script},
};

use super::{Form, code_point_at, normalize_range};

#[derive(Clone, Copy)]
pub(super) enum Kana {
    HiraganaToKatakana,
    KatakanaToHiragana,
}

impl Kana {
    pub(super) fn parse(id: &str) -> Option<(String, Self)> {
        let id = id.strip_suffix('/').unwrap_or(id);
        let (source, target) = id.split_once('-')?;
        let (source, target) = (source.trim_ascii(), target.trim_ascii());
        let direction = if source.eq_ignore_ascii_case("Hiragana")
            && target.eq_ignore_ascii_case("Katakana")
        {
            Self::HiraganaToKatakana
        } else if source.eq_ignore_ascii_case("Katakana") && target.eq_ignore_ascii_case("Hiragana")
        {
            Self::KatakanaToHiragana
        } else {
            return None;
        };
        Some((format!("{source}-{target}"), direction))
    }

    pub(super) fn inverse(self) -> Self {
        match self {
            Self::HiraganaToKatakana => Self::KatakanaToHiragana,
            Self::KatakanaToHiragana => Self::HiraganaToKatakana,
        }
    }

    pub(super) fn apply(self, text: &mut Vec<u16>, start: usize, end: usize) -> usize {
        let scripts = CodePointMapData::<Script>::new();
        let categories = CodePointMapData::<GeneralCategory>::new();
        let in_filter = |point| match point {
            0x309b | 0x309c => false,
            0..=0x7e | 0x3001..=0x3002 | 0x3099..=0x309a | 0x30a1..=0x30fc | 0xff61..=0xff9f => {
                true
            }
            _ => {
                matches!(scripts.get32(point), Script::Hiragana | Script::Katakana)
                    || categories.get32(point) == GeneralCategory::NonspacingMark
            }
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

            // The compound filter applies to the original input. Its
            // normalization passes may produce characters outside that set.
            let run_end = run_end.min(text.len());
            let normalized_end = normalize_range(Form::Nfkc, text, cursor, run_end);
            let mapped_end = self.map_run(text, start, cursor, normalized_end);
            let composed_end = if cursor < mapped_end {
                normalize_range(Form::Nfc, text, cursor, mapped_end)
            } else {
                mapped_end
            };
            limit = (limit + composed_end).saturating_sub(run_end);
            cursor = composed_end;
        }
        limit
    }

    fn map_run(self, text: &mut Vec<u16>, context_start: usize, start: usize, end: usize) -> usize {
        let mut output = Vec::with_capacity(end.saturating_sub(start));
        let mut previous = if start > context_start {
            text.get(start - 1).copied()
        } else {
            None
        };
        let mut cursor = start;
        while cursor < end {
            let point = code_point_at(text, cursor);
            let unit = text[cursor];
            let mapped = match (self, point) {
                (Self::HiraganaToKatakana, 0x308f..=0x3092)
                    if cursor + 1 < end && text[cursor + 1] == 0x3099 =>
                {
                    cursor += 1;
                    unit - 0x308f + 0x30f7
                }
                (Self::HiraganaToKatakana, 0x3041..=0x3094 | 0x309d..=0x309e) => unit + 0x60,
                (Self::KatakanaToHiragana, 0x30f7..=0x30fa) => {
                    output.push(unit - 0x30f7 + 0x308f);
                    0x3099
                }
                (Self::KatakanaToHiragana, 0x30a1..=0x30f4 | 0x30fd..=0x30fe) => unit - 0x60,
                (Self::KatakanaToHiragana, 0x30f5) => 0x304b,
                (Self::KatakanaToHiragana, 0x30f6) => 0x3051,
                (Self::KatakanaToHiragana, 0x30fc) => previous.and_then(long_vowel).unwrap_or(unit),
                _ => {
                    let next = (cursor + width(point)).min(end);
                    output.extend_from_slice(&text[cursor..next]);
                    previous = output.last().copied();
                    cursor = next;
                    continue;
                }
            };
            previous = Some(mapped);
            output.push(mapped);
            cursor += 1;
        }
        text.splice(start..end, output.iter().copied());
        start + output.len()
    }
}

fn width(point: u32) -> usize {
    if point > 0xffff { 2 } else { 1 }
}

fn long_vowel(unit: u16) -> Option<u16> {
    const VOWELS: [(u16, &str); 5] = [
        (0x3042, "ぁあかがさざただなはばぱまゃやらゎわ"),
        (0x3044, "ぃいきぎしじちぢにひびぴみりゐ"),
        (0x3046, "ぅうくぐすずっつづぬふぶぷむゅゆるゔ"),
        (0x3048, "ぇえけげせぜてでねへべぺめれゑ"),
        (0x304a, "ぉおこごそぞとどのほぼぽもょよろを"),
    ];
    let ch = char::from_u32(u32::from(unit))?;
    VOWELS
        .iter()
        .find_map(|&(vowel, kana)| kana.contains(ch).then_some(vowel))
}
