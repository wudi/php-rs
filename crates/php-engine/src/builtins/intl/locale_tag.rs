//! BCP 47 to ICU locale IDs, including ICU's valid-prefix behavior.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

type Mapping = BTreeMap<&'static str, &'static str>;

#[derive(Default)]
struct Mappings {
    tags: Vec<(&'static str, &'static str)>,
    keys: Mapping,
    legacy_keys: Mapping,
    languages: Mapping,
    regions: Mapping,
    reverse: BTreeMap<&'static str, Mapping>,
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
                mappings.legacy_keys.insert(long, short);
            }
            (Some("type"), Some(key), Some(value), Some(legacy)) => {
                mappings.types.entry(key).or_default().insert(value, legacy);
            }
            (Some("reverse"), Some(key), Some(value), Some(bcp)) => {
                mappings.reverse.entry(key).or_default().insert(value, bcp);
            }
            (Some("language"), Some(old), Some(new), None) => {
                mappings.languages.insert(old, new);
            }
            (Some("region"), Some(old), Some(new), None) => {
                mappings.regions.insert(old, new);
            }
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

/// Convert a normalized legacy ICU ID to the tag consumed by ICU4X.
pub(super) fn id_to_language_tag(
    language: &[u8],
    script: &[u8],
    region: &[u8],
    variants: &[u8],
    keywords: Vec<(&[u8], &[u8])>,
    strict: bool,
) -> Option<String> {
    let language = std::str::from_utf8(language).unwrap_or("");
    let mut tag = if (2..=8).contains(&language.len()) && alpha(language) {
        MAPPINGS
            .languages
            .get(language)
            .copied()
            .unwrap_or(language)
            .to_owned()
    } else if language.is_empty() || !strict {
        "und".to_owned()
    } else {
        return None;
    };
    let append = |tag: &mut String, subtag: &str| {
        tag.push('-');
        tag.push_str(subtag);
    };
    if !script.is_empty() {
        let script = std::str::from_utf8(script).unwrap_or("");
        if script.len() == 4 && alpha(script) {
            append(&mut tag, script);
        } else if strict {
            return None;
        }
    }
    if !region.is_empty() {
        let region = std::str::from_utf8(region).unwrap_or("");
        if region.len() == 2 && alpha(region)
            || region.len() == 3 && region.bytes().all(|byte| byte.is_ascii_digit())
        {
            append(
                &mut tag,
                MAPPINGS.regions.get(region).copied().unwrap_or(region),
            );
        } else if strict {
            return None;
        }
    }

    let variants = String::from_utf8_lossy(variants).to_ascii_lowercase();
    let posix = variants == "posix";
    let mut normal_variants = BTreeSet::new();
    let mut private_variants = Vec::new();
    if !variants.is_empty() && !posix {
        for part in variants.split('_') {
            if !private_variants.is_empty() {
                if !alnum(part, 1, 8) {
                    break;
                }
                private_variants.push(part);
            } else if variant(part) {
                if !normal_variants.insert(part) && strict {
                    return None;
                }
            } else if strict {
                return None;
            } else if alnum(part, 1, 8) {
                private_variants.push(part);
            }
        }
    }
    for part in normal_variants {
        append(&mut tag, part);
    }

    let mut extensions = BTreeMap::new();
    let mut unicode = BTreeMap::new();
    let mut attributes = BTreeSet::new();
    let mut private = None;
    for (key, value) in keywords {
        let (Ok(key), Ok(value)) = (std::str::from_utf8(key), std::str::from_utf8(value)) else {
            if strict {
                return None;
            }
            continue;
        };
        if !value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_+-/".contains(&byte))
        {
            if strict {
                return None;
            }
            continue;
        }
        if key == "attribute" {
            for attribute in value.split('-') {
                if !attributes.insert(attribute) && strict {
                    return None;
                }
            }
            continue;
        }
        if alnum(key, 1, 1) {
            let valid = value
                .split('-')
                .all(|part| alnum(part, if key == "x" { 1 } else { 2 }, 8));
            if !valid {
                if strict {
                    return None;
                }
                continue;
            }
            if key == "x" {
                private = Some(value);
            } else {
                extensions.insert(key, value.to_owned());
            }
            continue;
        }
        let bcp_key = MAPPINGS.legacy_keys.get(key).copied().unwrap_or(key);
        let lower = value.to_ascii_lowercase();
        let legacy_key = MAPPINGS.keys.get(key).copied().unwrap_or(key);
        let mapped_type = MAPPINGS
            .reverse
            .get(legacy_key)
            .and_then(|types| types.get(lower.as_str()).copied());
        let bcp_type = mapped_type.unwrap_or(&lower);
        if !alnum(bcp_key, 2, 2)
            || mapped_type.is_none() && !bcp_type.split('-').all(|part| alnum(part, 3, 8))
        {
            if strict {
                return None;
            }
            continue;
        }
        match unicode.entry(bcp_key) {
            std::collections::btree_map::Entry::Vacant(entry) => {
                entry.insert(bcp_type.to_owned());
            }
            _ if strict => return None,
            _ => {}
        }
    }
    if posix {
        unicode.entry("va").or_insert_with(|| "posix".to_owned());
    }
    if !unicode.is_empty() || !attributes.is_empty() {
        let mut value = String::new();
        for attribute in attributes {
            append(&mut value, attribute);
        }
        for (key, kind) in unicode {
            append(&mut value, key);
            if !matches!(kind.as_str(), "true" | "yes") {
                append(&mut value, &kind);
            }
        }
        extensions
            .entry("u")
            .or_insert_with(|| value[1..].to_owned());
    }
    for (key, value) in extensions {
        append(&mut tag, key);
        if !matches!(value.as_str(), "true" | "yes") {
            append(&mut tag, &value);
        }
    }
    if let Some(private) = private {
        append(&mut tag, "x");
        if !matches!(private, "true" | "yes") {
            append(&mut tag, private);
        }
    }
    if !private_variants.is_empty() {
        append(&mut tag, "x-lvariant");
        for part in private_variants {
            append(&mut tag, part);
        }
    }
    Some(tag)
}
