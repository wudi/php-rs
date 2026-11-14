//! ICU-compatible hexadecimal and decimal escape transliterators.

use std::fmt::Write as _;

use super::code_point_at;
use crate::builtins::intl::uchar::decimal_digit;

#[derive(Clone, Copy)]
pub(super) struct Hex {
    style: Option<Style>,
    escape: bool,
}

#[derive(Clone, Copy)]
enum Style {
    Unicode,
    Java,
    C,
    Xml,
    Xml10,
    Perl,
}

impl Hex {
    pub(super) fn parse(id: &str) -> Option<(String, Self)> {
        let (base, variant) = id.split_once('/').unwrap_or((id, ""));
        let base = base.trim_ascii();
        let variant = variant.trim_ascii();
        let (source, target) = base.split_once('-').unwrap_or(("", base));
        let source = source.trim_ascii();
        let target = target.trim_ascii();
        let escape = target.eq_ignore_ascii_case("hex")
            && (source.eq_ignore_ascii_case("any") || source.is_empty());
        if !escape && !(source.eq_ignore_ascii_case("hex") && target.eq_ignore_ascii_case("any")) {
            return None;
        }
        let style = match variant.to_ascii_lowercase().as_str() {
            "" => None,
            "unicode" => Some(Style::Unicode),
            "java" => Some(Style::Java),
            "c" => Some(Style::C),
            "xml" => Some(Style::Xml),
            "xml10" => Some(Style::Xml10),
            "perl" => Some(Style::Perl),
            _ => return None,
        };
        let mut canonical = if source.is_empty() {
            target.to_owned()
        } else {
            format!("{source}-{target}")
        };
        if !variant.is_empty() {
            canonical.push('/');
            canonical.push_str(variant);
        }
        Some((canonical, Self { style, escape }))
    }

    pub(super) fn inverse(self, id: &str) -> (String, Self) {
        let (base, variant) = id.split_once('/').unwrap_or((id, ""));
        let (source, target) = base.split_once('-').unwrap_or(("Any", base));
        let mut id = format!("{target}-{source}");
        if !variant.is_empty() {
            id.push('/');
            id.push_str(variant);
        }
        (
            id,
            Self {
                escape: !self.escape,
                ..self
            },
        )
    }

    pub(super) fn apply(self, text: &mut Vec<u16>, start: usize, end: usize) -> usize {
        if self.escape {
            self.style.unwrap_or(Style::Java).encode(text, start, end)
        } else {
            decode(self.style, text, start, end)
        }
    }
}

#[derive(Clone, Copy)]
struct Syntax {
    prefix: &'static [u16],
    suffix: Option<u16>,
    radix: u32,
    min: usize,
    max: usize,
}

impl Style {
    fn syntax(self) -> &'static [Syntax] {
        match self {
            Self::Unicode => &[Syntax {
                prefix: &[85, 43],
                suffix: None,
                radix: 16,
                min: 4,
                max: 6,
            }],
            Self::Java => &[Syntax {
                prefix: &[92, 117],
                suffix: None,
                radix: 16,
                min: 4,
                max: 4,
            }],
            Self::C => &[
                Syntax {
                    prefix: &[92, 117],
                    suffix: None,
                    radix: 16,
                    min: 4,
                    max: 4,
                },
                Syntax {
                    prefix: &[92, 85],
                    suffix: None,
                    radix: 16,
                    min: 8,
                    max: 8,
                },
            ],
            Self::Xml => &[Syntax {
                prefix: &[38, 35, 120],
                suffix: Some(59),
                radix: 16,
                min: 1,
                max: 6,
            }],
            Self::Xml10 => &[Syntax {
                prefix: &[38, 35],
                suffix: Some(59),
                radix: 10,
                min: 1,
                max: 7,
            }],
            Self::Perl => &[Syntax {
                prefix: &[92, 120, 123],
                suffix: Some(125),
                radix: 16,
                min: 1,
                max: 6,
            }],
        }
    }

    fn encode(self, text: &mut Vec<u16>, start: usize, end: usize) -> usize {
        let mut output = String::new();
        let mut cursor = start;
        while cursor < end {
            // Replacements end in ASCII, so only the original start offset
            // can see a leading surrogate to its left.
            let point = if matches!(self, Self::Java)
                || (cursor != start && matches!(text[cursor], 0xdc00..=0xdfff))
            {
                u32::from(text[cursor])
            } else {
                code_point_at(text, cursor)
            };
            cursor += width(point);
            match self {
                Self::Unicode => write!(output, "U+{point:04X}"),
                Self::C if point > 0xffff => write!(output, "\\U{point:08X}"),
                Self::C | Self::Java => write!(output, "\\u{point:04X}"),
                Self::Xml => write!(output, "&#x{point:X};"),
                Self::Xml10 => write!(output, "&#{point};"),
                Self::Perl => write!(output, "\\x{{{point:X}}}"),
            }
            .expect("writing to String");
        }
        let output_end = start + output.len();
        text.splice(start..cursor.min(text.len()), output.bytes().map(u16::from));
        output_end - (cursor - end)
    }
}

fn width(point: u32) -> usize {
    if point > 0xffff { 2 } else { 1 }
}

fn digit(point: u32, radix: u32) -> Option<u32> {
    let value = match point {
        0x41..=0x46 => point - 0x41 + 10,
        0x61..=0x66 => point - 0x61 + 10,
        0xff21..=0xff26 => point - 0xff21 + 10,
        0xff41..=0xff46 => point - 0xff41 + 10,
        _ => decimal_digit(point)?,
    };
    (value < radix).then_some(value)
}

impl Syntax {
    fn read(self, text: &[u16], start: usize, end: usize) -> Option<(usize, u32)> {
        if !text[start..end].starts_with(self.prefix) {
            return None;
        }
        let mut cursor = start + self.prefix.len();
        let mut value = 0u32;
        let mut count = 0;
        while cursor < end && count < self.max {
            let point = code_point_at(text, cursor);
            let Some(next) = digit(point, self.radix) else {
                break;
            };
            value = value * self.radix + next;
            cursor += width(point);
            count += 1;
        }
        if count < self.min {
            return None;
        }
        if let Some(suffix) = self.suffix {
            if cursor >= end || text[cursor] != suffix {
                return None;
            }
            cursor += 1;
        }
        Some((cursor, value))
    }
}

fn decode(style: Option<Style>, text: &mut Vec<u16>, start: usize, end: usize) -> usize {
    const STYLES: &[Style] = &[
        Style::Unicode,
        Style::C,
        Style::Xml,
        Style::Xml10,
        Style::Perl,
    ];
    let styles = style.as_slice();
    let styles = if styles.is_empty() { STYLES } else { styles };
    let mut cursor = start;
    let mut output = Vec::with_capacity(end - start);
    let mut overshoot = 0;
    while cursor < end {
        let matched = styles
            .iter()
            .flat_map(|style| style.syntax())
            .find_map(|syntax| syntax.read(text, cursor, end));
        let Some((next, value)) = matched else {
            let preceding = output
                .last()
                .copied()
                .or_else(|| start.checked_sub(1).map(|i| text[i]));
            let advance = width_at_seam(preceding, &text[cursor..]);
            let stop = (cursor + advance).min(text.len());
            output.extend_from_slice(&text[cursor..stop]);
            cursor = stop;
            continue;
        };
        cursor = next.min(text.len());
        overshoot = next.saturating_sub(end);
        let mut units = [0; 2];
        if let Some(ch) = char::from_u32(value) {
            output.extend_from_slice(ch.encode_utf16(&mut units));
        } else if (0xd800..=0xdfff).contains(&value) {
            let unit = value as u16;
            let preceding = output
                .last()
                .copied()
                .or_else(|| start.checked_sub(1).map(|i| text[i]));
            output.push(unit);
            if matches!((preceding, unit), (Some(0xd800..=0xdbff), 0xdc00..=0xdfff))
                || (matches!(unit, 0xd800..=0xdbff)
                    && matches!(text.get(cursor), Some(0xdc00..=0xdfff)))
            {
                if cursor < end {
                    output.push(text[cursor]);
                    cursor += 1;
                }
            }
        } else if cursor < end {
            // ICU replaces an out-of-range value with an empty string,
            // then advances over the next code point at the insertion site.
            let preceding = output
                .last()
                .copied()
                .or_else(|| start.checked_sub(1).map(|i| text[i]));
            let advance = width_at_seam(preceding, &text[cursor..]);
            let stop = (cursor + advance).min(text.len());
            output.extend_from_slice(&text[cursor..stop]);
            cursor = stop;
        }
    }
    // The decoder can read or skip past the original logical end. Any
    // units merely skipped there are unchanged and outside the new limit.
    let output_end = start + output.len();
    let skipped = cursor.saturating_sub(end).saturating_sub(overshoot);
    text.splice(start..cursor, output);
    output_end.saturating_sub(overshoot + skipped)
}

fn width_at_seam(preceding: Option<u16>, tail: &[u16]) -> usize {
    match (preceding, tail) {
        (_, [0xd800..=0xdbff, 0xdc00..=0xdfff, ..])
        | (Some(0xd800..=0xdbff), [0xdc00..=0xdfff, ..]) => 2,
        _ => 1,
    }
}
