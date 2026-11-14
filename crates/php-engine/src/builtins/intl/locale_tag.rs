//! BCP 47 to ICU locale IDs, including ICU's valid-prefix behavior.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

type Mapping = BTreeMap<&'static str, &'static str>;

#[derive(Default)]
struct Mappings {
    tags: Vec<(&'static str, &'static str)>,
    keys: Mapping,
    types: BTreeMap<&'static str, Mapping>,
}

static MAPPINGS: LazyLock<Mappings> = LazyLock::new(|| {
    let mut mappings = Mappings::default();
    for row in include_str!("locale_tag_data.txt").lines().skip(2) {
        let mut fields = row.split('\t');
        match (fields.next(), fields.next(), fields.next(), fields.next()) {
            (Some("tag"), Some(old), Some(new), None) => mappings.tags.push((old, new)),
            (Some("key"), Some(short), Some(long), None) => {
                mappings.keys.insert(short, long);
            }
            (Some("type"), Some(key), Some(value), Some(legacy)) => {
                mappings.types.entry(key).or_default().insert(value, legacy);
            }
            (Some("reverse" | "language" | "region"), _, _, _) => {}
            _ => unreachable!("invalid generated ICU locale tag data"),
        }
    }
    mappings
});

fn alpha(subtag: &str) -> bool {
    subtag.bytes().all(|byte| byte.is_ascii_alphabetic())
}

fn alnum(subtag: &str, min: usize, max: usize) -> bool {
    (min..=max).contains(&subtag.len()) && subtag.bytes().all(|byte| byte.is_ascii_alphanumeric())
}

fn variant(subtag: &str) -> bool {
    alnum(subtag, 5, 8) || alnum(subtag, 4, 4) && subtag.as_bytes()[0].is_ascii_digit()
}

fn unicode_key(subtag: &str) -> bool {
    subtag.len() == 2
        && subtag.as_bytes()[0].is_ascii_alphanumeric()
        && subtag.as_bytes()[1].is_ascii_alphabetic()
}

fn unicode_keywords<'a>(
    subtags: &[&'a str],
    keywords: &mut BTreeMap<&'a str, String>,
    has_variants: bool,
) -> bool {
    let start = subtags
        .iter()
        .position(|part| unicode_key(part))
        .unwrap_or(subtags.len());
    if start != 0 {
        let attributes: BTreeSet<_> = subtags[..start].iter().copied().collect();
        keywords.insert(
            "attribute",
            attributes.into_iter().collect::<Vec<_>>().join("-"),
        );
    }
    let mut posix = false;
    let mut remaining = &subtags[start..];
    while let Some((&key, rest)) = remaining.split_first() {
        let end = rest
            .iter()
            .position(|part| unicode_key(part))
            .unwrap_or(rest.len());
        let key = MAPPINGS.keys.get(key).copied().unwrap_or(key);
        let mut value = if end == 0 {
            "yes".to_owned()
        } else {
            rest[..end].join("-")
        };
        if let Some(legacy) = MAPPINGS
            .types
            .get(key)
            .and_then(|types| types.get(value.as_str()))
        {
            value = (*legacy).to_owned();
        }
        if key == "va" && value == "posix" && !has_variants {
            posix = true;
        } else {
            keywords.entry(key).or_insert(value);
        }
        remaining = &rest[end..];
    }
    posix
}

pub(super) fn language_tag_to_id(input: &[u8]) -> Vec<u8> {
    let input = super::icu::cstr_bytes(input);
    // A non-ASCII byte invalidates its subtag and all subsequent subtags.
    let valid = input
        .iter()
        .position(|byte| !byte.is_ascii())
        .map_or(input, |at| {
            &input[..input[..at]
                .iter()
                .rposition(|&byte| byte == b'-')
                .unwrap_or(0)]
        });
    let mut tag = String::from_utf8(valid.to_vec()).expect("ASCII tag");
    for &(old, new) in &MAPPINGS.tags {
        if tag
            .get(..old.len())
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(old))
            && matches!(tag.as_bytes().get(old.len()), None | Some(b'-'))
        {
            tag.replace_range(..old.len(), new);
            break;
        }
    }

    let lowercase = tag.to_ascii_lowercase();
    let mut subtags = lowercase.split('-').zip(tag.split('-')).peekable();
    let mut language = "";
    let mut script = None;
    let mut region = None;
    let mut variants = BTreeSet::new();
    let mut complete = true;
    if let Some((primary, _)) =
        subtags.next_if(|(part, _)| (2..=8).contains(&part.len()) && alpha(part))
    {
        language = primary;
        if primary.len() <= 3 {
            for count in 0..3 {
                let Some((extlang, _)) =
                    subtags.next_if(|(part, _)| part.len() == 3 && alpha(part))
                else {
                    break;
                };
                if count == 0 {
                    language = extlang;
                }
            }
        }
        script = subtags
            .next_if(|(part, _)| part.len() == 4 && alpha(part))
            .map(|(part, _)| part);
        region = subtags
            .next_if(|(part, _)| {
                part.len() == 2 && alpha(part)
                    || part.len() == 3 && part.bytes().all(|byte| byte.is_ascii_digit())
            })
            .map(|(part, _)| part);
        while let Some((part, _)) = subtags.next_if(|(part, _)| variant(part)) {
            if !variants.insert(part) {
                complete = false;
                break;
            }
        }
    } else if !subtags.peek().is_some_and(|(part, _)| *part == "x") {
        return Vec::new();
    }

    let mut keywords = BTreeMap::new();
    let mut extensions = BTreeMap::new();
    let mut private_use = None;
    if complete {
        while let Some((singleton, _)) = subtags.next_if(|(part, _)| alnum(part, 1, 1)) {
            if singleton == "x" {
                let mut private = Vec::new();
                while let Some((part, original)) = subtags.next() {
                    // ICU checks the marker before validating or lowercasing the subtag.
                    if original.starts_with("lvariant") {
                        while let Some((part, _)) = subtags.next_if(|(part, _)| alnum(part, 1, 8)) {
                            if !variants.insert(part) {
                                break;
                            }
                        }
                        private.clear();
                        break;
                    }
                    if !alnum(part, 1, 8) {
                        break;
                    }
                    private.push(part);
                }
                if !private.is_empty() {
                    private_use = Some(private.join("-"));
                }
                break;
            }

            let values: Vec<_> = std::iter::from_fn(|| {
                subtags
                    .next_if(|(part, _)| alnum(part, 2, 8))
                    .map(|(part, _)| part)
            })
            .collect();
            if values.is_empty() || extensions.contains_key(singleton) {
                break;
            }
            extensions.insert(singleton, values);
        }
    }

    let mut id = if language == "und" {
        String::new()
    } else {
        language.to_owned()
    };
    if let Some(script) = script {
        id.push('_');
        id.push(char::from(script.as_bytes()[0].to_ascii_uppercase()));
        id.push_str(&script[1..]);
    }
    if let Some(region) = region {
        id.push('_');
        id.push_str(&region.to_ascii_uppercase());
    }
    if !variants.is_empty() && region.is_none() {
        id.push('_');
    }
    for part in &variants {
        id.push('_');
        id.push_str(&part.to_ascii_uppercase());
    }
    if id.is_empty() && !extensions.is_empty() {
        id.push_str("und");
    }
    let mut posix = false;
    for (singleton, values) in extensions {
        if singleton == "u" {
            posix = unicode_keywords(&values, &mut keywords, !variants.is_empty());
        } else {
            keywords.insert(singleton, values.join("-"));
        }
    }
    if posix {
        id.push_str("_POSIX");
    }
    if let Some(private) = private_use {
        keywords.insert("x", private);
    }
    for (index, (key, value)) in keywords.into_iter().enumerate() {
        id.push(if index == 0 { '@' } else { ';' });
        id.push_str(key);
        id.push('=');
        id.push_str(&value);
    }
    id.into_bytes()
}
