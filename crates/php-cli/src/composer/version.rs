use std::sync::LazyLock;

use regex::Regex;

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
    } else {
        let captures = BRANCH.captures(version)?;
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
