use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

pub(super) fn is_dev(normalized: &str) -> bool {
    normalized.starts_with("dev-") || normalized.ends_with("-dev")
}

pub(super) fn normalize(input: &str) -> Option<String> {
    static FLAG: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)@(?:stable|RC|beta|alpha|dev)$").unwrap());
    static NUMERIC: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"(?i)^v?([0-9]{1,5})(\.[0-9]+)?(\.[0-9]+)?(\.[0-9]+)?",
            r"[._-]?(?:(stable|beta|b|RC|alpha|a|patch|pl|p)((?:[.-]?[0-9]+)*))?([.-]?dev)?$"
        ))
        .unwrap()
    });
    static DATE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"(?i)^v?([0-9]{4}(?:[.:-]?[0-9]{2}){1,6}(?:[.:-]?[0-9]{1,3}){0,2})",
            r"[._-]?(?:(stable|beta|b|RC|alpha|a|patch|pl|p)((?:[.-]?[0-9]+)*))?([.-]?dev)?$"
        ))
        .unwrap()
    });
    static BRANCH: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?i)^v?([0-9]+)(?:\.([0-9]+|x|\*))?(?:\.([0-9]+|x|\*))?(?:\.([0-9]+|x|\*))?[.-]?dev$",
        )
        .unwrap()
    });

    let version = input.trim();
    let version = version
        .split_once(" as ")
        .map_or(version, |(source, _)| source);
    let version = FLAG
        .find(version)
        .map_or(version, |flag| &version[..flag.start()]);
    if matches!(version, "master" | "trunk" | "default") {
        return Some(format!("dev-{version}"));
    }
    if version
        .get(..4)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("dev-"))
    {
        return Some(format!("dev-{}", &version[4..]));
    }
    let version = version.split_once('+').map_or(version, |(base, _)| base);
    let (mut normalized, captures, offset) = if let Some(captures) = NUMERIC.captures(version) {
        let mut base = captures[1].to_owned();
        for part in 2..=4 {
            base.push_str(captures.get(part).map_or(".0", |part| part.as_str()));
        }
        (base, captures, 5)
    } else if let Some(captures) = DATE.captures(version) {
        let base = captures[1]
            .chars()
            .map(|c| if c.is_ascii_digit() { c } else { '.' })
            .collect();
        (base, captures, 2)
    } else if let Some(captures) = BRANCH.captures(version) {
        let mut branch = captures[1].to_owned();
        for part in 2..=4 {
            let component = captures.get(part).map_or("x", |part| part.as_str());
            branch.push('.');
            branch.push_str(if matches!(component, "x" | "X" | "*") {
                "9999999"
            } else {
                component
            });
        }
        branch.push_str("-dev");
        return Some(branch);
    } else if version.len() > 4
        && version[version.len() - 4..].eq_ignore_ascii_case("-dev")
        && !version[..version.len() - 4].is_empty()
    {
        return Some(format!("dev-{}", &version[..version.len() - 4]));
    } else {
        return None;
    };
    if let Some(stability) = captures.get(offset) {
        if stability.as_str() == "stable" {
            return Some(normalized);
        }
        let expanded = match stability.as_str().to_ascii_lowercase().as_str() {
            "a" | "alpha" => "alpha",
            "b" | "beta" => "beta",
            "rc" => "RC",
            "p" | "pl" | "patch" => "patch",
            _ => "stable",
        };
        normalized.push('-');
        normalized.push_str(expanded);
        if let Some(number) = captures.get(offset + 1) {
            normalized.push_str(number.as_str().trim_start_matches(['.', '-']));
        }
    }
    if captures.get(offset + 2).is_some() {
        normalized.push_str("-dev");
    }
    Some(normalized)
}

pub(super) fn branch_alias(extra: &Value, default_branch: bool, pretty: &str) -> Option<String> {
    if !(pretty.starts_with("dev-") || pretty.ends_with("-dev")) {
        return None;
    }
    if let Some(aliases) = extra["branch-alias"].as_object() {
        for (source, target) in aliases {
            if !source.eq_ignore_ascii_case(pretty) {
                continue;
            }
            let Some(target) = target
                .as_str()
                .and_then(|target| target.strip_suffix("-dev"))
            else {
                continue;
            };
            if target == "9999999" {
                return Some("9999999-dev".into());
            }
            let target = target.strip_prefix(['v', 'V']).unwrap_or(target);
            let parts: Vec<_> = target.split('.').collect();
            if parts.len() > 4
                || parts[0].is_empty()
                || !parts[0].bytes().all(|part| part.is_ascii_digit())
                || parts.iter().any(|part| {
                    part.is_empty()
                        || (!matches!(*part, "x" | "X" | "*")
                            && !part.bytes().all(|byte| byte.is_ascii_digit()))
                })
            {
                continue;
            }
            if let (Some(source), Some(target)) = (
                numeric_alias_prefix(source),
                numeric_alias_prefix(&format!("{target}-dev")),
            ) && target != source
                && !target
                    .strip_prefix(source)
                    .is_some_and(|suffix| suffix.starts_with('.'))
            {
                continue;
            }
            let mut version = Vec::new();
            for part in parts.into_iter().chain(std::iter::repeat("x")).take(4) {
                if matches!(part, "x" | "X" | "*" | "9999999") {
                    if version.last() != Some(&"x") {
                        version.push("x");
                    }
                } else {
                    version.push(part);
                }
            }
            return Some(format!("{}-dev", version.join(".")));
        }
    }
    if default_branch && normalize(pretty).is_some_and(|version| version.starts_with("dev-")) {
        return Some("9999999-dev".into());
    }
    None
}

fn numeric_alias_prefix(branch: &str) -> Option<&str> {
    let branch = branch.strip_suffix("-dev")?;
    let numeric = branch
        .strip_suffix(".x")
        .or_else(|| branch.strip_suffix(".X"))
        .unwrap_or(branch);
    numeric
        .split('.')
        .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
        .then_some(numeric)
}
