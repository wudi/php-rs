//! Built-in accent and publishing substitutions from ICU's CLDR rules.

use icu_properties::{CodePointMapData, props::GeneralCategory};

use super::{Form, code_point_at, normalize_range};

#[derive(Clone, Copy)]
pub(super) enum Keyboard {
    Accents { encode: bool },
    Publishing { encode: bool },
}

impl Keyboard {
    pub(super) fn parse(id: &str) -> Option<(String, Self)> {
        let id = id.strip_suffix('/').unwrap_or(id);
        let (source, target) = id.split_once('-').unwrap_or(("", id));
        let (source, target) = (source.trim_ascii(), target.trim_ascii());
        let (kind, encode) = if source.is_empty() || source.eq_ignore_ascii_case("Any") {
            (target, true)
        } else if target.eq_ignore_ascii_case("Any") {
            (source, false)
        } else {
            return None;
        };
        let keyboard = match kind.to_ascii_uppercase().as_str() {
            "ACCENTS" => Self::Accents { encode },
            "PUBLISHING" => Self::Publishing { encode },
            _ => return None,
        };
        let id = if source.is_empty() {
            target.to_owned()
        } else {
            format!("{source}-{target}")
        };
        Some((id, keyboard))
    }

    pub(super) fn inverse(self) -> Self {
        match self {
            Self::Accents { encode } => Self::Accents { encode: !encode },
            Self::Publishing { encode } => Self::Publishing { encode: !encode },
        }
    }

    pub(super) fn apply(self, text: &mut Vec<u16>, start: usize, mut end: usize) -> usize {
        let accents = matches!(self, Self::Accents { .. });
        if accents {
            end = normalize_range(Form::Nfd, text, start, end);
        }

        let categories = CodePointMapData::<GeneralCategory>::new();
        let mut output = Vec::with_capacity(end.saturating_sub(start));
        let mut cursor = start;
        while cursor < end {
            let point = code_point_at(text, cursor);
            let tail = &text[cursor..end];
            match self {
                Self::Accents { encode: true } if point == 0x2190 => {
                    if let Some((key, ch)) = ACCENTS.iter().find(|&&(key, _)| {
                        matches_key(&tail[1..], key) && tail.get(key.len() + 1) == Some(&0x2192)
                    }) {
                        output.push(*ch as u16);
                        cursor += key.len() + 2;
                        continue;
                    }
                }
                Self::Accents { encode: false } => {
                    if let Some((key, _)) = ACCENTS.iter().find(|&&(_, ch)| point == ch as u32) {
                        output.push(0x2190);
                        output.extend(key.bytes().map(u16::from));
                        output.push(0x2192);
                        cursor += 1;
                        continue;
                    }
                }
                Self::Publishing { encode: true } => {
                    match point {
                        0x22 | 0x27 => {
                            let opening = output.is_empty()
                                || matches!(
                                    categories.get32(code_point_at(&output, output.len() - 1)),
                                    GeneralCategory::SpaceSeparator
                                        | GeneralCategory::LineSeparator
                                        | GeneralCategory::ParagraphSeparator
                                        | GeneralCategory::OpenPunctuation
                                        | GeneralCategory::InitialPunctuation
                                );
                            output.push(match (point, opening) {
                                (0x22, true) => 0x201c,
                                (0x22, false) => 0x201d,
                                (_, true) => 0x2018,
                                (_, false) => 0x2019,
                            });
                            cursor += 1;
                            continue;
                        }
                        0x20 if output.last() == Some(&0x20) => {
                            cursor += 1;
                            continue;
                        }
                        _ => {}
                    }
                    if let Some((key, ch)) =
                        PUBLISHING.iter().find(|&&(key, _)| matches_key(tail, key))
                    {
                        output.push(*ch as u16);
                        cursor += key.len();
                        continue;
                    }
                    // Fraction keys have a non-ASCII-digit context on both
                    // sides. The inverted set also matches the range boundary.
                    let is_digit = |unit: &u16| (0x30..=0x39).contains(unit);
                    if !output.last().is_some_and(is_digit)
                        && !tail.get(3).is_some_and(is_digit)
                        && let Some((key, ch)) =
                            FRACTIONS.iter().find(|&&(key, _)| matches_key(tail, key))
                    {
                        output.push(*ch as u16);
                        cursor += key.len();
                        continue;
                    }
                }
                Self::Publishing { encode: false } => {
                    let key = match point {
                        0x201c | 0x201d => Some("\""),
                        0x2018 | 0x2019 => Some("'"),
                        _ => PUBLISHING
                            .iter()
                            .skip(2)
                            .chain(FRACTIONS)
                            .find(|&&(_, ch)| point == ch as u32)
                            .map(|&(key, _)| key),
                    };
                    if let Some(key) = key {
                        output.extend(key.bytes().map(u16::from));
                        cursor += 1;
                        continue;
                    }
                }
                _ => {}
            }
            let next = (cursor + if point > 0xffff { 2 } else { 1 }).min(end);
            output.extend_from_slice(&text[cursor..next]);
            cursor = next;
        }
        if start < end {
            let limit = start + output.len();
            text.splice(start..end, output);
            end = limit;
        }
        if accents && start < end {
            end = normalize_range(Form::Nfc, text, start, end);
        }
        end
    }
}

fn matches_key(text: &[u16], key: &str) -> bool {
    text.len() >= key.len()
        && text
            .iter()
            .zip(key.bytes())
            .all(|(&unit, byte)| unit == u16::from(byte))
}

// https://github.com/unicode-org/icu/blob/release-79.1/icu4c/source/data/translit/Any_Accents.txt
const ACCENTS: &[(&str, char)] = &[
    ("`", '\u{300}'),
    ("'", '\u{301}'),
    ("^", '\u{302}'),
    ("~", '\u{303}'),
    ("-", '\u{304}'),
    ("\"", '\u{308}'),
    ("*", '\u{30a}'),
    (",", '\u{327}'),
    ("/", '\u{338}'),
    (".", '\u{323}'),
    ("AE", 'Æ'),
    ("ae", 'æ'),
    ("D", 'Ð'),
    ("d", 'ð'),
    ("O/", 'Ø'),
    ("o/", 'ø'),
    ("TH", 'Þ'),
    ("th", 'þ'),
    ("OE", 'Œ'),
    ("oe", 'œ'),
    ("ss", 'ß'),
    ("NG", 'Ŋ'),
    ("ng", 'ŋ'),
    ("T", 'Θ'),
    ("t", 'θ'),
    ("SH", 'Ʃ'),
    ("sh", 'ʃ'),
    ("ZH", 'Ʒ'),
    ("zh", 'ʒ'),
    ("U", 'Ʊ'),
    ("u", 'ʊ'),
    ("A", 'Ə'),
    ("a", 'ə'),
    ("O", 'Ɔ'),
    ("o", 'ɔ'),
    ("E", 'Ɛ'),
    ("e", 'ɛ'),
    ("?", 'ʔ'),
    ("i", 'ɪ'),
    ("v", 'ʌ'),
];

// https://github.com/unicode-org/icu/blob/release-79.1/icu4c/source/data/translit/Any_Publishing.txt
// Keep rule priority where keys share a prefix. For the reverse direction
// the first entry for a symbol is its canonical ASCII spelling.
const PUBLISHING: &[(&str, char)] = &[
    ("``", '“'),
    ("`", '‘'),
    ("<--->", '⟷'),
    ("<---", '⟵'),
    ("--->", '⟶'),
    ("<-->", '↔'),
    ("<--", '←'),
    ("-->", '→'),
    ("<-/->", '↮'),
    ("<-/-", '↚'),
    ("-/->", '↛'),
    ("<===>", '⟺'),
    ("<===", '⟸'),
    ("===>", '⟹'),
    ("<==>", '⇔'),
    ("<==", '⇐'),
    ("==>", '⇒'),
    ("!=", '≠'),
    ("<=", '≤'),
    (">=", '≥'),
    ("+-", '±'),
    ("-+", '∓'),
    ("~=", '≅'),
    ("--", '—'),
    ("...", '…'),
    ("(C)", '©'),
    ("(c)", '©'),
    ("(R)", '®'),
    ("(r)", '®'),
    ("(TM)", '™'),
    ("(tm)", '™'),
    ("c/o", '℅'),
];

const FRACTIONS: &[(&str, char)] = &[
    ("1/2", '½'),
    ("1/3", '⅓'),
    ("2/3", '⅔'),
    ("1/4", '¼'),
    ("3/4", '¾'),
    ("1/5", '⅕'),
    ("2/5", '⅖'),
    ("3/5", '⅗'),
    ("4/5", '⅘'),
    ("1/6", '⅙'),
    ("5/6", '⅚'),
    ("1/8", '⅛'),
    ("3/8", '⅜'),
    ("5/8", '⅝'),
    ("7/8", '⅞'),
];
