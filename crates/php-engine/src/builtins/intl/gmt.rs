//! Numeric GMT display using the pinned locale patterns and numbering systems.

use std::collections::HashMap;
use std::sync::LazyLock;

struct Pattern {
    digits: &'static str,
    offsets: [&'static str; 6],
    alternatives: [&'static str; 3],
}

struct Data {
    patterns: HashMap<&'static str, Pattern>,
    digit_sets: HashMap<&'static str, &'static str>,
}

static DATA: LazyLock<Data> = LazyLock::new(|| {
    let mut patterns = HashMap::new();
    let mut digit_sets = HashMap::new();
    for line in include_str!("gmt_patterns.txt").lines().skip(2) {
        let mut fields = line.split('\t');
        let name = fields.next().unwrap();
        let value = fields.next().unwrap();
        if let Some(name) = name.strip_prefix('@') {
            digit_sets.insert(name, value);
        } else {
            patterns.insert(
                name,
                Pattern {
                    digits: value,
                    offsets: std::array::from_fn(|_| fields.next().unwrap()),
                    alternatives: {
                        let mut modes = fields.next().unwrap().split(',');
                        std::array::from_fn(|_| modes.next().unwrap())
                    },
                },
            );
        }
    }
    Data {
        patterns,
        digit_sets,
    }
});

fn locale_pattern(id: &str) -> &Pattern {
    let base = id.split('@').next().unwrap_or_default();
    let mut candidate = base;
    loop {
        if let Some(pattern) = DATA.patterns.get(candidate) {
            return pattern;
        }
        match candidate.rsplit_once('_') {
            Some((parent, _)) => candidate = parent.trim_end_matches('_'),
            None => return &DATA.patterns["root"],
        }
    }
}

pub(super) fn uses_suffix(locale: &str) -> bool {
    let normalized =
        super::locale::normalize_locale_id(locale.as_bytes(), true).unwrap_or_default();
    locale_pattern(std::str::from_utf8(&normalized).unwrap_or_default()).offsets[0]
        == "+01:23:45 GMT"
}

pub(super) enum Style {
    IsoBasic,
    LocalizedLong,
    LocalizedShort,
}

pub(super) fn display(offset: i32, locale: &[u8], style: Style) -> String {
    if offset.unsigned_abs() >= 86_400_000 {
        return String::new();
    }
    let locale = if locale.is_empty() {
        super::process_default_locale().as_bytes()
    } else {
        locale
    };
    let normalized = super::locale::normalize_locale_id(locale, true).unwrap_or_default();
    let pattern = locale_pattern(std::str::from_utf8(&normalized).unwrap_or_default());
    let numbering = super::locale::keyword_pairs(&normalized)
        .and_then(|pairs| pairs.into_iter().find(|(key, _)| *key == b"numbers"))
        .and_then(|(_, value)| std::str::from_utf8(value).ok());
    let digit_set = match numbering {
        Some("native") => pattern.alternatives[0],
        Some("traditional") => pattern.alternatives[1],
        Some("finance") => pattern.alternatives[2],
        Some(name) => name,
        None => pattern.digits,
    };
    let Some(digits) = DATA.digit_sets.get(digit_set) else {
        return String::new();
    };
    if matches!(style, Style::IsoBasic) {
        return iso_basic(offset);
    }
    let digits: Vec<char> = digits.chars().collect();
    let seconds = offset.unsigned_abs() / 1000;
    let hms = format!(
        "{:02}{:02}{:02}",
        seconds / 3600,
        seconds / 60 % 60,
        seconds % 60
    );
    let short = matches!(style, Style::LocalizedShort);
    let width = if seconds % 60 != 0 {
        0
    } else if short && seconds % 3600 == 0 {
        4
    } else {
        2
    };
    let template = pattern.offsets[width + usize::from(offset < 0)];
    let mut result = String::new();
    let mut field = 0;
    for ch in template.chars() {
        if ch.is_ascii_digit() {
            if !(short && field == 0 && seconds < 36_000) {
                let digit = hms.as_bytes()[field] - b'0';
                result.push(digits[usize::from(digit)]);
            }
            field += 1;
        } else {
            result.push(ch);
        }
    }
    result
}

fn iso_basic(offset: i32) -> String {
    let seconds = offset.unsigned_abs() / 1000;
    let sign = if offset < 0 { '-' } else { '+' };
    let mut result = format!("{sign}{:02}{:02}", seconds / 3600, seconds / 60 % 60);
    if seconds % 60 != 0 {
        result.push_str(&format!("{:02}", seconds % 60));
    }
    result
}
